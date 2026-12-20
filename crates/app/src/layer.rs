//! Composite content layer on a window's render thread: switches between
//! Empty, `GridLayer`, `ViewerLayer`, `TestPattern`, and side-by-side `Split`
//! without rebuilding the window's render thread or swapchain.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use mirume_core::MediaKind;
use mirume_fsio::{SourceFs, Volume};
use mirume_gpu::test_pattern::TestPattern;
use mirume_gpu::{FrameInfo, GpuContext, Layer, PxRect, wgpu};
use mirume_grid::{
    Colors as GridColors, Decoder, DualThumbnailSource, EditedThumbStore, GridLayer, GridRenderer, RenderOptions,
    SourceError, SqliteThumbnails, ThumbnailReader, ThumbnailSource, View as GridView, ViewSlot as GridViewSlot,
};
use mirume_media::{DecodedImage, DecoderScratch, ThumbnailStore};
use mirume_session::{Scheduler, priority};
use mirume_viewer::{
    AsShotWbSlot, DevelopedThumbSlot, FsPreviewProvider, HeroTransitionParams, HistogramSlot, ImageSizeSlot,
    MagnifierRequest, MonochromeSlot, PointerSampleSlot, PreviewProvider, RawProvider, SandboxedRawProvider,
    ThumbStandInProvider, ViewSlot as ViewerViewSlot, ViewerItem, ViewerLayer, ViewerOptions, ViewerRenderer,
    ViewerView,
};

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActiveMode {
    #[default]
    Empty = 0,
    Grid = 1,
    Viewer = 2,
    TestPattern = 3,
    Split = 4,
}

impl ActiveMode {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Grid,
            2 => Self::Viewer,
            3 => Self::TestPattern,
            4 => Self::Split,
            _ => Self::Empty,
        }
    }
}

/// One physical-pixel GPU viewport for a leaf pane in a multi-pane workspace tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneLayerViewport {
    pub pane_id: u64,
    pub is_viewer: bool,
    pub rect: PxRect,
}

/// Direction of a matched-rect hero zoom transition between Grid and Viewer.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionDirection {
    GridToViewer,
    ViewerToGrid,
}

/// Specification for a 120 Hz matched-rect hero zoom + backdrop crossfade
/// between [`ActiveMode::Grid`] and [`ActiveMode::Viewer`].
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModeTransition {
    pub direction: TransitionDirection,
    /// Source grid thumbnail image rect in physical pixels `[x, y, w, h]`.
    pub from_rect_px: [f32; 4],
    /// Grid viewport rect in physical pixels `[x, y, w, h]`.
    pub grid_viewport_px: [f32; 4],
    /// Full viewer target rect (viewport) in physical pixels `[x, y, w, h]`.
    pub viewer_viewport_px: [f32; 4],
    pub item_id: i64,
    pub duration_secs: f32,
}

impl Default for ModeTransition {
    fn default() -> Self {
        Self {
            direction: TransitionDirection::GridToViewer,
            from_rect_px: [0.0; 4],
            grid_viewport_px: [0.0; 4],
            viewer_viewport_px: [0.0; 4],
            item_id: 0,
            duration_secs: 0.16,
        }
    }
}

/// Transition action bundled inside [`LayerFrameCommit`].
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum TransitionCommit {
    #[default]
    Keep,
    Start(ModeTransition),
    Cancel,
}

/// Atomic layer state bundle applied inside
/// [`mirume_gpu::WindowRenderer::update_with_sync`] right before `Layer::prepare`.
#[allow(dead_code)]
#[derive(Clone, Default)]
pub struct LayerFrameCommit {
    pub mode: ActiveMode,
    pub split_rects: Option<(PxRect, PxRect)>,
    pub pane_viewports: Vec<PaneLayerViewport>,
    pub pane_grid_views: HashMap<u64, Arc<GridView>>,
    pub pane_viewer_views: HashMap<u64, ViewerView>,
    pub transition: TransitionCommit,
    /// Optional atomic magnifier override (`None` = unchanged, `Some(None)` =
    /// clear magnifier, `Some(Some(req))` = show circular magnifier `req`).
    pub magnifier: Option<Option<MagnifierRequest>>,
}

impl std::fmt::Debug for LayerFrameCommit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayerFrameCommit")
            .field("mode", &self.mode)
            .field("split_rects", &self.split_rects)
            .field("pane_viewports", &self.pane_viewports)
            .field("pane_grid_views_len", &self.pane_grid_views.len())
            .field("pane_viewer_views_len", &self.pane_viewer_views.len())
            .field("transition", &self.transition)
            .field("magnifier", &self.magnifier)
            .finish()
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingTransition {
    seq: u64,
    spec: ModeTransition,
}

#[derive(Clone)]
struct CommittedLayerState {
    mode: ActiveMode,
    split_rects: Option<(PxRect, PxRect)>,
    pane_viewports: Vec<PaneLayerViewport>,
    pane_grid_views: HashMap<u64, Arc<GridView>>,
    pane_viewer_views: HashMap<u64, ViewerView>,
    pending_transition: Option<PendingTransition>,
    transition_cancel_gen: u64,
    magnifier_override: Option<Option<MagnifierRequest>>,
    magnifier_gen: u64,
}

fn rect_is_valid_nonempty(r: [f32; 4]) -> bool {
    r[0].is_finite() && r[1].is_finite() && r[2].is_finite() && r[3].is_finite() && r[2] >= 1.0 && r[3] >= 1.0
}

fn rect_contains_px(rect: [f32; 4], pt: [f32; 2]) -> bool {
    pt[0] >= rect[0] && pt[0] <= rect[0] + rect[2] && pt[1] >= rect[1] && pt[1] <= rect[1] + rect[3]
}

/// Control handle kept by the main thread to steer [`ContentLayer`] on the
/// render thread and share the live GPU histogram slot.
#[derive(Clone)]
pub struct LayerHandle {
    mode: Arc<AtomicU8>,
    committed: Arc<Mutex<CommittedLayerState>>,
    reduce_motion: Arc<AtomicBool>,
    transition_active: Arc<AtomicBool>,
    magnifier_gen: Arc<AtomicU64>,
    prewarm_viewer: Arc<AtomicBool>,
    refresh_thumbs: Arc<AtomicBool>,
    clear_media_caches: Arc<AtomicBool>,
    invalidated_thumb_ids: Arc<Mutex<Vec<i64>>>,
    grid_colors: Arc<Mutex<GridColors>>,
    grid_colors_gen: Arc<AtomicU64>,
    edited_thumbs: EditedThumbStore,
    vc_masters: Arc<RwLock<HashMap<i64, i64>>>,
    histogram_slot: HistogramSlot,
    image_size_slot: ImageSizeSlot,
    pointer_sample_slot: PointerSampleSlot,
    as_shot_wb_slot: AsShotWbSlot,
    monochrome_slot: MonochromeSlot,
    developed_thumb_slot: DevelopedThumbSlot,
}

impl LayerHandle {
    pub fn new(initial: ActiveMode) -> Self {
        Self {
            mode: Arc::new(AtomicU8::new(initial as u8)),
            committed: Arc::new(Mutex::new(CommittedLayerState {
                mode: initial,
                split_rects: None,
                pane_viewports: Vec::new(),
                pane_grid_views: HashMap::new(),
                pane_viewer_views: HashMap::new(),
                pending_transition: None,
                transition_cancel_gen: 0,
                magnifier_override: None,
                magnifier_gen: 0,
            })),
            reduce_motion: Arc::new(AtomicBool::new(false)),
            transition_active: Arc::new(AtomicBool::new(false)),
            magnifier_gen: Arc::new(AtomicU64::new(0)),
            prewarm_viewer: Arc::new(AtomicBool::new(false)),
            refresh_thumbs: Arc::new(AtomicBool::new(false)),
            clear_media_caches: Arc::new(AtomicBool::new(false)),
            invalidated_thumb_ids: Arc::new(Mutex::new(Vec::new())),
            grid_colors: Arc::new(Mutex::new(GridColors::for_appearance(true, None))),
            grid_colors_gen: Arc::new(AtomicU64::new(0)),
            edited_thumbs: EditedThumbStore::new(),
            vc_masters: Arc::new(RwLock::new(HashMap::new())),
            histogram_slot: HistogramSlot::new(),
            image_size_slot: ImageSizeSlot::new(),
            pointer_sample_slot: PointerSampleSlot::new(),
            as_shot_wb_slot: AsShotWbSlot::new(),
            monochrome_slot: MonochromeSlot::new(),
            developed_thumb_slot: DevelopedThumbSlot::new(),
        }
    }

    pub fn mode(&self) -> ActiveMode {
        ActiveMode::from_u8(self.mode.load(Ordering::Acquire))
    }

    #[allow(dead_code)]
    pub fn set_mode(&self, mode: ActiveMode) {
        let mut st = self.committed.lock().unwrap_or_else(|e| e.into_inner());
        st.mode = mode;
        self.mode.store(mode as u8, Ordering::Release);
        if !matches!(mode, ActiveMode::Grid | ActiveMode::Viewer) {
            st.pending_transition = None;
            st.transition_cancel_gen = st.transition_cancel_gen.wrapping_add(1);
            self.transition_active.store(false, Ordering::Release);
        }
    }

    #[allow(dead_code)]
    pub fn set_reduce_motion(&self, reduce_motion: bool) {
        self.reduce_motion.store(reduce_motion, Ordering::Release);
        if reduce_motion {
            self.cancel_transition();
        }
    }

    #[allow(dead_code)]
    pub fn reduce_motion(&self) -> bool {
        self.reduce_motion.load(Ordering::Acquire)
    }

    /// Requests pre-warming `ViewerLayer` on the next `ContentLayer::prepare`.
    #[allow(dead_code)]
    pub fn prewarm_viewer(&self) {
        self.prewarm_viewer.store(true, Ordering::Release);
    }

    /// Starts a 120 Hz matched-rect hero zoom + backdrop crossfade transition.
    /// Respects [`Self::reduce_motion`] and ignores non-positive durations or
    /// empty `from_rect_px` rectangles.
    #[allow(dead_code)]
    pub fn start_transition(&self, spec: ModeTransition) {
        if self.reduce_motion.load(Ordering::Acquire)
            || !spec.duration_secs.is_finite()
            || spec.duration_secs <= 0.0
            || !rect_is_valid_nonempty(spec.from_rect_px)
        {
            self.cancel_transition();
            return;
        }
        let mut st = self.committed.lock().unwrap_or_else(|e| e.into_inner());
        st.transition_cancel_gen = st.transition_cancel_gen.wrapping_add(1);
        st.pending_transition = Some(PendingTransition { seq: st.transition_cancel_gen, spec });
        self.transition_active.store(true, Ordering::Release);
    }

    /// Cancels any queued or in-flight mode transition immediately.
    #[allow(dead_code)]
    pub fn cancel_transition(&self) {
        let mut st = self.committed.lock().unwrap_or_else(|e| e.into_inner());
        st.transition_cancel_gen = st.transition_cancel_gen.wrapping_add(1);
        st.pending_transition = None;
        self.transition_active.store(false, Ordering::Release);
    }

    /// Atomically commits mode, split rects, pane viewports, per-pane views, and
    /// optional transition start/cancel under a single lock acquisition.
    #[allow(dead_code)]
    pub fn apply_commit(&self, commit: LayerFrameCommit) {
        let mut st = self.committed.lock().unwrap_or_else(|e| e.into_inner());
        st.mode = commit.mode;
        self.mode.store(commit.mode as u8, Ordering::Release);
        st.split_rects = commit.split_rects;
        st.pane_viewports = commit.pane_viewports;
        st.pane_grid_views = commit.pane_grid_views;
        st.pane_viewer_views = commit.pane_viewer_views;
        if let Some(mag) = commit.magnifier {
            let next = Some(mag);
            if st.magnifier_override != next {
                st.magnifier_override = next;
                st.magnifier_gen = st.magnifier_gen.wrapping_add(1);
                self.magnifier_gen.store(st.magnifier_gen, Ordering::Release);
            }
        }
        match commit.transition {
            TransitionCommit::Keep => {
                if !matches!(commit.mode, ActiveMode::Grid | ActiveMode::Viewer) {
                    st.transition_cancel_gen = st.transition_cancel_gen.wrapping_add(1);
                    st.pending_transition = None;
                    self.transition_active.store(false, Ordering::Release);
                }
            }
            TransitionCommit::Cancel => {
                st.transition_cancel_gen = st.transition_cancel_gen.wrapping_add(1);
                st.pending_transition = None;
                self.transition_active.store(false, Ordering::Release);
            }
            TransitionCommit::Start(spec) => {
                if matches!(commit.mode, ActiveMode::Grid | ActiveMode::Viewer)
                    && !self.reduce_motion.load(Ordering::Acquire)
                    && spec.duration_secs.is_finite()
                    && spec.duration_secs > 0.0
                    && rect_is_valid_nonempty(spec.from_rect_px)
                {
                    st.transition_cancel_gen = st.transition_cancel_gen.wrapping_add(1);
                    st.pending_transition = Some(PendingTransition { seq: st.transition_cancel_gen, spec });
                    self.transition_active.store(true, Ordering::Release);
                } else {
                    st.transition_cancel_gen = st.transition_cancel_gen.wrapping_add(1);
                    st.pending_transition = None;
                    self.transition_active.store(false, Ordering::Release);
                }
            }
        }
    }

    /// Alias for [`Self::apply_commit`] used inside `WindowRenderer::update_with_sync`.
    #[allow(dead_code)]
    pub fn stage_committed_state(&self, commit: LayerFrameCommit) {
        self.apply_commit(commit);
    }

    /// Sets or clears the live GPU-sampled circular pixel magnifier override
    /// (`Some(req)` shows the magnifier, `None` clears it).
    #[allow(dead_code)]
    pub fn set_magnifier(&self, req: Option<MagnifierRequest>) {
        let mut st = self.committed.lock().unwrap_or_else(|e| e.into_inner());
        let next = Some(req);
        if st.magnifier_override != next {
            st.magnifier_override = next;
            st.magnifier_gen = st.magnifier_gen.wrapping_add(1);
            self.magnifier_gen.store(st.magnifier_gen, Ordering::Release);
        }
    }

    /// Returns the active magnifier set via [`Self::set_magnifier`] or [`LayerFrameCommit::magnifier`].
    #[allow(dead_code)]
    pub fn magnifier(&self) -> Option<MagnifierRequest> {
        self.committed.lock().unwrap_or_else(|e| e.into_inner()).magnifier_override.flatten()
    }

    pub fn refresh_thumbnails(&self) {
        self.refresh_thumbs.store(true, Ordering::Release);
    }

    /// Revalidates all grid atlas entries and flushes viewer/loader caches after
    /// structural library changes (Empty Bin, root removal, relink, re-add).
    pub fn clear_media_caches(&self) {
        self.clear_media_caches.store(true, Ordering::Release);
    }

    pub fn edited_thumbs(&self) -> EditedThumbStore {
        self.edited_thumbs.clone()
    }

    pub fn invalidate_thumb_ids(&self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        let mut guard = self.invalidated_thumb_ids.lock().unwrap_or_else(|e| e.into_inner());
        guard.extend_from_slice(ids);
    }

    pub fn set_grid_colors(&self, colors: GridColors) {
        let mut guard = self.grid_colors.lock().unwrap_or_else(|e| e.into_inner());
        if *guard != colors {
            *guard = colors;
            self.grid_colors_gen.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn grid_colors(&self) -> GridColors {
        *self.grid_colors.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Publishes the exact physical-pixel `(grid_rect, viewer_rect)` when
    /// [`ActiveMode::Split`] is active (`None` falls back to a 50/50 split).
    #[allow(dead_code)]
    pub fn set_split_rects(&self, rects: Option<(PxRect, PxRect)>) {
        self.committed.lock().unwrap_or_else(|e| e.into_inner()).split_rects = rects;
    }

    /// Returns the last published `(grid_rect, viewer_rect)` for split mode.
    #[allow(dead_code)]
    pub fn split_rects(&self) -> Option<(PxRect, PxRect)> {
        self.committed.lock().unwrap_or_else(|e| e.into_inner()).split_rects
    }

    /// Updates synthetic virtual-copy id -> master `file_key` mapping for base thumbnail reads.
    pub fn set_virtual_copy_masters(&self, masters: HashMap<i64, i64>) {
        *self.vc_masters.write().unwrap_or_else(|e| e.into_inner()) = masters;
    }

    /// Publishes multi-pane GPU viewports from `Output::panes` in physical pixels.
    #[allow(dead_code)]
    pub fn set_pane_viewports(&self, panes: Vec<PaneLayerViewport>) {
        self.committed.lock().unwrap_or_else(|e| e.into_inner()).pane_viewports = panes;
    }

    #[allow(dead_code)]
    pub fn pane_viewports(&self) -> Vec<PaneLayerViewport> {
        self.committed.lock().unwrap_or_else(|e| e.into_inner()).pane_viewports.clone()
    }

    /// Publishes per-pane independent [`mirume_grid::View`] snapshots for multi-pane splits.
    #[allow(dead_code)]
    pub fn set_pane_grid_views(&self, views: HashMap<u64, Arc<GridView>>) {
        self.committed.lock().unwrap_or_else(|e| e.into_inner()).pane_grid_views = views;
    }

    #[allow(dead_code)]
    pub fn pane_grid_views(&self) -> HashMap<u64, Arc<GridView>> {
        self.committed.lock().unwrap_or_else(|e| e.into_inner()).pane_grid_views.clone()
    }

    /// Publishes per-pane independent [`mirume_viewer::ViewerView`] snapshots for multi-pane splits.
    #[allow(dead_code)]
    pub fn set_pane_viewer_views(&self, views: HashMap<u64, ViewerView>) {
        self.committed.lock().unwrap_or_else(|e| e.into_inner()).pane_viewer_views = views;
    }

    #[allow(dead_code)]
    pub fn pane_viewer_views(&self) -> HashMap<u64, ViewerView> {
        self.committed.lock().unwrap_or_else(|e| e.into_inner()).pane_viewer_views.clone()
    }

    fn take_prepare_snapshot(&self) -> CommittedLayerState {
        let mut st = self.committed.lock().unwrap_or_else(|e| e.into_inner());
        let pending = st.pending_transition.take();
        CommittedLayerState {
            mode: st.mode,
            split_rects: st.split_rects,
            pane_viewports: st.pane_viewports.clone(),
            pane_grid_views: st.pane_grid_views.clone(),
            pane_viewer_views: st.pane_viewer_views.clone(),
            pending_transition: pending,
            transition_cancel_gen: st.transition_cancel_gen,
            magnifier_override: st.magnifier_override,
            magnifier_gen: st.magnifier_gen,
        }
    }

    /// Shared slot populated with the latest settled GPU histogram by the
    /// render thread's [`ViewerRenderer`].
    pub fn histogram_slot(&self) -> HistogramSlot {
        self.histogram_slot.clone()
    }

    /// Exact GPU-rendered oriented `(width, height)` of the active viewer frame.
    pub fn active_viewer_image_size(&self) -> Option<(u32, u32)> {
        self.image_size_slot.get()
    }

    /// Non-blocking 3×3 pointer RGB/zone readback slot populated by `ViewerRenderer`.
    pub fn pointer_sample_slot(&self) -> PointerSampleSlot {
        self.pointer_sample_slot.clone()
    }

    /// Asynchronously captured GPU-developed thumbnail slot populated by `ViewerRenderer`.
    pub fn developed_thumb_slot(&self) -> DevelopedThumbSlot {
        self.developed_thumb_slot.clone()
    }

    /// Camera As-Shot `(kelvin, tint)` slot populated by `ViewerRenderer` on RAW decode.
    pub fn as_shot_wb_slot(&self) -> AsShotWbSlot {
        self.as_shot_wb_slot.clone()
    }

    /// Whether the picture on screen carries colour, read from its own data by `ViewerRenderer`.
    pub fn monochrome_slot(&self) -> MonochromeSlot {
        self.monochrome_slot.clone()
    }
}

/// Resolves synthetic negative virtual-copy ids (`id < 0`) to their master `file_key`
/// when reading untouched base thumbnails (`thumbs.sqlite` / `ThumbnailStore`).
struct VcBaseThumbSource {
    inner: Arc<dyn ThumbnailSource>,
    vc_masters: Arc<RwLock<HashMap<i64, i64>>>,
}

impl ThumbnailSource for VcBaseThumbSource {
    fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
        Ok(Box::new(VcBaseThumbReader {
            inner: self.inner.open_reader()?,
            vc_masters: Arc::clone(&self.vc_masters),
        }))
    }
}

struct VcBaseThumbReader {
    inner: Box<dyn ThumbnailReader>,
    vc_masters: Arc<RwLock<HashMap<i64, i64>>>,
}

impl VcBaseThumbReader {
    fn resolve_id(&self, id: i64) -> i64 {
        if id < 0 {
            self.vc_masters
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(&id)
                .copied()
                .unwrap_or(id)
        } else {
            id
        }
    }
}

impl ThumbnailReader for VcBaseThumbReader {
    fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        let base_id = self.resolve_id(id);
        self.inner.read(base_id, out)
    }

    fn read_original(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        let base_id = self.resolve_id(id);
        self.inner.read_original(base_id, out)
    }
}

/// `ThumbnailSource` adapter backed by an in-memory [`ThumbnailStore`] for
/// `--memory` / benchmark runs when `thumbs.sqlite` is not on disk.
struct StoreThumbSource(Arc<ThumbnailStore>);

impl ThumbnailSource for StoreThumbSource {
    fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
        Ok(Box::new(StoreThumbReader(Arc::clone(&self.0))))
    }
}

struct StoreThumbReader(Arc<ThumbnailStore>);

impl ThumbnailReader for StoreThumbReader {
    fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        out.clear();
        match self.0.get(id).map_err(|e| SourceError(e.to_string()))? {
            Some(bytes) => {
                out.extend_from_slice(&bytes);
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

struct StandInScratch {
    reader: Option<Box<dyn ThumbnailReader>>,
    decoder: DecoderScratch,
    buf: Vec<u8>,
}

struct ContentThumbStandIn {
    edited: EditedThumbStore,
    base: Arc<dyn ThumbnailSource>,
    scratch: Mutex<StandInScratch>,
}

impl ThumbStandInProvider for ContentThumbStandIn {
    fn load_thumb(&self, item: &ViewerItem) -> Option<DecodedImage> {
        let mut st = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(jpeg) = self.edited.get(item.id)
            && let Ok(img) = st.decoder.decode_jpeg_bytes(&jpeg, 0)
        {
            return Some(img);
        }
        if st.reader.is_none() {
            st.reader = self.base.open_reader().ok();
        }
        let StandInScratch { reader: Some(reader), decoder, buf } = &mut *st else {
            return None;
        };
        if reader.read(item.id, buf).ok()? && !buf.is_empty() {
            return decoder.decode_jpeg_bytes(buf, 0).ok();
        }
        None
    }

    fn load_edited_thumb(&self, item: &ViewerItem) -> Option<DecodedImage> {
        let jpeg = self.edited.get(item.id)?;
        let mut st = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        st.decoder.decode_jpeg_bytes(&jpeg, 0).ok()
    }
}

struct ActiveTransition {
    spec: ModeTransition,
    started_at: Option<Duration>,
}

pub struct ContentLayer {
    handle: LayerHandle,
    thumb_source: Option<Arc<dyn ThumbnailSource>>,
    grid_cfg: Option<GridInit>,
    viewer_cfg: Option<ViewerInit>,
    grid: Option<GridLayer>,
    viewer: Option<ViewerLayer>,
    test_pattern: Option<TestPattern>,
    prepared_mode: ActiveMode,
    prepared_transition: Option<(PxRect, PxRect)>,
    active_transition: Option<ActiveTransition>,
    seen_transition_gen: u64,
    prepared_magnifier_gen: u64,
    prepared_grid_colors_gen: u64,
    grid_prepares: u64,
    split_rects: Option<(PxRect, PxRect)>,
    prepared_panes: Vec<PaneLayerViewport>,
    full_target_px: (u32, u32),
}

struct GridInit {
    slot: GridViewSlot,
}

fn probe_volume_cached(cache: &Mutex<HashMap<PathBuf, Volume>>, path: &Path) -> Option<Volume> {
    let dir = path.parent().unwrap_or(path);
    if let Some(vol) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(dir).cloned() {
        return Some(vol);
    }
    let vol = mirume_fsio::probe(dir).ok().or_else(|| mirume_fsio::probe(path).ok())?;
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 256 {
        guard.clear();
    }
    guard.insert(dir.to_path_buf(), vol.clone());
    Some(vol)
}

/// Runs [`FsPreviewProvider`] loads through the per-volume [`Scheduler`] at
/// [`priority::VIEWER`] so interactive Viewer reads preempt background NAS
/// scans instead of competing unmanaged against them.
struct ScheduledPreviewProvider {
    inner: Arc<FsPreviewProvider>,
    scheduler: Arc<Scheduler>,
    volume_cache: Mutex<HashMap<PathBuf, Volume>>,
}

impl ScheduledPreviewProvider {
    fn new(fs: Arc<dyn SourceFs>, scheduler: Arc<Scheduler>) -> Self {
        Self {
            inner: Arc::new(FsPreviewProvider::new(fs)),
            scheduler,
            volume_cache: Mutex::new(HashMap::new()),
        }
    }
}

impl PreviewProvider for ScheduledPreviewProvider {
    fn load(&self, item: &ViewerItem, max_edge: u32, scratch: &mut DecoderScratch) -> Option<DecodedImage> {
        let Some(vol) = probe_volume_cached(&self.volume_cache, &item.path) else {
            return self.inner.load(item, max_edge, scratch);
        };
        let queue = self.scheduler.queue(&vol);
        let inner = Arc::clone(&self.inner);
        let item_owned = item.clone();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        queue.submit(priority::VIEWER, None, move || {
            thread_local! {
                static VIEWER_SCRATCH: std::cell::RefCell<DecoderScratch> =
                    std::cell::RefCell::new(DecoderScratch::new());
            }
            let decoded = VIEWER_SCRATCH.with(|cell| {
                let mut local = cell.borrow_mut();
                inner.load(&item_owned, max_edge, &mut local)
            });
            let _ = tx.send(decoded);
        });
        rx.recv().ok().flatten()
    }
}

/// Runs [`SandboxedRawProvider`] unpacks through the per-volume [`Scheduler`]
/// at [`priority::VIEWER`] so interactive RAW reads preempt lower-priority
/// background NAS scans and obey per-volume concurrency budgets.
struct ScheduledRawProvider {
    inner: Arc<SandboxedRawProvider>,
    scheduler: Arc<Scheduler>,
    volume_cache: Mutex<HashMap<PathBuf, Volume>>,
}

impl ScheduledRawProvider {
    fn new(fs: Arc<dyn SourceFs>, scheduler: Arc<Scheduler>) -> Self {
        Self {
            inner: Arc::new(SandboxedRawProvider::new(fs)),
            scheduler,
            volume_cache: Mutex::new(HashMap::new()),
        }
    }
}

impl RawProvider for ScheduledRawProvider {
    fn unpack(&self, item: &ViewerItem) -> Option<mirume_raw::RawFrame> {
        if item.kind != MediaKind::Raw {
            return None;
        }
        let Some(vol) = probe_volume_cached(&self.volume_cache, &item.path) else {
            return self.inner.unpack(item);
        };
        let queue = self.scheduler.queue(&vol);
        let inner = Arc::clone(&self.inner);
        let item_owned = item.clone();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        queue.submit(priority::VIEWER, None, move || {
            let _ = tx.send(inner.unpack(&item_owned));
        });
        rx.recv().ok().flatten()
    }
}

struct ViewerInit {
    slot: ViewerViewSlot,
    fs: Arc<dyn SourceFs>,
    scheduler: Arc<Scheduler>,
}

pub struct ContentConfig {
    pub handle: LayerHandle,
    pub grid_slot: GridViewSlot,
    pub viewer_slot: ViewerViewSlot,
    pub fs: Arc<dyn SourceFs>,
    pub scheduler: Arc<Scheduler>,
    pub thumbs: Arc<ThumbnailStore>,
    pub thumbs_path: Option<std::path::PathBuf>,
    pub test_pattern: Option<((u32, u32), bool)>,
    pub grid_colors: GridColors,
}

impl ContentLayer {
    pub fn new(gpu: &GpuContext, format: wgpu::TextureFormat, cfg: ContentConfig) -> Self {
        let initial_mode = cfg.handle.mode();
        cfg.handle.set_grid_colors(cfg.grid_colors);
        let initial_colors_gen = cfg.handle.grid_colors_gen.load(Ordering::Acquire);
        if let Some((size, animate)) = cfg.test_pattern {
            return Self {
                handle: cfg.handle,
                thumb_source: None,
                grid_cfg: None,
                viewer_cfg: None,
                grid: None,
                viewer: None,
                test_pattern: Some(TestPattern::new(gpu, format, size, animate)),
                prepared_mode: initial_mode,
                prepared_transition: None,
                active_transition: None,
                seen_transition_gen: 0,
                prepared_magnifier_gen: 0,
                prepared_grid_colors_gen: initial_colors_gen,
                grid_prepares: 0,
                split_rects: None,
                prepared_panes: Vec::new(),
                full_target_px: (1, 1),
            };
        }

        let base_source: Arc<dyn ThumbnailSource> =
            match cfg.thumbs_path.as_deref().and_then(|p| SqliteThumbnails::open(p).ok()) {
                Some(sqlite) => Arc::new(sqlite),
                None => Arc::new(StoreThumbSource(Arc::clone(&cfg.thumbs))),
            };
        let vc_aware: Arc<dyn ThumbnailSource> = Arc::new(VcBaseThumbSource {
            inner: base_source,
            vc_masters: Arc::clone(&cfg.handle.vc_masters),
        });

        // Defer allocating the 256 MB GPU thumbnail cache and spawning worker
        // threads until the first frame that actually enters Grid, Viewer, or
        // Split mode (keeps window startup fast and an empty window lightweight).
        Self {
            handle: cfg.handle,
            thumb_source: Some(vc_aware),
            grid_cfg: Some(GridInit { slot: cfg.grid_slot }),
            viewer_cfg: Some(ViewerInit { slot: cfg.viewer_slot, fs: cfg.fs, scheduler: cfg.scheduler }),
            grid: None,
            viewer: None,
            test_pattern: None,
            prepared_mode: initial_mode,
            prepared_transition: None,
            active_transition: None,
            seen_transition_gen: 0,
            prepared_magnifier_gen: 0,
            prepared_grid_colors_gen: initial_colors_gen,
            grid_prepares: 0,
            split_rects: None,
            prepared_panes: Vec::new(),
            full_target_px: (1, 1),
        }
    }

    fn ensure_grid(&mut self, frame: &FrameInfo<'_>) {
        if self.grid.is_some() {
            return;
        }
        let Some(init) = self.grid_cfg.take() else { return };
        let Some(base_vc) = self.thumb_source.as_ref() else { return };
        #[cfg(feature = "turbojpeg")]
        let decoder = Decoder::Turbo;
        #[cfg(not(feature = "turbojpeg"))]
        let decoder = Decoder::Zune;

        let colors_gen = self.handle.grid_colors_gen.load(Ordering::Acquire);
        let options = RenderOptions {
            decoder,
            colors: self.handle.grid_colors(),
            ahead: 1.0,
            behind: 0.25,
            ..RenderOptions::default()
        };
        let edited_store = self.handle.edited_thumbs();
        let dual = DualThumbnailSource::new(Arc::clone(base_vc), edited_store);
        let grid_renderer = GridRenderer::new(&frame.gpu.device, &frame.gpu.queue, frame.format, &dual, options).ok();
        self.grid = grid_renderer.map(|r| GridLayer::new(r, init.slot));
        self.prepared_grid_colors_gen = colors_gen;
    }

    fn ensure_viewer(&mut self, frame: &FrameInfo<'_>) {
        if self.viewer.is_some() {
            return;
        }
        let Some(init) = self.viewer_cfg.take() else { return };
        let provider = Arc::new(ScheduledPreviewProvider::new(
            Arc::clone(&init.fs),
            Arc::clone(&init.scheduler),
        ));
        let raw_provider = Arc::new(ScheduledRawProvider::new(init.fs, init.scheduler));
        let standin_provider = self.thumb_source.as_ref().map(|base| {
            Arc::new(ContentThumbStandIn {
                edited: self.handle.edited_thumbs(),
                base: Arc::clone(base),
                scratch: Mutex::new(StandInScratch {
                    reader: None,
                    decoder: DecoderScratch::new(),
                    buf: Vec::new(),
                }),
            }) as Arc<dyn ThumbStandInProvider>
        });
        let options = ViewerOptions {
            histogram_slot: Some(self.handle.histogram_slot()),
            image_size_slot: Some(self.handle.image_size_slot.clone()),
            pointer_sample_slot: Some(self.handle.pointer_sample_slot.clone()),
            as_shot_wb_slot: Some(self.handle.as_shot_wb_slot()),
            monochrome_slot: Some(self.handle.monochrome_slot()),
            developed_thumb_slot: Some(self.handle.developed_thumb_slot()),
            standin_provider,
            ..ViewerOptions::default()
        };
        self.viewer = Some(ViewerLayer::new(
            ViewerRenderer::new_with_raw(
                &frame.gpu.device,
                &frame.gpu.queue,
                frame.format,
                provider,
                Some(raw_provider),
                options,
            ),
            init.slot,
        ));
    }

    fn prepare_transition(
        &mut self,
        frame: &FrameInfo<'_>,
        mode: ActiveMode,
        spec: ModeTransition,
        t: f32,
        magnifier_override: Option<Option<MagnifierRequest>>,
    ) {
        self.prepared_mode = mode;
        self.ensure_grid(frame);
        self.ensure_viewer(frame);

        let grid_vp_raw = valid_rect_or(spec.grid_viewport_px, frame.viewport);
        let viewer_vp_raw = valid_rect_or(spec.viewer_viewport_px, frame.viewport);
        let grid_vp = clamp_to_bounds(grid_vp_raw, frame.viewport);
        let draw_viewer_vp = clamp_to_bounds(union_px(grid_vp_raw, viewer_vp_raw), frame.viewport);

        if !grid_vp.is_empty()
            && let Some(grid) = self.grid.as_mut()
        {
            let grid_frame = FrameInfo {
                gpu: frame.gpu,
                format: frame.format,
                extended: frame.extended,
                viewport: grid_vp,
                time: frame.time,
            };
            grid.prepare(&grid_frame);
        }

        if !draw_viewer_vp.is_empty()
            && let Some(viewer) = self.viewer.as_mut()
        {
            let viewer_frame = FrameInfo {
                gpu: frame.gpu,
                format: frame.format,
                extended: frame.extended,
                viewport: draw_viewer_vp,
                time: frame.time,
            };
            viewer.set_magnifier_override(magnifier_override);
            viewer.prepare_with_transition(
                &viewer_frame,
                HeroTransitionParams {
                    from_rect_px: spec.from_rect_px,
                    target_viewport_px: [
                        viewer_vp_raw.x,
                        viewer_vp_raw.y,
                        viewer_vp_raw.w,
                        viewer_vp_raw.h,
                    ],
                    progress: t,
                    entering_viewer: spec.direction == TransitionDirection::GridToViewer,
                },
            );
        }

        self.prepared_transition = Some((grid_vp, draw_viewer_vp));
    }
}

fn valid_rect_or(raw: [f32; 4], fallback: PxRect) -> PxRect {
    if rect_is_valid_nonempty(raw) {
        PxRect { x: raw[0], y: raw[1], w: raw[2], h: raw[3] }
    } else {
        fallback
    }
}

fn union_px(a: PxRect, b: PxRect) -> PxRect {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.w).max(b.x + b.w);
    let y1 = (a.y + a.h).max(b.y + b.h);
    PxRect { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) }
}

fn default_split_rects(viewport: PxRect) -> (PxRect, PxRect) {
    let left_w = (viewport.w * 0.5).floor().max(0.0);
    let right_w = (viewport.w - left_w).max(0.0);
    let left = PxRect { x: viewport.x, y: viewport.y, w: left_w, h: viewport.h };
    let right = PxRect { x: viewport.x + left_w, y: viewport.y, w: right_w, h: viewport.h };
    (left, right)
}

fn clamp_to_bounds(rect: PxRect, bounds: PxRect) -> PxRect {
    if !rect.x.is_finite() || !rect.y.is_finite() || !rect.w.is_finite() || !rect.h.is_finite() {
        return PxRect::default();
    }
    let bx0 = bounds.x.max(0.0);
    let by0 = bounds.y.max(0.0);
    let bx1 = (bounds.x + bounds.w).max(bx0);
    let by1 = (bounds.y + bounds.h).max(by0);
    let x0 = rect.x.clamp(bx0, bx1).floor();
    let y0 = rect.y.clamp(by0, by1).floor();
    let x1 = (rect.x + rect.w).clamp(x0, bx1).floor();
    let y1 = (rect.y + rect.h).clamp(y0, by1).floor();
    PxRect { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) }
}

fn set_sub_viewport(pass: &mut wgpu::RenderPass<'_>, rect: PxRect) -> bool {
    if rect.is_empty() {
        return false;
    }
    let x = rect.x.max(0.0) as u32;
    let y = rect.y.max(0.0) as u32;
    let w = rect.w as u32;
    let h = rect.h as u32;
    if w == 0 || h == 0 {
        return false;
    }
    pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
    pass.set_scissor_rect(x, y, w, h);
    true
}

impl Layer for ContentLayer {
    fn prepare(&mut self, frame: &FrameInfo<'_>) {
        // Drain any in-flight non-blocking GPU thumbnail capture even if the user
        // already returned to Grid mode before the 1-frame readback completed.
        if let Some(viewer) = self.viewer.as_mut() {
            viewer.poll_thumb_readback();
        }
        if self.handle.clear_media_caches.swap(false, Ordering::AcqRel) {
            self.handle.refresh_thumbs.store(false, Ordering::Release);
            if let Some(grid) = self.grid.as_mut() {
                grid.renderer_mut().invalidate_all();
            }
            if let Some(viewer) = self.viewer.as_mut() {
                viewer.clear_caches();
            }
        } else if self.handle.refresh_thumbs.swap(false, Ordering::AcqRel)
            && let Some(grid) = self.grid.as_mut()
        {
            grid.renderer_mut().refresh_thumbnails();
        }
        let inv_ids = {
            let mut guard = self.handle.invalidated_thumb_ids.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        if !inv_ids.is_empty() {
            if let Some(grid) = self.grid.as_ref() {
                grid.renderer().invalidate_ids(&inv_ids);
            }
            if let Some(viewer) = self.viewer.as_mut() {
                viewer.invalidate_standins(&inv_ids);
            }
        }
        let colors_gen = self.handle.grid_colors_gen.load(Ordering::Acquire);
        if colors_gen != self.prepared_grid_colors_gen
            && let Some(grid) = self.grid.as_mut()
        {
            grid.renderer_mut().set_colors(self.handle.grid_colors());
            self.prepared_grid_colors_gen = colors_gen;
        }
        self.prepared_panes.clear();
        self.prepared_transition = None;
        self.split_rects = None;
        self.full_target_px = (
            (frame.viewport.x + frame.viewport.w).ceil().max(1.0) as u32,
            (frame.viewport.y + frame.viewport.h).ceil().max(1.0) as u32,
        );

        let snap = self.handle.take_prepare_snapshot();
        self.prepared_magnifier_gen = snap.magnifier_gen;
        if let Some(pending) = snap.pending_transition {
            self.seen_transition_gen = pending.seq;
            self.active_transition = Some(ActiveTransition { spec: pending.spec, started_at: None });
        } else if snap.transition_cancel_gen != self.seen_transition_gen {
            self.seen_transition_gen = snap.transition_cancel_gen;
            self.active_transition = None;
        }
        if !matches!(snap.mode, ActiveMode::Grid | ActiveMode::Viewer) {
            self.active_transition = None;
            self.handle.transition_active.store(false, Ordering::Release);
        }

        if let Some(mut tr) = self.active_transition.take() {
            let start = *tr.started_at.get_or_insert(frame.time);
            let elapsed = frame.time.saturating_sub(start).as_secs_f32();
            let duration = tr.spec.duration_secs.max(0.0);
            if duration > 0.0 && elapsed < duration {
                let t = (elapsed / duration).clamp(0.0, 1.0);
                let spec = tr.spec;
                self.active_transition = Some(tr);
                self.handle.transition_active.store(true, Ordering::Release);
                self.prepare_transition(frame, snap.mode, spec, t, snap.magnifier_override);
                return;
            }
            self.handle.transition_active.store(false, Ordering::Release);
        }

        self.prepared_mode = snap.mode;
        match snap.mode {
            ActiveMode::Empty => {}
            ActiveMode::Grid => {
                self.ensure_grid(frame);
                if let Some(grid) = self.grid.as_mut() {
                    grid.prepare(frame);
                }
                self.grid_prepares = self.grid_prepares.saturating_add(1);
                if self.viewer.is_none()
                    && self.viewer_cfg.is_some()
                    && (self.grid_prepares >= 2 || self.handle.prewarm_viewer.swap(false, Ordering::AcqRel))
                {
                    self.ensure_viewer(frame);
                }
            }
            ActiveMode::Viewer => {
                self.ensure_viewer(frame);
                if let Some(viewer) = self.viewer.as_mut() {
                    viewer.set_magnifier_override(snap.magnifier_override);
                    viewer.prepare(frame);
                }
            }
            ActiveMode::TestPattern => {
                if let Some(tp) = self.test_pattern.as_mut() {
                    tp.prepare(frame);
                }
            }
            ActiveMode::Split => {
                let panes = snap.pane_viewports;
                if panes.len() >= 2 {
                    let has_grid = panes.iter().any(|p| !p.is_viewer);
                    let has_viewer = panes.iter().any(|p| p.is_viewer);
                    if has_grid {
                        self.ensure_grid(frame);
                    }
                    if has_viewer {
                        self.ensure_viewer(frame);
                    }
                    let mut clamped_panes = Vec::with_capacity(panes.len());
                    for mut p in panes {
                        p.rect = clamp_to_bounds(p.rect, frame.viewport);
                        if !p.rect.is_empty() {
                            clamped_panes.push(p);
                        }
                    }
                    if let Some(grid) = self.grid.as_mut() {
                        let pane_grid_map = &snap.pane_grid_views;
                        let fallback_view = grid.slot().latest();
                        let resolved: Vec<(u64, Arc<GridView>, PxRect)> = clamped_panes
                            .iter()
                            .filter(|p| !p.is_viewer)
                            .filter_map(|p| {
                                let v = pane_grid_map
                                    .get(&p.pane_id)
                                    .cloned()
                                    .or_else(|| fallback_view.clone())?;
                                Some((p.pane_id, v, p.rect))
                            })
                            .collect();
                        if !resolved.is_empty() {
                            let grid_vps: Vec<(u64, &GridView, PxRect)> =
                                resolved.iter().map(|(id, v, r)| (*id, v.as_ref(), *r)).collect();
                            grid.renderer_mut().prepare_viewports(&grid_vps);
                        }
                    }
                    if let Some(viewer) = self.viewer.as_mut() {
                        viewer.set_magnifier_override(snap.magnifier_override);
                        let pane_viewer_map = &snap.pane_viewer_views;
                        let fallback_view = viewer.slot().latest();
                        let viewer_pane_count = clamped_panes.iter().filter(|p| p.is_viewer).count();
                        let mut first_viewer = true;
                        for p in clamped_panes.iter().filter(|p| p.is_viewer) {
                            let r = [p.rect.x, p.rect.y, p.rect.w, p.rect.h];
                            let chosen = pane_viewer_map.get(&p.pane_id).or(fallback_view.as_deref());
                            if let Some(base_view) = chosen {
                                let view_owned;
                                let pane_view = if let Some(override_mag) = snap.magnifier_override {
                                    let filtered = override_mag.filter(|req| {
                                        viewer_pane_count <= 1 || rect_contains_px(r, req.center_px)
                                    });
                                    view_owned = ViewerView { magnifier: filtered, ..base_view.clone() };
                                    &view_owned
                                } else {
                                    base_view
                                };
                                if first_viewer {
                                    viewer.renderer_mut().prepare_rect(pane_view, r);
                                    first_viewer = false;
                                } else {
                                    viewer.renderer_mut().prepare_secondary_viewport(p.pane_id.max(1), pane_view, r);
                                }
                            }
                        }
                    }
                    self.prepared_panes = clamped_panes;
                } else {
                    self.ensure_grid(frame);
                    self.ensure_viewer(frame);
                    let (raw_left, raw_right) =
                        snap.split_rects.unwrap_or_else(|| default_split_rects(frame.viewport));
                    let left = clamp_to_bounds(raw_left, frame.viewport);
                    let right = clamp_to_bounds(raw_right, frame.viewport);
                    self.split_rects = Some((left, right));
                    if !left.is_empty()
                        && let Some(grid) = self.grid.as_mut()
                    {
                        let left_frame = FrameInfo {
                            gpu: frame.gpu,
                            format: frame.format,
                            extended: frame.extended,
                            viewport: left,
                            time: frame.time,
                        };
                        grid.prepare(&left_frame);
                    }
                    if !right.is_empty()
                        && let Some(viewer) = self.viewer.as_mut()
                    {
                        let right_frame = FrameInfo {
                            gpu: frame.gpu,
                            format: frame.format,
                            extended: frame.extended,
                            viewport: right,
                            time: frame.time,
                        };
                        viewer.set_magnifier_override(snap.magnifier_override);
                        viewer.prepare(&right_frame);
                    }
                }
            }
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some((grid_vp, viewer_vp)) = self.prepared_transition {
            if let Some(grid) = self.grid.as_ref()
                && set_sub_viewport(pass, grid_vp)
            {
                grid.draw(pass);
            }
            if let Some(viewer) = self.viewer.as_ref()
                && set_sub_viewport(pass, viewer_vp)
            {
                viewer.draw(pass);
            }
            return;
        }
        match self.prepared_mode {
            ActiveMode::Empty => {}
            ActiveMode::Grid => {
                if let Some(grid) = self.grid.as_ref() {
                    grid.draw(pass);
                }
            }
            ActiveMode::Viewer => {
                if let Some(viewer) = self.viewer.as_ref() {
                    viewer.draw(pass);
                }
            }
            ActiveMode::TestPattern => {
                if let Some(tp) = self.test_pattern.as_ref() {
                    tp.draw(pass);
                }
            }
            ActiveMode::Split => {
                if !self.prepared_panes.is_empty() {
                    let mut first_viewer = true;
                    for p in &self.prepared_panes {
                        if !p.is_viewer {
                            if let Some(grid) = self.grid.as_ref() {
                                grid.renderer().draw_viewport(pass, p.pane_id, self.full_target_px);
                            }
                        } else if let Some(viewer) = self.viewer.as_ref() {
                            let id = if first_viewer {
                                first_viewer = false;
                                0
                            } else {
                                p.pane_id.max(1)
                            };
                            viewer.renderer().draw_viewport(pass, id, self.full_target_px);
                        }
                    }
                } else if let Some((left, right)) = self.split_rects {
                    if let Some(grid) = self.grid.as_ref()
                        && set_sub_viewport(pass, left)
                    {
                        grid.draw(pass);
                    }
                    if let Some(viewer) = self.viewer.as_ref()
                        && set_sub_viewport(pass, right)
                    {
                        viewer.draw(pass);
                    }
                }
            }
        }
    }

    fn animating(&self) -> bool {
        if self.handle.refresh_thumbs.load(Ordering::Acquire)
            || self.handle.clear_media_caches.load(Ordering::Acquire)
            || self.viewer.as_ref().is_some_and(ViewerLayer::has_pending_thumb_readback)
        {
            return true;
        }
        if !self.handle.invalidated_thumb_ids.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            return true;
        }
        if self.active_transition.is_some() || self.handle.transition_active.load(Ordering::Acquire) {
            return true;
        }
        if self.handle.magnifier_gen.load(Ordering::Acquire) != self.prepared_magnifier_gen {
            return true;
        }
        if self.grid.is_some()
            && self.handle.grid_colors_gen.load(Ordering::Acquire) != self.prepared_grid_colors_gen
        {
            return true;
        }
        match self.handle.mode() {
            ActiveMode::Empty => false,
            ActiveMode::Grid => self.grid.as_ref().is_some_and(Layer::animating),
            ActiveMode::Viewer => self.viewer.as_ref().is_some_and(Layer::animating),
            ActiveMode::TestPattern => self.test_pattern.as_ref().is_some_and(Layer::animating),
            ActiveMode::Split => {
                self.grid.as_ref().is_some_and(Layer::animating)
                    || self.viewer.as_ref().is_some_and(Layer::animating)
            }
        }
    }

    fn set_animating(&mut self, on: bool) {
        if let Some(tp) = self.test_pattern.as_mut() {
            tp.set_animating(on);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_mode_roundtrips_split() {
        let handle = LayerHandle::new(ActiveMode::Empty);
        assert_eq!(handle.mode(), ActiveMode::Empty);
        handle.set_mode(ActiveMode::Split);
        assert_eq!(handle.mode(), ActiveMode::Split);
    }

    #[test]
    fn handle_shares_split_rects_and_histogram_slot() {
        let handle = LayerHandle::new(ActiveMode::Split);
        let cloned = handle.clone();
        assert_eq!(handle.split_rects(), None);

        let left = PxRect { x: 100.0, y: 50.0, w: 400.0, h: 600.0 };
        let right = PxRect { x: 500.0, y: 50.0, w: 500.0, h: 600.0 };
        handle.set_split_rects(Some((left, right)));
        assert_eq!(cloned.split_rects(), Some((left, right)));

        let slot_a = handle.histogram_slot();
        let slot_b = cloned.histogram_slot();
        assert!(slot_a.latest().is_none());
        let hist = Arc::new(mirume_develop::Histogram::default());
        slot_a.set(Some(Arc::clone(&hist)));
        assert!(slot_b.latest().is_some());
    }

    #[test]
    fn split_rect_fallback_and_clamping() {
        let vp = PxRect { x: 200.0, y: 40.0, w: 1001.0, h: 800.0 };
        let (l, r) = default_split_rects(vp);
        assert_eq!(l, PxRect { x: 200.0, y: 40.0, w: 500.0, h: 800.0 });
        assert_eq!(r, PxRect { x: 700.0, y: 40.0, w: 501.0, h: 800.0 });

        let out_of_bounds = PxRect { x: -20.0, y: 0.0, w: 300.0, h: 900.0 };
        assert_eq!(clamp_to_bounds(out_of_bounds, vp), PxRect { x: 200.0, y: 40.0, w: 80.0, h: 800.0 });

        let zero = PxRect { x: 200.0, y: 40.0, w: 0.0, h: 800.0 };
        assert!(clamp_to_bounds(zero, vp).is_empty());

        let nan = PxRect { x: f32::NAN, y: 0.0, w: 100.0, h: 100.0 };
        assert!(clamp_to_bounds(nan, vp).is_empty());
    }

    #[test]
    fn handle_shares_as_shot_wb_and_vc_base_thumbs() {
        let handle = LayerHandle::new(ActiveMode::Viewer);
        let wb_slot = handle.as_shot_wb_slot();
        assert_eq!(wb_slot.get(), None);
        wb_slot.set(Some((5400.0, -3.5)));
        assert_eq!(handle.as_shot_wb_slot().get(), Some((5400.0, -3.5)));

        let mut mem_map = HashMap::new();
        mem_map.insert(7i64, vec![0xFF, 0xD8, 0xFF, 0xD9]);
        let base = Arc::new(mirume_grid::MemoryThumbnails(Arc::new(mem_map)));
        let mut masters = HashMap::new();
        masters.insert(-101i64, 7i64);
        handle.set_virtual_copy_masters(masters);

        let vc_src = Arc::new(VcBaseThumbSource {
            inner: base,
            vc_masters: Arc::clone(&handle.vc_masters),
        });
        let dual = DualThumbnailSource::new(vc_src, handle.edited_thumbs());
        let mut reader = dual.open_reader().unwrap();
        let mut out = Vec::new();
        assert!(reader.read(-101, &mut out).unwrap());
        assert_eq!(out, vec![0xFF, 0xD8, 0xFF, 0xD9]);

        handle.edited_thumbs().insert(-101, vec![1, 2, 3]);
        assert!(reader.read(-101, &mut out).unwrap());
        assert_eq!(out, vec![1, 2, 3]);
        assert!(reader.read_original(-101, &mut out).unwrap());
        assert_eq!(out, vec![0xFF, 0xD8, 0xFF, 0xD9]);
    }

    #[test]
    fn transition_handle_respects_reduce_motion_and_atomic_commit() {
        let handle = LayerHandle::new(ActiveMode::Grid);
        assert!(!handle.transition_active.load(Ordering::Acquire));

        let spec = ModeTransition {
            direction: TransitionDirection::GridToViewer,
            from_rect_px: [50.0, 80.0, 200.0, 150.0],
            grid_viewport_px: [0.0, 0.0, 1000.0, 800.0],
            viewer_viewport_px: [0.0, 0.0, 1000.0, 800.0],
            item_id: 42,
            duration_secs: 0.16,
        };

        // Valid start activates transition.
        handle.start_transition(spec);
        assert!(handle.transition_active.load(Ordering::Acquire));
        let snap = handle.take_prepare_snapshot();
        assert!(snap.pending_transition.is_some());

        // Cancel clears pending and flag.
        handle.cancel_transition();
        assert!(!handle.transition_active.load(Ordering::Acquire));
        let snap = handle.take_prepare_snapshot();
        assert!(snap.pending_transition.is_none());

        // reduce_motion suppresses starting transitions.
        handle.set_reduce_motion(true);
        assert!(handle.reduce_motion());
        handle.start_transition(spec);
        assert!(!handle.transition_active.load(Ordering::Acquire));
        assert!(handle.take_prepare_snapshot().pending_transition.is_none());

        // Re-enabling motion allows atomic LayerFrameCommit to switch mode + start transition.
        handle.set_reduce_motion(false);
        let split_l = PxRect { x: 0.0, y: 0.0, w: 400.0, h: 800.0 };
        let split_r = PxRect { x: 400.0, y: 0.0, w: 600.0, h: 800.0 };
        handle.stage_committed_state(LayerFrameCommit {
            mode: ActiveMode::Viewer,
            split_rects: Some((split_l, split_r)),
            pane_viewports: vec![PaneLayerViewport { pane_id: 7, is_viewer: true, rect: split_r }],
            pane_grid_views: HashMap::new(),
            pane_viewer_views: HashMap::new(),
            transition: TransitionCommit::Start(spec),
            magnifier: None,
        });
        assert_eq!(handle.mode(), ActiveMode::Viewer);
        assert_eq!(handle.split_rects(), Some((split_l, split_r)));
        assert_eq!(handle.pane_viewports().len(), 1);
        assert!(handle.transition_active.load(Ordering::Acquire));
        let snap = handle.take_prepare_snapshot();
        assert_eq!(snap.mode, ActiveMode::Viewer);
        assert_eq!(snap.pending_transition.unwrap().spec.item_id, 42);
    }

    #[test]
    fn content_thumb_standin_prefers_edited_and_falls_back_to_base() {
        let jpeg_buf = {
            let img = DecodedImage { width: 16, height: 12, rgba: vec![200u8; 16 * 12 * 4] };
            DecoderScratch::new().encode_jpeg(&img, 90).unwrap()
        };
        let edited_buf = {
            let img = DecodedImage { width: 12, height: 16, rgba: vec![60u8; 12 * 16 * 4] };
            DecoderScratch::new().encode_jpeg(&img, 90).unwrap()
        };

        let mut base_map = HashMap::new();
        base_map.insert(7i64, jpeg_buf);
        let base = Arc::new(mirume_grid::MemoryThumbnails(Arc::new(base_map)));
        let edited = EditedThumbStore::new();
        let standin = ContentThumbStandIn {
            edited: edited.clone(),
            base,
            scratch: Mutex::new(StandInScratch {
                reader: None,
                decoder: DecoderScratch::new(),
                buf: Vec::new(),
            }),
        };

        let item = ViewerItem {
            id: 7,
            path: std::path::PathBuf::from("a.arw"),
            kind: mirume_core::MediaKind::Raw,
            orientation: Some(1),
        };
        let from_base = standin.load_thumb(&item).expect("base thumb decodes");
        assert_eq!((from_base.width, from_base.height), (16, 12));
        assert!(standin.load_edited_thumb(&item).is_none());

        edited.insert(7, edited_buf);
        let from_edited = standin.load_thumb(&item).expect("edited thumb overrides base");
        assert_eq!((from_edited.width, from_edited.height), (12, 16));
        let edited_only = standin.load_edited_thumb(&item).expect("load_edited_thumb returns edited");
        assert_eq!((edited_only.width, edited_only.height), (12, 16));
    }

    #[test]
    fn content_layer_transition_prewarms_animates_and_completes() {
        let Ok(gpu) = GpuContext::new_headless() else { return };
        let format = wgpu::TextureFormat::Rgba16Float;

        let handle = LayerHandle::new(ActiveMode::Grid);
        let mut grid_model = mirume_grid::GridModel::new(
            vec![mirume_grid::Item {
                id: 1,
                key: 1,
                day: 0,
                aspect: 1.5,
                kind: mirume_core::MediaKind::Image,
            }],
            mirume_grid::SortOrder::NewestFirst,
            mirume_grid::Params { viewport_w: 320.0, viewport_h: 240.0, ..Default::default() },
            1.0,
        );
        grid_model.publish();

        let mut viewer_model = mirume_viewer::ViewerModel::new();
        viewer_model.set_items(Arc::new(vec![ViewerItem {
            id: 1,
            path: std::path::PathBuf::from("/nonexistent_preview_uses_standin.jpg"),
            kind: mirume_core::MediaKind::Image,
            orientation: Some(1),
        }]));
        viewer_model.set_current(Some(0));
        viewer_model.publish();

        let thumbs = Arc::new(ThumbnailStore::open_in_memory().unwrap());
        let thumb_jpeg = DecoderScratch::new()
            .encode_jpeg(&DecodedImage { width: 32, height: 24, rgba: vec![240u8; 32 * 24 * 4] }, 90)
            .unwrap();
        thumbs
            .put_batch(&[mirume_media::ThumbnailRecord {
                file_id: 1,
                data: thumb_jpeg,
                width: 32,
                height: 24,
                source_size: 100,
                source_modified: None,
            }])
            .unwrap();

        let mut layer = ContentLayer::new(
            &gpu,
            format,
            ContentConfig {
                handle: handle.clone(),
                grid_slot: grid_model.view_slot(),
                viewer_slot: viewer_model.view_slot(),
                fs: Arc::new(mirume_fsio::LocalFs),
                scheduler: Arc::new(Scheduler::new()),
                thumbs,
                thumbs_path: None,
                test_pattern: None,
                grid_colors: GridColors::for_appearance(true, None),
            },
        );

        let vp = PxRect { x: 0.0, y: 0.0, w: 320.0, h: 240.0 };
        // Frame 1 in Grid keeps Viewer unbuilt (preserves startup first_present_ms).
        layer.prepare(&FrameInfo { gpu: &gpu, format, extended: true, viewport: vp, time: Duration::from_millis(0) });
        assert!(layer.grid.is_some());
        assert!(layer.viewer.is_none());

        // Frame 2 in Grid pre-warms ViewerLayer cleanly.
        layer.prepare(&FrameInfo { gpu: &gpu, format, extended: true, viewport: vp, time: Duration::from_millis(16) });
        assert!(layer.viewer.is_some());

        // Start GridToViewer transition: animates across 0 ms -> 80 ms, finishes at 170 ms.
        handle.stage_committed_state(LayerFrameCommit {
            mode: ActiveMode::Viewer,
            split_rects: None,
            pane_viewports: Vec::new(),
            pane_grid_views: HashMap::new(),
            pane_viewer_views: HashMap::new(),
            transition: TransitionCommit::Start(ModeTransition {
                direction: TransitionDirection::GridToViewer,
                from_rect_px: [20.0, 20.0, 80.0, 60.0],
                grid_viewport_px: [0.0, 0.0, 320.0, 240.0],
                viewer_viewport_px: [0.0, 0.0, 320.0, 240.0],
                item_id: 1,
                duration_secs: 0.16,
            }),
            magnifier: None,
        });
        assert!(layer.animating());

        layer.prepare(&FrameInfo { gpu: &gpu, format, extended: true, viewport: vp, time: Duration::from_millis(100) });
        assert!(layer.prepared_transition.is_some());
        assert!(layer.animating());

        layer.prepare(&FrameInfo { gpu: &gpu, format, extended: true, viewport: vp, time: Duration::from_millis(180) });
        assert!(layer.prepared_transition.is_some());
        assert!(layer.animating());

        layer.prepare(&FrameInfo { gpu: &gpu, format, extended: true, viewport: vp, time: Duration::from_millis(270) });
        assert!(layer.prepared_transition.is_none());
        assert!(!handle.transition_active.load(Ordering::Acquire));
    }

    #[test]
    fn handle_magnifier_and_atomic_commit_drive_content_layer() {
        let handle = LayerHandle::new(ActiveMode::Viewer);
        assert_eq!(handle.magnifier(), None);

        let req_ks = MagnifierRequest {
            norm_pos: [0.25, 0.25],
            center_px: [120.0, 90.0],
            radius_px: 32.0,
            zoom: 4.0,
            pixelated: false,
        };
        handle.set_magnifier(Some(req_ks));
        assert_eq!(handle.magnifier(), Some(req_ks));

        // Commit with magnifier: None leaves existing magnifier untouched.
        handle.apply_commit(LayerFrameCommit {
            mode: ActiveMode::Viewer,
            magnifier: None,
            ..Default::default()
        });
        assert_eq!(handle.magnifier(), Some(req_ks));

        let req_eye = MagnifierRequest {
            norm_pos: [0.5, 0.5],
            center_px: [200.0, 140.0],
            radius_px: 48.0,
            zoom: 6.0,
            pixelated: true,
        };
        handle.apply_commit(LayerFrameCommit {
            mode: ActiveMode::Viewer,
            magnifier: Some(Some(req_eye)),
            ..Default::default()
        });
        assert_eq!(handle.magnifier(), Some(req_eye));

        handle.apply_commit(LayerFrameCommit {
            mode: ActiveMode::Viewer,
            magnifier: Some(None),
            ..Default::default()
        });
        assert_eq!(handle.magnifier(), None);

        let Ok(gpu) = GpuContext::new_headless() else { return };
        let format = wgpu::TextureFormat::Rgba16Float;
        let grid_model = mirume_grid::GridModel::new(
            Vec::new(),
            mirume_grid::SortOrder::NewestFirst,
            mirume_grid::Params::default(),
            1.0,
        );
        let mut viewer_model = mirume_viewer::ViewerModel::new();
        viewer_model.publish();
        let thumbs = Arc::new(ThumbnailStore::open_in_memory().unwrap());
        let mut layer = ContentLayer::new(
            &gpu,
            format,
            ContentConfig {
                handle: handle.clone(),
                grid_slot: grid_model.view_slot(),
                viewer_slot: viewer_model.view_slot(),
                fs: Arc::new(mirume_fsio::LocalFs),
                scheduler: Arc::new(Scheduler::new()),
                thumbs,
                thumbs_path: None,
                test_pattern: None,
                grid_colors: GridColors::for_appearance(true, None),
            },
        );
        let vp = PxRect { x: 0.0, y: 0.0, w: 320.0, h: 240.0 };
        layer.prepare(&FrameInfo { gpu: &gpu, format, extended: true, viewport: vp, time: Duration::ZERO });
        assert!(!layer.animating());

        handle.set_magnifier(Some(req_eye));
        assert!(layer.animating());
        layer.prepare(&FrameInfo { gpu: &gpu, format, extended: true, viewport: vp, time: Duration::from_millis(16) });
        assert_eq!(layer.viewer.as_ref().unwrap().magnifier_override(), Some(Some(req_eye)));
        assert!(!layer.animating());
    }

    #[test]
    fn grid_colors_update_applies_to_renderer_and_marks_animating() {
        let Ok(gpu) = GpuContext::new_headless() else { return };
        let format = wgpu::TextureFormat::Rgba16Float;
        let handle = LayerHandle::new(ActiveMode::Grid);
        let dark = GridColors::for_appearance(true, None);
        let light = GridColors::for_appearance(false, Some([10, 132, 255]));
        let mut grid_model = mirume_grid::GridModel::new(
            Vec::new(),
            mirume_grid::SortOrder::NewestFirst,
            mirume_grid::Params::default(),
            1.0,
        );
        grid_model.publish();
        let viewer_model = mirume_viewer::ViewerModel::new();
        let thumbs = Arc::new(ThumbnailStore::open_in_memory().unwrap());
        let mut layer = ContentLayer::new(
            &gpu,
            format,
            ContentConfig {
                handle: handle.clone(),
                grid_slot: grid_model.view_slot(),
                viewer_slot: viewer_model.view_slot(),
                fs: Arc::new(mirume_fsio::LocalFs),
                scheduler: Arc::new(Scheduler::new()),
                thumbs,
                thumbs_path: None,
                test_pattern: None,
                grid_colors: dark,
            },
        );
        let vp = PxRect { x: 0.0, y: 0.0, w: 320.0, h: 240.0 };
        layer.prepare(&FrameInfo { gpu: &gpu, format, extended: true, viewport: vp, time: Duration::ZERO });
        assert_eq!(layer.grid.as_ref().unwrap().renderer().colors(), dark);

        handle.set_grid_colors(light);
        assert!(layer.animating());
        layer.prepare(&FrameInfo { gpu: &gpu, format, extended: true, viewport: vp, time: Duration::from_millis(16) });
        assert_eq!(layer.grid.as_ref().unwrap().renderer().colors(), light);
    }
}

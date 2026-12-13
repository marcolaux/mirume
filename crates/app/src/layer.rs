//! Composite content layer on a window's render thread: switches between
//! Empty, `GridLayer`, `ViewerLayer`, `TestPattern`, and side-by-side `Split`
//! without rebuilding the window's render thread or swapchain.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use mirume_fsio::SourceFs;
use mirume_gpu::test_pattern::TestPattern;
use mirume_gpu::{FrameInfo, GpuContext, Layer, PxRect, wgpu};
use mirume_grid::{
    Decoder, DualThumbnailSource, EditedThumbStore, GridLayer, GridRenderer, RenderOptions, SourceError,
    SqliteThumbnails, ThumbnailReader, ThumbnailSource, View as GridView, ViewSlot as GridViewSlot,
};
use mirume_media::ThumbnailStore;
use mirume_viewer::{
    AsShotWbSlot, FsPreviewProvider, HistogramSlot, ImageSizeSlot, PointerSampleSlot, SandboxedRawProvider,
    ViewSlot as ViewerViewSlot, ViewerLayer, ViewerOptions, ViewerRenderer, ViewerView,
};

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveMode {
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

/// Control handle kept by the main thread to steer [`ContentLayer`] on the
/// render thread and share the live GPU histogram slot.
#[derive(Clone)]
pub struct LayerHandle {
    mode: Arc<AtomicU8>,
    refresh_thumbs: Arc<AtomicBool>,
    invalidated_thumb_ids: Arc<Mutex<Vec<i64>>>,
    edited_thumbs: EditedThumbStore,
    vc_masters: Arc<RwLock<HashMap<i64, i64>>>,
    split_rects: Arc<Mutex<Option<(PxRect, PxRect)>>>,
    pane_viewports: Arc<Mutex<Vec<PaneLayerViewport>>>,
    pane_grid_views: Arc<Mutex<HashMap<u64, Arc<GridView>>>>,
    pane_viewer_views: Arc<Mutex<HashMap<u64, ViewerView>>>,
    histogram_slot: HistogramSlot,
    image_size_slot: ImageSizeSlot,
    pointer_sample_slot: PointerSampleSlot,
    as_shot_wb_slot: AsShotWbSlot,
}

impl LayerHandle {
    pub fn new(initial: ActiveMode) -> Self {
        Self {
            mode: Arc::new(AtomicU8::new(initial as u8)),
            refresh_thumbs: Arc::new(AtomicBool::new(false)),
            invalidated_thumb_ids: Arc::new(Mutex::new(Vec::new())),
            edited_thumbs: EditedThumbStore::new(),
            vc_masters: Arc::new(RwLock::new(HashMap::new())),
            split_rects: Arc::new(Mutex::new(None)),
            pane_viewports: Arc::new(Mutex::new(Vec::new())),
            pane_grid_views: Arc::new(Mutex::new(HashMap::new())),
            pane_viewer_views: Arc::new(Mutex::new(HashMap::new())),
            histogram_slot: HistogramSlot::new(),
            image_size_slot: ImageSizeSlot::new(),
            pointer_sample_slot: PointerSampleSlot::new(),
            as_shot_wb_slot: AsShotWbSlot::new(),
        }
    }

    pub fn mode(&self) -> ActiveMode {
        ActiveMode::from_u8(self.mode.load(Ordering::Acquire))
    }

    pub fn set_mode(&self, mode: ActiveMode) {
        self.mode.store(mode as u8, Ordering::Release);
    }

    pub fn refresh_thumbnails(&self) {
        self.refresh_thumbs.store(true, Ordering::Release);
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

    /// Publishes the exact physical-pixel `(grid_rect, viewer_rect)` when
    /// [`ActiveMode::Split`] is active (`None` falls back to a 50/50 split).
    pub fn set_split_rects(&self, rects: Option<(PxRect, PxRect)>) {
        *self.split_rects.lock().unwrap_or_else(|e| e.into_inner()) = rects;
    }

    /// Returns the last published `(grid_rect, viewer_rect)` for split mode.
    pub fn split_rects(&self) -> Option<(PxRect, PxRect)> {
        *self.split_rects.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Updates synthetic virtual-copy id -> master `file_key` mapping for base thumbnail reads.
    pub fn set_virtual_copy_masters(&self, masters: HashMap<i64, i64>) {
        *self.vc_masters.write().unwrap_or_else(|e| e.into_inner()) = masters;
    }

    /// Publishes multi-pane GPU viewports from `Output::panes` in physical pixels.
    pub fn set_pane_viewports(&self, panes: Vec<PaneLayerViewport>) {
        *self.pane_viewports.lock().unwrap_or_else(|e| e.into_inner()) = panes;
    }

    pub fn pane_viewports(&self) -> Vec<PaneLayerViewport> {
        self.pane_viewports.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Publishes per-pane independent [`mirume_grid::View`] snapshots for multi-pane splits.
    pub fn set_pane_grid_views(&self, views: HashMap<u64, Arc<GridView>>) {
        *self.pane_grid_views.lock().unwrap_or_else(|e| e.into_inner()) = views;
    }

    pub fn pane_grid_views(&self) -> HashMap<u64, Arc<GridView>> {
        self.pane_grid_views.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Publishes per-pane independent [`mirume_viewer::ViewerView`] snapshots for multi-pane splits.
    pub fn set_pane_viewer_views(&self, views: HashMap<u64, ViewerView>) {
        *self.pane_viewer_views.lock().unwrap_or_else(|e| e.into_inner()) = views;
    }

    pub fn pane_viewer_views(&self) -> HashMap<u64, ViewerView> {
        self.pane_viewer_views.lock().unwrap_or_else(|e| e.into_inner()).clone()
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

    /// Camera As-Shot `(kelvin, tint)` slot populated by `ViewerRenderer` on RAW decode.
    pub fn as_shot_wb_slot(&self) -> AsShotWbSlot {
        self.as_shot_wb_slot.clone()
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

pub struct ContentLayer {
    handle: LayerHandle,
    grid_cfg: Option<GridInit>,
    viewer_cfg: Option<ViewerInit>,
    grid: Option<GridLayer>,
    viewer: Option<ViewerLayer>,
    test_pattern: Option<TestPattern>,
    split_rects: Option<(PxRect, PxRect)>,
    prepared_panes: Vec<PaneLayerViewport>,
    full_target_px: (u32, u32),
}

struct GridInit {
    slot: GridViewSlot,
    thumbs: Arc<ThumbnailStore>,
    thumbs_path: Option<std::path::PathBuf>,
}

struct ViewerInit {
    slot: ViewerViewSlot,
    fs: Arc<dyn SourceFs>,
}

pub struct ContentConfig {
    pub handle: LayerHandle,
    pub grid_slot: GridViewSlot,
    pub viewer_slot: ViewerViewSlot,
    pub fs: Arc<dyn SourceFs>,
    pub thumbs: Arc<ThumbnailStore>,
    pub thumbs_path: Option<std::path::PathBuf>,
    pub test_pattern: Option<((u32, u32), bool)>,
}

impl ContentLayer {
    pub fn new(gpu: &GpuContext, format: wgpu::TextureFormat, cfg: ContentConfig) -> Self {
        if let Some((size, animate)) = cfg.test_pattern {
            return Self {
                handle: cfg.handle,
                grid_cfg: None,
                viewer_cfg: None,
                grid: None,
                viewer: None,
                test_pattern: Some(TestPattern::new(gpu, format, size, animate)),
                split_rects: None,
                prepared_panes: Vec::new(),
                full_target_px: (1, 1),
            };
        }

        // Defer allocating the 256 MB GPU thumbnail cache and spawning worker
        // threads until the first frame that actually enters Grid, Viewer, or
        // Split mode (keeps window startup fast and an empty window lightweight).
        Self {
            handle: cfg.handle,
            grid_cfg: Some(GridInit { slot: cfg.grid_slot, thumbs: cfg.thumbs, thumbs_path: cfg.thumbs_path }),
            viewer_cfg: Some(ViewerInit { slot: cfg.viewer_slot, fs: cfg.fs }),
            grid: None,
            viewer: None,
            test_pattern: None,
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
        #[cfg(feature = "turbojpeg")]
        let decoder = Decoder::Turbo;
        #[cfg(not(feature = "turbojpeg"))]
        let decoder = Decoder::Zune;

        let options = RenderOptions { decoder, ..RenderOptions::default() };
        let edited_store = self.handle.edited_thumbs();
        let vc_masters = Arc::clone(&self.handle.vc_masters);
        let base_source: Arc<dyn ThumbnailSource> =
            match init.thumbs_path.as_deref().and_then(|p| SqliteThumbnails::open(p).ok()) {
                Some(sqlite) => Arc::new(sqlite),
                None => Arc::new(StoreThumbSource(init.thumbs)),
            };
        let vc_aware = Arc::new(VcBaseThumbSource { inner: base_source, vc_masters });
        let dual = DualThumbnailSource::new(vc_aware, edited_store);
        let grid_renderer = GridRenderer::new(&frame.gpu.device, &frame.gpu.queue, frame.format, &dual, options).ok();
        self.grid = grid_renderer.map(|r| GridLayer::new(r, init.slot));
    }

    fn ensure_viewer(&mut self, frame: &FrameInfo<'_>) {
        if self.viewer.is_some() {
            return;
        }
        let Some(init) = self.viewer_cfg.take() else { return };
        let provider = Arc::new(FsPreviewProvider::new(Arc::clone(&init.fs)));
        let raw_provider = Arc::new(SandboxedRawProvider::new(init.fs));
        let options = ViewerOptions {
            histogram_slot: Some(self.handle.histogram_slot()),
            image_size_slot: Some(self.handle.image_size_slot.clone()),
            pointer_sample_slot: Some(self.handle.pointer_sample_slot.clone()),
            as_shot_wb_slot: Some(self.handle.as_shot_wb_slot()),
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
        if self.handle.refresh_thumbs.swap(false, Ordering::AcqRel)
            && let Some(grid) = self.grid.as_mut()
        {
            grid.renderer_mut().refresh_thumbnails();
        }
        let inv_ids = {
            let mut guard = self.handle.invalidated_thumb_ids.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        if !inv_ids.is_empty()
            && let Some(grid) = self.grid.as_ref()
        {
            grid.renderer().invalidate_ids(&inv_ids);
        }
        self.prepared_panes.clear();
        self.full_target_px = (
            (frame.viewport.x + frame.viewport.w).ceil().max(1.0) as u32,
            (frame.viewport.y + frame.viewport.h).ceil().max(1.0) as u32,
        );
        match self.handle.mode() {
            ActiveMode::Empty => {
                self.split_rects = None;
            }
            ActiveMode::Grid => {
                self.split_rects = None;
                self.ensure_grid(frame);
                if let Some(grid) = self.grid.as_mut() {
                    grid.prepare(frame);
                }
            }
            ActiveMode::Viewer => {
                self.split_rects = None;
                self.ensure_viewer(frame);
                if let Some(viewer) = self.viewer.as_mut() {
                    viewer.prepare(frame);
                }
            }
            ActiveMode::TestPattern => {
                self.split_rects = None;
                if let Some(tp) = self.test_pattern.as_mut() {
                    tp.prepare(frame);
                }
            }
            ActiveMode::Split => {
                let panes = self.handle.pane_viewports();
                if panes.len() >= 2 {
                    self.split_rects = None;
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
                        let pane_grid_map = self.handle.pane_grid_views();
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
                        let pane_viewer_map = self.handle.pane_viewer_views();
                        let fallback_view = viewer.slot().latest();
                        let mut first_viewer = true;
                        for p in clamped_panes.iter().filter(|p| p.is_viewer) {
                            let r = [p.rect.x, p.rect.y, p.rect.w, p.rect.h];
                            if let Some(pane_view) = pane_viewer_map.get(&p.pane_id) {
                                if first_viewer {
                                    viewer.renderer_mut().prepare_rect(pane_view, r);
                                    first_viewer = false;
                                } else {
                                    viewer.renderer_mut().prepare_secondary_viewport(p.pane_id.max(1), pane_view, r);
                                }
                            } else if let Some(ref fb) = fallback_view {
                                if first_viewer {
                                    viewer.renderer_mut().prepare_rect(fb, r);
                                    first_viewer = false;
                                } else {
                                    viewer.renderer_mut().prepare_secondary_viewport(p.pane_id.max(1), fb, r);
                                }
                            }
                        }
                    }
                    self.prepared_panes = clamped_panes;
                } else {
                    self.ensure_grid(frame);
                    self.ensure_viewer(frame);
                    let (raw_left, raw_right) =
                        self.handle.split_rects().unwrap_or_else(|| default_split_rects(frame.viewport));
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
                        viewer.prepare(&right_frame);
                    }
                }
            }
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        match self.handle.mode() {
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
        if self.handle.refresh_thumbs.load(Ordering::Acquire) {
            return true;
        }
        if !self.handle.invalidated_thumb_ids.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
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
}

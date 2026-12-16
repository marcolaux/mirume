//! Pure viewer state (no GPU): active item, neighbour list, fit/zoom/pan
//! geometry, and immutable [`ViewerView`] publishing into a [`ViewSlot`].

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use mirume_core::MediaKind;
use mirume_develop::EditRecipe;
use mirume_develop::lut::LutResolver;
use mirume_develop::masks::ExternalMaskProvider;
use mirume_media::log_color::LogProfile;
use mirume_video::VideoFrameSource;

/// Minimum and maximum custom zoom factor (image pixel per physical display pixel).
pub const MIN_ZOOM: f32 = 0.01;
pub const MAX_ZOOM: f32 = 16.0;

/// Minimum and maximum split divider position (fraction of viewport width).
pub const MIN_COMPARE_SPLIT: f32 = 0.05;
pub const MAX_COMPARE_SPLIT: f32 = 0.95;

/// Before/After comparison mode for the viewer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum CompareMode {
    /// Normal live developed output (or fast direct preview when recipe is neutral).
    #[default]
    Off,
    /// Untouched original preview/RAW without non-destructive edits.
    Before,
    /// Vertical split screen: left = untouched Before, right = live After.
    /// `position` is a fraction of viewport width clamped to `0.05..=0.95`.
    Split { position: f32 },
    /// Two side-by-side panes inside the viewer viewport: left = untouched Before,
    /// right = live After, sharing synchronized zoom and pan.
    SideBySide,
}

impl CompareMode {
    /// Returns this mode with any split position clamped into `0.05..=0.95`.
    pub fn clamped(self) -> Self {
        match self {
            Self::Split { position } => Self::Split {
                position: if position.is_finite() {
                    position.clamp(MIN_COMPARE_SPLIT, MAX_COMPARE_SPLIT)
                } else {
                    0.5
                },
            },
            other => other,
        }
    }
}

/// Specification for a circular GPU-sampled pixel magnifier lens rendered
/// over the viewer canvas (used by Keystone corner dragging and Eyedropper
/// reticles).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MagnifierRequest {
    /// Sample center in normalized oriented image coordinates `[0..1, 0..1]`.
    pub norm_pos: [f32; 2],
    /// Center of the rendered circular magnifier in physical pixels `[x, y]`
    /// relative to the swapchain / render-target origin `(0, 0)`.
    ///
    /// When rendering into the full target via `ViewerRenderer::prepare`, this
    /// coincides with viewport-local coordinates; when rendering into an offset
    /// pane via `ViewerRenderer::prepare_rect`, `ViewerRenderer` subtracts the
    /// pane's `viewport_rect[0..2]` origin automatically.
    pub center_px: [f32; 2],
    /// Radius of the circular magnifier in physical pixels.
    pub radius_px: f32,
    /// Magnification factor (`4.0` for Keystone, `6.0` for Eyedropper;
    /// nearest-neighbor pixel blocks when `pixelated = true`).
    pub zoom: f32,
    /// When `true` (Eyedropper), render crisp nearest-neighbor pixel grid blocks;
    /// when `false` (Keystone), smooth high-zoom sampling.
    pub pixelated: bool,
}

impl MagnifierRequest {
    /// Returns `true` when all coordinate/geometry fields are finite and the
    /// radius and zoom factor are strictly positive.
    #[inline]
    pub fn is_valid(self) -> bool {
        self.norm_pos[0].is_finite()
            && self.norm_pos[1].is_finite()
            && self.center_px[0].is_finite()
            && self.center_px[1].is_finite()
            && self.radius_px.is_finite()
            && self.radius_px >= 1.0
            && self.zoom.is_finite()
            && self.zoom > 0.0
    }
}

/// Display-only inspection and diagnostic overlays rendered in `viewer.wgsl`
/// (never baked into exports or thumbnails).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewerDiagnostics {
    /// Focus Peaking (`P` shortcut).
    pub focus_peaking: bool,
    /// Focus Peaking sensitivity `0.0..=1.0` (default `0.5`).
    pub focus_peaking_strength: f32,
    /// Highlight (`>= 0.998` red) & Shadow (`<= 0.002` blue) clipping warning (`W`).
    pub clipping_warning: bool,
    /// Bitmask of active Ansel Adams tonal zones (`bit z` -> zone `0..=10`).
    pub active_zones_mask: u16,
    /// Enable the subtle `1 px` hairline pixel grid when zoomed `>= 600%` (default `true`).
    pub pixel_grid: bool,
    /// Picture-in-picture 100% Loupe active flag.
    pub loupe_enabled: bool,
    /// Square edge of the 100% Loupe picture-in-picture rect in physical pixels.
    pub loupe_size_px: f32,
}

impl Default for ViewerDiagnostics {
    fn default() -> Self {
        Self {
            focus_peaking: false,
            focus_peaking_strength: 0.5,
            clipping_warning: false,
            active_zones_mask: 0,
            pixel_grid: true,
            loupe_enabled: false,
            loupe_size_px: 220.0,
        }
    }
}

impl ViewerDiagnostics {
    /// True when any visual diagnostic overlay (peaking, clipping, or zone hatch) is enabled.
    #[inline]
    pub const fn any_overlay_active(self) -> bool {
        self.focus_peaking || self.clipping_warning || (self.active_zones_mask & 0x07FF) != 0
    }
}

/// 3×3 averaged linear RGB + display luminance + Ansel Adams zone (`0..=10`)
/// sampled under the pointer without blocking the render thread.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PointerSample {
    pub rgb_linear: [f32; 3],
    pub display_luma: f32,
    pub zone: u8,
}

impl PointerSample {
    /// Builds a [`PointerSample`] from a 3×3 averaged scene-linear RGB triplet.
    pub fn from_linear_rgb(rgb: [f32; 3]) -> Self {
        let luma_lin = (0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]).max(0.0);
        let disp = if luma_lin <= 0.003_130_8 {
            luma_lin * 12.92
        } else {
            1.055 * luma_lin.powf(1.0 / 2.4) - 0.055
        }
        .clamp(0.0, 1.0);
        let zone = (disp.clamp(0.0, 0.9999) * 11.0).floor().clamp(0.0, 10.0) as u8;
        Self { rgb_linear: rgb, display_luma: disp, zone }
    }
}

/// Shared non-blocking handoff slot for the latest pointer 3×3 sample from the
/// render thread to the UI thread.
#[derive(Clone, Default)]
pub struct PointerSampleSlot(Arc<Mutex<Option<PointerSample>>>);

impl std::fmt::Debug for PointerSampleSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sample = *self.0.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("PointerSampleSlot").field("sample", &sample).finish()
    }
}

impl PointerSampleSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, sample: Option<PointerSample>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = sample;
    }

    pub fn latest(&self) -> Option<PointerSample> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Computes a square 100% Loupe picture-in-picture rectangle `[x, y, size, size]`
/// in physical pixels centred on `anchor_px` and clamped inside `viewport_px`.
pub fn loupe_rect(anchor_px: [f32; 2], viewport_px: [f32; 2], loupe_size_px: f32) -> [f32; 4] {
    let vp_w = viewport_px[0].max(1.0);
    let vp_h = viewport_px[1].max(1.0);
    let size = loupe_size_px.clamp(32.0, vp_w.min(vp_h));
    let x = (anchor_px[0] - size * 0.5).clamp(0.0, (vp_w - size).max(0.0));
    let y = (anchor_px[1] - size * 0.5).clamp(0.0, (vp_h - size).max(0.0));
    [x, y, size, size]
}

/// Computes the 1:1 (`scale = 1.0`) [`ZoomMode::Custom`] that centres a Loupe
/// viewport of size `loupe_size_px` on the image pixel beneath `anchor_px` in
/// `main_rect`.
pub fn loupe_zoom(anchor_px: [f32; 2], main_rect: [f32; 4], img_px: [f32; 2], loupe_size_px: f32) -> ZoomMode {
    let u = ((anchor_px[0] - main_rect[0]) / main_rect[2].max(1.0)).clamp(0.0, 1.0);
    let v = ((anchor_px[1] - main_rect[1]) / main_rect[3].max(1.0)).clamp(0.0, 1.0);
    let raw_pan = [(0.5 - u) * img_px[0], (0.5 - v) * img_px[1]];
    let pan = clamp_pan(raw_pan, 1.0, img_px[0], img_px[1], loupe_size_px, loupe_size_px);
    ZoomMode::Custom { scale: 1.0, pan }
}

/// Surround canvas background behind the photograph in linear light.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewerBackground {
    Black,
    #[default]
    Dark,
    MidGrey,
    LightGrey,
    White,
}

impl ViewerBackground {
    /// Scene-linear RGBA colour matching this surround preset (`alpha = 1.0` strictly opaque).
    pub const fn linear_rgba(self) -> [f32; 4] {
        match self {
            Self::Black => [0.0, 0.0, 0.0, 1.0],
            Self::Dark => [0.008, 0.008, 0.009, 1.0],
            Self::MidGrey => [0.18, 0.18, 0.18, 1.0],
            Self::LightGrey => [0.6038, 0.6038, 0.6038, 1.0],
            Self::White => [0.85, 0.85, 0.85, 1.0],
        }
    }

    /// True on mid/light/white surrounds so floating glass switches to dark-on-light frost.
    pub const fn is_light(self) -> bool {
        matches!(self, Self::MidGrey | Self::LightGrey | Self::White)
    }
}

/// Shared single-slot handoff of the latest settled GPU histogram from the
/// render thread to the UI thread.
#[derive(Clone, Default)]
pub struct HistogramSlot(Arc<Mutex<Option<Arc<mirume_develop::Histogram>>>>);

impl std::fmt::Debug for HistogramSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let populated = self.0.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        f.debug_struct("HistogramSlot").field("populated", &populated).finish()
    }
}

impl HistogramSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, hist: impl Into<Option<Arc<mirume_develop::Histogram>>>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = hist.into();
    }

    pub fn latest(&self) -> Option<Arc<mirume_develop::Histogram>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

const FNV1A_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

const fn fnv1a_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(FNV1A_PRIME);
        i += 1;
    }
    hash
}

const fn media_kind_tag(kind: MediaKind) -> u8 {
    match kind {
        MediaKind::Image => 1,
        MediaKind::Raw => 2,
        MediaKind::Video => 3,
        MediaKind::Sidecar => 4,
    }
}

/// Deterministic cache identity for one concrete rendition of a [`ViewerItem`].
///
/// Distinguishes a RAW file from its companion JPEG (or a rotated variant)
/// even when both share the same library `ViewerItem::id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RenditionKey {
    pub id: i64,
    pub path_hash: u64,
    pub kind: MediaKind,
    pub orientation: u8,
}

impl RenditionKey {
    /// Deterministic 64-bit hash combining all fields of this rendition key.
    pub const fn hash64(self) -> u64 {
        let mut h = FNV1A_OFFSET;
        h = fnv1a_bytes(h, &self.id.to_le_bytes());
        h = fnv1a_bytes(h, &self.path_hash.to_le_bytes());
        h = fnv1a_bytes(h, &[media_kind_tag(self.kind), self.orientation]);
        h
    }
}

/// One item the viewer can display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewerItem {
    /// The library's `file.key`.
    pub id: i64,
    pub path: PathBuf,
    pub kind: MediaKind,
    pub orientation: Option<u16>,
}

impl ViewerItem {
    /// Returns the deterministic cache identity for this item's concrete
    /// path, media kind, and orientation.
    pub fn rendition_key(&self) -> RenditionKey {
        let orientation = self.orientation.map_or(0, |o| o.min(255) as u8);
        let mut path_hash = FNV1A_OFFSET;
        path_hash = fnv1a_bytes(path_hash, self.path.as_os_str().as_encoded_bytes());
        path_hash = fnv1a_bytes(path_hash, &[0xFF, media_kind_tag(self.kind), orientation]);
        RenditionKey {
            id: self.id,
            path_hash,
            kind: self.kind,
            orientation,
        }
    }
}

/// How the image is positioned inside the viewer viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ZoomMode {
    /// Fit the entire image inside the viewport, preserving aspect ratio.
    #[default]
    Fit,
    /// Explicit scale (`1.0` = 1:1 physical pixels) and pan offset from the
    /// viewport centre in physical pixels.
    Custom { scale: f32, pan: [f32; 2] },
}

/// Computes the fit scale (`display_px / image_px`) that inscribes
/// `(img_w, img_h)` inside `(vp_w, vp_h)`.
pub fn fit_scale(img_w: f32, img_h: f32, vp_w: f32, vp_h: f32) -> f32 {
    if img_w <= 0.0 || img_h <= 0.0 || vp_w <= 0.0 || vp_h <= 0.0 {
        return 1.0;
    }
    (vp_w / img_w).min(vp_h / img_h)
}

/// Clamps `pan` so the scaled image never drifts past the viewport edges
/// (when an axis fits inside the viewport, it stays centred at `0.0`).
pub fn clamp_pan(pan: [f32; 2], scale: f32, img_w: f32, img_h: f32, vp_w: f32, vp_h: f32) -> [f32; 2] {
    let max_x = ((img_w * scale - vp_w) * 0.5).max(0.0);
    let max_y = ((img_h * scale - vp_h) * 0.5).max(0.0);
    [pan[0].clamp(-max_x, max_x), pan[1].clamp(-max_y, max_y)]
}

/// Destination rectangle `[x, y, w, h]` in physical viewport pixels for an image
/// of `(img_w, img_h)` under `zoom`.
pub fn image_rect(img_w: f32, img_h: f32, vp_w: f32, vp_h: f32, zoom: ZoomMode) -> [f32; 4] {
    let (scale, pan) = match zoom {
        ZoomMode::Fit => (fit_scale(img_w, img_h, vp_w, vp_h), [0.0, 0.0]),
        ZoomMode::Custom { scale, pan } => {
            let s = scale.clamp(MIN_ZOOM, MAX_ZOOM);
            (s, clamp_pan(pan, s, img_w, img_h, vp_w, vp_h))
        }
    };
    let w = img_w * scale;
    let h = img_h * scale;
    let x = (vp_w - w) * 0.5 + pan[0];
    let y = (vp_h - h) * 0.5 + pan[1];
    [x, y, w, h]
}

/// Duration of an animated zoom (fit ↔ 100 %, zoom steps), seconds.
pub const ZOOM_ANIM_SECS: f32 = 0.2;

/// A running eased zoom between two concrete (scale, pan) states.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomAnim {
    pub from_scale: f32,
    pub from_pan: [f32; 2],
    pub to_scale: f32,
    pub to_pan: [f32; 2],
    /// The mode to land in: `Fit` re-derives the fit scale exactly at the end.
    pub to_fit: bool,
    pub start: Instant,
    pub secs: f32,
}

impl ZoomAnim {
    /// `(scale, pan)` at `now` and whether the animation has finished.
    ///
    /// The scale moves geometrically (equal ratios per frame feel even), the
    /// pan linearly in *scale*: an anchored zoom keeps its image point fixed
    /// under the anchor exactly when pan is linear in scale, so the anchor
    /// stays put through the whole ease.
    pub fn at(&self, now: Instant) -> ([f32; 2], f32, bool) {
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.secs.max(1e-3);
        if t >= 1.0 {
            return (self.to_pan, self.to_scale, true);
        }
        let e = ease_out_cubic(t);
        let ratio = (self.to_scale / self.from_scale.max(1e-6)).max(1e-6);
        let scale = self.from_scale * ratio.powf(e);
        let span = self.to_scale - self.from_scale;
        let k = if span.abs() > 1e-6 { ((scale - self.from_scale) / span).clamp(0.0, 1.0) } else { e };
        let pan = [
            self.from_pan[0] + (self.to_pan[0] - self.from_pan[0]) * k,
            self.from_pan[1] + (self.to_pan[1] - self.from_pan[1]) * k,
        ];
        (pan, scale, false)
    }
}

/// Cubic ease-out curve `1.0 - (1.0 - t)^3` for `t` clamped to `0.0..=1.0`.
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 1.0 };
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

/// Linearly interpolates two `[x, y, w, h]` rectangles by `t` (`0.0..=1.0`).
#[inline]
pub fn lerp_rect(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 1.0 };
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

/// Computes `(hero_rect_px, backdrop_alpha)` at normalized linear progress `t`
/// (`0.0..=1.0`) between `from_rect_px` (Grid thumbnail rect) and `to_rect_px`
/// (Viewer resting image rect) using cubic ease-out.
///
/// - `entering_viewer == true` (`GridToViewer`): `hero_rect_px` animates
///   `from_rect_px -> to_rect_px`, and `backdrop_alpha` fades `0.0 -> 1.0`.
/// - `entering_viewer == false` (`ViewerToGrid`): `hero_rect_px` animates
///   `to_rect_px -> from_rect_px`, and `backdrop_alpha` fades `1.0 -> 0.0`.
pub fn interpolate_hero_transition(
    from_rect_px: [f32; 4],
    to_rect_px: [f32; 4],
    t: f32,
    entering_viewer: bool,
) -> ([f32; 4], f32) {
    let e = ease_out_cubic(t);
    if entering_viewer {
        (lerp_rect(from_rect_px, to_rect_px, e), e)
    } else {
        (lerp_rect(to_rect_px, from_rect_px, e), 1.0 - e)
    }
}

/// Pure deterministic grid layout for multi-image comparison mode.
///
/// Cell rectangles are `[x, y, w, h]` in the same coordinate space as the
/// caller's `viewport` (logical points on the UI thread, physical pixels on
/// the GPU render thread).
#[derive(Debug, Clone, PartialEq)]
pub struct MultiGridLayout {
    pub cells: Vec<[f32; 4]>,
    pub cols: usize,
    pub rows: usize,
    pub content_height: f32,
    pub max_scroll: f32,
}

/// Computes deterministic multi-image comparison tile cells inside `viewport`
/// (`[x, y, w, h]`), centering any partial last row horizontally and clamping
/// `scroll` into `0.0..=max_scroll`.
#[allow(clippy::too_many_arguments)]
pub fn multi_grid_rects(
    count: usize,
    viewport: [f32; 4],
    pad_top: f32,
    pad_bottom: f32,
    pad_side: f32,
    gap: f32,
    min_cell: f32,
    scroll: f32,
) -> MultiGridLayout {
    if count == 0 {
        return MultiGridLayout {
            cells: Vec::new(),
            cols: 0,
            rows: 0,
            content_height: 0.0,
            max_scroll: 0.0,
        };
    }

    let pad_top = if pad_top.is_finite() { pad_top.max(0.0) } else { 0.0 };
    let pad_bottom = if pad_bottom.is_finite() { pad_bottom.max(0.0) } else { 0.0 };
    let pad_side = if pad_side.is_finite() { pad_side.max(0.0) } else { 0.0 };
    let gap = if gap.is_finite() { gap.max(0.0) } else { 0.0 };
    let min_cell = if min_cell.is_finite() { min_cell.max(1.0) } else { 1.0 };

    let ix = viewport[0] + pad_side;
    let iy = viewport[1] + pad_top;
    let iw = (viewport[2] - 2.0 * pad_side).max(1.0);
    let ih = (viewport[3] - pad_top - pad_bottom).max(1.0);

    let (cols, rows, cell_w, cell_h, content_height, max_scroll) = match count {
        1 => (1, 1, iw, ih, ih, 0.0),
        2 => {
            let (c, r) = if iw >= ih * 0.9 { (2, 1) } else { (1, 2) };
            let cw = ((iw - gap * (c - 1) as f32) / c as f32).max(1.0);
            let ch = ((ih - gap * (r - 1) as f32) / r as f32).max(1.0);
            let ch_total = r as f32 * ch + (r - 1) as f32 * gap;
            (c, r, cw, ch, ch_total, 0.0)
        }
        3 => {
            let (c, r) = if iw / ih >= 1.85 { (3, 1) } else { (2, 2) };
            let cw = ((iw - gap * (c - 1) as f32) / c as f32).max(1.0);
            let ch = ((ih - gap * (r - 1) as f32) / r as f32).max(1.0);
            let ch_total = r as f32 * ch + (r - 1) as f32 * gap;
            (c, r, cw, ch, ch_total, 0.0)
        }
        4 => {
            let (c, r) = (2, 2);
            let cw = ((iw - gap) * 0.5).max(1.0);
            let ch = ((ih - gap) * 0.5).max(1.0);
            let ch_total = 2.0 * ch + gap;
            (c, r, cw, ch, ch_total, 0.0)
        }
        _ => {
            let mut max_cols_fit_width = 1usize;
            for c in 1..=count {
                let cw = (iw - gap * (c - 1) as f32) / c as f32;
                if cw >= min_cell {
                    max_cols_fit_width = c;
                } else {
                    break;
                }
            }

            let mut best_fit: Option<(usize, usize, f32, f32, f32, f32)> = None;
            for c in 1..=max_cols_fit_width {
                let r = count.div_ceil(c);
                let needed_h = r as f32 * min_cell + (r - 1) as f32 * gap;
                if needed_h <= ih + 1e-3 {
                    let cw = ((iw - gap * (c - 1) as f32) / c as f32).max(1.0);
                    let ch = ((ih - gap * (r - 1) as f32) / r as f32).max(1.0);
                    let score = cw.min(ch);
                    let area = cw * ch;
                    let better = match best_fit {
                        None => true,
                        Some((_, _, _, _, best_score, best_area)) => {
                            score > best_score + 1e-4
                                || ((score - best_score).abs() <= 1e-4 && area > best_area)
                        }
                    };
                    if better {
                        best_fit = Some((c, r, cw, ch, score, area));
                    }
                }
            }

            if let Some((c, r, cw, ch, _, _)) = best_fit {
                let ch_total = r as f32 * ch + (r - 1) as f32 * gap;
                (c, r, cw, ch, ch_total, 0.0)
            } else {
                let c = max_cols_fit_width;
                let r = count.div_ceil(c);
                let cw = ((iw - gap * (c - 1) as f32) / c as f32).max(1.0);
                let ch = (cw * 0.78).max(min_cell);
                let ch_total = r as f32 * ch + (r - 1) as f32 * gap;
                let max_s = (ch_total - ih).max(0.0);
                (c, r, cw, ch, ch_total, max_s)
            }
        }
    };

    let clamped_scroll = if scroll.is_finite() { scroll.clamp(0.0, max_scroll) } else { 0.0 };
    let mut cells = Vec::with_capacity(count);
    for idx in 0..count {
        let row = idx / cols;
        let col = idx % cols;
        let items_in_row = if row + 1 == rows { count - row * cols } else { cols };
        let row_w = items_in_row as f32 * cell_w + (items_in_row.saturating_sub(1)) as f32 * gap;
        let row_x0 = ix + (iw - row_w) * 0.5;
        let x = row_x0 + col as f32 * (cell_w + gap);
        let y = iy + row as f32 * (cell_h + gap) - clamped_scroll;
        cells.push([x, y, cell_w, cell_h]);
    }

    MultiGridLayout { cells, cols, rows, content_height, max_scroll }
}

/// Display style of the viewer's GPU mask overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ViewerMaskOverlayStyle {
    /// Swift rubylith red tint `(1.0, 0.15, 0.10)`.
    #[default]
    Red,
    /// Translucent green tint `(0.15, 0.90, 0.32)`.
    Green,
    /// Grayscale matte (`0` = unmasked black, `1` = full-mask white).
    BlackAndWhite,
}

/// Immutable snapshot handed from the UI thread to the render thread.
#[derive(Clone)]
pub struct ViewerView {
    pub items: Arc<Vec<ViewerItem>>,
    pub current: Option<usize>,
    /// Multi-image comparison items (`len() >= 2` activates multi-image GPU grid).
    pub multi_items: Arc<Vec<ViewerItem>>,
    /// Optional set of edited item IDs that should prefer edited stand-in thumbnails
    /// over unedited embedded previews in multi-image comparison mode.
    pub multi_edited_ids: Arc<HashSet<i64>>,
    /// Vertical scroll offset in physical pixels for multi-image comparison mode.
    pub multi_scroll_px: f32,
    /// Multi-image grid padding & sizing in physical pixels (multiply logical
    /// UI points by `pixels_per_point` so GPU tiles match UI overlays 1:1).
    pub multi_pad_top_px: f32,
    pub multi_pad_bottom_px: f32,
    pub multi_pad_side_px: f32,
    pub multi_gap_px: f32,
    pub multi_min_cell_px: f32,
    pub zoom: ZoomMode,
    /// `+1` when stepping forward, `-1` when stepping backward.
    pub direction: i8,
    /// Active hardware video puller when viewing a video item.
    pub video_source: Option<VideoFrameSource>,
    /// Optional display-only LOG profile applied in the video GPU shader.
    pub log_profile: Option<LogProfile>,
    /// Active non-destructive develop recipe applied live on the GPU.
    pub recipe: EditRecipe,
    /// True while the user is actively adjusting the Crop overlay on canvas
    /// (renders the full uncropped oriented/straightened frame so handles can expand).
    pub crop_editing: bool,
    /// True while dragging white balance (uses mip-level-1 moments preview).
    pub wb_dragging: bool,
    /// Before/After comparison display mode.
    pub compare: CompareMode,
    /// Surround canvas background behind the image.
    pub background: ViewerBackground,
    /// True when the UI wants the settled GPU histogram computed (e.g. Edit inspector visible).
    pub want_histogram: bool,
    /// Display-only inspection & diagnostic overlays (`P`, `W`, 11-zone hatch, pixel grid).
    pub diagnostics: ViewerDiagnostics,
    /// Optional normalized image UV `(0..=1, 0..=1)` under the pointer for
    /// non-blocking 3×3 RGB & zone readout.
    pub pointer_uv: Option<[f32; 2]>,
    /// Optional circular GPU-sampled pixel magnifier (Keystone corner or Eyedropper).
    /// When `Some`, takes priority over `diagnostics.loupe_enabled`.
    pub magnifier: Option<MagnifierRequest>,
    /// Currently selected layer index in the Inspector (drives O(1) `below_active_cache`).
    pub active_layer_index: Option<usize>,
    /// Layer index visualized when Mask Overlay (`M` or active drag) is active.
    pub mask_overlay_layer: Option<usize>,
    /// Visual style of the GPU mask overlay (`Red` rubylith, `Green`, or `BlackAndWhite` matte).
    pub mask_overlay_style: ViewerMaskOverlayStyle,
    /// Opacity strength percentage (`0..=100`, Swift `55` pinned / `30` while actively dragging).
    pub mask_overlay_alpha_pct: u8,
    /// Optional custom `.cube` LUT resolver (in addition to bundled `spektrafilm` LUTs).
    pub lut_resolver: Option<Arc<dyn LutResolver>>,
    pub lut_resolver_serial: u64,
    /// Optional AI (`Subject`, `People`, `Select`) and Portrait (`Face`) R8 masks.
    pub external_masks: Option<Arc<ExternalMaskProvider>>,
    pub external_masks_serial: u64,
    pub serial: u64,
}

impl ViewerView {
    pub fn current_item(&self) -> Option<&ViewerItem> {
        self.current.and_then(|i| self.items.get(i))
    }

    /// Destination rectangle `[x, y, w, h]` of the fitted/zoomed photograph
    /// inside a viewport of `viewport_size` (`[width, height]`).
    pub fn canvas_image_rect(&self, viewport_size: [f32; 2], img_size: [f32; 2]) -> [f32; 4] {
        image_rect(img_size[0], img_size[1], viewport_size[0], viewport_size[1], self.zoom)
    }
}

/// Shared single-slot handoff from the input thread to the render thread.
#[derive(Clone, Default)]
pub struct ViewSlot {
    inner: Arc<SlotInner>,
}

#[derive(Default)]
struct SlotInner {
    serial: AtomicU64,
    view: Mutex<Option<Arc<ViewerView>>>,
}

impl ViewSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&self, view: Arc<ViewerView>) {
        let serial = view.serial;
        *self.inner.view.lock().unwrap_or_else(|e| e.into_inner()) = Some(view);
        self.inner.serial.store(serial, Ordering::Release);
    }

    pub fn serial(&self) -> u64 {
        self.inner.serial.load(Ordering::Acquire)
    }

    pub fn latest(&self) -> Option<Arc<ViewerView>> {
        self.inner.view.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Lock-free slot carrying the exact GPU-rendered oriented `(width, height)` of
/// the active viewer frame (preview, full-res RAW, or video) back to the UI
/// thread so zoom/pan math and the Navigator overlay match on-screen pixels 1:1.
#[derive(Clone, Debug, Default)]
pub struct ImageSizeSlot {
    packed: Arc<AtomicU64>,
}

impl ImageSizeSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, size: Option<(u32, u32)>) {
        let v = match size {
            Some((w, h)) if w > 0 && h > 0 => (u64::from(w) << 32) | u64::from(h),
            _ => 0,
        };
        self.packed.store(v, Ordering::Release);
    }

    pub fn get(&self) -> Option<(u32, u32)> {
        let v = self.packed.load(Ordering::Acquire);
        if v == 0 {
            None
        } else {
            Some(((v >> 32) as u32, (v & 0xFFFF_FFFF) as u32))
        }
    }
}

/// Shared non-blocking slot carrying the unpacked RAW camera as-shot white
/// balance `(kelvin, tint)` (`None` for non-RAW or monochrome items) from the
/// render thread back to the UI thread.
#[derive(Clone, Default)]
pub struct AsShotWbSlot(Arc<Mutex<Option<(f64, f64)>>>);

impl std::fmt::Debug for AsShotWbSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let wb = *self.0.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("AsShotWbSlot").field("as_shot_wb", &wb).finish()
    }
}

impl AsShotWbSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, wb: Option<(f64, f64)>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = wb;
    }

    pub fn get(&self) -> Option<(f64, f64)> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn latest(&self) -> Option<(f64, f64)> {
        self.get()
    }
}

/// Shared non-blocking slot telling the UI thread whether the picture on
/// screen carries colour, as `(item id, is monochrome)`. It is read from the
/// picture's own data, not from the camera's name: a RAW's sensor layout once
/// the RAW is unpacked, a finished picture's pixels once they are decoded.
/// `None` until then (a RAW's embedded preview says nothing: the camera may
/// have rendered a colour RAW in black and white) and for video.
///
/// The slot also keeps the kind of file the answer was read from, and
/// [`Self::for_item`] only gives an answer about that kind: a RAW shown
/// through its companion JPEG is a finished picture under the RAW's id, and a
/// black-and-white JPEG says nothing about the sensor behind it.
#[derive(Clone, Default)]
pub struct MonochromeSlot(Arc<Mutex<Option<(i64, MediaKind, bool)>>>);

impl std::fmt::Debug for MonochromeSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = *self.0.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("MonochromeSlot").field("monochrome", &v).finish()
    }
}

impl MonochromeSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// `value` is `(item id, kind of the file that was read, is monochrome)`.
    pub fn set(&self, value: Option<(i64, MediaKind, bool)>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = value;
    }

    pub fn get(&self) -> Option<(i64, bool)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).map(|(id, _, mono)| (id, mono))
    }

    /// What is known about `item_id`, a file of `kind`: `None` while the slot
    /// holds nothing, another picture, or an answer read from a file of
    /// another kind (the companion JPEG of a RAW).
    pub fn for_item(&self, item_id: i64, kind: MediaKind) -> Option<bool> {
        let held = *self.0.lock().unwrap_or_else(|e| e.into_inner());
        held.and_then(|(id, k, mono)| (id == item_id && k == kind).then_some(mono))
    }
}

/// Main-thread viewer controller.
pub struct ViewerModel {
    items: Arc<Vec<ViewerItem>>,
    current: Option<usize>,
    multi_items: Arc<Vec<ViewerItem>>,
    multi_edited_ids: Arc<HashSet<i64>>,
    multi_scroll_px: f32,
    multi_pad_top_px: f32,
    multi_pad_bottom_px: f32,
    multi_pad_side_px: f32,
    multi_gap_px: f32,
    multi_min_cell_px: f32,
    zoom: ZoomMode,
    zoom_anim: Option<ZoomAnim>,
    direction: i8,
    video_source: Option<VideoFrameSource>,
    log_profile: Option<LogProfile>,
    recipe: EditRecipe,
    crop_editing: bool,
    wb_dragging: bool,
    compare: CompareMode,
    background: ViewerBackground,
    want_histogram: bool,
    diagnostics: ViewerDiagnostics,
    pointer_uv: Option<[f32; 2]>,
    magnifier: Option<MagnifierRequest>,
    active_layer_index: Option<usize>,
    mask_overlay_layer: Option<usize>,
    mask_overlay_style: ViewerMaskOverlayStyle,
    mask_overlay_alpha_pct: u8,
    lut_resolver: Option<Arc<dyn LutResolver>>,
    lut_resolver_serial: u64,
    external_masks: Option<Arc<ExternalMaskProvider>>,
    external_masks_serial: u64,
    serial: u64,
    dirty: bool,
    slot: ViewSlot,
}

impl Default for ViewerModel {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewerModel {
    pub fn new() -> Self {
        Self {
            items: Arc::new(Vec::new()),
            current: None,
            multi_items: Arc::new(Vec::new()),
            multi_edited_ids: Arc::new(HashSet::new()),
            multi_scroll_px: 0.0,
            multi_pad_top_px: 16.0,
            multi_pad_bottom_px: 16.0,
            multi_pad_side_px: 16.0,
            multi_gap_px: 12.0,
            multi_min_cell_px: 200.0,
            zoom: ZoomMode::Fit,
            zoom_anim: None,
            direction: 1,
            video_source: None,
            log_profile: None,
            recipe: EditRecipe::default(),
            crop_editing: false,
            wb_dragging: false,
            compare: CompareMode::Off,
            background: ViewerBackground::Dark,
            want_histogram: false,
            diagnostics: ViewerDiagnostics::default(),
            pointer_uv: None,
            magnifier: None,
            active_layer_index: None,
            mask_overlay_layer: None,
            mask_overlay_style: ViewerMaskOverlayStyle::Red,
            mask_overlay_alpha_pct: 55,
            lut_resolver: None,
            lut_resolver_serial: 0,
            external_masks: None,
            external_masks_serial: 0,
            serial: 0,
            dirty: true,
            slot: ViewSlot::new(),
        }
    }

    pub fn view_slot(&self) -> ViewSlot {
        self.slot.clone()
    }

    /// Replaces the item list, preserving the currently shown item by id if present.
    pub fn set_items(&mut self, items: Arc<Vec<ViewerItem>>) {
        let prev_id = self.current_item().map(|i| i.id);
        self.items = items;
        self.current = prev_id.and_then(|id| self.items.iter().position(|i| i.id == id));
        self.dirty = true;
    }

    pub fn items(&self) -> &Arc<Vec<ViewerItem>> {
        &self.items
    }

    pub fn multi_items(&self) -> &Arc<Vec<ViewerItem>> {
        &self.multi_items
    }

    /// Sets the multi-image comparison item list (`len() >= 2` activates
    /// multi-image comparison rendering; empty or `len() < 2` returns to
    /// single-image mode).
    pub fn set_multi_items(&mut self, items: Arc<Vec<ViewerItem>>) {
        if !Arc::ptr_eq(&self.multi_items, &items) && *self.multi_items != *items {
            self.multi_items = items;
            self.dirty = true;
        }
    }

    pub fn multi_edited_ids(&self) -> &Arc<HashSet<i64>> {
        &self.multi_edited_ids
    }

    /// Sets the item IDs that have non-neutral edits and should prefer edited
    /// stand-in thumbnails in multi-image comparison mode.
    pub fn set_multi_edited_ids(&mut self, ids: Arc<HashSet<i64>>) {
        if !Arc::ptr_eq(&self.multi_edited_ids, &ids) && *self.multi_edited_ids != *ids {
            self.multi_edited_ids = ids;
            self.dirty = true;
        }
    }

    pub fn multi_scroll_px(&self) -> f32 {
        self.multi_scroll_px
    }

    /// Sets the vertical scroll offset (in physical pixels) for multi-image mode.
    pub fn set_multi_scroll_px(&mut self, scroll_px: f32) {
        let s = if scroll_px.is_finite() { scroll_px.max(0.0) } else { 0.0 };
        if (self.multi_scroll_px - s).abs() > 1e-3 {
            self.multi_scroll_px = s;
            self.dirty = true;
        }
    }

    /// Sets multi-image layout padding, gap, and minimum cell edge in physical pixels
    /// so the GPU renderer and UI overlay compute identical tile rects.
    pub fn set_multi_layout_px(
        &mut self,
        pad_top_px: f32,
        pad_bottom_px: f32,
        pad_side_px: f32,
        gap_px: f32,
        min_cell_px: f32,
    ) {
        let pt = if pad_top_px.is_finite() { pad_top_px.max(0.0) } else { 0.0 };
        let pb = if pad_bottom_px.is_finite() { pad_bottom_px.max(0.0) } else { 0.0 };
        let ps = if pad_side_px.is_finite() { pad_side_px.max(0.0) } else { 0.0 };
        let g = if gap_px.is_finite() { gap_px.max(0.0) } else { 0.0 };
        let mc = if min_cell_px.is_finite() { min_cell_px.max(1.0) } else { 1.0 };
        if (self.multi_pad_top_px - pt).abs() > 1e-3
            || (self.multi_pad_bottom_px - pb).abs() > 1e-3
            || (self.multi_pad_side_px - ps).abs() > 1e-3
            || (self.multi_gap_px - g).abs() > 1e-3
            || (self.multi_min_cell_px - mc).abs() > 1e-3
        {
            self.multi_pad_top_px = pt;
            self.multi_pad_bottom_px = pb;
            self.multi_pad_side_px = ps;
            self.multi_gap_px = g;
            self.multi_min_cell_px = mc;
            self.dirty = true;
        }
    }

    pub fn current(&self) -> Option<usize> {
        self.current
    }

    pub fn current_item(&self) -> Option<&ViewerItem> {
        self.current.and_then(|i| self.items.get(i))
    }

    pub fn zoom(&self) -> ZoomMode {
        self.zoom
    }

    pub fn log_profile(&self) -> Option<LogProfile> {
        self.log_profile
    }

    pub fn recipe(&self) -> &EditRecipe {
        &self.recipe
    }

    pub fn compare(&self) -> CompareMode {
        self.compare
    }

    /// Sets the Before/After comparison mode (clamps split positions to `0.05..=0.95`).
    pub fn set_compare(&mut self, mode: CompareMode) {
        let clamped = mode.clamped();
        if self.compare != clamped {
            self.compare = clamped;
            self.dirty = true;
        }
    }

    /// Toggles Before/After compare (`Off` -> `Before`, any active compare -> `Off`).
    pub fn toggle_compare(&mut self) {
        self.compare = match self.compare {
            CompareMode::Off => CompareMode::Before,
            CompareMode::Before | CompareMode::Split { .. } | CompareMode::SideBySide => CompareMode::Off,
        };
        self.dirty = true;
    }

    pub fn background(&self) -> ViewerBackground {
        self.background
    }

    /// Sets the surround canvas background behind the image.
    pub fn set_background(&mut self, background: ViewerBackground) {
        if self.background != background {
            self.background = background;
            self.dirty = true;
        }
    }

    pub fn want_histogram(&self) -> bool {
        self.want_histogram
    }

    /// Enables or disables live settled GPU histogram computation (e.g. Inspector Edit face visible).
    pub fn set_want_histogram(&mut self, want: bool) {
        if self.want_histogram != want {
            self.want_histogram = want;
            self.dirty = true;
        }
    }

    pub fn diagnostics(&self) -> ViewerDiagnostics {
        self.diagnostics
    }

    pub fn set_diagnostics(&mut self, mut diag: ViewerDiagnostics) {
        diag.focus_peaking_strength = diag.focus_peaking_strength.clamp(0.0, 1.0);
        diag.active_zones_mask &= 0x07FF;
        if self.diagnostics != diag {
            self.diagnostics = diag;
            self.dirty = true;
        }
    }

    pub fn toggle_focus_peaking(&mut self) {
        self.diagnostics.focus_peaking = !self.diagnostics.focus_peaking;
        self.dirty = true;
    }

    pub fn set_focus_peaking(&mut self, enabled: bool, strength: f32) {
        let s = strength.clamp(0.0, 1.0);
        if self.diagnostics.focus_peaking != enabled || self.diagnostics.focus_peaking_strength != s {
            self.diagnostics.focus_peaking = enabled;
            self.diagnostics.focus_peaking_strength = s;
            self.dirty = true;
        }
    }

    pub fn toggle_clipping_warning(&mut self) {
        self.diagnostics.clipping_warning = !self.diagnostics.clipping_warning;
        self.dirty = true;
    }

    pub fn set_clipping_warning(&mut self, enabled: bool) {
        if self.diagnostics.clipping_warning != enabled {
            self.diagnostics.clipping_warning = enabled;
            self.dirty = true;
        }
    }

    pub fn set_active_zones_mask(&mut self, mask: u16) {
        let masked = mask & 0x07FF;
        if self.diagnostics.active_zones_mask != masked {
            self.diagnostics.active_zones_mask = masked;
            self.dirty = true;
        }
    }

    pub fn toggle_zone(&mut self, zone: u8) {
        if zone <= 10 {
            self.diagnostics.active_zones_mask ^= 1u16 << zone;
            self.dirty = true;
        }
    }

    pub fn pointer_uv(&self) -> Option<[f32; 2]> {
        self.pointer_uv
    }

    pub fn set_pointer_uv(&mut self, uv: Option<[f32; 2]>) {
        let clamped = uv.map(|[u, v]| [u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)]);
        if self.pointer_uv != clamped {
            self.pointer_uv = clamped;
            self.dirty = true;
        }
    }

    pub fn magnifier(&self) -> Option<MagnifierRequest> {
        self.magnifier
    }

    /// Sets or clears the live circular GPU-sampled pixel magnifier (Keystone or Eyedropper).
    pub fn set_magnifier(&mut self, req: Option<MagnifierRequest>) {
        if self.magnifier != req {
            self.magnifier = req;
            self.dirty = true;
        }
    }

    pub fn set_active_layer_index(&mut self, index: Option<usize>) {
        if self.active_layer_index != index {
            self.active_layer_index = index;
            self.dirty = true;
        }
    }

    pub fn set_mask_overlay_layer(&mut self, layer: Option<usize>) {
        if self.mask_overlay_layer != layer {
            self.mask_overlay_layer = layer;
            self.dirty = true;
        }
    }

    pub fn set_mask_overlay_style(&mut self, style: ViewerMaskOverlayStyle, alpha_pct: u8) {
        let clamped = alpha_pct.min(100);
        if self.mask_overlay_style != style || self.mask_overlay_alpha_pct != clamped {
            self.mask_overlay_style = style;
            self.mask_overlay_alpha_pct = clamped;
            self.dirty = true;
        }
    }

    pub fn set_lut_resolver(&mut self, resolver: Option<Arc<dyn LutResolver>>) {
        self.lut_resolver = resolver;
        self.lut_resolver_serial = self.lut_resolver_serial.wrapping_add(1);
        self.dirty = true;
    }

    pub fn set_external_masks(&mut self, masks: Option<Arc<ExternalMaskProvider>>) {
        self.external_masks = masks;
        self.external_masks_serial = self.external_masks_serial.wrapping_add(1);
        self.dirty = true;
    }

    /// Sets the active non-destructive develop recipe and drag state.
    pub fn set_recipe(&mut self, recipe: EditRecipe, wb_dragging: bool) {
        if self.recipe != recipe || self.wb_dragging != wb_dragging {
            self.recipe = recipe;
            self.wb_dragging = wb_dragging;
            self.dirty = true;
        }
    }

    pub fn crop_editing(&self) -> bool {
        self.crop_editing
    }

    /// Toggles interactive crop-editing mode: when `true`, the viewer renders
    /// the full uncropped oriented/straightened frame so crop handles can expand.
    pub fn set_crop_editing(&mut self, active: bool) {
        if self.crop_editing != active {
            self.crop_editing = active;
            self.dirty = true;
        }
    }

    /// Sets the display-only LOG profile (invariant 2: never modifies media).
    pub fn set_log_profile(&mut self, profile: Option<LogProfile>) {
        if self.log_profile != profile {
            self.log_profile = profile;
            self.dirty = true;
        }
    }

    /// Attaches or clears the live hardware video frame puller for the current item.
    pub fn set_video_source(&mut self, source: Option<VideoFrameSource>) {
        self.video_source = source;
        self.dirty = true;
    }

    /// Opens item `index` (resets zoom to Fit when switching to a different item).
    pub fn set_current(&mut self, index: Option<usize>) -> bool {
        let next = index.filter(|&i| i < self.items.len());
        if next == self.current {
            return false;
        }
        if let (Some(prev), Some(n)) = (self.current, next) {
            self.direction = if n >= prev { 1 } else { -1 };
        }
        self.current = next;
        self.zoom_anim = None;
        self.zoom = ZoomMode::Fit;
        self.dirty = true;
        true
    }

    /// Steps forward (`+1`) or backward (`-1`) through the item list.
    pub fn step(&mut self, delta: isize) -> bool {
        if self.items.is_empty() {
            return false;
        }
        let last = self.items.len() as isize - 1;
        let target = match self.current {
            None if delta >= 0 => 0,
            None => last,
            Some(i) => (i as isize + delta).clamp(0, last),
        };
        if delta != 0 {
            self.direction = if delta > 0 { 1 } else { -1 };
        }
        self.set_current(Some(target as usize))
    }

    pub fn set_fit(&mut self) {
        self.zoom_anim = None;
        if self.zoom != ZoomMode::Fit {
            self.zoom = ZoomMode::Fit;
            self.dirty = true;
        }
    }

    pub fn set_actual(&mut self, scale: f32) {
        self.zoom_anim = None;
        let scale = scale.clamp(MIN_ZOOM, MAX_ZOOM);
        let next = ZoomMode::Custom { scale, pan: [0.0, 0.0] };
        if self.zoom != next {
            self.zoom = next;
            self.dirty = true;
        }
    }

    /// Zooms by `factor` keeping the image point under `anchor_px` stationary.
    pub fn zoom_by(&mut self, factor: f32, anchor_px: [f32; 2], viewport_px: [f32; 2], img_px: [f32; 2]) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        // Pinch and wheel zoom track the fingers: they cancel any running ease.
        self.zoom_anim = None;
        let (scale, pan) = self.zoom_by_target(factor, anchor_px, viewport_px, img_px);
        self.zoom = ZoomMode::Custom { scale, pan };
        self.dirty = true;
    }

    /// The `(scale, pan)` a zoom by `factor` about `anchor_px` lands on, from
    /// where the zoom is heading (the end of a running ease, else the current).
    fn zoom_by_target(
        &self,
        factor: f32,
        anchor_px: [f32; 2],
        viewport_px: [f32; 2],
        img_px: [f32; 2],
    ) -> (f32, [f32; 2]) {
        let fit = fit_scale(img_px[0], img_px[1], viewport_px[0], viewport_px[1]);
        let (cur_scale, cur_pan) = self.zoom_destination(fit);
        let min_scale = (fit * 0.10).clamp(MIN_ZOOM, fit.min(MAX_ZOOM));
        let next_scale = (cur_scale * factor).clamp(min_scale, MAX_ZOOM);
        let ratio = next_scale / cur_scale.max(1e-6);
        let rel_x = anchor_px[0] - viewport_px[0] * 0.5;
        let rel_y = anchor_px[1] - viewport_px[1] * 0.5;
        let pan = [
            rel_x - (rel_x - cur_pan[0]) * ratio,
            rel_y - (rel_y - cur_pan[1]) * ratio,
        ];
        (next_scale, clamp_pan(pan, next_scale, img_px[0], img_px[1], viewport_px[0], viewport_px[1]))
    }

    /// Concrete `(scale, pan)` of the current zoom (a running ease's end).
    fn zoom_destination(&self, fit: f32) -> (f32, [f32; 2]) {
        if let Some(a) = self.zoom_anim {
            return (a.to_scale, a.to_pan);
        }
        match self.zoom {
            ZoomMode::Fit => (fit, [0.0, 0.0]),
            ZoomMode::Custom { scale, pan } => (scale, pan),
        }
    }

    /// Whether the zoom is (or is heading to) Fit.
    fn heading_to_fit(&self) -> bool {
        self.zoom_anim.map_or(self.zoom == ZoomMode::Fit, |a| a.to_fit)
    }

    /// Eases from the displayed zoom to `(to_scale, to_pan)` over [`ZOOM_ANIM_SECS`].
    fn start_zoom_anim(
        &mut self,
        to_scale: f32,
        to_pan: [f32; 2],
        to_fit: bool,
        viewport_px: [f32; 2],
        img_px: [f32; 2],
        now: Instant,
    ) {
        let fit = fit_scale(img_px[0], img_px[1], viewport_px[0], viewport_px[1]);
        let (from_scale, from_pan) = match self.zoom {
            ZoomMode::Fit => (fit, [0.0, 0.0]),
            ZoomMode::Custom { scale, pan } => (scale, pan),
        };
        if (from_scale - to_scale).abs() < 1e-5 && from_pan == to_pan {
            self.zoom_anim = None;
            self.zoom = if to_fit { ZoomMode::Fit } else { ZoomMode::Custom { scale: to_scale, pan: to_pan } };
            self.dirty = true;
            return;
        }
        self.zoom_anim = Some(ZoomAnim {
            from_scale,
            from_pan,
            to_scale,
            to_pan,
            to_fit,
            start: now,
            secs: ZOOM_ANIM_SECS,
        });
        self.zoom = ZoomMode::Custom { scale: from_scale, pan: from_pan };
        self.dirty = true;
    }

    /// Eased [`Self::zoom_by`] for discrete steps (`⌘+` / `⌘−`): successive
    /// steps accumulate from where the ease is heading.
    pub fn animate_zoom_by(
        &mut self,
        factor: f32,
        anchor_px: [f32; 2],
        viewport_px: [f32; 2],
        img_px: [f32; 2],
        now: Instant,
    ) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let (scale, pan) = self.zoom_by_target(factor, anchor_px, viewport_px, img_px);
        self.start_zoom_anim(scale, pan, false, viewport_px, img_px, now);
    }

    /// Eased fit (`⌘0`, inspector, double-click out of a zoom).
    pub fn animate_fit(&mut self, viewport_px: [f32; 2], img_px: [f32; 2], now: Instant) {
        let fit = fit_scale(img_px[0], img_px[1], viewport_px[0], viewport_px[1]);
        self.start_zoom_anim(fit, [0.0, 0.0], true, viewport_px, img_px, now);
    }

    /// Eased 100 % about `anchor_px`.
    pub fn animate_actual(&mut self, anchor_px: [f32; 2], viewport_px: [f32; 2], img_px: [f32; 2], now: Instant) {
        let fit = fit_scale(img_px[0], img_px[1], viewport_px[0], viewport_px[1]);
        let (scale, pan) = self.actual_target(fit, anchor_px, viewport_px, img_px);
        self.start_zoom_anim(scale, pan, false, viewport_px, img_px, now);
    }

    /// Eased exact 100 %, centred (menu "Actual Size" / ⌘1): unlike the toggle
    /// it never picks 200 % and always re-centres, matching [`Self::set_actual`].
    pub fn animate_actual_size(&mut self, viewport_px: [f32; 2], img_px: [f32; 2], now: Instant) {
        self.start_zoom_anim(1.0f32.clamp(MIN_ZOOM, MAX_ZOOM), [0.0, 0.0], false, viewport_px, img_px, now);
    }

    fn actual_target(&self, fit: f32, anchor_px: [f32; 2], viewport_px: [f32; 2], img_px: [f32; 2]) -> (f32, [f32; 2]) {
        let target = (if (fit - 1.0).abs() > 0.01 { 1.0f32 } else { 2.0 }).clamp(MIN_ZOOM, MAX_ZOOM);
        let (cur_scale, cur_pan) = self.zoom_destination(fit);
        let ratio = target / cur_scale.max(1e-6);
        let rel_x = anchor_px[0] - viewport_px[0] * 0.5;
        let rel_y = anchor_px[1] - viewport_px[1] * 0.5;
        let pan = [rel_x - (rel_x - cur_pan[0]) * ratio, rel_y - (rel_y - cur_pan[1]) * ratio];
        (target, clamp_pan(pan, target, img_px[0], img_px[1], viewport_px[0], viewport_px[1]))
    }

    /// Eased fit ↔ 100 % at `anchor_px` (double-click, smart-zoom tap, `Z`).
    pub fn animate_toggle_fit_or_actual(
        &mut self,
        anchor_px: [f32; 2],
        viewport_px: [f32; 2],
        img_px: [f32; 2],
        now: Instant,
    ) {
        if self.heading_to_fit() {
            self.animate_actual(anchor_px, viewport_px, img_px, now);
        } else {
            self.animate_fit(viewport_px, img_px, now);
        }
    }

    /// Whether a zoom ease is running (the caller keeps repainting).
    pub fn is_zoom_animating(&self) -> bool {
        self.zoom_anim.is_some()
    }

    /// Advances a running zoom ease to `now`; `true` while more frames are needed.
    pub fn tick_zoom(&mut self, now: Instant) -> bool {
        let Some(a) = self.zoom_anim else { return false };
        let (pan, scale, done) = a.at(now);
        if done {
            self.zoom_anim = None;
            self.zoom = if a.to_fit { ZoomMode::Fit } else { ZoomMode::Custom { scale, pan } };
        } else {
            self.zoom = ZoomMode::Custom { scale, pan };
        }
        self.dirty = true;
        !done
    }

    /// Pans the zoomed image by `delta_px` (in physical pixels).
    pub fn pan_by(&mut self, delta_px: [f32; 2], viewport_px: [f32; 2], img_px: [f32; 2]) {
        self.zoom_anim = None;
        let ZoomMode::Custom { scale, pan } = self.zoom else { return };
        let next_pan = clamp_pan(
            [pan[0] + delta_px[0], pan[1] + delta_px[1]],
            scale,
            img_px[0],
            img_px[1],
            viewport_px[0],
            viewport_px[1],
        );
        if next_pan != pan {
            self.zoom = ZoomMode::Custom { scale, pan: next_pan };
            self.dirty = true;
        }
    }

    /// Destination rectangle `[x, y, w, h]` in physical viewport pixels for an
    /// image of `img_size` (`[width, height]`) inside `viewport_size` (`[width, height]`)
    /// under the current zoom/pan mode.
    pub fn canvas_image_rect(&self, viewport_size: [f32; 2], img_size: [f32; 2]) -> [f32; 4] {
        image_rect(img_size[0], img_size[1], viewport_size[0], viewport_size[1], self.zoom)
    }

    /// Returns the currently visible portion of the image in normalized image
    /// coordinates `[min_x, min_y, width, height]` (`0.0..=1.0`), for the
    /// Capture One–style Navigator overlay.
    pub fn visible_normalized_rect(&self, viewport_px: [f32; 2], img_px: [f32; 2]) -> [f32; 4] {
        let [ix, iy, iw, ih] = image_rect(img_px[0], img_px[1], viewport_px[0], viewport_px[1], self.zoom);
        if iw <= 0.0 || ih <= 0.0 || viewport_px[0] <= 0.0 || viewport_px[1] <= 0.0 {
            return [0.0, 0.0, 1.0, 1.0];
        }
        let x0 = (-ix / iw).clamp(0.0, 1.0);
        let y0 = (-iy / ih).clamp(0.0, 1.0);
        let x1 = ((viewport_px[0] - ix) / iw).clamp(x0, 1.0);
        let y1 = ((viewport_px[1] - iy) / ih).clamp(y0, 1.0);
        [x0, y0, (x1 - x0).clamp(0.0, 1.0), (y1 - y0).clamp(0.0, 1.0)]
    }

    /// Centres the zoomed viewport on normalized image point `center` (`0..=1`).
    pub fn pan_to_normalized(&mut self, center: [f32; 2], viewport_px: [f32; 2], img_px: [f32; 2]) {
        self.zoom_anim = None;
        let ZoomMode::Custom { scale, pan } = self.zoom else { return };
        let cx = center[0].clamp(0.0, 1.0);
        let cy = center[1].clamp(0.0, 1.0);
        let raw_pan = [(0.5 - cx) * img_px[0] * scale, (0.5 - cy) * img_px[1] * scale];
        let clamped = clamp_pan(raw_pan, scale, img_px[0], img_px[1], viewport_px[0], viewport_px[1]);
        if clamped != pan {
            self.zoom = ZoomMode::Custom { scale, pan: clamped };
            self.dirty = true;
        }
    }

    /// Toggles between Fit and 100% (1:1) centred around `anchor_px`
    /// (or 200% when Fit scale is already within 1% of 1:1).
    pub fn toggle_fit_or_actual(&mut self, anchor_px: [f32; 2], viewport_px: [f32; 2], img_px: [f32; 2]) {
        match self.zoom {
            ZoomMode::Fit => {
                let fit = fit_scale(img_px[0], img_px[1], viewport_px[0], viewport_px[1]);
                let target =
                    (if (fit - 1.0).abs() > 0.01 { 1.0f32 } else { 2.0 }).clamp(MIN_ZOOM, MAX_ZOOM);
                let ratio = target / fit.max(1e-6);
                let rel_x = anchor_px[0] - viewport_px[0] * 0.5;
                let rel_y = anchor_px[1] - viewport_px[1] * 0.5;
                let pan = [rel_x * (1.0 - ratio), rel_y * (1.0 - ratio)];
                let clamped = clamp_pan(pan, target, img_px[0], img_px[1], viewport_px[0], viewport_px[1]);
                self.zoom = ZoomMode::Custom { scale: target, pan: clamped };
                self.dirty = true;
            }
            ZoomMode::Custom { .. } => self.set_fit(),
        }
    }

    /// Builds a snapshot of the current state without marking clean or publishing.
    pub fn view(&self) -> ViewerView {
        ViewerView {
            items: Arc::clone(&self.items),
            current: self.current,
            multi_items: Arc::clone(&self.multi_items),
            multi_edited_ids: Arc::clone(&self.multi_edited_ids),
            multi_scroll_px: self.multi_scroll_px,
            multi_pad_top_px: self.multi_pad_top_px,
            multi_pad_bottom_px: self.multi_pad_bottom_px,
            multi_pad_side_px: self.multi_pad_side_px,
            multi_gap_px: self.multi_gap_px,
            multi_min_cell_px: self.multi_min_cell_px,
            zoom: self.zoom,
            direction: self.direction,
            video_source: self.video_source.clone(),
            log_profile: self.log_profile,
            recipe: self.recipe.clone(),
            crop_editing: self.crop_editing,
            wb_dragging: self.wb_dragging,
            compare: self.compare,
            background: self.background,
            want_histogram: self.want_histogram,
            diagnostics: self.diagnostics,
            pointer_uv: self.pointer_uv,
            magnifier: self.magnifier,
            active_layer_index: self.active_layer_index,
            mask_overlay_layer: self.mask_overlay_layer,
            mask_overlay_style: self.mask_overlay_style,
            mask_overlay_alpha_pct: self.mask_overlay_alpha_pct,
            lut_resolver: self.lut_resolver.clone(),
            lut_resolver_serial: self.lut_resolver_serial,
            external_masks: self.external_masks.clone(),
            external_masks_serial: self.external_masks_serial,
            serial: self.serial,
        }
    }

    /// Builds a new [`ViewerView`] if dirty, clearing `dirty` and bumping `serial`
    /// without writing into [`ViewSlot`] yet so the caller can commit atomically.
    pub fn stage_view(&mut self) -> Option<Arc<ViewerView>> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        self.serial += 1;
        Some(Arc::new(self.view()))
    }

    /// Publishes the latest snapshot to the render thread if anything changed.
    pub fn publish(&mut self) -> bool {
        let Some(view) = self.stage_view() else {
            return false;
        };
        self.slot.publish(view);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const VP: [f32; 2] = [1000.0, 800.0];
    const IMG: [f32; 2] = [6000.0, 4000.0];

    fn point_under(m: &ViewerModel, anchor: [f32; 2]) -> [f32; 2] {
        let [x, y, w, h] = m.canvas_image_rect(VP, IMG);
        [(anchor[0] - x) / w, (anchor[1] - y) / h]
    }

    #[test]
    fn toggle_animates_fit_to_actual_keeping_the_anchor_then_back_to_fit() {
        let mut m = ViewerModel::new();
        let t0 = Instant::now();
        let anchor = [620.0, 330.0];
        let before = point_under(&m, anchor);
        m.animate_toggle_fit_or_actual(anchor, VP, IMG, t0);
        assert!(m.is_zoom_animating());
        // Nothing has moved at t = 0; the zoom stays in Fit's geometry.
        assert!((point_under(&m, anchor)[0] - before[0]).abs() < 1e-4);
        let mut last_scale: f32 = 0.0;
        for ms in [16u64, 50, 100, 150, 190] {
            assert!(m.tick_zoom(t0 + Duration::from_millis(ms)));
            let ZoomMode::Custom { scale, .. } = m.zoom() else { panic!("mid-flight is Custom") };
            assert!(scale > last_scale.max(fit_scale(IMG[0], IMG[1], VP[0], VP[1]) - 1e-6));
            last_scale = scale;
            let now_under = point_under(&m, anchor);
            assert!(
                (now_under[0] - before[0]).abs() < 2e-3 && (now_under[1] - before[1]).abs() < 2e-3,
                "anchor drifted at {ms} ms: {now_under:?} vs {before:?}"
            );
        }
        assert!(!m.tick_zoom(t0 + Duration::from_millis(250)));
        assert!(!m.is_zoom_animating());
        let ZoomMode::Custom { scale, .. } = m.zoom() else { panic!("100 %") };
        assert_eq!(scale, 1.0);

        // Back out: lands on Fit exactly, not an approximation of it.
        m.animate_toggle_fit_or_actual(anchor, VP, IMG, t0);
        m.tick_zoom(t0 + Duration::from_millis(100));
        assert!(m.is_zoom_animating());
        m.tick_zoom(t0 + Duration::from_millis(400));
        assert_eq!(m.zoom(), ZoomMode::Fit);
    }

    #[test]
    fn repeated_zoom_steps_accumulate_and_pinch_cancels_the_ease() {
        let mut m = ViewerModel::new();
        let t0 = Instant::now();
        let c = [VP[0] * 0.5, VP[1] * 0.5];
        m.animate_zoom_by(1.25, c, VP, IMG, t0);
        m.animate_zoom_by(1.25, c, VP, IMG, t0 + Duration::from_millis(30));
        let fit = fit_scale(IMG[0], IMG[1], VP[0], VP[1]);
        m.tick_zoom(t0 + Duration::from_secs(2));
        let ZoomMode::Custom { scale, .. } = m.zoom() else { panic!() };
        assert!((scale - fit * 1.25 * 1.25).abs() < 1e-4, "{scale} vs {}", fit * 1.5625);

        m.animate_zoom_by(1.25, c, VP, IMG, t0);
        assert!(m.is_zoom_animating());
        m.zoom_by(1.01, c, VP, IMG);
        assert!(!m.is_zoom_animating(), "pinch / wheel zoom is immediate and wins");
    }

    #[test]
    fn zoom_anim_endpoints_and_monotonic_scale() {
        let t0 = Instant::now();
        let a = ZoomAnim {
            from_scale: 0.2,
            from_pan: [0.0, 0.0],
            to_scale: 1.0,
            to_pan: [-100.0, 40.0],
            to_fit: false,
            start: t0,
            secs: 0.2,
        };
        assert_eq!(a.at(t0), ([0.0, 0.0], 0.2, false));
        assert_eq!(a.at(t0 + Duration::from_millis(200)), ([-100.0, 40.0], 1.0, true));
        let mut prev = 0.2;
        for ms in (10..200).step_by(10) {
            let (_, s, done) = a.at(t0 + Duration::from_millis(ms));
            assert!(!done && s > prev && s < 1.0);
            prev = s;
        }
    }

    fn items(n: i64) -> Arc<Vec<ViewerItem>> {
        Arc::new(
            (0..n)
                .map(|id| ViewerItem {
                    id,
                    path: PathBuf::from(format!("{id}.jpg")),
                    kind: MediaKind::Image,
                    orientation: None,
                })
                .collect(),
        )
    }

    #[test]
    fn fit_rect_preserves_aspect_and_centres() {
        // Landscape 3:2 image inside 1000×800 viewport -> 1000×666.67 centred vertically.
        let r = image_rect(3000.0, 2000.0, 1000.0, 800.0, ZoomMode::Fit);
        assert!((r[0] - 0.0).abs() < 1e-3);
        assert!((r[2] - 1000.0).abs() < 1e-3);
        assert!((r[3] - 666.6667).abs() < 1e-2);
        assert!((r[1] - (800.0 - r[3]) * 0.5).abs() < 1e-3);

        // Portrait 2:3 image inside 1000×800 viewport -> 533.33×800 centred horizontally.
        let r = image_rect(2000.0, 3000.0, 1000.0, 800.0, ZoomMode::Fit);
        assert!((r[1] - 0.0).abs() < 1e-3);
        assert!((r[3] - 800.0).abs() < 1e-3);
        assert!((r[2] - 533.3333).abs() < 1e-2);
        assert!((r[0] - (1000.0 - r[2]) * 0.5).abs() < 1e-3);
    }

    #[test]
    fn zoom_keeps_anchor_stationary_and_clamps_pan() {
        let mut m = ViewerModel::new();
        m.set_items(items(3));
        m.set_current(Some(0));
        let vp = [1000.0, 800.0];
        let img = [3000.0, 2000.0];
        let anchor = [750.0, 400.0];
        let before = image_rect(img[0], img[1], vp[0], vp[1], m.zoom());
        let uv_before = [(anchor[0] - before[0]) / before[2], (anchor[1] - before[1]) / before[3]];

        m.zoom_by(3.0, anchor, vp, img);
        let after = image_rect(img[0], img[1], vp[0], vp[1], m.zoom());
        let uv_after = [(anchor[0] - after[0]) / after[2], (anchor[1] - after[1]) / after[3]];
        assert!((uv_before[0] - uv_after[0]).abs() < 1e-3);
        assert!((uv_before[1] - uv_after[1]).abs() < 1e-3);

        // Extreme pan clamps to image edges.
        m.pan_by([100_000.0, -100_000.0], vp, img);
        let clamped = image_rect(img[0], img[1], vp[0], vp[1], m.zoom());
        assert!(clamped[0] <= 0.5 && clamped[1] + clamped[3] >= vp[1] - 0.5);
    }

    #[test]
    fn stepping_tracks_direction_and_resets_zoom() {
        let mut m = ViewerModel::new();
        m.set_items(items(5));
        assert!(m.set_current(Some(2)));
        m.set_actual(1.0);
        assert!(m.step(-1));
        assert_eq!(m.current(), Some(1));
        assert_eq!(m.zoom(), ZoomMode::Fit);
        assert!(m.publish());
        let v = m.view_slot().latest().unwrap();
        assert_eq!(v.direction, -1);
        assert_eq!(v.current_item().unwrap().id, 1);
    }

    #[test]
    fn compare_background_and_histogram_slot() {
        let mut m = ViewerModel::new();
        assert_eq!(m.compare(), CompareMode::Off);
        assert_eq!(m.background(), ViewerBackground::Dark);
        assert!(!m.want_histogram());

        m.toggle_compare();
        assert_eq!(m.compare(), CompareMode::Before);
        m.toggle_compare();
        assert_eq!(m.compare(), CompareMode::Off);

        m.set_compare(CompareMode::Split { position: 0.01 });
        assert_eq!(m.compare(), CompareMode::Split { position: MIN_COMPARE_SPLIT });
        m.set_compare(CompareMode::Split { position: 0.99 });
        assert_eq!(m.compare(), CompareMode::Split { position: MAX_COMPARE_SPLIT });
        m.set_compare(CompareMode::Split { position: f32::NAN });
        assert_eq!(m.compare(), CompareMode::Split { position: 0.5 });

        m.toggle_compare();
        assert_eq!(m.compare(), CompareMode::Off);

        m.set_background(ViewerBackground::MidGrey);
        assert_eq!(m.background().linear_rgba(), [0.18, 0.18, 0.18, 1.0]);
        assert_eq!(ViewerBackground::Black.linear_rgba(), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(ViewerBackground::Dark.linear_rgba(), [0.008, 0.008, 0.009, 1.0]);
        assert_eq!(ViewerBackground::White.linear_rgba(), [0.85, 0.85, 0.85, 1.0]);

        m.set_want_histogram(true);
        assert!(m.want_histogram());
        assert!(m.publish());
        let v = m.view_slot().latest().unwrap();
        assert_eq!(v.background, ViewerBackground::MidGrey);
        assert_eq!(v.compare, CompareMode::Off);
        assert!(v.want_histogram);

        let slot = HistogramSlot::new();
        assert!(slot.latest().is_none());
        let h = Arc::new(mirume_develop::Histogram::default());
        slot.set(Arc::clone(&h));
        assert!(Arc::ptr_eq(&slot.latest().unwrap(), &h));
        slot.set(None);
        assert!(slot.latest().is_none());
        slot.set(Some(Arc::clone(&h)));
        assert!(Arc::ptr_eq(&slot.latest().unwrap(), &h));
    }

    #[test]
    fn canvas_image_rect_crop_editing_and_toggle_fit_or_actual_scales() {
        let mut m = ViewerModel::new();
        m.set_items(items(1));
        m.set_current(Some(0));

        // 1) High-res image (fit = 0.333 < 0.99): toggle_fit_or_actual targets 1.0 (100% 1:1).
        let vp = [1000.0, 800.0];
        let large_img = [3000.0, 2000.0];
        assert_eq!(m.canvas_image_rect(vp, large_img), image_rect(3000.0, 2000.0, 1000.0, 800.0, ZoomMode::Fit));
        m.toggle_fit_or_actual([500.0, 400.0], vp, large_img);
        assert_eq!(m.zoom(), ZoomMode::Custom { scale: 1.0, pan: [0.0, 0.0] });
        m.toggle_fit_or_actual([500.0, 400.0], vp, large_img);
        assert_eq!(m.zoom(), ZoomMode::Fit);

        // 2) Small image (fit = 2.0 > 1.01): toggle_fit_or_actual still targets 1.0 (100% 1:1), not 4.0 or Fit.
        let small_img = [500.0, 400.0];
        m.toggle_fit_or_actual([500.0, 400.0], vp, small_img);
        assert_eq!(m.zoom(), ZoomMode::Custom { scale: 1.0, pan: [0.0, 0.0] });
        m.toggle_fit_or_actual([500.0, 400.0], vp, small_img);
        assert_eq!(m.zoom(), ZoomMode::Fit);

        // 3) Exact 1:1 image (fit = 1.0 within 0.99..=1.01): toggle_fit_or_actual targets 2.0 (200%).
        let exact_img = [1000.0, 800.0];
        m.toggle_fit_or_actual([500.0, 400.0], vp, exact_img);
        assert_eq!(m.zoom(), ZoomMode::Custom { scale: 2.0, pan: [0.0, 0.0] });

        // 4) crop_editing state & AsShotWbSlot publish cleanly.
        assert!(!m.crop_editing());
        m.set_crop_editing(true);
        assert!(m.crop_editing());
        assert!(m.publish());
        assert!(m.view_slot().latest().unwrap().crop_editing);

        let wb_slot = AsShotWbSlot::new();
        assert_eq!(wb_slot.get(), None);
        wb_slot.set(Some((5400.0, -6.5)));
        assert_eq!(wb_slot.get(), Some((5400.0, -6.5)));
        assert_eq!(wb_slot.latest(), Some((5400.0, -6.5)));
    }

    #[test]
    fn zoom_out_below_fit_scales_smoothly_and_resets_to_fit() {
        let mut m = ViewerModel::new();
        m.set_items(items(1));
        m.set_current(Some(0));
        let vp = [1000.0, 800.0];
        let img = [4000.0, 3000.0]; // fit_scale = 0.25
        let fit = fit_scale(img[0], img[1], vp[0], vp[1]);
        let anchor = [500.0, 400.0];

        // Zooming out from Fit must shrink smoothly below Fit instead of snapping back to Fit.
        m.zoom_by(0.5, anchor, vp, img);
        match m.zoom() {
            ZoomMode::Custom { scale, pan } => {
                assert!((scale - fit * 0.5).abs() < 1e-4, "expected 50% of fit, got {scale}");
                assert_eq!(pan, [0.0, 0.0]);
            }
            ZoomMode::Fit => panic!("zooming out from Fit must allow zoomed-out Custom scale"),
        }

        // Further zooming out reaches the 10%-of-fit floor (clamped above MIN_ZOOM = 0.01).
        for _ in 0..20 {
            m.zoom_by(0.5, anchor, vp, img);
        }
        let expected_floor = (fit * 0.10).max(MIN_ZOOM);
        match m.zoom() {
            ZoomMode::Custom { scale, pan } => {
                assert!((scale - expected_floor).abs() < 1e-4, "expected floor {expected_floor}, got {scale}");
                assert_eq!(pan, [0.0, 0.0]);
            }
            ZoomMode::Fit => panic!("must stay at zoomed-out floor"),
        }

        // Huge 100MP image in a compact pane can also zoom well below legacy 0.05 floor.
        let huge_img = [10_000.0, 8_000.0]; // fit_scale = 0.10 -> floor = 0.01
        m.set_fit();
        for _ in 0..20 {
            m.zoom_by(0.5, anchor, vp, huge_img);
        }
        match m.zoom() {
            ZoomMode::Custom { scale, .. } => {
                assert!((scale - MIN_ZOOM).abs() < 1e-4, "expected MIN_ZOOM {MIN_ZOOM}, got {scale}");
            }
            ZoomMode::Fit => panic!("huge image must zoom out to MIN_ZOOM"),
        }

        // Toggling zoom returns cleanly to Fit from any zoomed-out state.
        m.toggle_fit_or_actual(anchor, vp, img);
        assert_eq!(m.zoom(), ZoomMode::Fit);
    }

    #[test]
    fn rendition_key_separates_raw_and_companion_jpeg_with_same_id() {
        let raw = ViewerItem {
            id: 42,
            path: PathBuf::from("/photos/IMG_0042.CR3"),
            kind: MediaKind::Raw,
            orientation: Some(1),
        };
        let companion_jpg = ViewerItem {
            id: 42,
            path: PathBuf::from("/photos/IMG_0042.JPG"),
            kind: MediaKind::Image,
            orientation: Some(1),
        };
        let rotated_jpg = ViewerItem {
            id: 42,
            path: PathBuf::from("/photos/IMG_0042.JPG"),
            kind: MediaKind::Image,
            orientation: Some(6),
        };
        let same_path_diff_kind = ViewerItem {
            id: 42,
            path: PathBuf::from("/photos/IMG_0042.CR3"),
            kind: MediaKind::Image,
            orientation: Some(1),
        };

        let k_raw = raw.rendition_key();
        let k_jpg = companion_jpg.rendition_key();
        let k_rot = rotated_jpg.rendition_key();
        let k_kind = same_path_diff_kind.rendition_key();

        assert_eq!(k_raw, raw.clone().rendition_key());
        assert_ne!(k_raw, k_jpg);
        assert_ne!(k_jpg, k_rot);
        assert_ne!(k_raw, k_kind);
        assert_ne!(k_raw.hash64(), k_jpg.hash64());
        assert_ne!(k_jpg.hash64(), k_rot.hash64());
        assert_ne!(k_raw.hash64(), k_kind.hash64());
    }

    #[test]
    fn hero_transition_interpolates_rect_and_alpha_with_cubic_ease_out() {
        let from = [100.0, 200.0, 180.0, 120.0];
        let to = [0.0, 100.0, 1200.0, 800.0];

        // GridToViewer endpoints and midpoint (cubic ease-out at t = 0.5 -> e = 0.875).
        let (r0, a0) = interpolate_hero_transition(from, to, 0.0, true);
        assert_eq!(r0, from);
        assert!((a0 - 0.0).abs() < 1e-6);

        let (rmid, amid) = interpolate_hero_transition(from, to, 0.5, true);
        let e = 0.875_f32;
        assert!((amid - e).abs() < 1e-6);
        assert!((rmid[0] - (from[0] + (to[0] - from[0]) * e)).abs() < 1e-4);
        assert!((rmid[1] - (from[1] + (to[1] - from[1]) * e)).abs() < 1e-4);
        assert!((rmid[2] - (from[2] + (to[2] - from[2]) * e)).abs() < 1e-4);
        assert!((rmid[3] - (from[3] + (to[3] - from[3]) * e)).abs() < 1e-4);

        let (r1, a1) = interpolate_hero_transition(from, to, 1.0, true);
        assert_eq!(r1, to);
        assert!((a1 - 1.0).abs() < 1e-6);

        // ViewerToGrid reverses direction and fades backdrop 1.0 -> 0.0.
        let (v0, va0) = interpolate_hero_transition(from, to, 0.0, false);
        assert_eq!(v0, to);
        assert!((va0 - 1.0).abs() < 1e-6);

        let (vmid, vamid) = interpolate_hero_transition(from, to, 0.5, false);
        assert!((vamid - (1.0 - e)).abs() < 1e-6);
        assert!((vmid[2] - (to[2] + (from[2] - to[2]) * e)).abs() < 1e-4);

        let (v1, va1) = interpolate_hero_transition(from, to, 1.0, false);
        assert_eq!(v1, from);
        assert!((va1 - 0.0).abs() < 1e-6);

        // Clamps out-of-range / NaN inputs cleanly.
        let (rc, ac) = interpolate_hero_transition(from, to, 2.5, true);
        assert_eq!(rc, to);
        assert!((ac - 1.0).abs() < 1e-6);
        let (rnan, anan) = interpolate_hero_transition(from, to, f32::NAN, true);
        assert_eq!(rnan, to);
        assert!((anan - 1.0).abs() < 1e-6);
    }

    #[test]
    fn magnifier_request_state_publishes_and_validates() {
        let mut m = ViewerModel::new();
        assert_eq!(m.magnifier(), None);
        assert!(m.publish(), "initial ViewerModel starts dirty");
        assert!(!m.publish());

        let keystone = MagnifierRequest {
            norm_pos: [0.25, 0.75],
            center_px: [240.0, 180.0],
            radius_px: 64.0,
            zoom: 4.0,
            pixelated: false,
        };
        assert!(keystone.is_valid());
        m.set_magnifier(Some(keystone));
        assert_eq!(m.magnifier(), Some(keystone));
        assert!(m.publish());
        assert_eq!(m.view_slot().latest().unwrap().magnifier, Some(keystone));
        assert!(!m.publish(), "duplicate publish without changes must return false");

        // Re-setting identical value does not mark dirty.
        m.set_magnifier(Some(keystone));
        assert!(!m.publish());

        let eyedropper = MagnifierRequest {
            norm_pos: [0.5, 0.5],
            center_px: [300.0, 200.0],
            radius_px: 48.0,
            zoom: 6.0,
            pixelated: true,
        };
        assert!(eyedropper.is_valid());
        m.set_magnifier(Some(eyedropper));
        assert!(m.publish());
        assert_eq!(m.view_slot().latest().unwrap().magnifier, Some(eyedropper));

        m.set_magnifier(None);
        assert_eq!(m.magnifier(), None);
        assert!(m.publish());
        assert_eq!(m.view_slot().latest().unwrap().magnifier, None);

        // Invalid geometries are rejected by is_valid().
        assert!(!MagnifierRequest { radius_px: 0.5, ..keystone }.is_valid());
        assert!(!MagnifierRequest { zoom: 0.0, ..keystone }.is_valid());
        assert!(!MagnifierRequest { norm_pos: [f32::NAN, 0.5], ..keystone }.is_valid());
        assert!(!MagnifierRequest { center_px: [100.0, f32::INFINITY], ..keystone }.is_valid());
    }

    #[test]
    fn multi_grid_rects_layouts_and_centering() {
        // 0 items -> empty.
        let l0 = multi_grid_rects(0, [0.0, 0.0, 1000.0, 800.0], 10.0, 10.0, 10.0, 8.0, 180.0, 0.0);
        assert!(l0.cells.is_empty());
        assert_eq!((l0.cols, l0.rows), (0, 0));
        assert_eq!(l0.max_scroll, 0.0);

        // 1 item -> fills inner area.
        let l1 = multi_grid_rects(1, [20.0, 30.0, 1000.0, 800.0], 40.0, 20.0, 10.0, 8.0, 180.0, 0.0);
        assert_eq!((l1.cols, l1.rows), (1, 1));
        assert_eq!(l1.cells, vec![[30.0, 70.0, 980.0, 740.0]]);

        // 2 items: wide -> 2x1, tall -> 1x2.
        let l2w = multi_grid_rects(2, [0.0, 0.0, 1000.0, 800.0], 0.0, 0.0, 0.0, 10.0, 180.0, 0.0);
        assert_eq!((l2w.cols, l2w.rows), (2, 1));
        assert!((l2w.cells[0][2] - 495.0).abs() < 1e-3);
        assert!((l2w.cells[1][0] - 505.0).abs() < 1e-3);
        let l2t = multi_grid_rects(2, [0.0, 0.0, 600.0, 1000.0], 0.0, 0.0, 0.0, 10.0, 180.0, 0.0);
        assert_eq!((l2t.cols, l2t.rows), (1, 2));
        assert!((l2t.cells[1][1] - 505.0).abs() < 1e-3);

        // 3 items: ultrawide (>= 1.85) -> 3x1; normal -> 2x2 with 3rd tile centered horizontally.
        let l3w = multi_grid_rects(3, [0.0, 0.0, 1900.0, 1000.0], 0.0, 0.0, 0.0, 10.0, 180.0, 0.0);
        assert_eq!((l3w.cols, l3w.rows), (3, 1));
        let l3s = multi_grid_rects(3, [0.0, 0.0, 1000.0, 800.0], 0.0, 0.0, 0.0, 10.0, 180.0, 0.0);
        assert_eq!((l3s.cols, l3s.rows), (2, 2));
        assert!((l3s.cells[2][0] - (1000.0 - l3s.cells[2][2]) * 0.5).abs() < 1e-3);

        // 4 items -> 2x2.
        let l4 = multi_grid_rects(4, [0.0, 0.0, 1000.0, 800.0], 0.0, 0.0, 0.0, 10.0, 180.0, 0.0);
        assert_eq!((l4.cols, l4.rows), (2, 2));
        assert_eq!(l4.cells.len(), 4);

        // 5 items fitting in 1000x800 with min_cell=180 -> 3x2, row 2 centered.
        let l5 = multi_grid_rects(5, [0.0, 0.0, 1000.0, 800.0], 0.0, 0.0, 0.0, 10.0, 180.0, 0.0);
        assert_eq!((l5.cols, l5.rows), (3, 2));
        assert_eq!(l5.max_scroll, 0.0);
        let row2_left = l5.cells[3][0];
        let row2_right = l5.cells[4][0] + l5.cells[4][2];
        assert!(((row2_left + row2_right) * 0.5 - 500.0).abs() < 1e-2);

        // 20 items -> scrollable vertical grid; scroll is clamped to 0..=max_scroll.
        let l20 = multi_grid_rects(20, [0.0, 0.0, 1000.0, 600.0], 10.0, 10.0, 10.0, 10.0, 200.0, 0.0);
        assert_eq!(l20.cols, 4);
        assert_eq!(l20.rows, 5);
        assert!(l20.max_scroll > 0.0);
        let l20_scrolled = multi_grid_rects(
            20,
            [0.0, 0.0, 1000.0, 600.0],
            10.0,
            10.0,
            10.0,
            10.0,
            200.0,
            l20.max_scroll + 500.0,
        );
        assert!((l20.cells[0][1] - l20_scrolled.cells[0][1] - l20.max_scroll).abs() < 1e-2);
    }

    #[test]
    fn viewer_model_publishes_multi_image_state() {
        let mut m = ViewerModel::new();
        assert!(m.publish());
        assert!(!m.publish());

        let multi = items(3);
        m.set_multi_items(Arc::clone(&multi));
        m.set_multi_edited_ids(Arc::new(HashSet::from([1i64])));
        m.set_multi_layout_px(24.0, 20.0, 16.0, 14.0, 220.0);
        m.set_multi_scroll_px(42.5);
        assert!(m.publish());
        let v = m.view_slot().latest().unwrap();
        assert_eq!(v.multi_items.len(), 3);
        assert!(v.multi_edited_ids.contains(&1));
        assert_eq!(v.multi_pad_top_px, 24.0);
        assert_eq!(v.multi_pad_bottom_px, 20.0);
        assert_eq!(v.multi_pad_side_px, 16.0);
        assert_eq!(v.multi_gap_px, 14.0);
        assert_eq!(v.multi_min_cell_px, 220.0);
        assert_eq!(v.multi_scroll_px, 42.5);

        // Re-setting identical values does not mark dirty.
        m.set_multi_items(multi);
        m.set_multi_scroll_px(42.5);
        m.set_multi_layout_px(24.0, 20.0, 16.0, 14.0, 220.0);
        assert!(!m.publish());
    }
}

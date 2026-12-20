//! Single-image and video viewer (M1–M2): displays embedded RAW previews,
//! progressive full-res GPU RAW demosaic upgrades, and zero-copy hardware video
//! playback with display-only 3D LOG LUTs on the `Rgba16Float` surface.

pub mod loader;
pub mod model;
pub mod raw_loader;
pub mod render;

pub use loader::{
    FsPreviewProvider, LoadedPreview, LoaderOptions, LoaderStats, MemoryPreviews, PreviewLoader,
    PreviewProvider,
};
pub use model::{
    AsShotWbSlot, CompareMode, DevelopedThumbCapture, DevelopedThumbSlot, HistogramSlot,
    ImageSizeSlot, MAX_COMPARE_SPLIT, MAX_ZOOM,
    MIN_COMPARE_SPLIT, MIN_ZOOM, MULTI_GAP_PTS, MULTI_MIN_CELL_PTS, MULTI_PAD_BOTTOM_PTS,
    MULTI_PAD_SIDE_PTS, MULTI_PAD_TOP_PTS, MagnifierRequest, MonochromeSlot, MultiGridLayout,
    PAN_DRAG_STALE_SECS, PAN_INERTIA_DECAY_RATE, PAN_INERTIA_MAX_SPEED,
    PAN_INERTIA_MIN_LAUNCH_SPEED, PAN_INERTIA_STOP_SPEED, PAN_VELOCITY_EWMA_TAU, PointerSample,
    PointerSampleSlot, RenditionKey, ViewSlot, ViewerBackground, ViewerDiagnostics, ViewerItem,
    ViewerMaskOverlayStyle, ViewerModel, ViewerView, ZOOM_ANIM_SECS, ZoomMode, clamp_pan,
    ease_out_cubic, fit_scale, image_rect, interpolate_hero_transition, lerp_rect, loupe_rect,
    loupe_zoom, multi_grid_rects,
};
pub use raw_loader::{LoadedRaw, RawLoader, RawProvider, SandboxedRawProvider};
pub use render::{
    HeroTransitionParams, ThumbStandInProvider, TransitionOverride, ViewerColors, ViewerFrameStats,
    ViewerLayer, ViewerOptions, ViewerRenderer, ViewerViewportId,
};

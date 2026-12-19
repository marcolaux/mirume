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
    AsShotWbSlot, CompareMode, HistogramSlot, ImageSizeSlot, MAX_COMPARE_SPLIT, MAX_ZOOM, MonochromeSlot,
    MIN_COMPARE_SPLIT, MIN_ZOOM, MagnifierRequest, MultiGridLayout, PointerSample,
    PointerSampleSlot, RenditionKey, ViewSlot, ViewerBackground, ViewerDiagnostics, ViewerItem,
    ViewerMaskOverlayStyle, ViewerModel, ViewerView, ZoomMode, clamp_pan, ease_out_cubic, fit_scale, image_rect,
    interpolate_hero_transition, lerp_rect, loupe_rect, loupe_zoom, multi_grid_rects,
};
pub use raw_loader::{LoadedRaw, RawLoader, RawProvider, SandboxedRawProvider};
pub use render::{
    HeroTransitionParams, ThumbStandInProvider, TransitionOverride, ViewerColors, ViewerFrameStats,
    ViewerLayer, ViewerOptions, ViewerRenderer, ViewerViewportId,
};

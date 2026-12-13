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
    clamp_pan, fit_scale, image_rect, ViewSlot, ViewerItem, ViewerModel, ViewerView, ZoomMode,
    MAX_ZOOM, MIN_ZOOM,
};
pub use raw_loader::{RawLoader, RawProvider, SandboxedRawProvider};
pub use render::{ViewerColors, ViewerFrameStats, ViewerLayer, ViewerOptions, ViewerRenderer};

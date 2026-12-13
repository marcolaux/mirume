//! Single-image viewer (M1–M2): displays embedded RAW previews and still
//! images on the `Rgba16Float` surface with aspect-fit / zoom / pan and
//! asynchronous neighbouring-image prefetch.

pub mod loader;
pub mod model;
pub mod render;

pub use loader::{FsPreviewProvider, LoadedPreview, LoaderOptions, LoaderStats, MemoryPreviews, PreviewLoader, PreviewProvider};
pub use model::{MAX_ZOOM, MIN_ZOOM, ViewSlot, ViewerItem, ViewerModel, ViewerView, ZoomMode, clamp_pan, fit_scale, image_rect};
pub use render::{ViewerColors, ViewerFrameStats, ViewerLayer, ViewerOptions, ViewerRenderer};

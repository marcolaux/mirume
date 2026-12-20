//! Media helpers (M1–M2): bounded embedded-preview extraction, EXIF
//! orientation, thumbnail generation into `thumbs.sqlite`, and fast preview
//! decoding for `mirume-viewer`.
//!
//! Invariant 1: every source file is opened read-only through
//! [`mirume_fsio::SourceFs`]. The only bytes written are `thumbs.sqlite` (and
//! its WAL siblings) inside a folder allowed by [`mirume_fsio::write::WriteGate`].

pub(crate) mod container;
pub mod decode;
pub mod full_meta;
pub mod log_color;
pub mod log_detect;
#[cfg(target_os = "macos")]
mod mac;
pub mod orient;
pub mod pipeline;
pub mod preview;
pub mod still;
pub mod store;
pub mod viewport;
pub mod xmp;

pub use decode::{
    DecodedImage, DecoderScratch, EncodedThumbnail, GRID_JPEG_QUALITY, GRID_MAX_EDGE, MediaError, VIEWER_MAX_EDGE,
    load_preview, make_thumbnail,
};
pub use full_meta::{FullMetadata, MetadataEntry, MetadataGroup, MetadataReader};
pub use log_detect::{
    ClipColorEvidence, LogConfidence, LogDetection, LogDetectionOutcome, LogDetector, LogProfileOrigin, LumaFlatness,
    SonyClipMetadata, SonyGamma,
};
pub use pipeline::{ThumbJob, ThumbOptions, ThumbStats, generate_into_store, generate_into_store_with_progress};
pub use preview::{Container, EmbeddedJpeg, PreviewPurpose, PreviewSpan, ReadCost, extract_raw_preview};
pub use still::{LinearStill, StillColour, load_linear_still};
pub use store::{KnownThumbnail, StoreError, StoreResult, ThumbnailRecord, ThumbnailStore};
pub use viewport::{
    GeneratedThumb, PRIORITY_AHEAD, PRIORITY_VISIBLE, ViewportThumbHooks, ViewportThumbProgress,
    ViewportThumbRequest, ViewportThumbService, ViewportThumbUpdate,
};

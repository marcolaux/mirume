//! Media helpers (M1–M2): bounded embedded-preview extraction, EXIF
//! orientation, thumbnail generation into `thumbs.sqlite`, and fast preview
//! decoding for `mirume-viewer`.
//!
//! Invariant 1: every source file is opened read-only through
//! [`mirume_fsio::SourceFs`]. The only bytes written are `thumbs.sqlite` (and
//! its WAL siblings) inside a folder allowed by [`mirume_fsio::write::WriteGate`].

pub mod decode;
pub mod log_color;
#[cfg(target_os = "macos")]
mod mac;
pub mod orient;
pub mod pipeline;
pub mod preview;
pub mod store;
pub mod xmp;

pub use decode::{
    DecodedImage, DecoderScratch, EncodedThumbnail, GRID_JPEG_QUALITY, GRID_MAX_EDGE, MediaError, VIEWER_MAX_EDGE,
    load_preview, make_thumbnail,
};
pub use pipeline::{ThumbJob, ThumbOptions, ThumbStats, generate_into_store, generate_into_store_with_progress};
pub use preview::{Container, EmbeddedJpeg, PreviewPurpose, PreviewSpan, ReadCost, extract_raw_preview};
pub use store::{KnownThumbnail, StoreError, StoreResult, ThumbnailRecord, ThumbnailStore};

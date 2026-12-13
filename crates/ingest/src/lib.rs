//! Ingest: Pass A (listing) and Pass B (metadata), scheduled per volume.
//!
//! This crate knows nothing about the database (as in the Swift app, where
//! `MirumeIngest` and `MirumeDB` meet only through Core). It emits facts —
//! [`mirume_core::ObservedFile`] and [`mirume_core::FileMetadata`] — and the session writes them.
//! Every read goes through the read-only `SourceFs`.

pub mod card;
pub mod fixtures;
pub mod meta;
pub mod pass_a;
pub mod pass_b;
pub mod scheduler;

pub use card::{CAMERA_CARD_LAYOUTS, CameraCard};
pub use pass_a::{ListOptions, ListStats, list_root, list_root_cancellable};
pub use scheduler::{CancelToken, Scheduler, VolumeQueue, priority};

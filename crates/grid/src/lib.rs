//! The thumbnail grid (M1): the `spikes/grid` engine grown up.
//!
//! Two halves, so the logic is testable without a GPU and the GPU work can
//! run on the window's render thread:
//!
//! - **[`GridModel`]** (no GPU): the items in display order, the day-section
//!   [`Layout`] (or the filmstrip row), the scroll position with the sticky
//!   anchor that keeps the place through relayouts and re-deliveries,
//!   hit-testing, the [`Selection`] (single, range, toggle) and keyboard
//!   navigation ([`Nav`]). It publishes an immutable [`View`].
//! - **[`GridRenderer`]** (wgpu): draws a [`View`] in one instanced draw into
//!   the float surface, keeps a GPU thumbnail cache (one texture array of
//!   512² pages, cut per size class; least recently needed out first, never
//!   what is on screen), and runs loader threads that read through a
//!   [`ThumbnailSource`], decode, and upload themselves. [`GridLayer`] wraps
//!   it as a `mirume_gpu::Layer`.
//!
//! The grid does not know the database: it takes a slice of [`Item`]s and a
//! [`ThumbnailSource`]. [`SqliteThumbnails`] reads the spike's (and the Swift
//! grid tier's) `thumbs.sqlite`.

pub mod cache;
pub mod edited_thumb;
mod item;
pub mod layout;
mod loader;
mod model;
pub mod motion;
pub mod nav;
mod render;
pub mod selection;
mod source;

pub use edited_thumb::{
    EDITED_THUMB_JPEG_QUALITY, EDITED_THUMB_MAX_EDGE, EditedThumbJob, EditedThumbWorker,
    render_edited_thumbnail_jpeg, render_edited_thumbnail_jpeg_with_context,
};
pub use item::{Item, MediaKind, Run, SortOrder, day_number, day_runs, find, locate};
pub use layout::{CAPTION_STRIP, Hit, Layout, LayoutOptions, Mode, Params, Placed, Rect, Section, caption_fade, caption_height};
pub use loader::{Decoder, LoaderStats};
pub use model::{Anchor, CopyGroupRole, GridModel, PlaceAnchor, SCROLL_ANIM_SECS, View, ViewSlot};
pub use nav::Nav;
pub use render::{Colors, FrameStats, GridLayer, GridRenderer, GridViewportId, RenderOptions};
pub use selection::{Modifiers, Selection};
pub use source::{
    DualThumbnailSource, EditedThumbStore, MemoryThumbnails, SourceError, SqliteThumbnails,
    ThumbnailReader, ThumbnailSource,
};

//! Shared vocabulary for every Mirume crate.
//!
//! Nothing here touches the disk, the GPU or a window. The other crates meet
//! in these types.

pub mod command;
pub mod facts;
pub mod media;
pub mod path;
pub mod smart_album;
pub mod team;

pub use command::{CommandError, CommandId, CommandSpec, Key, Outcome, Registry, Scope, Shortcut, catalog, parse_line};
pub use facts::{FileMetadata, ObservedFile};
pub use media::MediaKind;
pub use path::NeutralPath;
pub use smart_album::ColorLabel;

//! Shared UI state, view-model snapshots, and actions for the Swift-parity
//! macOS egui chrome (`sidebar`, `grid_ui`, `inspector`, `inspector_tabs`,
//! `overlays`, `viewer_ui`, `workspace_ui`, `dialogs`, `chrome`).

mod actions;
mod frame;
mod types;
mod window_ui;

pub use actions::*;
pub use frame::*;
pub use types::*;
pub use window_ui::*;

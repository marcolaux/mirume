//! The egui widget layer of a window: chrome, menus, theme and localisation.
//!
//! The UI owns no pixels of the photo: the content layer under the chrome is
//! drawn by `mirume-gpu`'s render thread. The chrome reports where that
//! layer goes ([`chrome::Output::content`]).

pub mod chrome;
pub mod ctx_menu;
pub mod design;
pub mod dialogs;
pub mod grid_scrollbar;
pub mod grid_ui;
pub mod i18n;
pub mod icons;
pub mod inspector;
pub mod inspector_tabs;
pub mod layer_sliders;
pub mod lucide;
#[cfg(target_os = "macos")]
pub mod menu;
pub mod overlays;
pub mod shortcuts;
pub mod sidebar;
pub mod state;
pub mod status_strip;
pub mod theme;
pub mod trash_ui;
pub mod viewer_ui;
pub mod widgets;
pub mod workspace_ui;

pub use egui;

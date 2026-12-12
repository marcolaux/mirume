//! The egui widget layer of a window: chrome, menus, theme and localisation.
//!
//! The UI owns no pixels of the photo: the content layer under the chrome is
//! drawn by `mirume-gpu`'s render thread. The chrome reports where that
//! layer goes ([`chrome::Output::content`]).

pub mod chrome;
pub mod i18n;
#[cfg(target_os = "macos")]
pub mod menu;
pub mod shortcuts;
pub mod theme;

pub use egui;

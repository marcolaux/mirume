//! Mirume UI Design Language — tokens and cohesive native macOS components.
//!
//! See `docs/DESIGN-LANGUAGE.md` for principles, spacing grid, surface
//! hierarchy, and component guidelines.
//!
//! Key invariant (Color-Grading & Opaque Surface Guardrail):
//! Every bar, banner, card, and preferences surface composited over the
//! transparent macOS vibrancy window MUST use strictly opaque (`alpha = 255`)
//! colours produced via [`blend_over_opaque`] so desktop wallpaper or behind-
//! window OS content never bleeds through.

mod buttons;
mod inputs;
mod sheets;
mod toast;
mod tokens;

#[cfg(test)]
mod tests;

pub use crate::theme::lerp_color;

pub use buttons::*;
pub use inputs::*;
pub use sheets::*;
pub use toast::*;
pub use tokens::*;

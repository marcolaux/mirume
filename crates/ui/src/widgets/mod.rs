//! Refined macOS photography UI widgets: chrome buttons, floating segmented
//! pills, sidebar rows, Capture One–style precision sliders, collapsible
//! sections, RGB+Luma histogram, filter chips, star rating bar, and colour
//! label picker.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

mod buttons;
mod disclosure;
mod metadata;
mod sliders;

#[cfg(test)]
mod tests;

pub use buttons::*;
pub use disclosure::*;
pub use metadata::*;
pub use sliders::*;

fn hash_salt(id: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    id.hash(&mut h);
    h.finish()
}

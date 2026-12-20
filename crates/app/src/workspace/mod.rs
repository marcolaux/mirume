//! Per-library snapshot, sidebar folder tree, workspace tabs, scope/filter/sort
//! pipeline, selective recipe paste, XMP rating helper, and gated batch/resized export.

mod filter_sort;
mod pane_tree;
mod recipe_ops;
mod sidebar;
mod snapshot;

#[cfg(test)]
mod tests;

pub use filter_sort::{ItemPredicate, compute_visible_copy_rail_roles, filter_and_sort_items_multi};
#[cfg(test)]
pub use filter_sort::filter_and_sort_items;
pub use pane_tree::{PersistedWorkspace, SerializedPlaceAnchor, WorkspaceManager, WorkspaceTab};
#[cfg(test)]
pub use pane_tree::PaneNode;
pub use recipe_ops::{
    ExportItemSpec, ExportRequest, allow_and_register_export_dir, apply_selective_paste, compute_multi_exif_summary,
    compute_multi_tag_counts, run_export_job, to_viewer_bg, to_viewer_compare,
};
#[cfg(test)]
pub use sidebar::build_sidebar_data;
pub use snapshot::{
    ActiveProjectScope, LibrarySnapshot, TriagePatch, primary_immich_account, read_snapshot_with_exclusions,
    synthetic_virtual_copy_key,
};
#[cfg(test)]
pub use snapshot::{read_snapshot, read_snapshot_with_project};

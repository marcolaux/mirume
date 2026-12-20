//! Recursive Multi-Pane Workspace Tree (`WorkspaceTree`, `PaneNode`, `LeafTabBar`,
//! draggable split dividers, `SplitDropGeometry` drag-to-split overlays,
//! `TabTitleFormatter`, and Linked Grid <-> Viewer chain indicator).

mod render;
#[cfg(test)]
mod tests;
mod tree;

pub use render::{
    show_workspace_post_leaf_overlays, show_workspace_tree, show_workspace_tree_base, show_workspace_tree_with,
};
pub use tree::{
    DragKind, DropSizeLimits, DropTarget, DropZone, FormattedTabTitle, LeafView, SplitDropGeometry, TabTitleFormatter,
    WorkspaceDropTarget, active_tab_info_for_pane, adjacent_leaf, begin_pane_drag, clamp_split_ratio, collect_leaves,
    last_workspace_bounds, leaf_count, leaf_rects, leaves_showing_tab_strip, min_subtree_size,
    normalize_tab_insertion_index, pane_needs_drag_handle, point_hits_split_divider, point_hits_viewer_pane_controls,
    resolve_drop_target_for_tree, resolve_external_drop_target, set_split_ratio, split_leaf,
    viewer_top_right_reserved_width,
};

/// Minimum allowed split ratio for any split node (`WorkspaceTree.minRatio`).
pub const MIN_SPLIT_RATIO: f32 = 0.15;
/// Maximum allowed split ratio for any split node (`WorkspaceTree.maxRatio`).
pub const MAX_SPLIT_RATIO: f32 = 0.85;
/// Minimum width of a leaf pane in logical points.
pub const MIN_PANE_WIDTH: f32 = 280.0;
/// Minimum height of a leaf pane in logical points.
pub const MIN_PANE_HEIGHT: f32 = 220.0;
/// Height of a per-leaf `LeafTabBar` strip (including its 1 px bottom hairline).
pub const LEAF_TAB_BAR_HEIGHT: f32 = 29.0;
/// Hit target width/height for split resize dividers.
pub const DIVIDER_HIT_BAND: f32 = 8.0;

const MIN_TAB_PILL_WIDTH: f32 = 100.0;
const MAX_TAB_PILL_WIDTH: f32 = 200.0;
const TAB_PILL_HEIGHT: f32 = 22.0;
const TAB_PILL_GAP: f32 = 2.0;

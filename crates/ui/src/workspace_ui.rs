//! Recursive Multi-Pane Workspace Tree (`WorkspaceTree`, `PaneNode`, `LeafTabBar`,
//! draggable split dividers, `SplitDropGeometry` drag-to-split overlays,
//! `TabTitleFormatter`, and Linked Grid <-> Viewer chain indicator).

use std::collections::{HashMap, HashSet};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Layout, Order, Pos2, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};

use crate::icons::{self, Icon};
use crate::state::{
    Action, FocusDirection, Frame, Output, PaneContentKind, PaneGpuViewport, RatingFilter, SidebarData, SidebarScope,
    WindowUi, WorkspaceLeafTab, WorkspaceNodeUi, WorkspaceSplitAxis, WorkspaceTreeUi,
};
use crate::theme::{self, Palette, SurroundScheme, semibold};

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

// ============================================================================
// 1. Pure WorkspaceTree Layout, Queries & Mutations
// ============================================================================

/// Clamps a split ratio to `[0.15, 0.85]`, mapping `NaN` / non-finite to `0.5`.
#[inline]
pub fn clamp_split_ratio(ratio: f32) -> f32 {
    if !ratio.is_finite() { 0.5 } else { ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO) }
}

/// Borrowed view of a single leaf node in tree order.
#[derive(Clone, Copy, Debug)]
pub struct LeafView<'a> {
    pub pane_id: u64,
    pub tabs: &'a [WorkspaceLeafTab],
    pub active_tab_id: u64,
    pub linked_peer: Option<u64>,
}

/// Collects every leaf pane in left-to-right, top-to-bottom tree order.
pub fn collect_leaves(root: &WorkspaceNodeUi) -> Vec<LeafView<'_>> {
    let mut out = Vec::new();
    collect_leaves_rec(root, &mut out);
    out
}

fn collect_leaves_rec<'a>(node: &'a WorkspaceNodeUi, out: &mut Vec<LeafView<'a>>) {
    match node {
        WorkspaceNodeUi::Leaf { pane_id, tabs, active_tab_id, linked_peer } => {
            out.push(LeafView { pane_id: *pane_id, tabs, active_tab_id: *active_tab_id, linked_peer: *linked_peer });
        }
        WorkspaceNodeUi::Split { first, second, .. } => {
            collect_leaves_rec(first, out);
            collect_leaves_rec(second, out);
        }
    }
}

/// Total number of leaf panes in `root`.
pub fn leaf_count(root: &WorkspaceNodeUi) -> usize {
    match root {
        WorkspaceNodeUi::Leaf { .. } => 1,
        WorkspaceNodeUi::Split { first, second, .. } => leaf_count(first) + leaf_count(second),
    }
}

/// Computes the minimum `(width, height)` required by a subtree to keep every
/// leaf at least `280 × 220 pt`.
pub fn min_subtree_size(node: &WorkspaceNodeUi) -> Vec2 {
    match node {
        WorkspaceNodeUi::Leaf { .. } => Vec2::new(MIN_PANE_WIDTH, MIN_PANE_HEIGHT),
        WorkspaceNodeUi::Split { axis, first, second, .. } => {
            let a = min_subtree_size(first);
            let b = min_subtree_size(second);
            match axis {
                WorkspaceSplitAxis::Horizontal => Vec2::new(a.x + b.x, a.y.max(b.y)),
                WorkspaceSplitAxis::Vertical => Vec2::new(a.x.max(b.x), a.y + b.y),
            }
        }
    }
}

/// Computes the exact rectangle of every leaf pane inside `bounds`.
///
/// Split ratios are clamped to `[0.15, 0.85]` (`NaN` -> `0.5`). Whenever `bounds`
/// is large enough to satisfy the subtree's `280 × 220 pt` minimum pane dimensions,
/// each split's first/second extents are additionally clamped so no pane drops
/// below `280 × 220 pt`.
pub fn leaf_rects(root: &WorkspaceNodeUi, bounds: Rect) -> HashMap<u64, Rect> {
    let mut map = HashMap::new();
    lay_out_rec(root, bounds, &mut map);
    map
}

fn split_rects(axis: WorkspaceSplitAxis, ratio: f32, first: &WorkspaceNodeUi, second: &WorkspaceNodeUi, rect: Rect) -> (Rect, Rect) {
    let r = clamp_split_ratio(ratio);
    let min_first = min_subtree_size(first);
    let min_second = min_subtree_size(second);
    match axis {
        WorkspaceSplitAxis::Horizontal => {
            let mut w = rect.width() * r;
            if rect.width() >= min_first.x + min_second.x {
                w = w.clamp(min_first.x, (rect.width() - min_second.x).max(min_first.x));
            }
            let first_rect = Rect::from_min_max(rect.min, Pos2::new(rect.min.x + w, rect.max.y));
            let second_rect = Rect::from_min_max(Pos2::new(rect.min.x + w, rect.min.y), rect.max);
            (first_rect, second_rect)
        }
        WorkspaceSplitAxis::Vertical => {
            let mut h = rect.height() * r;
            if rect.height() >= min_first.y + min_second.y {
                h = h.clamp(min_first.y, (rect.height() - min_second.y).max(min_first.y));
            }
            let first_rect = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.min.y + h));
            let second_rect = Rect::from_min_max(Pos2::new(rect.min.x, rect.min.y + h), rect.max);
            (first_rect, second_rect)
        }
    }
}

fn lay_out_rec(node: &WorkspaceNodeUi, rect: Rect, out: &mut HashMap<u64, Rect>) {
    match node {
        WorkspaceNodeUi::Leaf { pane_id, .. } => {
            out.insert(*pane_id, rect);
        }
        WorkspaceNodeUi::Split { axis, ratio, first, second, .. } => {
            let (first_rect, second_rect) = split_rects(*axis, *ratio, first, second, rect);
            lay_out_rec(first, first_rect, out);
            lay_out_rec(second, second_rect, out);
        }
    }
}

/// Returns the set of `pane_id`s that should display their `29 pt` `LeafTabBar`.
///
/// Parity with Swift `WorkspaceTree.leavesShowingTabStrip()`:
/// - If every leaf has `<= 1` tab, hide all tab strips (empty set).
/// - Otherwise show the tab strip on every multi-tab leaf AND every row-aligned
///   peer leaf whose `|Δ min_y| < 0.005 * bounds.height()`.
pub fn leaves_showing_tab_strip(root: &WorkspaceNodeUi, bounds: Rect) -> HashSet<u64> {
    let leaves = collect_leaves(root);
    let multi_tab_ids: Vec<u64> = leaves.iter().filter(|l| l.tabs.len() > 1).map(|l| l.pane_id).collect();
    if multi_tab_ids.is_empty() {
        return HashSet::new();
    }

    let layout_bounds = if bounds.width() > 0.0 && bounds.height() > 0.0 {
        bounds
    } else {
        Rect::from_min_size(Pos2::ZERO, Vec2::splat(1.0))
    };
    let rects = leaf_rects(root, layout_bounds);
    let row_tol = 0.005 * layout_bounds.height().max(1e-6);
    let active_row_ys: Vec<f32> = multi_tab_ids.iter().filter_map(|id| rects.get(id).map(|r| r.min.y)).collect();

    let mut shown = HashSet::new();
    for leaf in leaves {
        if let Some(r) = rects.get(&leaf.pane_id)
            && active_row_ys.iter().any(|&row_y| (r.min.y - row_y).abs() < row_tol)
        {
            shown.insert(leaf.pane_id);
        }
    }
    shown
}

/// Finds the visually adjacent leaf pane from `from_pane_id` in `dir`
/// (`⌥⌘←/→/↑/↓` spatial navigation, matching `WorkspaceTree.adjacentLeaf`).
///
/// Candidates must have `gap >= -tol` and `overlap > tol`; smallest gap wins,
/// ties broken by largest overlap, then earlier leaf in tree order.
pub fn adjacent_leaf(root: &WorkspaceNodeUi, from_pane_id: u64, dir: FocusDirection, bounds: Rect) -> Option<u64> {
    let rects = leaf_rects(root, bounds);
    let origin = *rects.get(&from_pane_id)?;
    let tol = bounds.width().abs().max(bounds.height().abs()) * 1e-5 + 1e-4;

    let mut best: Option<(u64, f32, f32)> = None;
    for leaf in collect_leaves(root) {
        if leaf.pane_id == from_pane_id {
            continue;
        }
        let Some(&rect) = rects.get(&leaf.pane_id) else {
            continue;
        };
        let (gap, overlap) = match dir {
            FocusDirection::Left => {
                (origin.min.x - rect.max.x, origin.max.y.min(rect.max.y) - origin.min.y.max(rect.min.y))
            }
            FocusDirection::Right => {
                (rect.min.x - origin.max.x, origin.max.y.min(rect.max.y) - origin.min.y.max(rect.min.y))
            }
            FocusDirection::Up => {
                (origin.min.y - rect.max.y, origin.max.x.min(rect.max.x) - origin.min.x.max(rect.min.x))
            }
            FocusDirection::Down => {
                (rect.min.y - origin.max.y, origin.max.x.min(rect.max.x) - origin.min.x.max(rect.min.x))
            }
        };
        if gap < -tol || overlap <= tol {
            continue;
        }
        if let Some((_, best_gap, best_overlap)) = best {
            let nearer = gap < best_gap - tol;
            let as_near_and_wider = gap <= best_gap + tol && overlap > best_overlap + tol;
            if !nearer && !as_near_and_wider {
                continue;
            }
        }
        best = Some((leaf.pane_id, gap, overlap));
    }
    best.map(|(id, _, _)| id)
}

/// Pure helper that splits `target_pane_id` into a `Split` node containing the
/// existing leaf and a new leaf holding `new_tab`.
#[allow(clippy::too_many_arguments)]
pub fn split_leaf(
    tree: &mut WorkspaceTreeUi,
    target_pane_id: u64,
    axis: WorkspaceSplitAxis,
    inserts_first: bool,
    new_pane_id: u64,
    split_id: u64,
    new_tab: WorkspaceLeafTab,
    ratio: f32,
) -> bool {
    let clamped = clamp_split_ratio(ratio);
    let replaced = replace_leaf_with_split(
        &mut tree.root,
        target_pane_id,
        axis,
        inserts_first,
        new_pane_id,
        split_id,
        new_tab,
        clamped,
    );
    if replaced {
        tree.focused_pane_id = new_pane_id;
    }
    replaced
}

#[allow(clippy::too_many_arguments)]
fn replace_leaf_with_split(
    node: &mut WorkspaceNodeUi,
    target_pane_id: u64,
    axis: WorkspaceSplitAxis,
    inserts_first: bool,
    new_pane_id: u64,
    split_id: u64,
    new_tab: WorkspaceLeafTab,
    ratio: f32,
) -> bool {
    match node {
        WorkspaceNodeUi::Leaf { pane_id, .. } if *pane_id == target_pane_id => {
            let active_tab_id = new_tab.id;
            let added = WorkspaceNodeUi::Leaf {
                pane_id: new_pane_id,
                tabs: vec![new_tab],
                active_tab_id,
                linked_peer: None,
            };
            let existing = std::mem::take(node);
            let (first, second) = if inserts_first { (added, existing) } else { (existing, added) };
            *node = WorkspaceNodeUi::Split {
                split_id,
                axis,
                ratio,
                first: Box::new(first),
                second: Box::new(second),
            };
            true
        }
        WorkspaceNodeUi::Leaf { .. } => false,
        WorkspaceNodeUi::Split { first, second, .. } => {
            replace_leaf_with_split(first, target_pane_id, axis, inserts_first, new_pane_id, split_id, new_tab.clone(), ratio)
                || replace_leaf_with_split(second, target_pane_id, axis, inserts_first, new_pane_id, split_id, new_tab, ratio)
        }
    }
}

/// Updates a split node's ratio (clamped to `[0.15, 0.85]`; NaN -> `0.5`).
pub fn set_split_ratio(node: &mut WorkspaceNodeUi, target_split_id: u64, ratio: f32) -> bool {
    match node {
        WorkspaceNodeUi::Leaf { .. } => false,
        WorkspaceNodeUi::Split { split_id, ratio: cur, first, second, .. } => {
            if *split_id == target_split_id {
                *cur = clamp_split_ratio(ratio);
                true
            } else {
                set_split_ratio(first, target_split_id, ratio) || set_split_ratio(second, target_split_id, ratio)
            }
        }
    }
}

// ============================================================================
// 2. TabTitleFormatter
// ============================================================================

/// Formatted presentation of a single tab pill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedTabTitle {
    pub title: String,
    pub filter_badge: Option<String>,
    pub filtered_dot: bool,
    pub tooltip: String,
}

/// Pure tab title & badge formatter mirroring Swift `TabTitleFormatter.swift`.
pub struct TabTitleFormatter;

impl TabTitleFormatter {
    /// Formats a rating filter into a compact pill badge (`★4+`, `Unrated`, `Rejected`).
    pub fn format_rating_badge(rating: RatingFilter) -> Option<String> {
        match rating {
            RatingFilter::Any => None,
            RatingFilter::AtLeast(n) if n > 0 => Some(format!("★{n}+")),
            RatingFilter::AtLeast(_) => None,
            RatingFilter::Unrated => Some("Unrated".to_owned()),
            RatingFilter::RejectedOnly => Some("Rejected".to_owned()),
        }
    }

    /// Formats every tab across the workspace, disambiguating duplicate folder
    /// leaf names by prepending their parent folder (or root name).
    pub fn format_tabs(
        tabs: &[&WorkspaceLeafTab],
        sidebar_data: &SidebarData,
        active_rating_filter: Option<RatingFilter>,
        active_tab_id: Option<u64>,
    ) -> HashMap<u64, FormattedTabTitle> {
        // Identify folder leaf names shared by >= 2 distinct folder scopes.
        let mut by_leaf_name: HashMap<String, HashSet<(i64, String)>> = HashMap::new();
        for tab in tabs {
            if tab.kind == PaneContentKind::Grid
                && let SidebarScope::Folder { root_key, rel_prefix } = &tab.scope
            {
                let last = folder_leaf_name(rel_prefix, *root_key, sidebar_data);
                by_leaf_name.entry(last).or_default().insert((*root_key, rel_prefix.clone()));
            }
        }
        let ambiguous: HashSet<String> = by_leaf_name
            .into_iter()
            .filter_map(|(name, set)| (set.len() > 1).then_some(name))
            .collect();

        let mut out = HashMap::with_capacity(tabs.len());
        for tab in tabs {
            let (title, tooltip) = if tab.kind == PaneContentKind::Viewer {
                let t = if tab.title.is_empty() { "Viewer".to_owned() } else { tab.title.clone() };
                (t.clone(), t)
            } else {
                match &tab.scope {
                    SidebarScope::Folder { root_key, rel_prefix } => {
                        let parts: Vec<&str> = rel_prefix.split('/').filter(|s| !s.is_empty()).collect();
                        let root_name = sidebar_data
                            .roots
                            .iter()
                            .find(|r| r.key == *root_key)
                            .map(|r| r.name.as_str());
                        let formatted = match parts.last() {
                            None => root_name.unwrap_or(&tab.title).to_owned(),
                            Some(&last) => {
                                if ambiguous.contains(last) {
                                    let parent = if parts.len() >= 2 {
                                        Some(parts[parts.len() - 2])
                                    } else {
                                        root_name
                                    };
                                    match parent {
                                        Some(p) if !p.is_empty() => format!("{p}/{last}"),
                                        _ => last.to_owned(),
                                    }
                                } else {
                                    last.to_owned()
                                }
                            }
                        };
                        let full = if rel_prefix.is_empty() {
                            root_name.unwrap_or(&formatted).to_owned()
                        } else {
                            rel_prefix.clone()
                        };
                        (formatted, full)
                    }
                    _ => {
                        let t = if !tab.title.is_empty() {
                            tab.title.clone()
                        } else {
                            default_scope_title(&tab.scope, sidebar_data)
                        };
                        (t.clone(), t)
                    }
                }
            };

            let filter_badge = if active_tab_id == Some(tab.id) {
                active_rating_filter.and_then(Self::format_rating_badge)
            } else {
                None
            };
            out.insert(
                tab.id,
                FormattedTabTitle {
                    title,
                    filter_badge,
                    filtered_dot: tab.filtered,
                    tooltip,
                },
            );
        }
        out
    }
}

fn folder_leaf_name(rel_prefix: &str, root_key: i64, sidebar_data: &SidebarData) -> String {
    if let Some(last) = rel_prefix.split('/').rfind(|s| !s.is_empty()) {
        return last.to_owned();
    }
    sidebar_data
        .roots
        .iter()
        .find(|r| r.key == root_key)
        .map(|r| r.name.clone())
        .unwrap_or_else(|| rel_prefix.to_owned())
}

fn default_scope_title(scope: &SidebarScope, data: &SidebarData) -> String {
    match scope {
        SidebarScope::AllMedia => "All Media".to_owned(),
        SidebarScope::Root(k) => data
            .roots
            .iter()
            .find(|r| r.key == *k)
            .map_or_else(|| "Folder".to_owned(), |r| r.name.clone()),
        SidebarScope::Folder { rel_prefix, .. } => rel_prefix
            .split('/')
            .rfind(|s| !s.is_empty())
            .unwrap_or(rel_prefix)
            .to_owned(),
        SidebarScope::Album(k) => data
            .albums
            .iter()
            .find(|a| a.key == *k)
            .map_or_else(|| "Album".to_owned(), |a| a.name.clone()),
        SidebarScope::SmartAlbum(k) => data
            .smart_albums
            .iter()
            .find(|a| a.key == *k)
            .map_or_else(|| "Smart Album".to_owned(), |a| a.name.clone()),
        SidebarScope::Camera(m) => m.clone(),
        SidebarScope::UnknownCamera => "Unknown Camera".to_owned(),
        SidebarScope::MissingFiles => "Missing Files".to_owned(),
        SidebarScope::Bin => "Bin".to_owned(),
        SidebarScope::CameraCard(p) => p
            .file_name()
            .map_or_else(|| "Card".to_owned(), |n| n.to_string_lossy().into_owned()),
        SidebarScope::ImmichAll => "Immich".to_owned(),
        SidebarScope::ImmichAlbum(id) => id.clone(),
        SidebarScope::ImmichBin => "Immich Bin".to_owned(),
    }
}

// ============================================================================
// 3. SplitDropGeometry (Swift SplitDropGeometry.swift parity)
// ============================================================================

/// The drop zone of a pane that a pointer is hovering over during a drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DropZone {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

impl DropZone {
    pub const fn split_axis(self) -> Option<WorkspaceSplitAxis> {
        match self {
            Self::Left | Self::Right => Some(WorkspaceSplitAxis::Horizontal),
            Self::Top | Self::Bottom => Some(WorkspaceSplitAxis::Vertical),
            Self::Center => None,
        }
    }

    pub const fn inserts_first(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

/// Configurable geometry limits for [`SplitDropGeometry`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropSizeLimits {
    pub min_pane_width: f32,
    pub min_pane_height: f32,
    pub horizontal_edge_fraction: f32,
    pub vertical_edge_fraction: f32,
}

impl Default for DropSizeLimits {
    fn default() -> Self {
        Self {
            min_pane_width: MIN_PANE_WIDTH,
            min_pane_height: MIN_PANE_HEIGHT,
            horizontal_edge_fraction: 0.28,
            vertical_edge_fraction: 0.25,
        }
    }
}

/// What is currently being dragged onto the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragKind {
    Tab { source_pane_id: u64, source_pane_tab_count: usize },
    Asset { source_pane_id: Option<u64>, target_shows_viewer: bool },
}

/// Resolved drop target and pre-inset preview highlight rect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropTarget {
    pub pane_id: u64,
    pub zone: DropZone,
    pub preview_rect: Rect,
}

/// Pure drag-to-split drop-zone geometry matching `SplitDropGeometry.swift`.
pub struct SplitDropGeometry;

impl SplitDropGeometry {
    /// Classifies `point` within `rect` into `Left`, `Right`, `Top`, `Bottom`,
    /// or `Center` (`None` outside `rect`).
    ///
    /// Edge bands (`0.28` horizontal, `0.25` vertical) are only offered when
    /// the pane is at least `2 * min_pane_width` wide / `2 * min_pane_height`
    /// tall. Corner overlap resolves to the edge with smaller relative depth;
    /// an exact tie goes to the horizontal edge.
    pub fn classify(point: Pos2, rect: Rect, limits: DropSizeLimits) -> Option<DropZone> {
        if rect.width() <= 0.0 || rect.height() <= 0.0 || !rect.contains(point) {
            return None;
        }
        let nx = (point.x - rect.min.x) / rect.width();
        let ny = (point.y - rect.min.y) / rect.height();

        let horiz = if rect.width() >= 2.0 * limits.min_pane_width {
            Self::edge(nx, limits.horizontal_edge_fraction, DropZone::Left, DropZone::Right)
        } else {
            None
        };
        let vert = if rect.height() >= 2.0 * limits.min_pane_height {
            Self::edge(ny, limits.vertical_edge_fraction, DropZone::Top, DropZone::Bottom)
        } else {
            None
        };

        match (horiz, vert) {
            (Some((hz, hd)), Some((vz, vd))) => Some(if vd < hd { vz } else { hz }),
            (Some((hz, _)), None) => Some(hz),
            (None, Some((vz, _))) => Some(vz),
            (None, None) => Some(DropZone::Center),
        }
    }

    /// Computes the `inset`-shrunk (default `6 pt`) preview overlay rectangle.
    pub fn preview_rect(zone: DropZone, rect: Rect, inset: f32) -> Rect {
        let half_w = rect.width() * 0.5;
        let half_h = rect.height() * 0.5;
        let base = match zone {
            DropZone::Left => Rect::from_min_size(rect.min, Vec2::new(half_w, rect.height())),
            DropZone::Right => {
                Rect::from_min_size(Pos2::new(rect.min.x + half_w, rect.min.y), Vec2::new(half_w, rect.height()))
            }
            DropZone::Top => Rect::from_min_size(rect.min, Vec2::new(rect.width(), half_h)),
            DropZone::Bottom => {
                Rect::from_min_size(Pos2::new(rect.min.x, rect.min.y + half_h), Vec2::new(rect.width(), half_h))
            }
            DropZone::Center => rect,
        };
        let dx = inset.max(0.0).min(base.width() * 0.5);
        let dy = inset.max(0.0).min(base.height() * 0.5);
        Rect::from_min_max(Pos2::new(base.min.x + dx, base.min.y + dy), Pos2::new(base.max.x - dx, base.max.y - dy))
    }

    /// Resolves a drop target among non-overlapping `leaf_rects`, applying
    /// self-drop guards (a sole tab cannot split or re-drop onto its own pane;
    /// an asset dropped on its own grid's center is a no-op).
    pub fn resolve_target(
        point: Pos2,
        leaf_rects: &HashMap<u64, Rect>,
        drag: DragKind,
        limits: DropSizeLimits,
        preview_inset: f32,
    ) -> Option<DropTarget> {
        let (&pane_id, &rect) = leaf_rects.iter().find(|(_, r)| r.contains(point))?;
        let zone = Self::classify(point, rect, limits)?;

        match drag {
            DragKind::Tab { source_pane_id, source_pane_tab_count } => {
                if pane_id == source_pane_id && (source_pane_tab_count <= 1 || zone == DropZone::Center) {
                    return None;
                }
            }
            DragKind::Asset { source_pane_id, target_shows_viewer } => {
                if source_pane_id == Some(pane_id) && !target_shows_viewer && zone == DropZone::Center {
                    return None;
                }
            }
        }

        Some(DropTarget {
            pane_id,
            zone,
            preview_rect: Self::preview_rect(zone, rect, preview_inset),
        })
    }

    /// Slot index in a tab strip where a drag at `x` inserts (before the first
    /// pill whose `center().x > x`, else after the last pill).
    pub fn tab_insertion_index(x: f32, pill_frames: &[Rect]) -> usize {
        pill_frames.iter().position(|r| x < r.center().x).unwrap_or(pill_frames.len())
    }

    /// Returns `true` when a dragged tab was released outside `window_rect`
    /// (triggering `Action::TearOffTabToNewWindow`).
    pub fn is_tear_off(point: Pos2, window_rect: Rect, margin: f32) -> bool {
        !window_rect.expand(margin.max(0.0)).contains(point)
    }

    fn edge(pos: f32, band: f32, leading: DropZone, trailing: DropZone) -> Option<(DropZone, f32)> {
        let from_leading = pos;
        let from_trailing = 1.0 - pos;
        let dist = from_leading.min(from_trailing);
        if band <= 0.0 || dist > band {
            return None;
        }
        let zone = if from_leading <= from_trailing { leading } else { trailing };
        Some((zone, dist / band))
    }
}

// ============================================================================
// 4. Interactive Workspace Tree & LeafTabBar Renderer
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
struct ActiveTabDrag {
    tab_id: u64,
    source_pane_id: u64,
    source_pane_tab_count: usize,
}

/// Renders the active `st.extra.workspace_tree` inside `bounds`, emitting
/// `PaneGpuViewport` entries into `out.panes` (plus `out.content` and
/// `out.split_secondary` for 1–2 pane compatibility), `GlassPill` link toggles,
/// draggable split dividers, per-leaf `LeafTabBar` strips, and drag-to-split
/// preview overlays.
pub fn show_workspace_tree(ui: &mut Ui, bounds: Rect, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let tree = st.extra.workspace_tree.clone();
    show_workspace_tree_with(ui, bounds, &tree, st, f, out);
}

/// Renders an explicit [`WorkspaceTreeUi`] inside `bounds`.
pub fn show_workspace_tree_with(
    ui: &mut Ui,
    bounds: Rect,
    tree: &WorkspaceTreeUi,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    if !bounds.is_positive() {
        return;
    }

    let glass_active = f.settings.liquid_glass_transparency && !st.extra.reduce_transparency;
    theme::set_liquid_glass_active(ui.ctx(), glass_active);

    let leaves = collect_leaves(&tree.root);
    let total_leaves = leaves.len();
    let shown_strips = leaves_showing_tab_strip(&tree.root, bounds);
    let rects_by_pane = leaf_rects(&tree.root, bounds);

    let all_tabs: Vec<&WorkspaceLeafTab> = leaves.iter().flat_map(|l| l.tabs.iter()).collect();
    let active_tab_id = leaves
        .iter()
        .find(|l| l.pane_id == tree.focused_pane_id)
        .map(|l| l.active_tab_id);
    let titles = TabTitleFormatter::format_tabs(&all_tabs, f.sidebar_data, Some(f.filter.rating), active_tab_id);

    let drag_state_id = ui.make_persistent_id("workspace-active-tab-drag");
    let mut active_drag: Option<ActiveTabDrag> = ui.ctx().data(|d| d.get_temp(drag_state_id));

    let mut render_ctx = RenderCtx {
        tree,
        total_leaves,
        shown_strips: &shown_strips,
        titles: &titles,
        st,
        f,
        out,
        active_drag: &mut active_drag,
        content_rects: HashMap::new(),
        tab_bar_rects: HashMap::new(),
        tab_pill_rects: HashMap::new(),
    };

    render_node(ui, &tree.root, bounds, &mut render_ctx);
    let tab_bar_rects = render_ctx.tab_bar_rects;
    let tab_pill_rects = render_ctx.tab_pill_rects;

    // Drag-to-split, tab bar reorder insertion & tear-off handling while dragging a tab pill.
    if let Some(drag) = active_drag {
        let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()));
        let pointer_down = ui.ctx().input(|i| i.pointer.any_down());
        let window_rect = ui.ctx().content_rect();

        let tear_off = pointer_pos.is_some_and(|pos| SplitDropGeometry::is_tear_off(pos, window_rect, 12.0));
        let hovered_bar = if tear_off {
            None
        } else {
            pointer_pos.and_then(|pos| {
                tab_bar_rects
                    .iter()
                    .find(|(_, r)| r.contains(pos))
                    .map(|(&bar_pane_id, &bar_rect)| {
                        let pills = tab_pill_rects.get(&bar_pane_id).map_or(&[][..], Vec::as_slice);
                        let insert_idx = SplitDropGeometry::tab_insertion_index(pos.x, pills);
                        (bar_pane_id, bar_rect, pills, insert_idx)
                    })
            })
        };

        let target = if tear_off || hovered_bar.is_some() {
            None
        } else {
            pointer_pos.and_then(|pos| {
                SplitDropGeometry::resolve_target(
                    pos,
                    &rects_by_pane,
                    DragKind::Tab {
                        source_pane_id: drag.source_pane_id,
                        source_pane_tab_count: drag.source_pane_tab_count,
                    },
                    DropSizeLimits::default(),
                    6.0,
                )
            })
        };

        if pointer_down {
            if let Some((_, bar_rect, pills, insert_idx)) = hovered_bar {
                paint_tab_insertion_marker(ui.ctx(), f.palette, bar_rect, pills, insert_idx);
            } else if let Some(t) = target {
                paint_drop_preview(ui.ctx(), f.palette, t.preview_rect);
            }
            ui.ctx().data_mut(|d| d.insert_temp(drag_state_id, drag));
        } else {
            if tear_off {
                out.actions.push(Action::TearOffTabToNewWindow(drag.tab_id));
            } else if let Some((bar_pane_id, _, _, insert_idx)) = hovered_bar {
                if bar_pane_id != drag.source_pane_id || drag.source_pane_tab_count > 1 {
                    out.actions.push(Action::MoveTabToPaneAt {
                        tab_id: drag.tab_id,
                        target_pane_id: bar_pane_id,
                        split: None,
                        index: Some(insert_idx),
                    });
                }
            } else if let Some(t) = target {
                let split = t.zone.split_axis().map(|axis| (axis, t.zone.inserts_first()));
                out.actions.push(Action::MoveTabToPaneAt {
                    tab_id: drag.tab_id,
                    target_pane_id: t.pane_id,
                    split,
                    index: None,
                });
            }
            ui.ctx().data_mut(|d| d.remove_temp::<ActiveTabDrag>(drag_state_id));
        }
    }

    // Populate backwards-compatible `content` & `split_secondary` from `out.panes`.
    if let Some(first_pane) = out.panes.first() {
        out.content = Some(first_pane.rect);
    }
    if let Some(second_pane) = out.panes.get(1) {
        out.split_secondary = Some(second_pane.rect);
    }
}

struct RenderCtx<'a, 'f> {
    tree: &'a WorkspaceTreeUi,
    total_leaves: usize,
    shown_strips: &'a HashSet<u64>,
    titles: &'a HashMap<u64, FormattedTabTitle>,
    st: &'a mut WindowUi,
    f: &'a Frame<'f>,
    out: &'a mut Output,
    active_drag: &'a mut Option<ActiveTabDrag>,
    content_rects: HashMap<u64, Rect>,
    tab_bar_rects: HashMap<u64, Rect>,
    tab_pill_rects: HashMap<u64, Vec<Rect>>,
}

fn render_node(ui: &mut Ui, node: &WorkspaceNodeUi, rect: Rect, ctx: &mut RenderCtx<'_, '_>) {
    match node {
        WorkspaceNodeUi::Leaf { pane_id, tabs, active_tab_id, linked_peer } => {
            render_leaf(ui, rect, *pane_id, tabs, *active_tab_id, *linked_peer, ctx);
        }
        WorkspaceNodeUi::Split { split_id, axis, ratio, first, second } => {
            let (first_rect, second_rect) = split_rects(*axis, *ratio, first, second, rect);
            render_node(ui, first, first_rect, ctx);
            render_node(ui, second, second_rect, ctx);
            render_split_divider(ui, *split_id, *axis, rect, first_rect, ctx);
        }
    }
}

fn render_split_divider(
    ui: &mut Ui,
    split_id: u64,
    axis: WorkspaceSplitAxis,
    split_bounds: Rect,
    first_rect: Rect,
    ctx: &mut RenderCtx<'_, '_>,
) {
    let p = ctx.f.palette;
    let half = DIVIDER_HIT_BAND * 0.5;
    let hit_rect = match axis {
        WorkspaceSplitAxis::Horizontal => Rect::from_min_max(
            Pos2::new(first_rect.max.x - half, split_bounds.min.y),
            Pos2::new(first_rect.max.x + half, split_bounds.max.y),
        ),
        WorkspaceSplitAxis::Vertical => Rect::from_min_max(
            Pos2::new(split_bounds.min.x, first_rect.max.y - half),
            Pos2::new(split_bounds.max.x, first_rect.max.y + half),
        ),
    };

    let resp = ui.interact(
        hit_rect,
        ui.make_persistent_id(("workspace-split-divider", split_id)),
        Sense::click_and_drag(),
    );

    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(match axis {
            WorkspaceSplitAxis::Horizontal => CursorIcon::ResizeHorizontal,
            WorkspaceSplitAxis::Vertical => CursorIcon::ResizeVertical,
        });
    }

    if resp.double_clicked() {
        ctx.out.actions.push(Action::SetSplitRatio { split_id, ratio: 0.5 });
    } else if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let raw_ratio = match axis {
            WorkspaceSplitAxis::Horizontal => {
                if split_bounds.width() > 1.0 {
                    (pos.x - split_bounds.min.x) / split_bounds.width()
                } else {
                    0.5
                }
            }
            WorkspaceSplitAxis::Vertical => {
                if split_bounds.height() > 1.0 {
                    (pos.y - split_bounds.min.y) / split_bounds.height()
                } else {
                    0.5
                }
            }
        };
        ctx.out.actions.push(Action::SetSplitRatio {
            split_id,
            ratio: clamp_split_ratio(raw_ratio),
        });
    }

    let hov_t = theme::anim_bool(
        ui.ctx(),
        resp.id.with("hov"),
        resp.hovered() || resp.dragged(),
        theme::ChromeTiming::QUICK_FADE,
        ctx.st.extra.reduce_motion,
    );
    let line_color = if hov_t > 0.05 {
        p.accent.gamma_multiply(0.35 + 0.45 * hov_t)
    } else {
        p.hairline
    };
    let stroke = Stroke::new(1.0, line_color);
    match axis {
        WorkspaceSplitAxis::Horizontal => {
            ui.painter().vline(first_rect.max.x + 0.5, split_bounds.y_range(), stroke);
        }
        WorkspaceSplitAxis::Vertical => {
            ui.painter().hline(split_bounds.x_range(), first_rect.max.y + 0.5, stroke);
        }
    }
}

fn render_leaf(
    ui: &mut Ui,
    pane_rect: Rect,
    pane_id: u64,
    tabs: &[WorkspaceLeafTab],
    active_tab_id: u64,
    linked_peer: Option<u64>,
    ctx: &mut RenderCtx<'_, '_>,
) {
    let is_focused = ctx.tree.focused_pane_id == pane_id;
    let show_strip = ctx.shown_strips.contains(&pane_id) && !ctx.st.focus_mode;
    let mut content_top = pane_rect.min.y;

    if show_strip && pane_rect.height() > LEAF_TAB_BAR_HEIGHT + 16.0 {
        let strip_rect = Rect::from_min_max(
            pane_rect.min,
            Pos2::new(pane_rect.max.x, pane_rect.min.y + LEAF_TAB_BAR_HEIGHT),
        );
        ctx.tab_bar_rects.insert(pane_id, strip_rect);
        render_leaf_tab_bar(ui, strip_rect, pane_id, tabs, active_tab_id, linked_peer.is_some(), is_focused, ctx);
        content_top = strip_rect.max.y;
    }

    let content_rect = Rect::from_min_max(Pos2::new(pane_rect.min.x, content_top), pane_rect.max);
    ctx.content_rects.insert(pane_id, content_rect);

    // Clicking inside an unfocused pane focuses it.
    if !is_focused && ctx.total_leaves > 1 {
        let focus_resp = ui.interact(
            content_rect,
            ui.make_persistent_id(("workspace-pane-focus", pane_id)),
            Sense::click(),
        );
        if focus_resp.clicked() {
            ctx.out.actions.push(Action::FocusPane(pane_id));
        }
    }

    let active_tab = tabs
        .iter()
        .find(|t| t.id == active_tab_id)
        .or_else(|| tabs.first());
    let kind = active_tab.map_or(PaneContentKind::Grid, |t| t.kind);

    ctx.out.panes.push(PaneGpuViewport {
        pane_id,
        tab_id: active_tab_id,
        kind,
        rect: content_rect,
        focused: is_focused,
        linked: linked_peer.is_some(),
    });

    // Floating Linked Grid <-> Viewer chain `GlassPill` ONLY on `PaneContentKind::Viewer` panes
    // (NEVER on `PaneContentKind::Grid` panes where it would cover `GridHeaderBar` buttons!).
    if kind == PaneContentKind::Viewer
        && !ctx.st.focus_mode
        && ctx.total_leaves > 1
        && content_rect.width() >= 96.0
        && content_rect.height() >= 64.0
    {
        paint_link_pane_pill(ui, content_rect, pane_id, linked_peer, ctx);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_leaf_tab_bar(
    ui: &mut Ui,
    rect: Rect,
    pane_id: u64,
    tabs: &[WorkspaceLeafTab],
    active_tab_id: u64,
    is_linked: bool,
    is_focused: bool,
    ctx: &mut RenderCtx<'_, '_>,
) {
    let p = ctx.f.palette;
    let marks_focus = is_focused && ctx.total_leaves > 1;

    // Bar fill & bottom hairline (accent at 0.45 alpha on focused split pane).
    ui.painter().rect_filled(rect, CornerRadius::ZERO, p.bar);
    let hairline_color = if marks_focus { p.accent.gamma_multiply(0.45) } else { p.hairline };
    ui.painter()
        .hline(rect.x_range(), rect.max.y - 0.5, Stroke::new(1.0, hairline_color));

    // AccessKit label for the strip ("Active Pane Tabs" when focused in multi-pane).
    let strip_id = ui.make_persistent_id(("leaf-tab-bar", pane_id));
    let bar_resp = ui.interact(rect, strip_id, Sense::click_and_drag());
    bar_resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::TabList,
            true,
            if marks_focus { "Active Pane Tabs" } else { "Tabs" },
        )
    });
    if rect.min.y <= 2.0 {
        if bar_resp.drag_started() {
            ctx.out.actions.push(Action::StartWindowDrag);
        }
        if bar_resp.double_clicked() {
            ctx.out.actions.push(Action::ZoomWindow);
        }
    }

    let inner = Rect::from_min_max(
        Pos2::new(rect.min.x + 6.0, rect.min.y + 3.0),
        Pos2::new((rect.max.x - 6.0).max(rect.min.x + 6.0), rect.max.y - 4.0),
    );
    let count = tabs.len().max(1) as f32;
    let min_needed = count * MIN_TAB_PILL_WIDTH + TAB_PILL_GAP * (count - 1.0);
    let overflows = min_needed > (inner.width() - 26.0).max(0.0) + 0.5;
    let strip_avail_w = (inner.width() - if overflows { 52.0 } else { 26.0 }).max(40.0);
    let share = (strip_avail_w - TAB_PILL_GAP * (count - 1.0)) / count;
    let pill_w = share.floor().clamp(MIN_TAB_PILL_WIDTH, MAX_TAB_PILL_WIDTH);

    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            let used_w = if overflows {
                strip_avail_w
            } else {
                (count * pill_w + TAB_PILL_GAP * (count - 1.0)).min(strip_avail_w)
            };

            let (strip_box, _) = ui.allocate_exact_size(Vec2::new(used_w, TAB_PILL_HEIGHT), Sense::hover());
            ui.scope_builder(UiBuilder::new().max_rect(strip_box), |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt(("leaf-tab-scroll", pane_id))
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = TAB_PILL_GAP;
                            for tab in tabs {
                                let formatted = ctx.titles.get(&tab.id);
                                render_tab_pill(
                                    ui,
                                    pane_id,
                                    tabs.len(),
                                    tab,
                                    formatted,
                                    tab.id == active_tab_id,
                                    is_focused,
                                    is_linked && tab.id == active_tab_id,
                                    pill_w,
                                    ctx,
                                );
                            }
                        });
                    });
            });

            // Overflow chevron dropdown menu
            if overflows {
                let (ov_rect, ov_resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                if ov_resp.hovered() {
                    ui.painter().rect_filled(ov_rect, CornerRadius::same(5), p.hover);
                }
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(ov_rect.center(), Vec2::splat(11.0)),
                    Icon::ChevronDown,
                    if ov_resp.hovered() { p.text } else { p.secondary },
                );
                egui::Popup::menu(&ov_resp)
                    .id(ui.make_persistent_id(("leaf-tab-overflow", pane_id)))
                    .show(|ui| {
                        for tab in tabs {
                            let title = ctx.titles.get(&tab.id).map_or(tab.title.as_str(), |t| t.title.as_str());
                            let selected = tab.id == active_tab_id;
                            if ui.selectable_label(selected, title).clicked() {
                                ctx.out.actions.push(Action::SelectTab(tab.id));
                                ui.close();
                            }
                        }
                    });
            }

            // Trailing `+` new tab button (⌥-click duplicates active tab)
            let (plus_rect, plus_resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
            if plus_resp.hovered() {
                ui.painter().rect_filled(plus_rect, CornerRadius::same(5), p.hover);
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(plus_rect.center(), Vec2::splat(11.0)),
                Icon::Plus,
                if plus_resp.hovered() { p.text } else { p.secondary },
            );
            let plus_resp = plus_resp.on_hover_text("New Tab (⌥-click to duplicate)");
            if plus_resp.clicked() {
                if ui.input(|i| i.modifiers.alt) {
                    ctx.out.actions.push(Action::DuplicateTab(active_tab_id));
                } else {
                    ctx.out.actions.push(Action::NewTab);
                }
            }
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn render_tab_pill(
    ui: &mut Ui,
    pane_id: u64,
    pane_tab_count: usize,
    tab: &WorkspaceLeafTab,
    formatted: Option<&FormattedTabTitle>,
    is_selected: bool,
    is_focused_leaf: bool,
    is_linked: bool,
    width: f32,
    ctx: &mut RenderCtx<'_, '_>,
) {
    let p = ctx.f.palette;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, TAB_PILL_HEIGHT), Sense::click_and_drag());
    ctx.tab_pill_rects.entry(pane_id).or_default().push(rect);
    let hovered = resp.hovered();
    let shows_close = hovered || (is_selected && width >= 130.0);

    let close_rect = Rect::from_min_size(Pos2::new(rect.left() + 3.0, rect.center().y - 8.0), Vec2::splat(16.0));
    let close_hit = shows_close && resp.interact_pointer_pos().is_some_and(|pos| close_rect.contains(pos));

    if resp.middle_clicked() {
        ctx.out.actions.push(Action::CloseTab(tab.id));
    } else if resp.clicked() {
        if close_hit {
            ctx.out.actions.push(Action::CloseTab(tab.id));
        } else {
            ctx.out.actions.push(Action::SelectTab(tab.id));
        }
    }

    if resp.drag_started() {
        *ctx.active_drag = Some(ActiveTabDrag {
            tab_id: tab.id,
            source_pane_id: pane_id,
            source_pane_tab_count: pane_tab_count,
        });
    }

    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(6);
        let bg = if is_selected {
            if is_focused_leaf {
                p.sidebar_selected
            } else {
                p.sidebar_selected.gamma_multiply(0.65)
            }
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg.a() > 0 {
            ui.painter().rect_filled(rect, radius, bg);
        }

        // Bottom accent bar on selected tab in focused pane
        if is_selected && is_focused_leaf {
            let accent_bar = Rect::from_min_max(
                Pos2::new(rect.left() + 8.0, rect.bottom() - 2.0),
                Pos2::new(rect.right() - 8.0, rect.bottom()),
            );
            ui.painter().rect_filled(accent_bar, CornerRadius::same(1), p.accent);
        }

        // Leading close button when hovered or wide selected
        if shows_close {
            let close_hov = ui.rect_contains_pointer(close_rect);
            if close_hov {
                ui.painter().circle_filled(close_rect.center(), 7.0, p.hover);
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(close_rect.center(), Vec2::splat(7.5)),
                Icon::Close,
                if close_hov { p.text } else { p.secondary },
            );
        }

        // Icon + title + filter dot + optional badge
        let fg = if is_selected && is_focused_leaf { p.text } else { p.secondary };
        let mut x = rect.left() + if shows_close { 21.0 } else { 8.0 };
        let right_edge = rect.right() - 8.0;

        let icon = if is_linked {
            Icon::Link
        } else if tab.kind == PaneContentKind::Viewer {
            Icon::Eye
        } else {
            scope_icon(&tab.scope)
        };
        let icon_color = if is_linked { p.accent } else { fg };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(Pos2::new(x + 6.0, rect.center().y), Vec2::splat(11.5)),
            icon,
            icon_color,
        );
        x += 16.0;

        // Reserve space on the right for filter indicator dot (5×5 pt) and optional badge
        let mut right_limit = right_edge;
        let has_dot = formatted.map_or(tab.filtered, |ft| ft.filtered_dot);
        if let Some(badge) = formatted.and_then(|ft| ft.filter_badge.as_deref()) {
            let b_galley = ui.painter().layout_no_wrap(
                badge.to_owned(),
                FontId::new(9.5, semibold()),
                p.accent,
            );
            let bw = b_galley.size().x + 8.0;
            if right_limit - bw > x + 20.0 {
                let brect = Rect::from_min_size(
                    Pos2::new(right_limit - bw, rect.center().y - 7.5),
                    Vec2::new(bw, 15.0),
                );
                ui.painter()
                    .rect_filled(brect, CornerRadius::same(7), p.accent.gamma_multiply(0.18));
                ui.painter().galley(
                    Pos2::new(brect.center().x - b_galley.size().x * 0.5, brect.center().y - b_galley.size().y * 0.5),
                    b_galley,
                    p.accent,
                );
                right_limit = brect.left() - 4.0;
            }
        }
        if has_dot && right_limit - 8.0 > x + 12.0 {
            let dot_center = Pos2::new(right_limit - 3.0, rect.center().y);
            ui.painter().circle_filled(dot_center, 2.5, p.accent);
            right_limit -= 9.0;
        }

        let title_str = formatted.map_or(tab.title.as_str(), |ft| ft.title.as_str());
        let avail_w = (right_limit - x).max(0.0);
        if avail_w > 6.0 {
            let font = if is_selected {
                FontId::new(11.0, semibold())
            } else {
                FontId::new(11.0, FontFamily::Proportional)
            };
            let mut job = LayoutJob::single_section(
                title_str.to_owned(),
                TextFormat { font_id: font, color: fg, ..Default::default() },
            );
            job.wrap = TextWrapping {
                max_width: avail_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = ui.painter().layout_job(job);
            ui.painter()
                .galley(Pos2::new(x, rect.center().y - galley.size().y * 0.5), galley, fg);
        }
    }

    let tooltip = formatted.map_or(tab.title.as_str(), |ft| ft.tooltip.as_str());
    let resp = resp.on_hover_text(tooltip);
    resp.context_menu(|ui| {
        if ui.button("New Tab").clicked() {
            ctx.out.actions.push(Action::NewTab);
            ui.close();
        }
        if ui.button("Duplicate Tab").clicked() {
            ctx.out.actions.push(Action::DuplicateTab(tab.id));
            ui.close();
        }
        ui.separator();
        if ui.button("Split Right").clicked() {
            ctx.out.actions.push(Action::SplitFocusedPane(WorkspaceSplitAxis::Horizontal));
            ui.close();
        }
        if ui.button("Split Down").clicked() {
            ctx.out.actions.push(Action::SplitFocusedPane(WorkspaceSplitAxis::Vertical));
            ui.close();
        }
        if ui.button("Move Tab to New Window").clicked() {
            ctx.out.actions.push(Action::TearOffTabToNewWindow(tab.id));
            ui.close();
        }
        ui.separator();
        if ui.button("Close Tab").clicked() {
            ctx.out.actions.push(Action::CloseTab(tab.id));
            ui.close();
        }
        if ui.add_enabled(pane_tab_count > 1, egui::Button::new("Close Other Tabs")).clicked() {
            ctx.out.actions.push(Action::CloseOtherTabs(tab.id));
            ui.close();
        }
    });
}

fn paint_link_pane_pill(
    ui: &mut Ui,
    content_rect: Rect,
    pane_id: u64,
    linked_peer: Option<u64>,
    ctx: &mut RenderCtx<'_, '_>,
) {
    if ctx.st.settings_open
        || ctx.st.shortcuts_open
        || ctx.st.about_open
        || ctx.st.export_sheet.open
        || ctx.st.paste_sheet.open
        || ctx.st.multi_export_sheet.open
    {
        return;
    }

    let linked = linked_peer.is_some();
    let linked_to_grid = !ctx.st.focus_mode
        && linked_peer.is_some_and(|peer_id| {
            collect_leaves(&ctx.tree.root)
                .iter()
                .find(|l| l.pane_id == peer_id)
                .is_some_and(|l| {
                    l.tabs
                        .iter()
                        .find(|t| t.id == l.active_tab_id)
                        .or_else(|| l.tabs.first())
                        .is_some_and(|t| t.kind == PaneContentKind::Grid)
                })
        });
    let left_fs_docked = !linked_to_grid
        && !ctx.f.items.is_empty()
        && ctx.st.filmstrip_pinned
        && !ctx.st.focus_mode
        && ctx.st.filmstrip_edge == crate::state::FilmstripEdge::Left;
    let left_fs_inset = if left_fs_docked {
        let left_max = (content_rect.width() - 120.0).clamp(70.0, 336.0);
        ctx.st.filmstrip_left_width.clamp(70.0, left_max).round()
    } else {
        0.0
    };
    let photo_rect = Rect::from_min_max(
        Pos2::new((content_rect.min.x + left_fs_inset).min(content_rect.max.x), content_rect.min.y),
        content_rect.max,
    );
    if photo_rect.width() < 96.0 || photo_rect.height() < 64.0 {
        return;
    }

    let touches_top_left = photo_rect.min.y <= 2.0
        && photo_rect.min.x <= 2.0
        && !ctx.st.sidebar
        && !ctx.st.focus_mode
        && !left_fs_docked;
    let pill_x = if touches_top_left {
        photo_rect.min.x + ctx.f.leading_inset.max(10.0) + 74.0
    } else {
        photo_rect.min.x + 10.0
    };
    let pill_y = photo_rect.min.y + 6.0;
    let pill_size = Vec2::new(28.0, 24.0);

    egui::Area::new(egui::Id::unique(("workspace-link-pane-area", pane_id)))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(pill_x, pill_y))
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let (pill_rect, resp) = ui.allocate_exact_size(pill_size, Sense::click());
            let hovered = resp.hovered();
            let pressed = if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 };
            let hov_t = theme::anim_bool(
                ui.ctx(),
                resp.id.with("hov"),
                hovered,
                theme::ChromeTiming::QUICK_FADE,
                ctx.st.extra.reduce_motion,
            );
            let is_light = theme::surround_is_light(ctx.f.surround_bg);
            crate::widgets::paint_glass_pill_shell(
                ui.painter(),
                ctx.out,
                pill_rect,
                ui.ctx().pixels_per_point(),
                is_light,
                pressed,
                hov_t,
                1.0,
            );

            let scheme = SurroundScheme { is_light };
            let icon_color = if linked { ctx.f.palette.accent } else { scheme.ink_primary() };
            icons::paint(
                ui.painter(),
                Rect::from_center_size(pill_rect.center(), Vec2::splat(13.0)),
                Icon::Link,
                icon_color,
            );
            let tip = if linked { "Unlink Pane (Grid ↔ Viewer)" } else { "Link Pane (Grid ↔ Viewer)" };
            if resp.on_hover_text(tip).clicked() {
                ctx.out.actions.push(Action::ToggleLinkPanes(pane_id));
            }
        });
}

fn paint_drop_preview(ctx: &egui::Context, p: &Palette, preview_rect: Rect) {
    let painter = ctx.layer_painter(egui::LayerId::new(Order::Foreground, egui::Id::unique("workspace-drop-preview")));
    let radius = CornerRadius::same(8);
    painter.rect_filled(preview_rect, radius, p.accent.gamma_multiply(0.12));
    painter.rect_stroke(preview_rect, radius, Stroke::new(1.5, p.accent), StrokeKind::Inside);
}

fn paint_tab_insertion_marker(ctx: &egui::Context, p: &Palette, bar_rect: Rect, pills: &[Rect], insert_idx: usize) {
    let painter = ctx.layer_painter(egui::LayerId::new(Order::Foreground, egui::Id::unique("workspace-tab-insert")));
    let x = if pills.is_empty() {
        bar_rect.min.x + 8.0
    } else if insert_idx == 0 {
        pills[0].min.x - 1.0
    } else if let Some(prev) = pills.get(insert_idx - 1) {
        prev.max.x + 1.0
    } else {
        pills.last().map_or(bar_rect.min.x + 8.0, |r| r.max.x + 1.0)
    };
    painter.vline(
        x,
        (bar_rect.min.y + 4.0)..=(bar_rect.max.y - 5.0),
        Stroke::new(2.0, p.accent),
    );
}

fn scope_icon(scope: &SidebarScope) -> Icon {
    match scope {
        SidebarScope::AllMedia => Icon::Grid,
        SidebarScope::Root(_) | SidebarScope::Folder { .. } => Icon::Folder,
        SidebarScope::Album(_) => Icon::Album,
        SidebarScope::SmartAlbum(_) => Icon::SmartAlbum,
        SidebarScope::Camera(_) | SidebarScope::UnknownCamera | SidebarScope::CameraCard(_) => Icon::Camera,
        SidebarScope::MissingFiles => Icon::Warning,
        SidebarScope::Bin | SidebarScope::ImmichBin => Icon::Trash,
        SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) => Icon::Cloud,
    }
}

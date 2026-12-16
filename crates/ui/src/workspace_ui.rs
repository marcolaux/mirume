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
    Action, ExternalWorkspaceDragKind, FocusDirection, Frame, Output, PaneContentKind, PaneGpuViewport, RatingFilter,
    SidebarData, SidebarScope, WindowUi, WorkspaceLeafTab, WorkspaceNodeUi, WorkspaceSplitAxis, WorkspaceTreeUi,
};
use crate::ctx_menu;
use crate::lucide::Lucide;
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

/// Resolved target for an in-window or cross-window workspace drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WorkspaceDropTarget {
    /// Hovering or dropping over a pane's `LeafTabBar` strip (`split: None, index: Some(insert_index)`).
    TabBar {
        pane_id: u64,
        bar_rect: Rect,
        insert_index: usize,
        marker_x: f32,
    },
    /// Hovering or dropping over a pane's `SplitDropGeometry` zone (`Left/Right/Top/Bottom` split or `Center`).
    Pane {
        pane_id: u64,
        zone: DropZone,
        preview_rect: Rect,
    },
}

impl WorkspaceDropTarget {
    pub const fn target_pane_id(self) -> u64 {
        match self {
            Self::TabBar { pane_id, .. } | Self::Pane { pane_id, .. } => pane_id,
        }
    }

    pub const fn split(self) -> Option<(WorkspaceSplitAxis, bool)> {
        match self {
            Self::TabBar { .. } => None,
            Self::Pane { zone, .. } => match zone.split_axis() {
                Some(axis) => Some((axis, zone.inserts_first())),
                None => None,
            },
        }
    }

    pub const fn tab_index(self) -> Option<usize> {
        match self {
            Self::TabBar { insert_index, .. } => Some(insert_index),
            Self::Pane { .. } => None,
        }
    }
}

/// Normalizes a raw `SplitDropGeometry::tab_insertion_index` for same-pane reordering
/// (`tabs.remove(source_index)` precedes `tabs.insert(target_index)`), fixing the
/// rightward off-by-one bug where dragging `[A, B, C]`'s `A` between `B` and `C`
/// would otherwise produce `[B, C, A]` instead of `[B, A, C]`.
#[inline]
pub const fn normalize_tab_insertion_index(raw_index: usize, source_index: Option<usize>) -> usize {
    match source_index {
        Some(src) if raw_index > src => raw_index - 1,
        _ => raw_index,
    }
}

#[derive(Clone, Debug)]
struct CachedWorkspaceLayout {
    bounds: Rect,
    tab_pill_rects: HashMap<u64, Vec<Rect>>,
    content_rects: HashMap<u64, Rect>,
}

impl Default for CachedWorkspaceLayout {
    fn default() -> Self {
        Self {
            bounds: Rect::NOTHING,
            tab_pill_rects: HashMap::new(),
            content_rects: HashMap::new(),
        }
    }
}

fn last_layout_id() -> egui::Id {
    egui::Id::unique("workspace-last-layout-snapshot")
}

fn active_tab_drag_id() -> egui::Id {
    egui::Id::unique("workspace-active-tab-drag")
}

fn active_asset_drag_pos_id() -> egui::Id {
    egui::Id::unique("workspace-active-asset-drag-pos")
}

/// Returns the most recent workspace bounds recorded on `ctx`, if any.
pub fn last_workspace_bounds(ctx: &egui::Context) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<CachedWorkspaceLayout>(last_layout_id()))
        .map(|s| s.bounds)
}

fn synthetic_tab_pill_rects(bar_rect: Rect, tab_count: usize) -> Vec<Rect> {
    let inner_min_x = bar_rect.min.x + 6.0;
    let inner_max_x = (bar_rect.max.x - 6.0).max(inner_min_x);
    let inner_w = inner_max_x - inner_min_x;
    let count = tab_count.max(1) as f32;
    let min_needed = count * MIN_TAB_PILL_WIDTH + TAB_PILL_GAP * (count - 1.0);
    let overflows = min_needed > (inner_w - 26.0).max(0.0) + 0.5;
    let strip_avail_w = (inner_w - if overflows { 52.0 } else { 26.0 }).max(40.0);
    let share = (strip_avail_w - TAB_PILL_GAP * (count - 1.0)) / count;
    let pill_w = share.floor().clamp(MIN_TAB_PILL_WIDTH, MAX_TAB_PILL_WIDTH);
    let top = bar_rect.min.y + 3.0;
    let bottom = (bar_rect.max.y - 4.0).max(top + 1.0);
    (0..tab_count)
        .map(|i| {
            let x = inner_min_x + (i as f32) * (pill_w + TAB_PILL_GAP);
            Rect::from_min_max(Pos2::new(x, top), Pos2::new(x + pill_w, bottom))
        })
        .collect()
}

fn tab_insertion_marker_x(bar_rect: Rect, pills: &[Rect], insert_idx: usize) -> f32 {
    let raw_x = if pills.is_empty() {
        bar_rect.min.x + 8.0
    } else if insert_idx == 0 {
        pills[0].min.x - 1.0
    } else if let Some(prev) = pills.get(insert_idx - 1) {
        prev.max.x + 1.0
    } else {
        pills.last().map_or(bar_rect.min.x + 8.0, |r| r.max.x + 1.0)
    };
    raw_x.clamp(bar_rect.min.x + 2.0, (bar_rect.max.x - 2.0).max(bar_rect.min.x + 2.0))
}

/// Pure drop target resolver for both in-window and cross-window workspace drags.
///
/// Checks shown `LeafTabBar` strips first (returning [`WorkspaceDropTarget::TabBar`]),
/// then evaluates [`SplitDropGeometry::resolve_target`] over pane content rectangles
/// (automatically resolving `target_shows_viewer` per hovered leaf for [`DragKind::Asset`]).
pub fn resolve_drop_target_for_tree(
    point: Pos2,
    tree: &WorkspaceTreeUi,
    bounds: Rect,
    drag: DragKind,
    tab_pill_rects: Option<&HashMap<u64, Vec<Rect>>>,
) -> Option<WorkspaceDropTarget> {
    if !bounds.is_positive() || !bounds.contains(point) {
        return None;
    }

    let leaves = collect_leaves(&tree.root);
    let shown_strips = leaves_showing_tab_strip(&tree.root, bounds);
    let rects_by_pane = leaf_rects(&tree.root, bounds);

    let mut content_rects = HashMap::with_capacity(leaves.len());
    for leaf in &leaves {
        let Some(&pane_rect) = rects_by_pane.get(&leaf.pane_id) else {
            continue;
        };
        let show_strip = shown_strips.contains(&leaf.pane_id) && pane_rect.height() > LEAF_TAB_BAR_HEIGHT + 16.0;
        let content_top = if show_strip {
            let bar_rect = Rect::from_min_max(
                pane_rect.min,
                Pos2::new(pane_rect.max.x, pane_rect.min.y + LEAF_TAB_BAR_HEIGHT),
            );
            if bar_rect.contains(point) {
                if let DragKind::Tab { source_pane_id, source_pane_tab_count } = drag
                    && leaf.pane_id == source_pane_id
                    && source_pane_tab_count <= 1
                {
                    return None;
                }
                let fallback;
                let pills = match tab_pill_rects.and_then(|m| m.get(&leaf.pane_id)) {
                    Some(recorded) => recorded.as_slice(),
                    None => {
                        fallback = synthetic_tab_pill_rects(bar_rect, leaf.tabs.len());
                        &fallback
                    }
                };
                let insert_index = SplitDropGeometry::tab_insertion_index(point.x, pills);
                let marker_x = tab_insertion_marker_x(bar_rect, pills, insert_index);
                return Some(WorkspaceDropTarget::TabBar {
                    pane_id: leaf.pane_id,
                    bar_rect,
                    insert_index,
                    marker_x,
                });
            }
            bar_rect.max.y
        } else {
            pane_rect.min.y
        };
        content_rects.insert(leaf.pane_id, Rect::from_min_max(Pos2::new(pane_rect.min.x, content_top), pane_rect.max));
    }

    let effective_drag = match drag {
        DragKind::Asset { source_pane_id, .. } => {
            let hovered_shows_viewer = content_rects
                .iter()
                .find(|(_, r)| r.contains(point))
                .and_then(|(&pid, _)| leaves.iter().find(|l| l.pane_id == pid))
                .is_some_and(|l| {
                    l.tabs
                        .iter()
                        .find(|t| t.id == l.active_tab_id)
                        .or_else(|| l.tabs.first())
                        .is_some_and(|t| t.kind == PaneContentKind::Viewer)
                });
            DragKind::Asset {
                source_pane_id,
                target_shows_viewer: hovered_shows_viewer,
            }
        }
        other => other,
    };

    SplitDropGeometry::resolve_target(point, &content_rects, effective_drag, DropSizeLimits::default(), 6.0)
        .map(|t| WorkspaceDropTarget::Pane {
            pane_id: t.pane_id,
            zone: t.zone,
            preview_rect: t.preview_rect,
        })
}

/// Resolves an external cross-window drag target at `point` using the most recent
/// workspace bounds and pill rectangles cached on `ctx` (falling back to `ctx.content_rect()`).
pub fn resolve_external_drop_target(
    ctx: &egui::Context,
    tree: &WorkspaceTreeUi,
    point: Pos2,
    kind: &ExternalWorkspaceDragKind,
) -> Option<WorkspaceDropTarget> {
    let cached = ctx.data(|d| d.get_temp::<CachedWorkspaceLayout>(last_layout_id()));
    let bounds = cached
        .as_ref()
        .map(|c| c.bounds)
        .filter(|r| r.is_positive())
        .unwrap_or_else(|| ctx.content_rect());
    let drag = external_drag_kind_to_drag(kind);
    resolve_drop_target_for_tree(
        point,
        tree,
        bounds,
        drag,
        cached.as_ref().map(|c| &c.tab_pill_rects),
    )
}

fn external_drag_kind_to_drag(kind: &ExternalWorkspaceDragKind) -> DragKind {
    match kind {
        ExternalWorkspaceDragKind::Tab { .. } => DragKind::Tab {
            source_pane_id: u64::MAX,
            source_pane_tab_count: 2,
        },
        ExternalWorkspaceDragKind::Asset { .. } => DragKind::Asset {
            source_pane_id: None,
            target_shows_viewer: false,
        },
    }
}

#[derive(Clone, Debug, Default)]
struct ActiveTabDrag {
    tab_id: u64,
    source_pane_id: u64,
    source_pane_tab_count: usize,
    source_index: usize,
    title: String,
    last_emitted_pos: Option<Pos2>,
}

/// Starts a workspace tab/pane drag from any caller (e.g., single-tab `GridHeaderBar`
/// or Viewer pane grip handle) using the shared global drag state on `ctx`.
pub fn begin_pane_drag(
    ctx: &egui::Context,
    pane_id: u64,
    tab_id: u64,
    pane_tab_count: usize,
    tab_index: usize,
    title: String,
) {
    ctx.data_mut(|d| {
        d.insert_temp(
            active_tab_drag_id(),
            ActiveTabDrag {
                tab_id,
                source_pane_id: pane_id,
                source_pane_tab_count: pane_tab_count,
                source_index: tab_index,
                title,
                last_emitted_pos: None,
            },
        );
    });
}

/// Returns `true` when `pane_id` sits in a multi-pane split and has its `LeafTabBar`
/// hidden, so it should expose a compact grip handle for pane rearrangement.
pub fn pane_needs_drag_handle(tree: &WorkspaceTreeUi, pane_id: u64) -> bool {
    leaf_count(&tree.root) > 1 && !leaves_showing_tab_strip(&tree.root, Rect::NOTHING).contains(&pane_id)
}

/// Returns `(tab_id, tab_index, pane_tab_count, title)` for `pane_id`'s active tab.
pub fn active_tab_info_for_pane(tree: &WorkspaceTreeUi, pane_id: u64) -> Option<(u64, usize, usize, String)> {
    let leaf = collect_leaves(&tree.root).into_iter().find(|l| l.pane_id == pane_id)?;
    let (tab_index, tab) = leaf
        .tabs
        .iter()
        .enumerate()
        .find(|(_, t)| t.id == leaf.active_tab_id)
        .or_else(|| leaf.tabs.first().map(|t| (0, t)))?;
    Some((tab.id, tab_index, leaf.tabs.len(), tab.title.clone()))
}

/// Horizontal space (in logical points) reserved at the top-right of a Viewer pane
/// for the floating `[Grip | Link]` (`62 pt`) or `[Link]` (`36 pt`) capsule.
pub fn viewer_top_right_reserved_width(tree: &WorkspaceTreeUi, pane_id: u64) -> f32 {
    if leaf_count(&tree.root) <= 1 {
        0.0
    } else if pane_needs_drag_handle(tree, pane_id) {
        62.0
    } else {
        36.0
    }
}

fn split_divider_hit_rect(axis: WorkspaceSplitAxis, split_bounds: Rect, first_rect: Rect) -> Rect {
    let half = DIVIDER_HIT_BAND * 0.5;
    match axis {
        WorkspaceSplitAxis::Horizontal => Rect::from_min_max(
            Pos2::new(first_rect.max.x - half, split_bounds.min.y),
            Pos2::new(first_rect.max.x + half, split_bounds.max.y),
        ),
        WorkspaceSplitAxis::Vertical => Rect::from_min_max(
            Pos2::new(split_bounds.min.x, first_rect.max.y - half),
            Pos2::new(split_bounds.max.x, first_rect.max.y + half),
        ),
    }
}

/// Returns `true` when `pos` lies inside any split divider's interactive resize band.
pub fn point_hits_split_divider(root: &WorkspaceNodeUi, bounds: Rect, pos: Pos2) -> bool {
    if !bounds.is_positive() {
        return false;
    }
    match root {
        WorkspaceNodeUi::Leaf { .. } => false,
        WorkspaceNodeUi::Split { axis, ratio, first, second, .. } => {
            let (first_rect, second_rect) = split_rects(*axis, *ratio, first, second, bounds);
            split_divider_hit_rect(*axis, bounds, first_rect).contains(pos)
                || point_hits_split_divider(first, first_rect, pos)
                || point_hits_split_divider(second, second_rect, pos)
        }
    }
}

/// Returns `true` when `pos` lies inside any Viewer pane's top-right floating
/// `[Grip | Link]` / `[Link]` controls pill.
pub fn point_hits_viewer_pane_controls(
    root: &WorkspaceNodeUi,
    bounds: Rect,
    st: &WindowUi,
    f: &Frame<'_>,
    pos: Pos2,
) -> bool {
    if !bounds.is_positive() || st.focus_mode || st.has_open_modal() {
        return false;
    }
    let leaves = collect_leaves(root);
    if leaves.len() <= 1 {
        return false;
    }
    let shown_strips = leaves_showing_tab_strip(root, bounds);
    let rects = leaf_rects(root, bounds);
    for leaf in &leaves {
        let Some(&pane_rect) = rects.get(&leaf.pane_id) else {
            continue;
        };
        let active_tab = leaf
            .tabs
            .iter()
            .find(|t| t.id == leaf.active_tab_id)
            .or_else(|| leaf.tabs.first());
        if active_tab.is_none_or(|t| t.kind != PaneContentKind::Viewer) {
            continue;
        }
        let show_strip = shown_strips.contains(&leaf.pane_id) && pane_rect.height() > LEAF_TAB_BAR_HEIGHT + 16.0;
        let content_top = if show_strip {
            pane_rect.min.y + LEAF_TAB_BAR_HEIGHT
        } else {
            pane_rect.min.y
        };
        let content_rect = Rect::from_min_max(Pos2::new(pane_rect.min.x, content_top), pane_rect.max);
        if let Some((pill_rect, _)) = viewer_controls_pill_rect(
            &leaves,
            &shown_strips,
            bounds,
            content_rect,
            leaf.pane_id,
            leaf.linked_peer,
            st,
            f,
        ) && pill_rect.contains(pos)
        {
            return true;
        }
    }
    false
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

/// Renders an explicit [`WorkspaceTreeUi`] inside `bounds` in a single pass
/// (including split dividers, drag overlays, and floating Viewer pane controls).
pub fn show_workspace_tree_with(
    ui: &mut Ui,
    bounds: Rect,
    tree: &WorkspaceTreeUi,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    show_workspace_tree_pass(ui, bounds, tree, st, f, out, false);
}

/// Pass 1 of the two-pass workspace renderer used by `chrome.rs`: lays out leaf
/// rectangles, renders per-leaf `LeafTabBar` strips, and populates `out.panes`,
/// deferring split dividers, focus indicators, drag overlays, and floating Viewer
/// pane controls until [`show_workspace_post_leaf_overlays`] runs after leaf panes.
pub fn show_workspace_tree_base(
    ui: &mut Ui,
    bounds: Rect,
    tree: &WorkspaceTreeUi,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    show_workspace_tree_pass(ui, bounds, tree, st, f, out, true);
}

fn show_workspace_tree_pass(
    ui: &mut Ui,
    bounds: Rect,
    tree: &WorkspaceTreeUi,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
    defer_overlays: bool,
) {
    if !bounds.is_positive() {
        return;
    }

    let glass_active = f.settings.liquid_glass_transparency && !st.extra.reduce_transparency;
    theme::set_liquid_glass_active(ui.ctx(), glass_active);

    let leaves = collect_leaves(&tree.root);
    let total_leaves = leaves.len();
    let shown_strips = leaves_showing_tab_strip(&tree.root, bounds);

    let all_tabs: Vec<&WorkspaceLeafTab> = leaves.iter().flat_map(|l| l.tabs.iter()).collect();
    let active_tab_id = leaves
        .iter()
        .find(|l| l.pane_id == tree.focused_pane_id)
        .map(|l| l.active_tab_id);
    let titles = TabTitleFormatter::format_tabs(&all_tabs, f.sidebar_data, Some(f.filter.rating), active_tab_id);

    let drag_state_id = active_tab_drag_id();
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
        defer_overlays,
        content_rects: HashMap::new(),
        tab_bar_rects: HashMap::new(),
        tab_pill_rects: HashMap::new(),
    };

    render_node(ui, &tree.root, bounds, &mut render_ctx);
    let content_rects = render_ctx.content_rects;
    let tab_pill_rects = render_ctx.tab_pill_rects;

    if let Some(drag) = active_drag {
        ui.ctx().data_mut(|d| d.insert_temp(drag_state_id, drag));
    }

    ui.ctx().data_mut(|d| {
        d.insert_temp(
            last_layout_id(),
            CachedWorkspaceLayout {
                bounds,
                tab_pill_rects,
                content_rects,
            },
        );
    });

    // Populate backwards-compatible `content` & `split_secondary` from `out.panes`.
    if let Some(first_pane) = out.panes.first() {
        out.content = Some(first_pane.rect);
    }
    if let Some(second_pane) = out.panes.get(1) {
        out.split_secondary = Some(second_pane.rect);
    }

    if !defer_overlays {
        show_workspace_post_leaf_overlays(ui, bounds, tree, st, f, out);
    }
}

/// Pass 2 of the two-pass workspace renderer called by `chrome.rs` AFTER all leaf
/// panes have rendered so leaf widgets never shadow split dividers, drag overlays,
/// active-pane focus bars, or floating Viewer pane controls.
pub fn show_workspace_post_leaf_overlays(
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

    let cached = ui.ctx().data(|d| d.get_temp::<CachedWorkspaceLayout>(last_layout_id()));
    let tab_pill_rects = cached
        .as_ref()
        .map(|c| c.tab_pill_rects.clone())
        .unwrap_or_default();
    let content_rects = cached
        .as_ref()
        .filter(|c| !c.content_rects.is_empty())
        .map(|c| c.content_rects.clone())
        .unwrap_or_else(|| {
            let mut map = HashMap::with_capacity(leaves.len());
            for leaf in &leaves {
                if let Some(&pane_rect) = rects_by_pane.get(&leaf.pane_id) {
                    let show_strip =
                        shown_strips.contains(&leaf.pane_id) && !st.focus_mode && pane_rect.height() > LEAF_TAB_BAR_HEIGHT + 16.0;
                    let content_top = if show_strip {
                        pane_rect.min.y + LEAF_TAB_BAR_HEIGHT
                    } else {
                        pane_rect.min.y
                    };
                    map.insert(
                        leaf.pane_id,
                        Rect::from_min_max(Pos2::new(pane_rect.min.x, content_top), pane_rect.max),
                    );
                }
            }
            map
        });

    // 1. Crisp 2 pt top accent bar on the focused leaf when tab bars are hidden (UX Audit #1).
    if total_leaves > 1
        && !st.focus_mode
        && !shown_strips.contains(&tree.focused_pane_id)
        && let Some(&focused_rect) = rects_by_pane.get(&tree.focused_pane_id)
        && focused_rect.width() > 4.0
        && focused_rect.height() > 4.0
    {
        let accent_bar = Rect::from_min_max(
            focused_rect.min,
            Pos2::new(focused_rect.max.x, (focused_rect.min.y + 2.0).min(focused_rect.max.y)),
        );
        ui.painter().rect_filled(accent_bar, CornerRadius::ZERO, f.palette.accent);
    }

    // 2. Interactive split dividers in `Order::Middle` Areas so leaf widgets never shadow them.
    render_split_dividers_rec(ui, &tree.root, bounds, st, f, out);

    // 3. Floating Viewer pane controls (`[Grip | Link]` or `[Link]`) in `Order::Foreground`
    //    (rendered BEFORE the drag handler so dragging the Viewer grip shows live overlays immediately).
    if !st.focus_mode && !st.has_open_modal() && total_leaves > 1 {
        for leaf in &leaves {
            let active_tab = leaf
                .tabs
                .iter()
                .find(|t| t.id == leaf.active_tab_id)
                .or_else(|| leaf.tabs.first());
            if active_tab.is_none_or(|t| t.kind != PaneContentKind::Viewer) {
                continue;
            }
            let Some(&content_rect) = content_rects.get(&leaf.pane_id) else {
                continue;
            };
            paint_link_pane_pill(
                ui,
                tree,
                &leaves,
                &shown_strips,
                bounds,
                content_rect,
                leaf.pane_id,
                leaf.linked_peer,
                st,
                f,
                out,
            );
        }
    }

    let drag_state_id = active_tab_drag_id();
    let active_drag: Option<ActiveTabDrag> = ui.ctx().data(|d| d.get_temp(drag_state_id));
    let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()));
    let pointer_down = ui.ctx().input(|i| i.pointer.any_down());
    let esc_cancel = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
    let window_rect = ui.ctx().content_rect();
    let asset_pos_id = active_asset_drag_pos_id();

    // 4. In-window Tab / Pane Drag (reorder, cross-pane move/split, tear-off & cross-window streaming).
    if let Some(mut drag) = active_drag {
        let tab_still_exists = leaves.iter().any(|l| l.tabs.iter().any(|t| t.id == drag.tab_id));
        if !tab_still_exists || esc_cancel {
            ui.ctx().data_mut(|d| d.remove_temp::<ActiveTabDrag>(drag_state_id));
            out.actions.push(Action::CrossWindowDragEnd);
        } else {
            let tear_off = pointer_pos.is_some_and(|pos| SplitDropGeometry::is_tear_off(pos, window_rect, 12.0));
            let target = if tear_off {
                None
            } else {
                pointer_pos.and_then(|pos| {
                    resolve_drop_target_for_tree(
                        pos,
                        tree,
                        bounds,
                        DragKind::Tab {
                            source_pane_id: drag.source_pane_id,
                            source_pane_tab_count: drag.source_pane_tab_count,
                        },
                        Some(&tab_pill_rects),
                    )
                })
            };

            if pointer_down {
                match target {
                    Some(WorkspaceDropTarget::TabBar { pane_id: bar_pane_id, bar_rect, insert_index: raw_idx, marker_x }) => {
                        let same_pane = bar_pane_id == drag.source_pane_id;
                        let norm_idx = if same_pane {
                            normalize_tab_insertion_index(raw_idx, Some(drag.source_index))
                        } else {
                            raw_idx
                        };
                        if !same_pane || (drag.source_pane_tab_count > 1 && norm_idx != drag.source_index) {
                            paint_tab_insertion_marker_at(ui.ctx(), f.palette, bar_rect, marker_x);
                        }
                    }
                    Some(WorkspaceDropTarget::Pane { preview_rect, .. }) => {
                        paint_drop_preview(ui.ctx(), f.palette, preview_rect);
                    }
                    None => {}
                }
                if let Some(pos) = pointer_pos {
                    paint_drag_ghost_badge(ui.ctx(), f.palette, pos, &drag.title, Icon::Grid);
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    if drag.last_emitted_pos != Some(pos) {
                        out.actions.push(Action::CrossWindowTabDragUpdate {
                            tab_id: drag.tab_id,
                            title: drag.title.clone(),
                            local_pos: [pos.x, pos.y],
                        });
                        drag.last_emitted_pos = Some(pos);
                    }
                }
                ui.ctx().data_mut(|d| d.insert_temp(drag_state_id, drag));
            } else {
                if tear_off {
                    let pos = pointer_pos.unwrap_or(Pos2::ZERO);
                    out.actions.push(Action::TearOffTabAt {
                        tab_id: drag.tab_id,
                        local_pos: [pos.x, pos.y],
                    });
                } else if let Some(t) = target {
                    match t {
                        WorkspaceDropTarget::TabBar { pane_id: bar_pane_id, insert_index: raw_idx, .. } => {
                            if bar_pane_id == drag.source_pane_id {
                                let norm_idx = normalize_tab_insertion_index(raw_idx, Some(drag.source_index));
                                if drag.source_pane_tab_count > 1 && norm_idx != drag.source_index {
                                    out.actions.push(Action::MoveTabToPaneAt {
                                        tab_id: drag.tab_id,
                                        target_pane_id: bar_pane_id,
                                        split: None,
                                        index: Some(norm_idx),
                                    });
                                }
                            } else {
                                out.actions.push(Action::MoveTabToPaneAt {
                                    tab_id: drag.tab_id,
                                    target_pane_id: bar_pane_id,
                                    split: None,
                                    index: Some(raw_idx),
                                });
                            }
                        }
                        WorkspaceDropTarget::Pane { pane_id, zone, .. } => {
                            let split = zone.split_axis().map(|axis| (axis, zone.inserts_first()));
                            out.actions.push(Action::MoveTabToPaneAt {
                                tab_id: drag.tab_id,
                                target_pane_id: pane_id,
                                split,
                                index: None,
                            });
                        }
                    }
                }
                out.actions.push(Action::CrossWindowDragEnd);
                ui.ctx().data_mut(|d| d.remove_temp::<ActiveTabDrag>(drag_state_id));
            }
        }
        ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(asset_pos_id));
    } else if !st.grid_drag_keys.is_empty() || !st.filmstrip_drag_keys.is_empty() {
        // 2. In-window Asset Drag (Grid thumbnails & Filmstrip tiles) — never interfere over Sidebar.
        let prev_asset_pos: Option<Pos2> = ui.ctx().data(|d| d.get_temp(asset_pos_id));
        let in_sidebar = pointer_pos.is_some_and(|pos| pos.x < bounds.min.x && window_rect.contains(pos));
        let in_inspector = pointer_pos.is_some_and(|pos| pos.x > bounds.max.x && window_rect.contains(pos));

        if esc_cancel {
            st.grid_drag_keys.clear();
            st.grid_drag_paths.clear();
            st.filmstrip_drag_keys.clear();
            ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(asset_pos_id));
            out.actions.push(Action::CrossWindowDragEnd);
        } else if in_sidebar {
            if prev_asset_pos.is_some() {
                ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(asset_pos_id));
                out.actions.push(Action::CrossWindowDragEnd);
            }
            if pointer_down {
                if let Some(pos) = pointer_pos {
                    let count = if !st.grid_drag_keys.is_empty() {
                        st.grid_drag_keys.len()
                    } else {
                        st.filmstrip_drag_keys.len()
                    };
                    let label = if count == 1 { "1 photo".to_owned() } else { format!("{count} photos") };
                    paint_drag_ghost_badge(ui.ctx(), f.palette, pos, &label, Icon::Camera);
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
            } else if !st.filmstrip_drag_keys.is_empty() {
                st.filmstrip_drag_keys.clear();
            }
        } else {
            let source_is_grid = !st.grid_drag_keys.is_empty();
            let item_keys = if source_is_grid {
                st.grid_drag_keys.clone()
            } else {
                st.filmstrip_drag_keys.clone()
            };
            let label = if item_keys.len() == 1 {
                "1 photo".to_owned()
            } else {
                format!("{} photos", item_keys.len())
            };
            let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
            let source_pane_id = find_asset_source_pane_id(
                &leaves,
                &content_rects,
                tree.focused_pane_id,
                press_origin,
                source_is_grid,
            );
            let tear_off = pointer_pos.is_some_and(|pos| {
                SplitDropGeometry::is_tear_off(pos, window_rect, 12.0) || !window_rect.contains(pos)
            });
            let target = if tear_off || in_inspector {
                None
            } else {
                pointer_pos.and_then(|pos| {
                    resolve_drop_target_for_tree(
                        pos,
                        tree,
                        bounds,
                        DragKind::Asset {
                            source_pane_id,
                            target_shows_viewer: false,
                        },
                        Some(&tab_pill_rects),
                    )
                })
            };

            if pointer_down {
                paint_drop_target(ui.ctx(), f.palette, target);
                if let Some(pos) = pointer_pos {
                    paint_drag_ghost_badge(ui.ctx(), f.palette, pos, &label, Icon::Camera);
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    if prev_asset_pos != Some(pos) {
                        out.actions.push(Action::CrossWindowAssetDragUpdate {
                            item_keys,
                            label,
                            local_pos: [pos.x, pos.y],
                        });
                        ui.ctx().data_mut(|d| d.insert_temp(asset_pos_id, pos));
                    }
                }
            } else {
                if tear_off {
                    let pos = pointer_pos.unwrap_or(Pos2::ZERO);
                    out.actions.push(Action::TearOffAssetsAt {
                        item_keys,
                        local_pos: [pos.x, pos.y],
                    });
                } else if let Some(t) = target {
                    out.actions.push(Action::DropAssetsOnPaneAt {
                        item_keys,
                        target_pane_id: t.target_pane_id(),
                        split: t.split(),
                        index: t.tab_index(),
                    });
                }
                if tear_off || target.is_some() || prev_asset_pos.is_some() {
                    out.actions.push(Action::CrossWindowDragEnd);
                }
                st.grid_drag_keys.clear();
                st.grid_drag_paths.clear();
                st.filmstrip_drag_keys.clear();
                ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(asset_pos_id));
            }
        }
    } else {
        ui.ctx().data_mut(|d| d.remove_temp::<Pos2>(asset_pos_id));
        // 3. Cross-window external drag hover preview when another Mirume window drags over this window.
        if let Some(ext) = st.extra.external_workspace_drag.as_ref() {
            let drag = external_drag_kind_to_drag(&ext.kind);
            let target = resolve_drop_target_for_tree(ext.pointer_pos, tree, bounds, drag, Some(&tab_pill_rects));
            paint_drop_target(ui.ctx(), f.palette, target);
            if window_rect.contains(ext.pointer_pos) {
                let (label, icon) = match &ext.kind {
                    ExternalWorkspaceDragKind::Tab { title } => (title.as_str(), Icon::Grid),
                    ExternalWorkspaceDragKind::Asset { label, .. } => (label.as_str(), Icon::Camera),
                };
                paint_drag_ghost_badge(ui.ctx(), f.palette, ext.pointer_pos, label, icon);
            }
        }
    }
}

fn find_asset_source_pane_id(
    leaves: &[LeafView<'_>],
    content_rects: &HashMap<u64, Rect>,
    focused_pane_id: u64,
    press_origin: Option<Pos2>,
    source_is_grid: bool,
) -> Option<u64> {
    let want_kind = if source_is_grid { PaneContentKind::Grid } else { PaneContentKind::Viewer };
    let is_kind = |leaf: &LeafView<'_>| {
        leaf.tabs
            .iter()
            .find(|t| t.id == leaf.active_tab_id)
            .or_else(|| leaf.tabs.first())
            .is_some_and(|t| t.kind == want_kind)
    };
    if let Some(origin) = press_origin
        && let Some((&pid, _)) = content_rects.iter().find(|(_, r)| r.contains(origin))
        && leaves.iter().find(|l| l.pane_id == pid).is_some_and(is_kind)
    {
        return Some(pid);
    }
    leaves
        .iter()
        .find(|l| l.pane_id == focused_pane_id && is_kind(l))
        .or_else(|| leaves.iter().find(|l| is_kind(l)))
        .map(|l| l.pane_id)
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
    defer_overlays: bool,
    content_rects: HashMap<u64, Rect>,
    tab_bar_rects: HashMap<u64, Rect>,
    tab_pill_rects: HashMap<u64, Vec<Rect>>,
}

fn render_node(ui: &mut Ui, node: &WorkspaceNodeUi, rect: Rect, ctx: &mut RenderCtx<'_, '_>) {
    match node {
        WorkspaceNodeUi::Leaf { pane_id, tabs, active_tab_id, linked_peer } => {
            render_leaf(ui, rect, *pane_id, tabs, *active_tab_id, *linked_peer, ctx);
        }
        WorkspaceNodeUi::Split { axis, ratio, first, second, .. } => {
            let (first_rect, second_rect) = split_rects(*axis, *ratio, first, second, rect);
            render_node(ui, first, first_rect, ctx);
            render_node(ui, second, second_rect, ctx);
        }
    }
}

fn render_split_dividers_rec(
    ui: &mut Ui,
    node: &WorkspaceNodeUi,
    rect: Rect,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    if let WorkspaceNodeUi::Split { split_id, axis, ratio, first, second } = node {
        let (first_rect, second_rect) = split_rects(*axis, *ratio, first, second, rect);
        render_split_dividers_rec(ui, first, first_rect, st, f, out);
        render_split_dividers_rec(ui, second, second_rect, st, f, out);
        render_split_divider_area(ui, *split_id, *axis, rect, first_rect, st, f, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_split_divider_area(
    ui: &mut Ui,
    split_id: u64,
    axis: WorkspaceSplitAxis,
    split_bounds: Rect,
    first_rect: Rect,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let p = f.palette;
    let hit_rect = split_divider_hit_rect(axis, split_bounds, first_rect);
    if !hit_rect.is_positive() {
        return;
    }

    let interactive = !st.has_open_modal() && !egui::Popup::is_any_open(ui.ctx());
    let resize_cursor = match axis {
        WorkspaceSplitAxis::Horizontal => CursorIcon::ResizeHorizontal,
        WorkspaceSplitAxis::Vertical => CursorIcon::ResizeVertical,
    };

    // Rendered AFTER all leaf panes inside `CentralPanel`, so reverse-order egui hit-testing
    // guarantees this divider sits above every leaf widget (`grid-header-drag`, `gpu-grid`,
    // `date-timeline`, `viewer-canvas`) on Frame 0 with zero `Area` sizing-pass delay,
    // while staying cleanly underneath `Order::Middle`/`Order::Foreground` modals and popups.
    let resp = ui.interact(
        hit_rect,
        egui::Id::unique(("workspace-split-divider", split_id)),
        if interactive { Sense::click_and_drag() } else { Sense::hover() },
    );

    let active = interactive && (resp.hovered() || resp.dragged());
    if active {
        ui.ctx().set_cursor_icon(resize_cursor);
    }

    if interactive {
        if resp.double_clicked() {
            out.actions.push(Action::SetSplitRatio { split_id, ratio: 0.5 });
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
            out.actions.push(Action::SetSplitRatio {
                split_id,
                ratio: clamp_split_ratio(raw_ratio),
            });
        }
    }

    let hov_t = theme::anim_bool(
        ui.ctx(),
        resp.id.with("hov"),
        active,
        theme::ChromeTiming::QUICK_FADE,
        st.extra.reduce_motion,
    );
    let (stroke_w, line_color) = if hov_t > 0.05 {
        (1.0 + hov_t, p.accent.gamma_multiply(0.35 + 0.50 * hov_t))
    } else {
        (1.0, p.hairline)
    };
    let stroke = Stroke::new(stroke_w, line_color);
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

    // Standalone single-pass focus handling (in two-pass mode `chrome.rs` handles focus
    // after leaf layout with Primary/Secondary clicks and divider/pill guards).
    if !ctx.defer_overlays && !is_focused && ctx.total_leaves > 1 {
        let focus_resp = ui.interact(
            content_rect,
            ui.make_persistent_id(("workspace-pane-focus", pane_id)),
            Sense::click(),
        );
        if focus_resp.clicked() && !ctx.out.actions.contains(&Action::FocusPane(pane_id)) {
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

    // Continuous smooth clearance for macOS traffic lights & floating `[Sidebar][+]` / `[Inspector]` chrome.
    let window_rect = ui.ctx().content_rect();
    let touches_top = rect.min.y <= window_rect.min.y + 1.0 && !ctx.st.focus_mode;
    let touches_left = rect.min.x <= window_rect.min.x + 1.0;
    let touches_right = (rect.max.x - window_rect.max.x).abs() <= 2.0;
    let sidebar_t = ui.ctx().animate_bool_with_time(
        egui::Id::unique("sidebar-panel-slide"),
        !ctx.st.focus_mode && ctx.st.sidebar,
        0.20,
    );
    let inspector_t = ui.ctx().animate_bool_with_time(
        egui::Id::unique("inspector-panel-slide"),
        ctx.st.inspector,
        0.20,
    );
    let floating_lead_right = window_rect.min.x + ctx.f.leading_inset.max(10.0) + 64.0;
    let lead_inset = if touches_top
        && ((sidebar_t < 0.98 && rect.min.x < floating_lead_right) || (touches_left && !ctx.st.sidebar))
    {
        (floating_lead_right - rect.min.x).max(6.0)
    } else {
        6.0
    };
    let floating_trail_left = window_rect.max.x - 42.0;
    let trail_inset = if touches_top
        && ((inspector_t < 0.98 && rect.max.x > floating_trail_left) || (touches_right && !ctx.st.inspector))
    {
        (rect.max.x - floating_trail_left).max(6.0)
    } else {
        6.0
    };

    let inner_min_x = rect.min.x + lead_inset;
    let inner_max_x = (rect.max.x - trail_inset).max(inner_min_x);
    let inner = Rect::from_min_max(
        Pos2::new(inner_min_x, rect.min.y + 3.0),
        Pos2::new(inner_max_x, (rect.max.y - 4.0).max(rect.min.y + 3.0)),
    );
    let count = tabs.len().max(1) as f32;
    let min_needed = count * MIN_TAB_PILL_WIDTH + TAB_PILL_GAP * (count - 1.0);
    let overflows = min_needed > (inner.width() - 26.0).max(0.0) + 0.5;
    let strip_avail_w = (inner.width() - if overflows { 52.0 } else { 26.0 }).max(40.0);
    let share = (strip_avail_w - TAB_PILL_GAP * (count - 1.0)) / count;
    let pill_w = share.floor().clamp(MIN_TAB_PILL_WIDTH, MAX_TAB_PILL_WIDTH);

    // Lay out all interactive child widgets FIRST so window drag never hijacks them.
    let mut interactive_rects: Vec<Rect> = Vec::with_capacity(tabs.len() + 3);
    let mut trailing_empty_start = inner.min.x;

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
            interactive_rects.push(strip_box);
            ui.scope_builder(UiBuilder::new().max_rect(strip_box), |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt(("leaf-tab-scroll", pane_id))
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .scroll_source(egui::scroll_area::ScrollSource::MOUSE_WHEEL)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = TAB_PILL_GAP;
                            for (tab_index, tab) in tabs.iter().enumerate() {
                                let formatted = ctx.titles.get(&tab.id);
                                let pill_rect = render_tab_pill(
                                    ui,
                                    pane_id,
                                    tab_index,
                                    tabs.len(),
                                    tab,
                                    formatted,
                                    tab.id == active_tab_id,
                                    is_focused,
                                    is_linked && tab.id == active_tab_id,
                                    pill_w,
                                    ctx,
                                );
                                interactive_rects.push(pill_rect);
                            }
                        });
                    });
            });

            // Overflow chevron dropdown menu
            if overflows {
                let (ov_rect, ov_resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                interactive_rects.push(ov_rect);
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
            interactive_rects.push(plus_rect);
            trailing_empty_start = plus_rect.max.x + 2.0;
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
                    ctx.out.actions.push(Action::DuplicateTabInPane {
                        pane_id,
                        tab_id: active_tab_id,
                    });
                } else {
                    ctx.out.actions.push(Action::NewTabInPane(pane_id));
                }
            }
        },
    );

    // AccessKit label for the strip (`Sense::hover()` never intercepts pointer clicks/drags).
    let strip_id = ui.make_persistent_id(("leaf-tab-bar", pane_id));
    let a11y_resp = ui.interact(rect, strip_id, Sense::hover());
    a11y_resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::TabList,
            true,
            if marks_focus { "Active Pane Tabs" } else { "Tabs" },
        )
    });

    // Empty trailing drag band registered strictly AFTER & OUTSIDE all child interactive rects.
    let drag_band = Rect::from_min_max(
        Pos2::new(trailing_empty_start.min(inner.max.x), rect.min.y),
        Pos2::new(inner.max.x, rect.max.y),
    );
    if drag_band.width() >= 4.0 && drag_band.height() >= 4.0 {
        let bg_resp = ui.interact(drag_band, strip_id.with("empty-drag"), Sense::click_and_drag());
        let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
        let pointer_in_child = press_origin.is_some_and(|pt| interactive_rects.iter().any(|r| r.contains(pt)));
        let drag_active = ctx.active_drag.is_some()
            || !ctx.st.grid_drag_keys.is_empty()
            || !ctx.st.filmstrip_drag_keys.is_empty();

        if !is_focused && bg_resp.clicked() && !ctx.out.actions.contains(&Action::FocusPane(pane_id)) {
            ctx.out.actions.push(Action::FocusPane(pane_id));
        }
        if touches_top && !pointer_in_child && !drag_active && !ctx.st.has_open_modal() {
            if bg_resp.drag_started() {
                ctx.out.actions.push(Action::StartWindowDrag);
            }
            if bg_resp.double_clicked() {
                ctx.out.actions.push(Action::ZoomWindow);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tab_pill(
    ui: &mut Ui,
    pane_id: u64,
    tab_index: usize,
    pane_tab_count: usize,
    tab: &WorkspaceLeafTab,
    formatted: Option<&FormattedTabTitle>,
    is_selected: bool,
    is_focused_leaf: bool,
    is_linked: bool,
    width: f32,
    ctx: &mut RenderCtx<'_, '_>,
) -> Rect {
    let p = ctx.f.palette;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, TAB_PILL_HEIGHT), Sense::click_and_drag());
    ctx.tab_pill_rects.entry(pane_id).or_default().push(rect);
    let hovered = resp.hovered();
    let shows_close = hovered || (is_selected && width >= 130.0);

    let close_rect = Rect::from_min_size(Pos2::new(rect.left() + 3.0, rect.center().y - 8.0), Vec2::splat(16.0));
    let close_hit = shows_close && resp.interact_pointer_pos().is_some_and(|pos| close_rect.contains(pos));
    let press_origin = ui.ctx().input(|i| i.pointer.press_origin());
    let started_on_close = shows_close && press_origin.is_some_and(|pos| close_rect.contains(pos));

    if resp.middle_clicked() {
        ctx.out.actions.push(Action::CloseTab(tab.id));
    } else if resp.clicked() {
        if close_hit {
            ctx.out.actions.push(Action::CloseTab(tab.id));
        } else {
            ctx.out.actions.push(Action::SelectTab(tab.id));
        }
    }

    let title_str = formatted.map_or(tab.title.as_str(), |ft| ft.title.as_str());
    if resp.drag_started() && !started_on_close {
        *ctx.active_drag = Some(ActiveTabDrag {
            tab_id: tab.id,
            source_pane_id: pane_id,
            source_pane_tab_count: pane_tab_count,
            source_index: tab_index,
            title: title_str.to_owned(),
            last_emitted_pos: None,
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
    let resp = resp.on_hover_cursor(CursorIcon::Grab).on_hover_text(tooltip);
    if resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    ctx_menu::context_menu(&resp, p, |ui| {
        if ctx_menu::item(ui, Lucide::Plus, ctx.f.tr.t("tab-new")).clicked() {
            ctx.out.actions.push(Action::NewTabInPane(pane_id));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Copy, ctx.f.tr.t("ctx-duplicate-tab")).clicked() {
            ctx.out.actions.push(Action::DuplicateTabInPane {
                pane_id,
                tab_id: tab.id,
            });
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::Columns2, ctx.f.tr.t("cmd-pane-split-right")).clicked() {
            ctx.out.actions.push(Action::SplitPane {
                pane_id,
                axis: WorkspaceSplitAxis::Horizontal,
            });
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Rows2, ctx.f.tr.t("cmd-pane-split-down")).clicked() {
            ctx.out.actions.push(Action::SplitPane {
                pane_id,
                axis: WorkspaceSplitAxis::Vertical,
            });
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::AppWindowMac, ctx.f.tr.t("ctx-move-tab-new-window")).clicked() {
            ctx.out.actions.push(Action::TearOffTabToNewWindow(tab.id));
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::X, ctx.f.tr.t("cmd-tab-close")).clicked() {
            ctx.out.actions.push(Action::CloseTab(tab.id));
            ui.close();
        }
        if ctx_menu::item_enabled(ui, pane_tab_count > 1, Lucide::X, ctx.f.tr.t("ctx-close-other-tabs")).clicked() {
            ctx.out.actions.push(Action::CloseOtherTabsInPane {
                pane_id,
                keep_tab_id: tab.id,
            });
            ui.close();
        }
    });
    rect
}

#[allow(clippy::too_many_arguments)]
fn viewer_controls_pill_rect(
    leaves: &[LeafView<'_>],
    shown_strips: &HashSet<u64>,
    bounds: Rect,
    content_rect: Rect,
    pane_id: u64,
    linked_peer: Option<u64>,
    st: &WindowUi,
    f: &Frame<'_>,
) -> Option<(Rect, bool)> {
    if st.has_open_modal() || st.focus_mode || leaves.len() <= 1 {
        return None;
    }

    let linked_to_grid = linked_peer.is_some_and(|peer_id| {
        leaves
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
        && !f.items.is_empty()
        && st.filmstrip_pinned
        && !st.focus_mode
        && st.filmstrip_edge == crate::state::FilmstripEdge::Left;
    let left_fs_inset = if left_fs_docked {
        let left_max = (content_rect.width() - 120.0).clamp(70.0, 336.0);
        st.filmstrip_left_width.clamp(70.0, left_max).round()
    } else {
        0.0
    };
    let photo_rect = Rect::from_min_max(
        Pos2::new((content_rect.min.x + left_fs_inset).min(content_rect.max.x), content_rect.min.y),
        content_rect.max,
    );
    if photo_rect.width() < 96.0 || photo_rect.height() < 64.0 {
        return None;
    }

    let needs_grip = !shown_strips.contains(&pane_id);
    let pill_w = if needs_grip { 54.0 } else { 28.0 };
    let pill_h = 24.0;

    let mut right_edge = photo_rect.max.x - 10.0;
    let touches_top_right_inspector_closed = !st.inspector
        && !st.inspector_peeked
        && (photo_rect.max.x - bounds.max.x).abs() < 2.0
        && (photo_rect.min.y - bounds.min.y).abs() < 2.0;
    if touches_top_right_inspector_closed {
        right_edge -= 38.0;
    }
    let pill_x = (right_edge - pill_w).max(photo_rect.min.x + 6.0);
    let pill_y = photo_rect.min.y + 6.0;
    Some((Rect::from_min_size(Pos2::new(pill_x, pill_y), Vec2::new(pill_w, pill_h)), needs_grip))
}

#[allow(clippy::too_many_arguments)]
fn paint_link_pane_pill(
    ui: &mut Ui,
    tree: &WorkspaceTreeUi,
    leaves: &[LeafView<'_>],
    shown_strips: &HashSet<u64>,
    bounds: Rect,
    content_rect: Rect,
    pane_id: u64,
    linked_peer: Option<u64>,
    st: &WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let Some((target_rect, needs_grip)) =
        viewer_controls_pill_rect(leaves, shown_strips, bounds, content_rect, pane_id, linked_peer, st, f)
    else {
        return;
    };

    let linked = linked_peer.is_some();
    let is_light = theme::surround_is_light(f.surround_bg);
    let scheme = SurroundScheme { is_light };
    let tip = if linked { "Unlink Pane (Grid ↔ Viewer)" } else { "Link Pane (Grid ↔ Viewer)" };

    egui::Area::new(egui::Id::unique(("workspace-link-pane-area", pane_id)))
        .order(Order::Foreground)
        .fixed_pos(target_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let (pill_rect, _) = ui.allocate_exact_size(target_rect.size(), Sense::hover());

            if needs_grip {
                let grip_rect = Rect::from_min_size(pill_rect.min, Vec2::new(26.0, pill_rect.height()));
                let link_rect = Rect::from_min_size(
                    Pos2::new(pill_rect.min.x + 26.0, pill_rect.min.y),
                    Vec2::new(28.0, pill_rect.height()),
                );
                let grip_resp = ui
                    .interact(grip_rect, egui::Id::unique(("workspace-viewer-grip", pane_id)), Sense::click_and_drag())
                    .on_hover_cursor(CursorIcon::Grab)
                    .on_hover_text(f.tr.t("pane-drag-handle-tooltip"));
                if grip_resp.dragged() {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                let link_resp = ui
                    .interact(link_rect, egui::Id::unique(("workspace-viewer-link", pane_id)), Sense::click())
                    .on_hover_text(tip);

                let hovered = grip_resp.hovered() || grip_resp.dragged() || link_resp.hovered();
                let hov_t = theme::anim_bool(
                    ui.ctx(),
                    egui::Id::unique(("workspace-viewer-pill-hov", pane_id)),
                    hovered,
                    theme::ChromeTiming::QUICK_FADE,
                    st.extra.reduce_motion,
                );
                // Multi-button capsule: interactive_press MUST be 0.0.
                crate::widgets::paint_glass_pill_shell(
                    ui.painter(),
                    out,
                    pill_rect,
                    ui.ctx().pixels_per_point(),
                    is_light,
                    0.0,
                    hov_t,
                    1.0,
                );

                let grip_color = if grip_resp.hovered() || grip_resp.dragged() {
                    scheme.ink_primary()
                } else {
                    scheme.ink_secondary()
                };
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(grip_rect.center(), Vec2::splat(12.0)),
                    Icon::Grip,
                    grip_color,
                );

                ui.painter().vline(
                    pill_rect.min.x + 26.0,
                    (pill_rect.min.y + 5.0)..=(pill_rect.max.y - 5.0),
                    Stroke::new(1.0, scheme.rim_color(0.0, 1.0)),
                );

                let link_color = if linked { f.palette.accent } else { scheme.ink_primary() };
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(link_rect.center(), Vec2::splat(13.0)),
                    Icon::Link,
                    link_color,
                );

                if grip_resp.drag_started()
                    && let Some((tab_id, tab_index, pane_tab_count, title)) = active_tab_info_for_pane(tree, pane_id)
                {
                    begin_pane_drag(ui.ctx(), pane_id, tab_id, pane_tab_count, tab_index, title);
                }
                if link_resp.clicked() {
                    out.actions.push(Action::ToggleLinkPanes(pane_id));
                }
            } else {
                let resp = ui
                    .interact(pill_rect, egui::Id::unique(("workspace-viewer-link", pane_id)), Sense::click())
                    .on_hover_text(tip);
                let hovered = resp.hovered();
                let pressed = if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 };
                let hov_t = theme::anim_bool(
                    ui.ctx(),
                    resp.id.with("hov"),
                    hovered,
                    theme::ChromeTiming::QUICK_FADE,
                    st.extra.reduce_motion,
                );
                crate::widgets::paint_glass_pill_shell(
                    ui.painter(),
                    out,
                    pill_rect,
                    ui.ctx().pixels_per_point(),
                    is_light,
                    pressed,
                    hov_t,
                    1.0,
                );

                let icon_color = if linked { f.palette.accent } else { scheme.ink_primary() };
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(pill_rect.center(), Vec2::splat(13.0)),
                    Icon::Link,
                    icon_color,
                );
                if resp.clicked() {
                    out.actions.push(Action::ToggleLinkPanes(pane_id));
                }
            }
        });
}

fn paint_drop_target(ctx: &egui::Context, p: &Palette, target: Option<WorkspaceDropTarget>) {
    match target {
        Some(WorkspaceDropTarget::TabBar { bar_rect, marker_x, .. }) => {
            paint_tab_insertion_marker_at(ctx, p, bar_rect, marker_x);
        }
        Some(WorkspaceDropTarget::Pane { preview_rect, .. }) => {
            paint_drop_preview(ctx, p, preview_rect);
        }
        None => {}
    }
}

fn paint_drop_preview(ctx: &egui::Context, p: &Palette, preview_rect: Rect) {
    let painter = ctx.layer_painter(egui::LayerId::new(Order::Foreground, egui::Id::unique("workspace-drop-preview")));
    let radius = CornerRadius::same(10);
    painter.rect_filled(preview_rect, radius, p.accent.gamma_multiply(0.16));
    painter.rect_stroke(
        preview_rect,
        radius,
        Stroke::new(2.0, p.accent.gamma_multiply(0.85)),
        StrokeKind::Inside,
    );
}

fn paint_tab_insertion_marker_at(ctx: &egui::Context, p: &Palette, bar_rect: Rect, x: f32) {
    let painter = ctx.layer_painter(egui::LayerId::new(Order::Foreground, egui::Id::unique("workspace-tab-insert")));
    let clamped_x = x.clamp(bar_rect.min.x + 2.0, (bar_rect.max.x - 2.0).max(bar_rect.min.x + 2.0));
    painter.vline(
        clamped_x,
        (bar_rect.min.y + 4.0)..=(bar_rect.max.y - 5.0),
        Stroke::new(2.0, p.accent),
    );
}

fn paint_drag_ghost_badge(ctx: &egui::Context, p: &Palette, ptr: Pos2, label: &str, icon: Icon) {
    let painter = ctx.layer_painter(egui::LayerId::new(Order::Tooltip, egui::Id::unique("workspace-drag-ghost")));
    let mut job = LayoutJob::single_section(
        label.to_owned(),
        TextFormat {
            font_id: FontId::new(11.5, semibold()),
            color: p.text,
            ..Default::default()
        },
    );
    job.wrap = TextWrapping {
        max_width: 180.0,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let pad_x = 8.0;
    let icon_w = 12.0;
    let gap = 5.0;
    let w = (pad_x + icon_w + gap + galley.size().x + pad_x).max(48.0);
    let h = 24.0;
    let badge_rect = Rect::from_min_size(Pos2::new(ptr.x + 14.0, ptr.y + 12.0), Vec2::new(w, h));
    let radius = CornerRadius::same(7);
    painter.rect_filled(badge_rect, radius, p.surface_elevated);
    painter.rect_stroke(
        badge_rect,
        radius,
        Stroke::new(1.0, p.accent.gamma_multiply(0.70)),
        StrokeKind::Inside,
    );
    let icon_rect = Rect::from_center_size(
        Pos2::new(badge_rect.min.x + pad_x + icon_w * 0.5, badge_rect.center().y),
        Vec2::splat(icon_w),
    );
    icons::paint(&painter, icon_rect, icon, p.accent);
    painter.galley(
        Pos2::new(
            badge_rect.min.x + pad_x + icon_w + gap,
            badge_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        p.text,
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::i18n::{Language, Tr};
    use crate::state::{CompareChoice, GridFilter, Settings, SurroundBg};
    use crate::theme::{Palette, SystemLook};

    fn sample_tab(id: u64, title: &str, kind: PaneContentKind) -> WorkspaceLeafTab {
        WorkspaceLeafTab {
            id,
            title: title.to_owned(),
            kind,
            scope: SidebarScope::AllMedia,
            filtered: false,
        }
    }

    #[test]
    fn tab_reorder_index_normalization_covers_rightward_and_leftward_moves() {
        // Pure normalization math on [A, B, C] (indices 0, 1, 2):
        // Dragging A (source 0) between B and C -> raw_index = 2 -> normalized = 1 -> [B, A, C].
        assert_eq!(normalize_tab_insertion_index(2, Some(0)), 1);
        // Dragging A (source 0) after C -> raw_index = 3 -> normalized = 2 -> [B, C, A].
        assert_eq!(normalize_tab_insertion_index(3, Some(0)), 2);
        // Dragging C (source 2) between A and B -> raw_index = 1 -> normalized = 1 -> [A, C, B].
        assert_eq!(normalize_tab_insertion_index(1, Some(2)), 1);
        // Dragging C (source 2) before A -> raw_index = 0 -> normalized = 0 -> [C, A, B].
        assert_eq!(normalize_tab_insertion_index(0, Some(2)), 0);
        // Cross-pane drop (source_index = None) keeps raw_index untouched.
        assert_eq!(normalize_tab_insertion_index(2, None), 2);

        // End-to-end UI test: 3-tab single-pane LeafTabBar (`[A, B, C]`)
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sd = SidebarData::default();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let roots = [PathBuf::from("/photos")];
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);

        let mut st = WindowUi::default();
        st.extra.workspace_tree = WorkspaceTreeUi {
            root: WorkspaceNodeUi::Leaf {
                pane_id: 1,
                tabs: vec![
                    sample_tab(10, "Alpha", PaneContentKind::Grid),
                    sample_tab(20, "Beta", PaneContentKind::Grid),
                    sample_tab(30, "Gamma", PaneContentKind::Grid),
                ],
                active_tab_id: 10,
                linked_peer: None,
            },
            focused_pane_id: 1,
            closed_tabs_count: 0,
        };

        let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0));
        let frame = Frame {
            tr: &tr,
            palette: &palette,
            roots: &roots,
            sidebar_data: &sd,
            scope: &scope,
            filter: &filter,
            tabs: &[],
            items: &[],
            total_items: 0,
            selected_index: None,
            selected_count: 0,
            selected_total_bytes: 0,
            selected_items: &[],
            selected_item: None,
            selected_exif: None,
            selected_note: None,
            selected_tags: &[],
            selected_snapshots: &[],
            selected_copies: &[],
            active_copy_id: None,
            styles: &[],
            has_copied_recipe: false,
            history_entries: &[],
            history_cursor: 0,
            viewing: false,
            split_active: false,
            last_scan: None,
            progress: None,
            grid_headers: &[],
            visible_tiles: &[],
            day_bands: &[],
            grid_visible_fraction: 1.0,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: &thumbs,
            filmstrip_thumb_sizes: &thumb_sizes,
            viewer_zoom_pct: None,
            viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
            compare: CompareChoice::Off,
            surround_bg: SurroundBg::Dark,
            histogram: None,
            video_playing: None,
            video_time: None,
            video_muted: false,
            video_volume: 1.0,
            log_label: None,
            recipe: None,
            can_undo_edit: false,
            can_redo_edit: false,
            full_screen: false,
            mac: true,
            leading_inset: 84.0,
            surface: "EDR",
            headroom: None,
            fps: Some(120.0),
            cache_bytes: 0,
            team_status: None,
            updates_available: false,
            app_version: "0.1.0",
            settings: Settings::default(),
        };

        // Warm up layout to record pill positions.
        let mut f0 = ctx.run_ui(egui::RawInput { screen_rect: Some(bounds), ..Default::default() }, |ui| {
            let mut out = Output::default();
            show_workspace_tree(ui, bounds, &mut st, &frame, &mut out);
        });
        f0.textures_delta.clear();

        let pills = ctx
            .data(|d| d.get_temp::<CachedWorkspaceLayout>(last_layout_id()))
            .and_then(|l| l.tab_pill_rects.get(&1).cloned())
            .expect("3 tab pill rects");
        assert_eq!(pills.len(), 3);

        // Rightward: drag Tab A (index 0) past B's center, between B and C -> index = 1 ([B, A, C]).
        let start_a = pills[0].center();
        let between_b_c = Pos2::new((pills[1].center().x + pills[2].center().x) * 0.5, pills[0].center().y);
        for events in [
            vec![
                egui::Event::PointerMoved(start_a),
                egui::Event::PointerButton {
                    pos: start_a,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            vec![egui::Event::PointerMoved(between_b_c)],
        ] {
            let mut step = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(bounds),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut out = Output::default();
                    show_workspace_tree(ui, bounds, &mut st, &frame, &mut out);
                },
            );
            step.textures_delta.clear();
        }
        let mut right_out = Output::default();
        let mut f_right = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(bounds),
                events: vec![egui::Event::PointerButton {
                    pos: between_b_c,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                show_workspace_tree(ui, bounds, &mut st, &frame, &mut right_out);
            },
        );
        f_right.textures_delta.clear();
        assert!(
            right_out.actions.contains(&Action::MoveTabToPaneAt {
                tab_id: 10,
                target_pane_id: 1,
                split: None,
                index: Some(1),
            }),
            "expected rightward reorder to index 1 ([B, A, C]), got {:?}",
            right_out.actions
        );
        assert!(!right_out.actions.contains(&Action::StartWindowDrag));

        // Leftward: drag Tab C (index 2) between A and B -> index = 1 ([A, C, B]).
        let start_c = pills[2].center();
        let between_a_b = Pos2::new((pills[0].center().x + pills[1].center().x) * 0.5, pills[2].center().y);
        for events in [
            vec![
                egui::Event::PointerMoved(start_c),
                egui::Event::PointerButton {
                    pos: start_c,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            vec![egui::Event::PointerMoved(between_a_b)],
        ] {
            let mut step = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(bounds),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut out = Output::default();
                    show_workspace_tree(ui, bounds, &mut st, &frame, &mut out);
                },
            );
            step.textures_delta.clear();
        }
        let mut left_out = Output::default();
        let mut f_left = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(bounds),
                events: vec![egui::Event::PointerButton {
                    pos: between_a_b,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                show_workspace_tree(ui, bounds, &mut st, &frame, &mut left_out);
            },
        );
        f_left.textures_delta.clear();
        assert!(
            left_out.actions.contains(&Action::MoveTabToPaneAt {
                tab_id: 30,
                target_pane_id: 1,
                split: None,
                index: Some(1),
            }),
            "expected leftward reorder to index 1 ([A, C, B]), got {:?}",
            left_out.actions
        );
        assert!(!left_out.actions.contains(&Action::StartWindowDrag));
    }

    #[test]
    fn single_pane_split_drop_geometry_handles_asset_and_tab_drags_and_external_helper() {
        let single_tree = WorkspaceTreeUi::default();
        let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));
        let asset_drag = DragKind::Asset {
            source_pane_id: Some(1),
            target_shows_viewer: false,
        };

        // Single-pane Grid splits cleanly into Left, Right, Top, Bottom; Center self-drop is None.
        let left = resolve_drop_target_for_tree(Pos2::new(60.0, 360.0), &single_tree, bounds, asset_drag, None)
            .expect("left split");
        assert_eq!(left.target_pane_id(), 1);
        assert_eq!(left.split(), Some((WorkspaceSplitAxis::Horizontal, true)));

        let right = resolve_drop_target_for_tree(Pos2::new(1220.0, 360.0), &single_tree, bounds, asset_drag, None)
            .expect("right split");
        assert_eq!(right.split(), Some((WorkspaceSplitAxis::Horizontal, false)));

        let top = resolve_drop_target_for_tree(Pos2::new(640.0, 40.0), &single_tree, bounds, asset_drag, None)
            .expect("top split");
        assert_eq!(top.split(), Some((WorkspaceSplitAxis::Vertical, true)));

        let bottom = resolve_drop_target_for_tree(Pos2::new(640.0, 680.0), &single_tree, bounds, asset_drag, None)
            .expect("bottom split");
        assert_eq!(bottom.split(), Some((WorkspaceSplitAxis::Vertical, false)));

        assert!(
            resolve_drop_target_for_tree(Pos2::new(640.0, 360.0), &single_tree, bounds, asset_drag, None).is_none(),
            "dropping dragged grid asset onto its own grid center must be a no-op"
        );

        // Multi-tab single-pane allows splitting itself via DragKind::Tab onto any edge.
        let multi_tab_single = WorkspaceTreeUi {
            root: WorkspaceNodeUi::Leaf {
                pane_id: 1,
                tabs: vec![
                    sample_tab(1, "All Media", PaneContentKind::Grid),
                    sample_tab(2, "Selects", PaneContentKind::Grid),
                ],
                active_tab_id: 1,
                linked_peer: None,
            },
            focused_pane_id: 1,
            closed_tabs_count: 0,
        };
        let tab_drag = DragKind::Tab {
            source_pane_id: 1,
            source_pane_tab_count: 2,
        };
        let tab_right = resolve_drop_target_for_tree(Pos2::new(1220.0, 360.0), &multi_tab_single, bounds, tab_drag, None)
            .expect("single-pane multi-tab can split right");
        assert_eq!(tab_right.split(), Some((WorkspaceSplitAxis::Horizontal, false)));

        // External cross-window drag target resolution (works on single-pane Center too!).
        let ctx = egui::Context::default();
        let ext_tab = ExternalWorkspaceDragKind::Tab {
            title: "Other Window Tab".to_owned(),
        };
        let ext_center = resolve_external_drop_target(&ctx, &single_tree, Pos2::new(640.0, 360.0), &ext_tab);
        // Without cached bounds, falls back to ctx.content_rect(); let's test explicit bounds via resolve_drop_target_for_tree:
        let _ = ext_center;
        let ext_center_explicit = resolve_drop_target_for_tree(
            Pos2::new(640.0, 360.0),
            &single_tree,
            bounds,
            external_drag_kind_to_drag(&ext_tab),
            None,
        )
        .expect("external tab can merge onto center of another window's single pane");
        assert_eq!(ext_center_explicit.target_pane_id(), 1);
        assert_eq!(ext_center_explicit.split(), None);
        assert_eq!(ext_center_explicit.tab_index(), None);

        // Dropping onto a multi-tab single pane's LeafTabBar resolves to TabBar insertion slot.
        let bar_drop = resolve_drop_target_for_tree(
            Pos2::new(260.0, 14.0),
            &multi_tab_single,
            bounds,
            external_drag_kind_to_drag(&ExternalWorkspaceDragKind::Asset {
                keys: vec![42],
                label: "1 photo".to_owned(),
            }),
            None,
        )
        .expect("asset drop on LeafTabBar");
        assert!(matches!(
            bar_drop,
            WorkspaceDropTarget::TabBar { pane_id: 1, insert_index: 1, .. }
        ));
    }

    #[test]
    fn in_window_asset_drag_splits_single_pane_respects_sidebar_and_tears_off() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sd = SidebarData::default();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let roots = [PathBuf::from("/photos")];
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));
        let workspace_bounds = Rect::from_min_max(Pos2::new(220.0, 0.0), Pos2::new(1280.0, 720.0));

        let frame = Frame {
            tr: &tr,
            palette: &palette,
            roots: &roots,
            sidebar_data: &sd,
            scope: &scope,
            filter: &filter,
            tabs: &[],
            items: &[],
            total_items: 0,
            selected_index: None,
            selected_count: 0,
            selected_total_bytes: 0,
            selected_items: &[],
            selected_item: None,
            selected_exif: None,
            selected_note: None,
            selected_tags: &[],
            selected_snapshots: &[],
            selected_copies: &[],
            active_copy_id: None,
            styles: &[],
            has_copied_recipe: false,
            history_entries: &[],
            history_cursor: 0,
            viewing: false,
            split_active: false,
            last_scan: None,
            progress: None,
            grid_headers: &[],
            visible_tiles: &[],
            day_bands: &[],
            grid_visible_fraction: 1.0,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: &thumbs,
            filmstrip_thumb_sizes: &thumb_sizes,
            viewer_zoom_pct: None,
            viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
            compare: CompareChoice::Off,
            surround_bg: SurroundBg::Dark,
            histogram: None,
            video_playing: None,
            video_time: None,
            video_muted: false,
            video_volume: 1.0,
            log_label: None,
            recipe: None,
            can_undo_edit: false,
            can_redo_edit: false,
            full_screen: false,
            mac: true,
            leading_inset: 84.0,
            surface: "EDR",
            headroom: None,
            fps: Some(120.0),
            cache_bytes: 0,
            team_status: None,
            updates_available: false,
            app_version: "0.1.0",
            settings: Settings::default(),
        };

        // 1. Hovering over Sidebar does NOT consume or clear grid_drag_keys on release.
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);
        let mut st = WindowUi {
            grid_drag_keys: vec![101, 102],
            ..WindowUi::default()
        };
        let sidebar_pos = Pos2::new(110.0, 300.0);
        let mut sidebar_out = Output::default();
        let mut f_sb = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(sidebar_pos),
                    egui::Event::PointerButton {
                        pos: sidebar_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                show_workspace_tree(ui, workspace_bounds, &mut st, &frame, &mut sidebar_out);
            },
        );
        f_sb.textures_delta.clear();
        assert_eq!(st.grid_drag_keys, vec![101, 102]);
        assert!(sidebar_out.actions.is_empty());

        // 2. Dragging onto Right split edge of single-pane workspace emits CrossWindowAssetDragUpdate & DropAssetsOnPaneAt.
        let right_edge = Pos2::new(1220.0, 360.0);
        let mut drag_out = Output::default();
        let mut f_drag = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(right_edge)],
                ..Default::default()
            },
            |ui| {
                show_workspace_tree(ui, workspace_bounds, &mut st, &frame, &mut drag_out);
            },
        );
        f_drag.textures_delta.clear();
        assert!(drag_out.actions.iter().any(|a| matches!(
            a,
            Action::CrossWindowAssetDragUpdate { item_keys, label, .. }
            if item_keys == &[101, 102] && label == "2 photos"
        )));

        let mut drop_out = Output::default();
        let mut f_drop = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerButton {
                    pos: right_edge,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                show_workspace_tree(ui, workspace_bounds, &mut st, &frame, &mut drop_out);
            },
        );
        f_drop.textures_delta.clear();
        assert!(drop_out.actions.contains(&Action::DropAssetsOnPaneAt {
            item_keys: vec![101, 102],
            target_pane_id: 1,
            split: Some((WorkspaceSplitAxis::Horizontal, false)),
            index: None,
        }));
        assert!(drop_out.actions.contains(&Action::CrossWindowDragEnd));
        assert!(st.grid_drag_keys.is_empty());

        // 3. Releasing Filmstrip asset outside window emits TearOffAssetsAt + CrossWindowDragEnd.
        st.filmstrip_drag_keys = vec![77];
        let outside = Pos2::new(1340.0, 200.0);
        let mut f_step = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(outside),
                    egui::Event::PointerButton {
                        pos: outside,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                let mut o = Output::default();
                show_workspace_tree(ui, workspace_bounds, &mut st, &frame, &mut o);
            },
        );
        f_step.textures_delta.clear();
        let mut tear_out = Output::default();
        let mut f_tear = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerButton {
                    pos: outside,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                show_workspace_tree(ui, workspace_bounds, &mut st, &frame, &mut tear_out);
            },
        );
        f_tear.textures_delta.clear();
        assert!(tear_out.actions.contains(&Action::TearOffAssetsAt {
            item_keys: vec![77],
            local_pos: [1340.0, 200.0],
        }));
        assert!(tear_out.actions.contains(&Action::CrossWindowDragEnd));
        assert!(st.filmstrip_drag_keys.is_empty());
    }

    #[test]
    fn unfocused_pane_new_tab_action_external_drag_overlay_and_window_drag_guard() {
        let tr = Tr::new(Language::English);
        let palette = Palette::new(SystemLook { dark: true, accent: None });
        let sd = SidebarData::default();
        let scope = SidebarScope::AllMedia;
        let filter = GridFilter::default();
        let roots = [PathBuf::from("/photos")];
        let thumbs = HashMap::new();
        let thumb_sizes = HashMap::new();
        let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));

        let frame = Frame {
            tr: &tr,
            palette: &palette,
            roots: &roots,
            sidebar_data: &sd,
            scope: &scope,
            filter: &filter,
            tabs: &[],
            items: &[],
            total_items: 0,
            selected_index: None,
            selected_count: 0,
            selected_total_bytes: 0,
            selected_items: &[],
            selected_item: None,
            selected_exif: None,
            selected_note: None,
            selected_tags: &[],
            selected_snapshots: &[],
            selected_copies: &[],
            active_copy_id: None,
            styles: &[],
            has_copied_recipe: false,
            history_entries: &[],
            history_cursor: 0,
            viewing: false,
            split_active: false,
            last_scan: None,
            progress: None,
            grid_headers: &[],
            visible_tiles: &[],
            day_bands: &[],
            grid_visible_fraction: 1.0,
            grid_tile: 160.0,
            grid_scroll_fraction: 0.0,
            grid_date_range: None,
            filmstrip_thumbs: &thumbs,
            filmstrip_thumb_sizes: &thumb_sizes,
            viewer_zoom_pct: None,
            viewer_visible_rect: [0.0, 0.0, 1.0, 1.0],
            compare: CompareChoice::Off,
            surround_bg: SurroundBg::Dark,
            histogram: None,
            video_playing: None,
            video_time: None,
            video_muted: false,
            video_volume: 1.0,
            log_label: None,
            recipe: None,
            can_undo_edit: false,
            can_redo_edit: false,
            full_screen: false,
            mac: true,
            leading_inset: 84.0,
            surface: "EDR",
            headroom: None,
            fps: Some(120.0),
            cache_bytes: 0,
            team_status: None,
            updates_available: false,
            app_version: "0.1.0",
            settings: Settings::default(),
        };

        // 2-pane split: Pane 1 (focused), Pane 2 (unfocused, 2 tabs -> shows LeafTabBar).
        let ctx = egui::Context::default();
        theme::apply(&ctx, &palette);
        let mut st = WindowUi {
            sidebar: true,
            inspector: true,
            ..WindowUi::default()
        };
        split_leaf(
            &mut st.extra.workspace_tree,
            1,
            WorkspaceSplitAxis::Horizontal,
            false,
            2,
            10,
            sample_tab(2, "Selects", PaneContentKind::Grid),
            0.5,
        );
        if let WorkspaceNodeUi::Split { second, .. } = &mut st.extra.workspace_tree.root
            && let WorkspaceNodeUi::Leaf { tabs, .. } = second.as_mut()
        {
            tabs.push(sample_tab(3, "Bin", PaneContentKind::Grid));
        }
        st.extra.workspace_tree.focused_pane_id = 1;

        // Warm-up pass + external cross-window drag overlay rendering.
        st.extra.external_workspace_drag = Some(crate::state::ExternalWorkspaceDragUi {
            kind: ExternalWorkspaceDragKind::Tab {
                title: "Remote Tab".into(),
            },
            pointer_pos: Pos2::new(1210.0, 360.0),
        });
        let mut full0 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(bounds),
                ..Default::default()
            },
            |ui| {
                let mut o = Output::default();
                show_workspace_tree(ui, bounds, &mut st, &frame, &mut o);
            },
        );
        full0.textures_delta.clear();
        assert_eq!(last_workspace_bounds(&ctx), Some(bounds));
        let resolved = resolve_external_drop_target(
            &ctx,
            &st.extra.workspace_tree,
            Pos2::new(1210.0, 360.0),
            &ExternalWorkspaceDragKind::Tab {
                title: "Remote Tab".into(),
            },
        )
        .expect("external drop target resolves against cached layout");
        assert_eq!(resolved.target_pane_id(), 2);
        assert_eq!(resolved.split(), Some((WorkspaceSplitAxis::Horizontal, false)));
        st.extra.external_workspace_drag = None;

        // Clicking `+` on unfocused Pane 2 must emit `Action::NewTabInPane(2)` (not `NewTab` or `StartWindowDrag`).
        let pills_p2 = ctx
            .data(|d| d.get_temp::<CachedWorkspaceLayout>(last_layout_id()))
            .and_then(|l| l.tab_pill_rects.get(&2).cloned())
            .expect("pane 2 pills");
        let plus_center = Pos2::new(pills_p2.last().unwrap().max.x + 4.0 + 11.0, pills_p2[0].center().y);
        let mut plus_out = Output::default();
        for pressed in [true, false] {
            let mut o = Output::default();
            let mut f_p = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(bounds),
                    events: vec![
                        egui::Event::PointerMoved(plus_center),
                        egui::Event::PointerButton {
                            pos: plus_center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    show_workspace_tree(ui, bounds, &mut st, &frame, &mut o);
                },
            );
            f_p.textures_delta.clear();
            plus_out.actions.extend(o.actions);
        }
        assert!(
            plus_out.actions.contains(&Action::NewTabInPane(2)),
            "unfocused pane `+` must emit NewTabInPane(2), got {:?}",
            plus_out.actions
        );
        assert!(!plus_out.actions.contains(&Action::NewTab));
        assert!(!plus_out.actions.contains(&Action::StartWindowDrag));

        // Dragging empty trailing space of top-edge tab bar (`x = 580, y = 14`) emits `StartWindowDrag`.
        let empty_start = Pos2::new(580.0, 14.0);
        let empty_move = Pos2::new(600.0, 20.0);
        let mut drag_win_actions = Vec::new();
        for events in [
            vec![
                egui::Event::PointerMoved(empty_start),
                egui::Event::PointerButton {
                    pos: empty_start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            vec![egui::Event::PointerMoved(empty_move)],
            vec![egui::Event::PointerButton {
                pos: empty_move,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let mut o = Output::default();
            let mut f_w = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(bounds),
                    events,
                    ..Default::default()
                },
                |ui| {
                    show_workspace_tree(ui, bounds, &mut st, &frame, &mut o);
                },
            );
            f_w.textures_delta.clear();
            drag_win_actions.extend(o.actions);
        }
        assert!(
            drag_win_actions.contains(&Action::StartWindowDrag),
            "dragging empty trailing tab bar space should emit StartWindowDrag, got {drag_win_actions:?}"
        );
    }
}

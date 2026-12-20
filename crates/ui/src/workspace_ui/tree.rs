use std::collections::{HashMap, HashSet};

use egui::{Pos2, Rect, Vec2};

use crate::state::{
    ExternalWorkspaceDragKind, FocusDirection, Frame, PaneContentKind, RatingFilter, SidebarData, SidebarScope,
    WindowUi, WorkspaceLeafTab, WorkspaceNodeUi, WorkspaceSplitAxis, WorkspaceTreeUi,
};

use super::render::viewer_controls_pill_rect;
use super::*;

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

pub(super) fn split_rects(axis: WorkspaceSplitAxis, ratio: f32, first: &WorkspaceNodeUi, second: &WorkspaceNodeUi, rect: Rect) -> (Rect, Rect) {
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
        SidebarScope::Bin => "Culled".to_owned(),
        SidebarScope::OsTrash => "Trash".to_owned(),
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
pub(super) struct CachedWorkspaceLayout {
    pub(super) bounds: Rect,
    pub(super) tab_pill_rects: HashMap<u64, Vec<Rect>>,
    pub(super) content_rects: HashMap<u64, Rect>,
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

pub(super) fn last_layout_id() -> egui::Id {
    egui::Id::unique("workspace-last-layout-snapshot")
}

pub(super) fn active_tab_drag_id() -> egui::Id {
    egui::Id::unique("workspace-active-tab-drag")
}

pub(super) fn active_asset_drag_pos_id() -> egui::Id {
    egui::Id::unique("workspace-active-asset-drag-pos")
}

/// Returns the most recent workspace bounds recorded on `ctx`, if any.
pub fn last_workspace_bounds(ctx: &egui::Context) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<CachedWorkspaceLayout>(last_layout_id()))
        .map(|s| s.bounds)
}

pub(super) fn synthetic_tab_pill_rects(bar_rect: Rect, tab_count: usize) -> Vec<Rect> {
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

pub(super) fn tab_insertion_marker_x(bar_rect: Rect, pills: &[Rect], insert_idx: usize) -> f32 {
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

pub(super) fn external_drag_kind_to_drag(kind: &ExternalWorkspaceDragKind) -> DragKind {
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
pub(super) struct ActiveTabDrag {
    pub(super) tab_id: u64,
    pub(super) source_pane_id: u64,
    pub(super) source_pane_tab_count: usize,
    pub(super) source_index: usize,
    pub(super) title: String,
    pub(super) last_emitted_pos: Option<Pos2>,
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

pub(super) fn split_divider_hit_rect(axis: WorkspaceSplitAxis, split_bounds: Rect, first_rect: Rect) -> Rect {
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

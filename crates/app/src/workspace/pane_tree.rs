use std::collections::{HashMap, HashSet};

use mirume_grid::PlaceAnchor;
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{
    FocusDirection, GridFilter, ImmichAlbumUi, PaneContentKind, SidebarData, SidebarScope, TabHeader, TabKind, WorkspaceLeafTab,
    WorkspaceNodeUi, WorkspaceSplitAxis, WorkspaceTreeUi,
};
use mirume_ui::i18n::Tr;
use serde::{Deserialize, Serialize};

use super::filter_sort::item_filename_by_key;
use super::snapshot::LibrarySnapshot;

/// Serializable representation of [`mirume_grid::PlaceAnchor`] for per-tab and per-scope scroll restoration.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum SerializedPlaceAnchor {
    Top,
    Bottom,
    Item { id: i64, fraction: f32 },
    ItemAtTop { id: i64 },
}

impl From<PlaceAnchor> for SerializedPlaceAnchor {
    fn from(anchor: PlaceAnchor) -> Self {
        match anchor {
            PlaceAnchor::Top => Self::Top,
            PlaceAnchor::Bottom => Self::Bottom,
            PlaceAnchor::Item { id, fraction } => Self::Item { id, fraction },
            PlaceAnchor::ItemAtTop { id } => Self::ItemAtTop { id },
        }
    }
}

impl From<SerializedPlaceAnchor> for PlaceAnchor {
    fn from(anchor: SerializedPlaceAnchor) -> Self {
        match anchor {
            SerializedPlaceAnchor::Top => Self::Top,
            SerializedPlaceAnchor::Bottom => Self::Bottom,
            SerializedPlaceAnchor::Item { id, fraction } => Self::Item { id, fraction },
            SerializedPlaceAnchor::ItemAtTop { id } => Self::ItemAtTop { id },
        }
    }
}

/// Canonical string key for storing per-scope scroll anchors in [`WorkspaceTab::scope_anchors`].
pub fn scope_anchor_key(scope: &SidebarScope) -> String {
    serde_json::to_string(scope).unwrap_or_else(|_| format!("{scope:?}"))
}

/// One browser/viewer workspace tab inside a window pane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceTab {
    pub id: u64,
    pub scope: SidebarScope,
    pub multi_scopes: Vec<SidebarScope>,
    pub filter: GridFilter,
    pub viewing: bool,
    pub split: bool,
    pub selected_key: Option<i64>,
    #[serde(default)]
    pub selected_keys: Vec<i64>,
    #[serde(default)]
    pub scroll_anchor: Option<SerializedPlaceAnchor>,
    #[serde(default)]
    pub scope_anchors: HashMap<String, SerializedPlaceAnchor>,
    #[serde(default)]
    pub custom_title: Option<String>,
    #[serde(default)]
    custom_title_scope: Option<SidebarScope>,
}

impl Default for WorkspaceTab {
    fn default() -> Self {
        Self::new(0, SidebarScope::AllMedia)
    }
}

impl WorkspaceTab {
    pub fn new(id: u64, scope: SidebarScope) -> Self {
        Self {
            id,
            scope,
            multi_scopes: Vec::new(),
            filter: GridFilter::default(),
            viewing: false,
            split: false,
            selected_key: None,
            selected_keys: Vec::new(),
            scroll_anchor: None,
            scope_anchors: HashMap::new(),
            custom_title: None,
            custom_title_scope: None,
        }
    }

    pub fn save_scroll_anchor(&mut self, anchor: PlaceAnchor) {
        let ser: SerializedPlaceAnchor = anchor.into();
        self.scroll_anchor = Some(ser);
        self.scope_anchors.insert(scope_anchor_key(&self.scope), ser);
    }

    pub fn restore_scope_anchor(&mut self) -> Option<PlaceAnchor> {
        let ser = self.scope_anchors.get(&scope_anchor_key(&self.scope)).copied();
        self.scroll_anchor = ser;
        ser.map(Into::into)
    }

    pub fn pane_kind(&self) -> PaneContentKind {
        if self.viewing { PaneContentKind::Viewer } else { PaneContentKind::Grid }
    }

    pub fn kind(&self) -> TabKind {
        if self.split {
            TabKind::Split
        } else if self.viewing {
            TabKind::Viewer
        } else {
            TabKind::Grid
        }
    }

    #[allow(dead_code)]
    pub fn title(&self, sidebar: &SidebarData, tr: &Tr) -> String {
        self.title_with_items(sidebar, &[], &[], tr)
    }

    #[allow(dead_code)]
    pub fn title_with_immich(&self, sidebar: &SidebarData, immich_albums: &[ImmichAlbumUi], tr: &Tr) -> String {
        self.title_with_items(sidebar, immich_albums, &[], tr)
    }

    pub fn title_with_snapshot(&self, snap: &LibrarySnapshot, tr: &Tr) -> String {
        if self.viewing
            && let Some(key) = self.selected_key
            && let Some(name) = snap
                .item_by_key(key)
                .and_then(|it| it.path.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
        {
            return name;
        }
        self.title_without_item_scan(&snap.sidebar_data, &snap.immich_albums, tr)
    }

    pub fn title_with_items(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        items: &[SessionItem],
        tr: &Tr,
    ) -> String {
        if self.viewing
            && let Some(key) = self.selected_key
            && let Some(name) = item_filename_by_key(items, key)
        {
            return name;
        }
        self.title_without_item_scan(sidebar, immich_albums, tr)
    }

    fn title_without_item_scan(&self, sidebar: &SidebarData, immich_albums: &[ImmichAlbumUi], tr: &Tr) -> String {
        if let Some(custom) = self.custom_title.as_deref().filter(|s| !s.is_empty())
            && (self.viewing || self.custom_title_scope.as_ref() == Some(&self.scope))
        {
            return custom.to_owned();
        }
        match &self.scope {
            SidebarScope::AllMedia => tr.t("sidebar-all-media"),
            SidebarScope::Bin => tr.t("sidebar-bin"),
            SidebarScope::OsTrash => tr.t("sidebar-os-trash"),
            SidebarScope::MissingFiles => tr.t("sidebar-missing"),
            SidebarScope::UnknownCamera => tr.t("sidebar-unknown-camera"),
            SidebarScope::Camera(cam) => cam.clone(),
            SidebarScope::Root(key) => sidebar
                .roots
                .iter()
                .find(|r| r.key == *key)
                .map(|r| r.name.clone())
                .unwrap_or_else(|| tr.t("sidebar-sources")),
            SidebarScope::Folder { rel_prefix, .. } => {
                rel_prefix.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(rel_prefix).to_owned()
            }
            SidebarScope::Album(key) => sidebar
                .albums
                .iter()
                .find(|a| a.key == *key)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| tr.t("sidebar-albums")),
            SidebarScope::SmartAlbum(key) => sidebar
                .smart_albums
                .iter()
                .find(|a| a.key == *key)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| tr.t("sidebar-albums")),
            SidebarScope::CameraCard(p) => p
                .file_name()
                .map_or_else(|| "Card".to_owned(), |n| n.to_string_lossy().into_owned()),
            SidebarScope::ImmichAll => "Immich".to_owned(),
            SidebarScope::ImmichAlbum(id) => immich_albums
                .iter()
                .find(|a| a.id == *id)
                .map_or_else(|| id.clone(), |a| a.name.clone()),
            SidebarScope::ImmichBin => "Immich Bin".to_owned(),
        }
    }

    #[allow(dead_code)]
    pub fn header(&self, active: bool, sidebar: &SidebarData, tr: &Tr) -> TabHeader {
        self.header_with_items(active, sidebar, &[], &[], tr)
    }

    #[allow(dead_code)]
    pub fn header_with_immich(
        &self,
        active: bool,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        tr: &Tr,
    ) -> TabHeader {
        self.header_with_items(active, sidebar, immich_albums, &[], tr)
    }

    pub fn header_with_snapshot(&self, active: bool, snap: &LibrarySnapshot, tr: &Tr) -> TabHeader {
        TabHeader {
            id: self.id,
            title: self.title_with_snapshot(snap, tr),
            kind: self.kind(),
            active,
            filtered: self.filter.has_active_filters(),
        }
    }

    pub fn header_with_items(
        &self,
        active: bool,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        items: &[SessionItem],
        tr: &Tr,
    ) -> TabHeader {
        TabHeader {
            id: self.id,
            title: self.title_with_items(sidebar, immich_albums, items, tr),
            kind: self.kind(),
            active,
            filtered: self.filter.has_active_filters(),
        }
    }
}

// ---- Recursive Multi-Pane Workspace Tree (`WorkspaceManager`) --------------------

const MAX_CLOSED_TABS: usize = 10;

/// Internal recursive pane node owning live [`WorkspaceTab`] state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PaneNode {
    Leaf {
        pane_id: u64,
        tabs: Vec<WorkspaceTab>,
        active_tab_id: u64,
        #[serde(default)]
        linked_peer: Option<u64>,
    },
    Split {
        split_id: u64,
        axis: WorkspaceSplitAxis,
        ratio: f32,
        first: Box<PaneNode>,
        second: Box<PaneNode>,
    },
}

impl Default for PaneNode {
    fn default() -> Self {
        Self::Leaf {
            pane_id: 1,
            tabs: vec![WorkspaceTab::new(1, SidebarScope::AllMedia)],
            active_tab_id: 1,
            linked_peer: None,
        }
    }
}

impl PaneNode {
    fn leaf_ids(&self, out: &mut Vec<u64>) {
        match self {
            Self::Leaf { pane_id, .. } => out.push(*pane_id),
            Self::Split { first, second, .. } => {
                first.leaf_ids(out);
                second.leaf_ids(out);
            }
        }
    }

    fn find_leaf(&self, target: u64) -> Option<&Self> {
        match self {
            Self::Leaf { pane_id, .. } if *pane_id == target => Some(self),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first.find_leaf(target).or_else(|| second.find_leaf(target)),
        }
    }

    fn find_leaf_mut(&mut self, target: u64) -> Option<&mut Self> {
        match self {
            Self::Leaf { pane_id, .. } if *pane_id == target => Some(self),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first.find_leaf_mut(target).or_else(|| second.find_leaf_mut(target)),
        }
    }

    fn contains_leaf(&self, target: u64) -> bool {
        self.find_leaf(target).is_some()
    }

    fn first_leaf_id(&self) -> u64 {
        match self {
            Self::Leaf { pane_id, .. } => *pane_id,
            Self::Split { first, .. } => first.first_leaf_id(),
        }
    }

    fn last_leaf_id(&self) -> u64 {
        match self {
            Self::Leaf { pane_id, .. } => *pane_id,
            Self::Split { second, .. } => second.last_leaf_id(),
        }
    }

    #[allow(dead_code)]
    fn to_ui(&self, sidebar: &SidebarData, tr: &Tr) -> WorkspaceNodeUi {
        self.to_ui_with_items(sidebar, &[], &[], tr)
    }

    #[allow(dead_code)]
    fn to_ui_with_immich(&self, sidebar: &SidebarData, immich_albums: &[ImmichAlbumUi], tr: &Tr) -> WorkspaceNodeUi {
        self.to_ui_with_items(sidebar, immich_albums, &[], tr)
    }

    fn to_ui_with_snapshot(&self, snap: &LibrarySnapshot, tr: &Tr) -> WorkspaceNodeUi {
        match self {
            Self::Leaf { pane_id, tabs, active_tab_id, linked_peer } => WorkspaceNodeUi::Leaf {
                pane_id: *pane_id,
                tabs: tabs
                    .iter()
                    .map(|t| WorkspaceLeafTab {
                        id: t.id,
                        title: t.title_with_snapshot(snap, tr),
                        kind: t.pane_kind(),
                        scope: t.scope.clone(),
                        filtered: t.filter.has_active_filters(),
                    })
                    .collect(),
                active_tab_id: *active_tab_id,
                linked_peer: *linked_peer,
            },
            Self::Split { split_id, axis, ratio, first, second } => WorkspaceNodeUi::Split {
                split_id: *split_id,
                axis: *axis,
                ratio: *ratio,
                first: Box::new(first.to_ui_with_snapshot(snap, tr)),
                second: Box::new(second.to_ui_with_snapshot(snap, tr)),
            },
        }
    }

    #[allow(dead_code)]
    fn to_ui_with_items(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        items: &[SessionItem],
        tr: &Tr,
    ) -> WorkspaceNodeUi {
        match self {
            Self::Leaf { pane_id, tabs, active_tab_id, linked_peer } => WorkspaceNodeUi::Leaf {
                pane_id: *pane_id,
                tabs: tabs
                    .iter()
                    .map(|t| WorkspaceLeafTab {
                        id: t.id,
                        title: t.title_with_items(sidebar, immich_albums, items, tr),
                        kind: t.pane_kind(),
                        scope: t.scope.clone(),
                        filtered: t.filter.has_active_filters(),
                    })
                    .collect(),
                active_tab_id: *active_tab_id,
                linked_peer: *linked_peer,
            },
            Self::Split { split_id, axis, ratio, first, second } => WorkspaceNodeUi::Split {
                split_id: *split_id,
                axis: *axis,
                ratio: *ratio,
                first: Box::new(first.to_ui_with_items(sidebar, immich_albums, items, tr)),
                second: Box::new(second.to_ui_with_items(sidebar, immich_albums, items, tr)),
            },
        }
    }

    fn set_split_ratio(&mut self, target_split_id: u64, new_ratio: f32) -> bool {
        match self {
            Self::Leaf { .. } => false,
            Self::Split { split_id, ratio, first, second, .. } => {
                if *split_id == target_split_id {
                    *ratio = new_ratio.clamp(0.15, 0.85);
                    true
                } else {
                    first.set_split_ratio(target_split_id, new_ratio)
                        || second.set_split_ratio(target_split_id, new_ratio)
                }
            }
        }
    }

    fn split_leaf(
        &mut self,
        target_pane_id: u64,
        split_id: u64,
        axis: WorkspaceSplitAxis,
        new_leaf: PaneNode,
    ) -> bool {
        self.split_leaf_ordered(target_pane_id, split_id, axis, new_leaf, false)
    }

    fn split_leaf_ordered(
        &mut self,
        target_pane_id: u64,
        split_id: u64,
        axis: WorkspaceSplitAxis,
        new_leaf: PaneNode,
        insert_first: bool,
    ) -> bool {
        match self {
            Self::Leaf { pane_id, .. } if *pane_id == target_pane_id => {
                let placeholder = Self::Leaf {
                    pane_id: 0,
                    tabs: Vec::new(),
                    active_tab_id: 0,
                    linked_peer: None,
                };
                let current = std::mem::replace(self, placeholder);
                let (first, second) = if insert_first {
                    (Box::new(new_leaf), Box::new(current))
                } else {
                    (Box::new(current), Box::new(new_leaf))
                };
                *self = Self::Split {
                    split_id,
                    axis,
                    ratio: 0.5,
                    first,
                    second,
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                first.split_leaf_ordered(target_pane_id, split_id, axis, new_leaf.clone(), insert_first)
                    || second.split_leaf_ordered(target_pane_id, split_id, axis, new_leaf, insert_first)
            }
        }
    }

    fn from_ui_node(
        node: &WorkspaceNodeUi,
        max_pane: &mut u64,
        max_split: &mut u64,
        max_tab: &mut u64,
    ) -> Option<Self> {
        match node {
            WorkspaceNodeUi::Leaf { pane_id, tabs, active_tab_id, linked_peer } => {
                if tabs.is_empty() {
                    return None;
                }
                let pid = if *pane_id == 0 {
                    *max_pane += 1;
                    *max_pane
                } else {
                    *max_pane = (*max_pane).max(*pane_id);
                    *pane_id
                };
                let mut built_tabs = Vec::with_capacity(tabs.len());
                for lt in tabs {
                    let tid = if lt.id == 0 {
                        *max_tab += 1;
                        *max_tab
                    } else {
                        *max_tab = (*max_tab).max(lt.id);
                        lt.id
                    };
                    let mut wt = WorkspaceTab::new(tid, lt.scope.clone());
                    wt.viewing = lt.kind == PaneContentKind::Viewer;
                    built_tabs.push(wt);
                }
                let active = if built_tabs.iter().any(|t| t.id == *active_tab_id) {
                    *active_tab_id
                } else {
                    built_tabs[0].id
                };
                Some(Self::Leaf {
                    pane_id: pid,
                    tabs: built_tabs,
                    active_tab_id: active,
                    linked_peer: *linked_peer,
                })
            }
            WorkspaceNodeUi::Split { split_id, axis, ratio, first, second } => {
                let sid = if *split_id == 0 {
                    *max_split += 1;
                    *max_split
                } else {
                    *max_split = (*max_split).max(*split_id);
                    *split_id
                };
                let f = Self::from_ui_node(first, max_pane, max_split, max_tab);
                let s = Self::from_ui_node(second, max_pane, max_split, max_tab);
                match (f, s) {
                    (Some(fn_), Some(sn)) => Some(Self::Split {
                        split_id: sid,
                        axis: *axis,
                        ratio: ratio.clamp(0.15, 0.85),
                        first: Box::new(fn_),
                        second: Box::new(sn),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }

    #[allow(clippy::wrong_self_convention)]
    fn from_persisted_node(
        &self,
        max_pane: &mut u64,
        max_split: &mut u64,
        max_tab: &mut u64,
    ) -> Option<Self> {
        match self {
            Self::Leaf { pane_id, tabs, active_tab_id, linked_peer } => {
                if tabs.is_empty() {
                    return None;
                }
                let pid = if *pane_id == 0 {
                    *max_pane += 1;
                    *max_pane
                } else {
                    *max_pane = (*max_pane).max(*pane_id);
                    *pane_id
                };
                let mut restored_tabs = Vec::with_capacity(tabs.len());
                for t in tabs {
                    let mut wt = t.clone();
                    if wt.id == 0 {
                        *max_tab += 1;
                        wt.id = *max_tab;
                    } else {
                        *max_tab = (*max_tab).max(wt.id);
                    }
                    restored_tabs.push(wt);
                }
                let active = if restored_tabs.iter().any(|t| t.id == *active_tab_id) {
                    *active_tab_id
                } else {
                    restored_tabs[0].id
                };
                Some(Self::Leaf {
                    pane_id: pid,
                    tabs: restored_tabs,
                    active_tab_id: active,
                    linked_peer: *linked_peer,
                })
            }
            Self::Split { split_id, axis, ratio, first, second } => {
                let sid = if *split_id == 0 {
                    *max_split += 1;
                    *max_split
                } else {
                    *max_split = (*max_split).max(*split_id);
                    *split_id
                };
                let f = first.from_persisted_node(max_pane, max_split, max_tab);
                let s = second.from_persisted_node(max_pane, max_split, max_tab);
                match (f, s) {
                    (Some(fn_), Some(sn)) => Some(Self::Split {
                        split_id: sid,
                        axis: *axis,
                        ratio: if ratio.is_finite() { ratio.clamp(0.15, 0.85) } else { 0.5 },
                        first: Box::new(fn_),
                        second: Box::new(sn),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }

    fn sanitize_links(&mut self, valid_panes: &HashSet<u64>) {
        match self {
            Self::Leaf { pane_id, linked_peer, .. } => {
                if let Some(peer) = *linked_peer
                    && (peer == *pane_id || !valid_panes.contains(&peer))
                {
                    *linked_peer = None;
                }
            }
            Self::Split { first, second, .. } => {
                first.sanitize_links(valid_panes);
                second.sanitize_links(valid_panes);
            }
        }
    }

    fn remove_empty_leaves(&mut self) -> bool {
        match self {
            Self::Leaf { tabs, .. } => tabs.is_empty(),
            Self::Split { first, second, .. } => {
                let f_empty = first.remove_empty_leaves();
                let s_empty = second.remove_empty_leaves();
                if f_empty && s_empty {
                    return true;
                }
                if f_empty {
                    let keep = std::mem::replace(
                        second.as_mut(),
                        Self::Leaf { pane_id: 0, tabs: Vec::new(), active_tab_id: 0, linked_peer: None },
                    );
                    *self = keep;
                } else if s_empty {
                    let keep = std::mem::replace(
                        first.as_mut(),
                        Self::Leaf { pane_id: 0, tabs: Vec::new(), active_tab_id: 0, linked_peer: None },
                    );
                    *self = keep;
                }
                false
            }
        }
    }

    fn clear_links_to(&mut self, dead_pane_id: u64) {
        match self {
            Self::Leaf { linked_peer, .. } => {
                if *linked_peer == Some(dead_pane_id) {
                    *linked_peer = None;
                }
            }
            Self::Split { first, second, .. } => {
                first.clear_links_to(dead_pane_id);
                second.clear_links_to(dead_pane_id);
            }
        }
    }

    fn for_each_tab_mut(&mut self, f: &mut impl FnMut(&mut WorkspaceTab)) {
        match self {
            Self::Leaf { tabs, .. } => {
                for t in tabs {
                    f(t);
                }
            }
            Self::Split { first, second, .. } => {
                first.for_each_tab_mut(f);
                second.for_each_tab_mut(f);
            }
        }
    }

    fn focus_neighbor(&self, focused: u64, dir: FocusDirection) -> Option<u64> {
        match self {
            Self::Leaf { .. } => None,
            Self::Split { axis, first, second, .. } => {
                let in_first = first.contains_leaf(focused);
                let in_second = second.contains_leaf(focused);
                if in_first {
                    if let Some(inner) = first.focus_neighbor(focused, dir) {
                        return Some(inner);
                    }
                    let crosses = matches!(
                        (axis, dir),
                        (WorkspaceSplitAxis::Horizontal, FocusDirection::Right)
                            | (WorkspaceSplitAxis::Vertical, FocusDirection::Down)
                    );
                    if crosses {
                        return Some(second.first_leaf_id());
                    }
                } else if in_second {
                    if let Some(inner) = second.focus_neighbor(focused, dir) {
                        return Some(inner);
                    }
                    let crosses = matches!(
                        (axis, dir),
                        (WorkspaceSplitAxis::Horizontal, FocusDirection::Left)
                            | (WorkspaceSplitAxis::Vertical, FocusDirection::Up)
                    );
                    if crosses {
                        return Some(first.last_leaf_id());
                    }
                }
                None
            }
        }
    }
}

/// Full serializable workspace layout preserving every tab's `selected_key`, `filter`,
/// `viewing`, `multi_scopes`, `scroll_anchor`, and `scope_anchors` across relaunches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedWorkspace {
    pub root: PaneNode,
    pub focused_pane_id: u64,
}

impl Default for PersistedWorkspace {
    fn default() -> Self {
        Self {
            root: PaneNode::default(),
            focused_pane_id: 1,
        }
    }
}

/// Per-window recursive multi-pane workspace manager with 10-deep closed-tab stack
/// (`⇧⌘T`), Linked Grid↔Viewer (`⌥⌘L`), and Tear-Off Tab support.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceManager {
    pub root: PaneNode,
    pub focused_pane_id: u64,
    pub closed_tabs: Vec<WorkspaceTab>,
    next_pane_id: u64,
    next_split_id: u64,
    next_tab_id: u64,
}

impl Serialize for WorkspaceManager {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_persisted().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WorkspaceManager {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let persisted = PersistedWorkspace::deserialize(deserializer)?;
        Ok(Self::from_persisted(&persisted))
    }
}

impl WorkspaceManager {
    pub fn new(initial_tab: WorkspaceTab) -> Self {
        let tid = initial_tab.id.max(1);
        let mut tab = initial_tab;
        tab.id = tid;
        Self {
            root: PaneNode::Leaf {
                pane_id: 1,
                tabs: vec![tab],
                active_tab_id: tid,
                linked_peer: None,
            },
            focused_pane_id: 1,
            closed_tabs: Vec::new(),
            next_pane_id: 2,
            next_split_id: 1,
            next_tab_id: tid + 1,
        }
    }

    pub fn to_persisted(&self) -> PersistedWorkspace {
        const MAX_PERSISTED_SELECTED_KEYS: usize = 64;
        let mut root = self.root.clone();
        root.for_each_tab_mut(&mut |tab| {
            if tab.selected_keys.len() > MAX_PERSISTED_SELECTED_KEYS {
                tab.selected_keys.truncate(MAX_PERSISTED_SELECTED_KEYS);
                if let Some(pk) = tab.selected_key
                    && !tab.selected_keys.contains(&pk)
                    && let Some(last) = tab.selected_keys.last_mut()
                {
                    *last = pk;
                }
            }
        });
        PersistedWorkspace {
            root,
            focused_pane_id: self.focused_pane_id,
        }
    }

    /// Reconstructs a live [`WorkspaceManager`] from a [`PersistedWorkspace`], preserving
    /// every tab's `selected_key`, `filter`, `viewing`, `scroll_anchor`, and `scope_anchors`.
    pub fn from_persisted(persisted: &PersistedWorkspace) -> Self {
        let mut max_pane = 0u64;
        let mut max_split = 0u64;
        let mut max_tab = 0u64;
        let Some(mut root) = persisted.root.from_persisted_node(&mut max_pane, &mut max_split, &mut max_tab) else {
            return Self::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        };
        let mut ids = Vec::new();
        root.leaf_ids(&mut ids);
        let valid_set: HashSet<u64> = ids.iter().copied().collect();
        root.sanitize_links(&valid_set);
        let focused_pane_id = if root.contains_leaf(persisted.focused_pane_id) {
            persisted.focused_pane_id
        } else {
            root.first_leaf_id()
        };
        Self {
            root,
            focused_pane_id,
            closed_tabs: Vec::new(),
            next_pane_id: max_pane.saturating_add(1).max(2),
            next_split_id: max_split.saturating_add(1).max(1),
            next_tab_id: max_tab.saturating_add(1).max(2),
        }
    }

    /// Reconstructs a live [`WorkspaceManager`] from a persisted [`WorkspaceTreeUi`].
    pub fn from_tree_ui(tree: &WorkspaceTreeUi) -> Self {
        let mut max_pane = 0u64;
        let mut max_split = 0u64;
        let mut max_tab = 0u64;
        let Some(mut root) = PaneNode::from_ui_node(&tree.root, &mut max_pane, &mut max_split, &mut max_tab) else {
            return Self::new(WorkspaceTab::new(1, SidebarScope::AllMedia));
        };
        let mut ids = Vec::new();
        root.leaf_ids(&mut ids);
        let valid_set: HashSet<u64> = ids.iter().copied().collect();
        root.sanitize_links(&valid_set);
        let focused_pane_id = if root.contains_leaf(tree.focused_pane_id) {
            tree.focused_pane_id
        } else {
            root.first_leaf_id()
        };
        Self {
            root,
            focused_pane_id,
            closed_tabs: Vec::new(),
            next_pane_id: max_pane.saturating_add(1).max(2),
            next_split_id: max_split.saturating_add(1).max(1),
            next_tab_id: max_tab.saturating_add(1).max(2),
        }
    }

    /// Returns `(active_tab, linked_peer)` for `pane_id`.
    pub fn pane_active_tab(&self, pane_id: u64) -> Option<(&WorkspaceTab, Option<u64>)> {
        if let Some(PaneNode::Leaf { tabs, active_tab_id, linked_peer, .. }) = self.root.find_leaf(pane_id) {
            let tab = tabs.iter().find(|t| t.id == *active_tab_id).or_else(|| tabs.first())?;
            Some((tab, *linked_peer))
        } else {
            None
        }
    }

    /// Returns mutable reference to the active tab of `pane_id`.
    pub fn pane_active_tab_mut(&mut self, pane_id: u64) -> Option<&mut WorkspaceTab> {
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pane_id) {
            let aid = *active_tab_id;
            if let Some(pos) = tabs.iter().position(|t| t.id == aid) {
                tabs.get_mut(pos)
            } else {
                tabs.first_mut()
            }
        } else {
            None
        }
    }

    /// Returns `true` iff `pane_id` is linked to a peer leaf whose active tab is in Viewer mode.
    pub fn pane_has_linked_viewer(&self, pane_id: u64) -> bool {
        let Some((_, Some(peer_id))) = self.pane_active_tab(pane_id) else {
            return false;
        };
        self.pane_active_tab(peer_id)
            .is_some_and(|(tab, _)| tab.pane_kind() == PaneContentKind::Viewer)
    }

    /// Returns `Some(grid_pane_id)` iff `viewer_pane_id` is a Viewer pane linked to a Grid peer.
    pub fn linked_grid_for_viewer(&self, viewer_pane_id: u64) -> Option<u64> {
        let (tab, peer_opt) = self.pane_active_tab(viewer_pane_id)?;
        if tab.pane_kind() != PaneContentKind::Viewer {
            return None;
        }
        let peer_id = peer_opt?;
        let (peer_tab, _) = self.pane_active_tab(peer_id)?;
        (peer_tab.pane_kind() == PaneContentKind::Grid).then_some(peer_id)
    }

    /// Returns `true` when any leaf pane in the workspace is a Viewer pane not linked to a Grid.
    pub fn has_any_unlinked_viewer(&self) -> bool {
        self.leaf_ids().into_iter().any(|pid| {
            self.pane_active_tab(pid).is_some_and(|(tab, _)| {
                tab.pane_kind() == PaneContentKind::Viewer && self.linked_grid_for_viewer(pid).is_none()
            })
        })
    }

    /// Returns all Viewer pane IDs currently linked to a Grid pane with `>= 2` selected keys.
    #[allow(dead_code)]
    pub fn active_linked_multi_selection_viewer_panes(&self) -> Vec<u64> {
        self.leaf_ids()
            .into_iter()
            .filter(|&pid| {
                let Some(grid_pid) = self.linked_grid_for_viewer(pid) else {
                    return false;
                };
                let viewer_multi = self
                    .pane_active_tab(pid)
                    .is_some_and(|(t, _)| t.selected_keys.len() >= 2);
                let grid_multi = self
                    .pane_active_tab(grid_pid)
                    .is_some_and(|(t, _)| t.selected_keys.len() >= 2);
                viewer_multi || grid_multi
            })
            .collect()
    }

    pub fn leaf_ids(&self) -> Vec<u64> {
        let mut out = Vec::new();
        self.root.leaf_ids(&mut out);
        out
    }

    pub fn pane_count(&self) -> usize {
        self.leaf_ids().len()
    }

    pub fn has_split(&self) -> bool {
        self.pane_count() > 1
    }

    pub fn active_tab(&self) -> &WorkspaceTab {
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf(self.focused_pane_id) {
            if let Some(t) = tabs.iter().find(|t| t.id == *active_tab_id) {
                return t;
            }
            if let Some(first) = tabs.first() {
                return first;
            }
        }
        let first_id = self.root.first_leaf_id();
        if let Some(PaneNode::Leaf { tabs, .. }) = self.root.find_leaf(first_id)
            && let Some(t) = tabs.first()
        {
            return t;
        }
        unreachable!("workspace always keeps at least one tab")
    }

    pub fn active_tab_mut(&mut self) -> &mut WorkspaceTab {
        let pid = if self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id
        } else {
            let first_id = self.root.first_leaf_id();
            self.focused_pane_id = first_id;
            first_id
        };
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pid) {
            let aid = *active_tab_id;
            let pos = tabs.iter().position(|t| t.id == aid).unwrap_or(0);
            return &mut tabs[pos];
        }
        unreachable!("workspace always keeps at least one tab")
    }

    pub fn focused_pane_tabs(&self) -> &[WorkspaceTab] {
        if let Some(PaneNode::Leaf { tabs, .. }) = self.root.find_leaf(self.focused_pane_id) {
            tabs
        } else {
            &[]
        }
    }

    pub fn focused_pane_active_tab_id(&self) -> u64 {
        self.active_tab().id
    }

    pub fn total_tab_count(&self) -> usize {
        fn count(node: &PaneNode) -> usize {
            match node {
                PaneNode::Leaf { tabs, .. } => tabs.len(),
                PaneNode::Split { first, second, .. } => count(first) + count(second),
            }
        }
        count(&self.root)
    }

    pub fn can_reopen_closed_tab(&self) -> bool {
        !self.closed_tabs.is_empty()
    }

    #[allow(dead_code)]
    pub fn to_tree_ui(&self, sidebar: &SidebarData, tr: &Tr) -> WorkspaceTreeUi {
        self.to_tree_ui_with_items(sidebar, &[], &[], tr)
    }

    #[allow(dead_code)]
    pub fn to_tree_ui_with_immich(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        tr: &Tr,
    ) -> WorkspaceTreeUi {
        self.to_tree_ui_with_items(sidebar, immich_albums, &[], tr)
    }

    pub fn to_tree_ui_with_snapshot(&self, snap: &LibrarySnapshot, tr: &Tr) -> WorkspaceTreeUi {
        WorkspaceTreeUi {
            root: self.root.to_ui_with_snapshot(snap, tr),
            focused_pane_id: self.focused_pane_id,
            closed_tabs_count: self.closed_tabs.len(),
        }
    }

    #[allow(dead_code)]
    pub fn to_tree_ui_with_items(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        items: &[SessionItem],
        tr: &Tr,
    ) -> WorkspaceTreeUi {
        WorkspaceTreeUi {
            root: self.root.to_ui_with_items(sidebar, immich_albums, items, tr),
            focused_pane_id: self.focused_pane_id,
            closed_tabs_count: self.closed_tabs.len(),
        }
    }

    #[allow(dead_code)]
    pub fn tab_headers_for_focused_pane(&self, sidebar: &SidebarData, tr: &Tr) -> Vec<TabHeader> {
        self.tab_headers_for_focused_pane_with_items(sidebar, &[], &[], tr)
    }

    #[allow(dead_code)]
    pub fn tab_headers_for_focused_pane_with_immich(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        tr: &Tr,
    ) -> Vec<TabHeader> {
        self.tab_headers_for_focused_pane_with_items(sidebar, immich_albums, &[], tr)
    }

    pub fn tab_headers_for_focused_pane_with_snapshot(&self, snap: &LibrarySnapshot, tr: &Tr) -> Vec<TabHeader> {
        let active_id = self.focused_pane_active_tab_id();
        self.focused_pane_tabs()
            .iter()
            .map(|t| t.header_with_snapshot(t.id == active_id, snap, tr))
            .collect()
    }

    #[allow(dead_code)]
    pub fn tab_headers_for_focused_pane_with_items(
        &self,
        sidebar: &SidebarData,
        immich_albums: &[ImmichAlbumUi],
        items: &[SessionItem],
        tr: &Tr,
    ) -> Vec<TabHeader> {
        let active_id = self.focused_pane_active_tab_id();
        self.focused_pane_tabs()
            .iter()
            .map(|t| t.header_with_items(t.id == active_id, sidebar, immich_albums, items, tr))
            .collect()
    }

    pub fn for_each_tab_mut(&mut self, mut f: impl FnMut(&mut WorkspaceTab)) {
        self.root.for_each_tab_mut(&mut f);
    }

    pub fn push_closed_tab(&mut self, tab: WorkspaceTab) {
        self.closed_tabs.push(tab);
        if self.closed_tabs.len() > MAX_CLOSED_TABS {
            let overflow = self.closed_tabs.len() - MAX_CLOSED_TABS;
            self.closed_tabs.drain(..overflow);
        }
    }

    pub fn pane_id_of_tab(&self, tab_id: u64) -> Option<u64> {
        fn walk(node: &PaneNode, tab_id: u64) -> Option<u64> {
            match node {
                PaneNode::Leaf { pane_id, tabs, .. } => tabs.iter().any(|t| t.id == tab_id).then_some(*pane_id),
                PaneNode::Split { first, second, .. } => walk(first, tab_id).or_else(|| walk(second, tab_id)),
            }
        }
        walk(&self.root, tab_id)
    }

    pub fn new_tab_in_pane(&mut self, pane_id: u64, scope: SidebarScope, title: String) -> Option<u64> {
        if !self.root.contains_leaf(pane_id) {
            return None;
        }
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        let mut tab = WorkspaceTab::new(tid, scope.clone());
        if !title.is_empty() {
            tab.custom_title = Some(title);
            tab.custom_title_scope = Some(scope);
        }
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pane_id) {
            tabs.push(tab);
            *active_tab_id = tid;
            self.focused_pane_id = pane_id;
            return Some(tid);
        }
        None
    }

    pub fn new_tab(&mut self, scope: SidebarScope) -> u64 {
        let pid = if self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id
        } else {
            self.root.first_leaf_id()
        };
        self.new_tab_in_pane(pid, scope, String::new())
            .unwrap_or_else(|| self.focused_pane_active_tab_id())
    }

    pub fn duplicate_tab_in_pane(&mut self, pane_id: u64, tab_id: u64) -> Option<u64> {
        let PaneNode::Leaf { tabs, active_tab_id, .. } = self.root.find_leaf_mut(pane_id)? else {
            return None;
        };
        let mut dup = tabs.iter().find(|t| t.id == tab_id)?.clone();
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        dup.id = tid;
        tabs.push(dup);
        *active_tab_id = tid;
        self.focused_pane_id = pane_id;
        Some(tid)
    }

    pub fn duplicate_tab(&mut self, tab_id: u64) -> Option<u64> {
        let pane_id = self.pane_id_of_tab(tab_id)?;
        self.duplicate_tab_in_pane(pane_id, tab_id)
    }

    pub fn select_tab(&mut self, tab_id: u64) -> bool {
        fn walk(node: &mut PaneNode, tab_id: u64) -> Option<u64> {
            match node {
                PaneNode::Leaf { pane_id, tabs, active_tab_id, .. } => {
                    if tabs.iter().any(|t| t.id == tab_id) {
                        *active_tab_id = tab_id;
                        return Some(*pane_id);
                    }
                    None
                }
                PaneNode::Split { first, second, .. } => walk(first, tab_id).or_else(|| walk(second, tab_id)),
            }
        }
        if let Some(pid) = walk(&mut self.root, tab_id) {
            self.focused_pane_id = pid;
            true
        } else {
            false
        }
    }

    /// Selects the `index`-th tab in `focused_pane_id`, or the last tab when `index >= tabs.len()`
    /// (including `usize::MAX` for `⌘9`).
    pub fn select_tab_by_index(&mut self, index: usize) -> Option<u64> {
        let pid = self.focused_pane_id;
        let PaneNode::Leaf { tabs, active_tab_id, .. } = self.root.find_leaf_mut(pid)? else {
            return None;
        };
        if tabs.is_empty() {
            return None;
        }
        let target_idx = index.min(tabs.len() - 1);
        let tid = tabs[target_idx].id;
        *active_tab_id = tid;
        Some(tid)
    }

    pub fn select_relative_tab(&mut self, delta: isize) -> bool {
        let pid = self.focused_pane_id;
        let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pid) else {
            return false;
        };
        if tabs.len() <= 1 {
            return false;
        }
        let cur = tabs.iter().position(|t| t.id == *active_tab_id).unwrap_or(0) as isize;
        let len = tabs.len() as isize;
        let next = (cur + delta).rem_euclid(len) as usize;
        *active_tab_id = tabs[next].id;
        true
    }

    /// Removes `tab_id` from its pane (pushing onto the 10-deep `closed_tabs` stack) and prunes
    /// any emptied split leaf. Returns `false` if this is the last remaining tab in the window.
    pub fn close_tab(&mut self, tab_id: u64) -> bool {
        if self.total_tab_count() <= 1 {
            return false;
        }
        if let Some((removed, emptied_pane)) = self.extract_tab(tab_id) {
            self.push_closed_tab(removed);
            if let Some(dead) = emptied_pane {
                self.root.clear_links_to(dead);
            }
            if !self.root.contains_leaf(self.focused_pane_id) {
                self.focused_pane_id = self.root.first_leaf_id();
            }
            return true;
        }
        false
    }

    /// Closes every tab in `pane_id` except `keep_tab_id`, returning how many tabs were closed.
    /// If `pane_id` does not exist or `keep_tab_id` is NOT found inside `pane_id`, does nothing
    /// and returns `0` (never destroying tabs in another pane).
    pub fn close_other_tabs_in_pane(&mut self, pane_id: u64, keep_tab_id: u64) -> usize {
        let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pane_id) else {
            return 0;
        };
        if !tabs.iter().any(|t| t.id == keep_tab_id) || tabs.len() <= 1 {
            return 0;
        }
        let mut kept = Vec::with_capacity(1);
        let mut removed = Vec::with_capacity(tabs.len().saturating_sub(1));
        for tab in std::mem::take(tabs) {
            if tab.id == keep_tab_id {
                kept.push(tab);
            } else {
                removed.push(tab);
            }
        }
        *active_tab_id = kept[0].id;
        *tabs = kept;
        let closed_count = removed.len();
        for t in removed {
            self.push_closed_tab(t);
        }
        closed_count
    }

    pub fn close_other_tabs(&mut self, keep_tab_id: u64) -> bool {
        let Some(pane_id) = self.pane_id_of_tab(keep_tab_id) else {
            return false;
        };
        self.close_other_tabs_in_pane(pane_id, keep_tab_id) > 0
    }

    pub fn reopen_closed_tab(&mut self) -> Option<u64> {
        let mut tab = self.closed_tabs.pop()?;
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        tab.id = tid;
        let pid = self.focused_pane_id;
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(pid) {
            tabs.push(tab);
            *active_tab_id = tid;
            return Some(tid);
        }
        None
    }

    /// Removes `tab_id` from this window so the caller can spawn a secondary `winit` window with it.
    /// Returns `None` if it is the only remaining tab in this window.
    pub fn tear_off_tab(&mut self, tab_id: u64) -> Option<WorkspaceTab> {
        if self.total_tab_count() <= 1 {
            return None;
        }
        let (tab, emptied_pane) = self.extract_tab(tab_id)?;
        if let Some(dead) = emptied_pane {
            self.root.clear_links_to(dead);
        }
        if !self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id = self.root.first_leaf_id();
        }
        Some(tab)
    }

    /// Extracts `tab_id` from whichever pane owns it for cross-window transfer, collapsing empty
    /// splits cleanly. Matches [`Self::tear_off_tab`], returning `None` for the last tab in a window.
    pub fn take_tab_for_transfer(&mut self, tab_id: u64) -> Option<WorkspaceTab> {
        self.tear_off_tab(tab_id)
    }

    fn extract_tab(&mut self, tab_id: u64) -> Option<(WorkspaceTab, Option<u64>)> {
        fn walk(node: &mut PaneNode, tab_id: u64) -> Option<(WorkspaceTab, Option<u64>)> {
            match node {
                PaneNode::Leaf { pane_id, tabs, active_tab_id, .. } => {
                    let pos = tabs.iter().position(|t| t.id == tab_id)?;
                    let removed = tabs.remove(pos);
                    if tabs.is_empty() {
                        return Some((removed, Some(*pane_id)));
                    }
                    if *active_tab_id == tab_id {
                        let next_idx = pos.min(tabs.len() - 1);
                        *active_tab_id = tabs[next_idx].id;
                    }
                    Some((removed, None))
                }
                PaneNode::Split { first, second, .. } => walk(first, tab_id).or_else(|| walk(second, tab_id)),
            }
        }
        let (tab, emptied) = walk(&mut self.root, tab_id)?;
        if emptied.is_some() {
            let _ = self.root.remove_empty_leaves();
        }
        Some((tab, emptied))
    }

    /// Splits `pane_id` along `axis`, creating a new sibling leaf with a copy of `pane_id`'s
    /// active tab and focusing the new pane.
    pub fn split_pane(&mut self, pane_id: u64, axis: WorkspaceSplitAxis) -> Option<u64> {
        let (active, _) = self.pane_active_tab(pane_id)?;
        let mut new_tab = active.clone();
        new_tab.split = false;
        self.split_pane_with_tab(pane_id, axis, new_tab, false)
    }

    /// Splits `pane_id` along `axis`, placing `new_tab` in the newly created sibling pane and
    /// focusing it (optionally linking `pane_id` and the new pane).
    pub fn split_pane_with_tab(
        &mut self,
        pane_id: u64,
        axis: WorkspaceSplitAxis,
        mut new_tab: WorkspaceTab,
        link_to_source: bool,
    ) -> Option<u64> {
        if !self.root.contains_leaf(pane_id) {
            return None;
        }
        let new_pane_id = self.next_pane_id;
        self.next_pane_id += 1;
        let split_id = self.next_split_id;
        self.next_split_id += 1;
        let new_tab_id = self.next_tab_id;
        self.next_tab_id += 1;

        new_tab.id = new_tab_id;
        new_tab.split = false;

        let linked_peer = link_to_source.then_some(pane_id);
        let new_leaf = PaneNode::Leaf {
            pane_id: new_pane_id,
            tabs: vec![new_tab],
            active_tab_id: new_tab_id,
            linked_peer,
        };
        if self.root.split_leaf(pane_id, split_id, axis, new_leaf) {
            if link_to_source {
                let prev_src_peer = match self.root.find_leaf(pane_id) {
                    Some(PaneNode::Leaf { linked_peer, .. }) => *linked_peer,
                    _ => None,
                };
                if let Some(old_peer) = prev_src_peer
                    && old_peer != new_pane_id
                    && let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(old_peer)
                    && *linked_peer == Some(pane_id)
                {
                    *linked_peer = None;
                }
                if let Some(PaneNode::Leaf { linked_peer: src_link, .. }) = self.root.find_leaf_mut(pane_id) {
                    *src_link = Some(new_pane_id);
                }
            }
            self.focused_pane_id = new_pane_id;
            Some(new_pane_id)
        } else {
            None
        }
    }

    /// Splits the focused pane along `axis` (`⌘\` Horizontal / `⇧⌘\` Vertical), spawning a
    /// sibling pane (linked to the focused pane when `link_to_focused` is true).
    pub fn split_focused_pane(
        &mut self,
        axis: WorkspaceSplitAxis,
        new_viewing: bool,
        link_to_focused: bool,
    ) -> u64 {
        let src = self.active_tab().clone();
        let mut new_tab = src;
        new_tab.viewing = new_viewing;
        new_tab.split = false;
        self.split_focused_pane_with_tab(axis, new_tab, link_to_focused)
    }

    /// Splits the focused pane along `axis`, placing `new_tab` in the newly created sibling pane.
    pub fn split_focused_pane_with_tab(
        &mut self,
        axis: WorkspaceSplitAxis,
        new_tab: WorkspaceTab,
        link_to_focused: bool,
    ) -> u64 {
        let src_pane_id = if self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id
        } else {
            self.root.first_leaf_id()
        };
        self.split_pane_with_tab(src_pane_id, axis, new_tab, link_to_focused)
            .unwrap_or(src_pane_id)
    }

    /// Collapses any active split tree down to the focused leaf pane (`⌘D` toggle-off),
    /// pushing tabs from closed sibling panes onto `closed_tabs`.
    pub fn collapse_to_focused_pane(&mut self) -> bool {
        if !self.has_split() {
            return false;
        }
        let keep_pane = if self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id
        } else {
            self.root.first_leaf_id()
        };
        let Some(mut kept_leaf) = self.root.find_leaf(keep_pane).cloned() else {
            return false;
        };
        fn collect_other_tabs(node: &PaneNode, keep_pane: u64, out: &mut Vec<WorkspaceTab>) {
            match node {
                PaneNode::Leaf { pane_id, tabs, .. } => {
                    if *pane_id != keep_pane {
                        out.extend(tabs.iter().cloned());
                    }
                }
                PaneNode::Split { first, second, .. } => {
                    collect_other_tabs(first, keep_pane, out);
                    collect_other_tabs(second, keep_pane, out);
                }
            }
        }
        let mut closed = Vec::new();
        collect_other_tabs(&self.root, keep_pane, &mut closed);
        for t in closed {
            self.push_closed_tab(t);
        }
        if let PaneNode::Leaf { linked_peer, .. } = &mut kept_leaf {
            *linked_peer = None;
        }
        self.root = kept_leaf;
        self.focused_pane_id = keep_pane;
        true
    }

    pub fn set_split_ratio(&mut self, split_id: u64, ratio: f32) -> bool {
        self.root.set_split_ratio(split_id, ratio)
    }

    pub fn focus_pane(&mut self, pane_id: u64) -> bool {
        if self.root.contains_leaf(pane_id) {
            self.focused_pane_id = pane_id;
            true
        } else {
            false
        }
    }

    pub fn focus_pane_in_direction(&mut self, dir: FocusDirection) -> bool {
        let tree_ui = self.to_tree_ui(
            &mirume_ui::state::SidebarData::default(),
            &mirume_ui::i18n::Tr::new(mirume_ui::i18n::Language::English),
        );
        let unit_bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1000.0, 1000.0));
        if let Some(target) = mirume_ui::workspace_ui::adjacent_leaf(&tree_ui.root, self.focused_pane_id, dir, unit_bounds)
            .or_else(|| self.root.focus_neighbor(self.focused_pane_id, dir))
        {
            self.focused_pane_id = target;
            true
        } else {
            false
        }
    }

    pub fn focus_next_pane(&mut self, backwards: bool) -> bool {
        let ids = self.leaf_ids();
        if ids.len() <= 1 {
            return false;
        }
        let pos = ids.iter().position(|&id| id == self.focused_pane_id).unwrap_or(0) as isize;
        let delta = if backwards { -1 } else { 1 };
        let next = (pos + delta).rem_euclid(ids.len() as isize) as usize;
        self.focused_pane_id = ids[next];
        true
    }

    /// Toggles Linked Grid↔Viewer (`⌥⌘L`) on `pane_id`: links it to another pane if unlinked,
    /// or clears the link symmetrically if already linked.
    ///
    /// In 3+ pane workspaces, prefers an opposite-kind peer (`Viewer` ↔ `Grid`, unlinked first)
    /// before falling back to any other leaf, and clears any stale 3rd-pane link on the chosen peer.
    pub fn toggle_link_pane(&mut self, pane_id: u64) -> bool {
        let existing_peer = match self.root.find_leaf(pane_id) {
            Some(PaneNode::Leaf { linked_peer, .. }) => *linked_peer,
            _ => return false,
        };
        if let Some(peer) = existing_peer {
            if let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(pane_id) {
                *linked_peer = None;
            }
            if let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(peer)
                && *linked_peer == Some(pane_id)
            {
                *linked_peer = None;
            }
            return true;
        }
        let my_kind = self.pane_active_tab(pane_id).map(|(t, _)| t.pane_kind());
        let candidates: Vec<(u64, Option<PaneContentKind>, Option<u64>)> = self
            .leaf_ids()
            .into_iter()
            .filter(|&id| id != pane_id)
            .map(|id| {
                let info = self.pane_active_tab(id);
                (id, info.map(|(t, _)| t.pane_kind()), info.and_then(|(_, lp)| lp))
            })
            .collect();
        let peer_id = candidates
            .iter()
            .find(|(_, k, lp)| my_kind.is_some() && *k != my_kind && lp.is_none())
            .or_else(|| candidates.iter().find(|(_, k, _)| my_kind.is_some() && *k != my_kind))
            .or_else(|| candidates.iter().find(|(_, _, lp)| lp.is_none()))
            .or_else(|| candidates.first())
            .map(|(id, _, _)| *id);
        let Some(peer_id) = peer_id else {
            return false;
        };
        let old_peer = match self.root.find_leaf(peer_id) {
            Some(PaneNode::Leaf { linked_peer, .. }) => *linked_peer,
            _ => None,
        };
        if let Some(stale) = old_peer
            && stale != pane_id
            && let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(stale)
            && *linked_peer == Some(peer_id)
        {
            *linked_peer = None;
        }
        if let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(pane_id) {
            *linked_peer = Some(peer_id);
        }
        if let Some(PaneNode::Leaf { linked_peer, .. }) = self.root.find_leaf_mut(peer_id) {
            *linked_peer = Some(pane_id);
        }
        true
    }

    /// Propagates the active selection (`primary_key` and full `selected_keys`) from the focused
    /// pane to its linked peer (if any).
    pub fn sync_linked_selection(&mut self, primary_key: Option<i64>, selected_keys: &[i64]) -> bool {
        let peer = match self.root.find_leaf(self.focused_pane_id) {
            Some(PaneNode::Leaf { linked_peer, .. }) => *linked_peer,
            _ => None,
        };
        let Some(peer_id) = peer else { return false };
        let keys: Vec<i64> = if !selected_keys.is_empty() {
            selected_keys.to_vec()
        } else {
            primary_key.into_iter().collect()
        };
        if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(peer_id)
            && let Some(tab) = tabs.iter_mut().find(|t| t.id == *active_tab_id)
        {
            tab.selected_key = primary_key;
            tab.selected_keys = keys;
            return true;
        }
        false
    }

    /// Moves `tab_id` into `target_pane_id` (or splits `target_pane_id` if `split` is `Some`).
    pub fn move_tab_to_pane(
        &mut self,
        tab_id: u64,
        target_pane_id: u64,
        split: Option<WorkspaceSplitAxis>,
    ) -> bool {
        self.move_tab_to_pane_at(tab_id, target_pane_id, split.map(|a| (a, false)), None)
    }

    /// Moves or reorders `tab_id` into `target_pane_id`:
    /// - When `split == Some((axis, insert_first))`, splits `target_pane_id` along `axis`,
    ///   placing the moved tab's new leaf as `first` when `insert_first` is `true` (`Left` / `Top`)
    ///   or `second` when `false` (`Right` / `Bottom`).
    /// - When `split == None`, inserts `tab_id` into `target_pane_id`'s tab bar at
    ///   `index.map_or(tabs.len(), |i| i.min(tabs.len()))` (supporting same-pane reordering).
    pub fn move_tab_to_pane_at(
        &mut self,
        tab_id: u64,
        target_pane_id: u64,
        split: Option<(WorkspaceSplitAxis, bool)>,
        index: Option<usize>,
    ) -> bool {
        if split.is_none()
            && let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(target_pane_id)
            && let Some(pos) = tabs.iter().position(|t| t.id == tab_id)
        {
            if tabs.len() <= 1 {
                *active_tab_id = tab_id;
                self.focused_pane_id = target_pane_id;
                return false;
            }
            let tab = tabs.remove(pos);
            let ins = index.map_or(tabs.len(), |i| i.min(tabs.len()));
            tabs.insert(ins, tab);
            *active_tab_id = tab_id;
            self.focused_pane_id = target_pane_id;
            return true;
        }

        if split.is_some()
            && let Some(PaneNode::Leaf { tabs, .. }) = self.root.find_leaf(target_pane_id)
            && tabs.len() == 1
            && tabs[0].id == tab_id
        {
            return false;
        }

        if self.total_tab_count() <= 1 {
            return false;
        }
        let Some((tab, emptied)) = self.extract_tab(tab_id) else {
            return false;
        };
        if let Some(dead) = emptied {
            self.root.clear_links_to(dead);
        }
        let target = if self.root.contains_leaf(target_pane_id) {
            target_pane_id
        } else {
            self.root.first_leaf_id()
        };
        self.insert_tab_into_target_at(tab, target, split, index)
    }

    fn insert_tab_into_target_at(
        &mut self,
        tab: WorkspaceTab,
        target: u64,
        split: Option<(WorkspaceSplitAxis, bool)>,
        index: Option<usize>,
    ) -> bool {
        let tid = tab.id;
        match split {
            Some((axis, insert_first)) => {
                let new_pane_id = self.next_pane_id;
                self.next_pane_id += 1;
                let split_id = self.next_split_id;
                self.next_split_id += 1;
                let leaf = PaneNode::Leaf {
                    pane_id: new_pane_id,
                    tabs: vec![tab],
                    active_tab_id: tid,
                    linked_peer: None,
                };
                self.root.split_leaf_ordered(target, split_id, axis, leaf, insert_first);
                self.focused_pane_id = new_pane_id;
                true
            }
            None => {
                if let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(target) {
                    let ins = index.map_or(tabs.len(), |i| i.min(tabs.len()));
                    tabs.insert(ins, tab);
                    *active_tab_id = tid;
                    self.focused_pane_id = target;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Inserts an external/cross-window `tab` into `target_pane_id`, allocating a fresh unique
    /// `tab.id` in this [`WorkspaceManager`], either splitting along `(axis, insert_first)` or
    /// inserting at `index` inside `target_pane_id`'s tab bar. Focuses the destination pane and
    /// activates the transferred tab, returning its new `tab_id`.
    pub fn insert_external_tab_at(
        &mut self,
        mut tab: WorkspaceTab,
        target_pane_id: u64,
        split: Option<(WorkspaceSplitAxis, bool)>,
        index: Option<usize>,
    ) -> u64 {
        let tid = self.next_tab_id;
        self.next_tab_id += 1;
        tab.id = tid;
        tab.split = false;

        let target = if self.root.contains_leaf(target_pane_id) {
            target_pane_id
        } else if self.root.contains_leaf(self.focused_pane_id) {
            self.focused_pane_id
        } else {
            self.root.first_leaf_id()
        };

        let _ = self.insert_tab_into_target_at(tab, target, split, index);
        tid
    }

    /// Opens dropped `item_keys` in `target_pane_id`:
    /// - When `split.is_some()`, splits `target_pane_id` along `(axis, insert_first)` into a new Viewer pane.
    /// - When `index.is_some()`, inserts a new Viewer tab at `index` in `target_pane_id`'s tab bar.
    /// - When `split.is_none() && index.is_none()` (Center drop), switches `target_pane_id`'s active Viewer
    ///   tab to `item_keys.first().copied()`, or opens a new Viewer tab inside `target_pane_id` if its
    ///   active tab is currently a Grid tab.
    pub fn open_assets_in_pane_at(
        &mut self,
        item_keys: &[i64],
        scope: SidebarScope,
        title: String,
        target_pane_id: u64,
        split: Option<(WorkspaceSplitAxis, bool)>,
        index: Option<usize>,
    ) -> Option<u64> {
        if item_keys.is_empty() || !self.root.contains_leaf(target_pane_id) {
            return None;
        }
        let selected_key = item_keys.first().copied();
        if split.is_none()
            && index.is_none()
            && let Some(PaneNode::Leaf { tabs, active_tab_id, .. }) = self.root.find_leaf_mut(target_pane_id)
        {
            let aid = *active_tab_id;
            if let Some(active) = tabs.iter_mut().find(|t| t.id == aid)
                && active.viewing
            {
                active.selected_key = selected_key;
                active.selected_keys = selected_key.into_iter().collect();
                active.scope = scope;
                if !title.is_empty() {
                    active.custom_title = Some(title);
                    active.custom_title_scope = None;
                }
                self.focused_pane_id = target_pane_id;
                return Some(aid);
            }
        }
        let mut tab = WorkspaceTab::new(0, scope);
        tab.viewing = true;
        tab.selected_key = selected_key;
        tab.selected_keys = selected_key.into_iter().collect();
        if !title.is_empty() {
            tab.custom_title = Some(title);
        }
        Some(self.insert_external_tab_at(tab, target_pane_id, split, index))
    }
}

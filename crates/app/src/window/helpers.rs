use std::collections::{HashMap, HashSet};

use mirume_core::{CommandId, catalog};
use mirume_gpu::PxRect;
use mirume_grid::{EditedThumbStore, GridModel, Item as GridItem, Selection as GridSelection, day_number};
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{
    ActiveMagnifierUi, AlbumEntry, AlbumGroupEntry, CameraCardUi, DayBand, FolderNode, GridHeader, MagnifierKind,
    MaskPreviewMode, OverlayTool, SidebarScope, SmartAlbumEntry, VisibleTile, WindowUi,
};
use mirume_viewer::{MagnifierRequest, ViewerItem, ViewerMaskOverlayStyle};

use crate::layer::TransitionDirection;
use crate::workspace::LibrarySnapshot;
use super::Win;

/// Resolves the live GPU mask overlay `(layer_idx, style, alpha_pct)` matching Swift `DevelopMaskPreview`:
/// - Suppressed during Bare-Photo Judge Rule (slider drag in `LayerSliderStack`) or Crop/Keystone/WB eyedropper.
/// - `55%` alpha when pinned via Show Mask (`M`), `30%` alpha auto-shown while actively dragging a mask handle/brush.
pub(crate) fn resolve_gpu_mask_overlay(ui: &WindowUi) -> (Option<usize>, ViewerMaskOverlayStyle, u8) {
    if ui.bare_photo_judging
        || matches!(ui.overlay_tool, OverlayTool::Crop | OverlayTool::Keystone | OverlayTool::EyedropperWb)
    {
        return (None, ViewerMaskOverlayStyle::Red, 55);
    }
    let style = match ui.mask_preview_mode {
        MaskPreviewMode::Off | MaskPreviewMode::Red => ViewerMaskOverlayStyle::Red,
        MaskPreviewMode::Green => ViewerMaskOverlayStyle::Green,
        MaskPreviewMode::BlackAndWhite => ViewerMaskOverlayStyle::BlackAndWhite,
    };
    if ui.show_mask_overlay {
        (ui.active_layer_idx, style, 55)
    } else if ui.is_mask_dragging {
        (ui.active_layer_idx, style, 30)
    } else {
        (None, style, 55)
    }
}


pub(crate) const MULTI_PAD_TOP_PTS: f32 = 44.0;
pub(crate) const MULTI_PAD_BOTTOM_PTS: f32 = 56.0;
pub(crate) const MULTI_PAD_SIDE_PTS: f32 = 16.0;
pub(crate) const MULTI_GAP_PTS: f32 = 12.0;
pub(crate) const MULTI_MIN_CELL_PTS: f32 = 136.0;

pub(crate) fn apply_grid_selection(
    grid: &mut GridModel,
    items: &[SessionItem],
    primary_key: Option<i64>,
    selected_keys: &[i64],
) {
    let len = items.len() as u32;
    let mut sel = GridSelection::new(len);
    let mut first_idx: Option<u32> = None;
    let primary_idx = if selected_keys.len() <= 2 {
        for &k in selected_keys {
            if let Some(pos) = items.iter().position(|it| it.key == k) {
                let idx = pos as u32;
                sel.set_selected(idx, true);
                if first_idx.is_none() {
                    first_idx = Some(idx);
                }
            }
        }
        primary_key
            .and_then(|pk| items.iter().position(|it| it.key == pk))
            .map(|i| i as u32)
    } else {
        // O(N + S) index map instead of O(S * N) linear scan on large selections (e.g. Cmd+A).
        let mut key_to_idx: HashMap<i64, u32> = HashMap::with_capacity(items.len());
        for (pos, it) in items.iter().enumerate() {
            key_to_idx.entry(it.key).or_insert(pos as u32);
        }
        for &k in selected_keys {
            if let Some(&idx) = key_to_idx.get(&k) {
                sel.set_selected(idx, true);
                if first_idx.is_none() {
                    first_idx = Some(idx);
                }
            }
        }
        primary_key.and_then(|pk| key_to_idx.get(&pk).copied())
    };
    if let Some(pidx) = primary_idx {
        if sel.is_empty() {
            sel.set_selected(pidx, true);
        }
        sel.set_anchor(Some(pidx));
        sel.set_focus(Some(pidx));
    } else if let Some(fidx) = first_idx {
        sel.set_anchor(Some(fidx));
        sel.set_focus(Some(fidx));
    }
    // Empty off-document rect installs `sel` atomically without altering any tiles.
    grid.select_marquee_doc_rect(-1e9, -1e9, -1e9, -1e9, Some(&sel), false);
}

pub(crate) fn to_grid_item(item: &SessionItem) -> GridItem {
    let key = item.modified_secs.map(|s| s.floor() as i64).unwrap_or(0);
    let day = day_number(key, 0);
    let aspect = match item.pixel_size {
        Some((w, h)) if w > 0 && h > 0 => {
            let rotated = matches!(item.orientation, Some(5..=8));
            if rotated { h as f32 / w as f32 } else { w as f32 / h as f32 }
        }
        _ => 1.5,
    };
    GridItem { id: item.key, key, day, aspect, kind: item.kind }
}

pub(crate) fn to_viewer_item(item: &SessionItem) -> ViewerItem {
    ViewerItem { id: item.key, path: item.path.clone(), kind: item.kind, orientation: item.orientation }
}

pub(crate) fn rect_to_px(r: egui::Rect, ppp: f32) -> PxRect {
    PxRect { x: r.min.x * ppp, y: r.min.y * ppp, w: r.width() * ppp, h: r.height() * ppp }
}

pub(crate) fn union_px(a: PxRect, b: PxRect) -> PxRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.w).max(b.x + b.w);
    let y1 = (a.y + a.h).max(b.y + b.h);
    PxRect { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) }
}


// ---- Zero-lag snapshot helpers, Hero Zoom & Sidebar ordering --------------------

#[derive(Clone, Debug)]
pub(crate) struct PendingModeTransition {
    pub(crate) direction: TransitionDirection,
    pub(crate) item_id: i64,
    pub(crate) item_index: usize,
    pub(crate) from_rect_px: Option<[f32; 4]>,
    pub(crate) grid_viewport_px: Option<[f32; 4]>,
    pub(crate) viewer_viewport_px: Option<[f32; 4]>,
}

pub(crate) struct GridUiSnapshot {
    pub(crate) grid_headers: Vec<GridHeader>,
    pub(crate) visible_tiles: Vec<VisibleTile>,
    pub(crate) day_bands: Vec<DayBand>,
    pub(crate) day_spans: Vec<(i32, f32, f32)>,
    pub(crate) grid_visible_fraction: f32,
    pub(crate) grid_scroll_fraction: f32,
    pub(crate) grid_date_range: Option<(i32, i32)>,
    pub(crate) grid_scroll_pts: f32,
}

pub(crate) fn collect_grid_ui_snapshot(
    grid: &GridModel,
    items: &[SessionItem],
    snap: &LibrarySnapshot,
    edited_thumbs: Option<&EditedThumbStore>,
    show_original: bool,
    visible: bool,
) -> GridUiSnapshot {
    let mut grid_headers = Vec::new();
    let mut visible_tiles = Vec::new();
    let mut day_bands = Vec::new();
    let mut day_spans = Vec::new();
    let mut grid_visible_fraction = 1.0f32;
    if visible {
        grid.visible_headers_with_counts(|day, count, r| {
            grid_headers.push(GridHeader {
                day,
                count,
                rect: [r.x as f32, r.y as f32, r.w as f32, r.h as f32],
            });
        });
        let sel = grid.selection().clone();
        grid.visible_tiles(|index, r| {
            let aspect = items.get(index as usize).and_then(|it| {
                if !show_original
                    && let Some(ed) = edited_thumbs
                    && let Some(ed_aspect) = ed.aspect(it.key)
                {
                    return Some(ed_aspect);
                }
                snap.thumb_sizes
                    .get(&it.key)
                    .or_else(|| snap.thumb_sizes.get(&snap.master_file_key(it.key)))
                    .map(|&(tw, th)| tw as f32 / th.max(1) as f32)
            });
            visible_tiles.push(VisibleTile {
                index: index as usize,
                rect: [r.x as f32, r.y as f32, r.w as f32, r.h as f32],
                selected: sel.contains(index),
                aspect,
            });
        });
        day_bands = grid
            .day_counts()
            .into_iter()
            .map(|(day, count)| DayBand { day, count })
            .collect();
        day_spans = grid.day_spans();
        grid_visible_fraction = grid.visible_fraction() as f32;
    }
    let grid_scroll_fraction = grid.scroll_fraction() as f32;
    let grid_date_range = grid.items().first().zip(grid.items().last()).map(|(a, b)| (a.day, b.day));
    let grid_scroll_pts = grid.scroll() as f32;
    GridUiSnapshot {
        grid_headers,
        visible_tiles,
        day_bands,
        day_spans,
        grid_visible_fraction,
        grid_scroll_fraction,
        grid_date_range,
        grid_scroll_pts,
    }
}

pub(crate) fn magnifier_ui_to_request(m: ActiveMagnifierUi, ppp: f32) -> MagnifierRequest {
    MagnifierRequest {
        norm_pos: m.norm_pos,
        center_px: [m.center_pts[0] * ppp, m.center_pts[1] * ppp],
        radius_px: m.radius_pts * ppp,
        zoom: m.zoom,
        pixelated: matches!(m.kind, MagnifierKind::Eyedropper),
    }
}

pub(crate) fn viewport_px_rect(r: egui::Rect, ppp: f32) -> [f32; 4] {
    [r.min.x * ppp, r.min.y * ppp, r.width() * ppp, r.height() * ppp]
}

pub(crate) fn grid_tile_image_rect_px(
    win: &Win,
    idx: usize,
    snap: &LibrarySnapshot,
    edited_thumbs: Option<&EditedThumbStore>,
    grid_rect_pts: egui::Rect,
    ppp: f32,
) -> Option<[f32; 4]> {
    let grid = &win.grid;
    let items = &win.items;
    let show_original = win.ui.diagnostics.grid_show_original;
    let it = items.get(idx)?;
    if grid_rect_pts.width() < 1.0 || grid_rect_pts.height() < 1.0 || idx >= grid.items().len() {
        return None;
    }
    let rect = grid.layout().item_rect(idx as u32);
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let (ox, oy) = match grid.mode() {
        mirume_grid::Mode::Grid => (0.0, grid.scroll()),
        mirume_grid::Mode::Strip => (grid.scroll(), 0.0),
    };
    let tile = rect.w as f32;
    let aspect = (if !show_original
        && let Some(ed) = edited_thumbs
        && let Some(a) = ed.aspect(it.key)
    {
        Some(a)
    } else {
        snap.thumb_sizes
            .get(&it.key)
            .or_else(|| snap.thumb_sizes.get(&snap.master_file_key(it.key)))
            .map(|&(tw, th)| tw as f32 / th.max(1) as f32)
    })
    .unwrap_or_else(|| grid.items()[idx].aspect)
    .max(0.01);
    let caption_h = mirume_grid::caption_height(f64::from(tile)) as f32;
    let img_h_box = (tile - caption_h).max(16.0);
    let (w, h) = if tile / img_h_box <= aspect {
        (tile, tile / aspect)
    } else {
        (img_h_box * aspect, img_h_box)
    };
    let x = grid_rect_pts.min.x + (rect.x - ox) as f32 + (tile - w) * 0.5;
    let y = grid_rect_pts.min.y + (rect.y - oy) as f32 + (img_h_box - h) * 0.5;
    Some([x * ppp, y * ppp, w * ppp, h * ppp])
}

pub(crate) fn query_matches(label: &str, query: &str) -> bool {
    query.is_empty() || label.to_ascii_lowercase().contains(query)
}

pub(crate) fn folder_node_matches(node: &FolderNode, query: &str) -> bool {
    query_matches(&node.name, query) || node.children.iter().any(|c| folder_node_matches(c, query))
}

pub(crate) fn push_visible_folder_scopes(
    node: &FolderNode,
    query: &str,
    ancestor_matched: bool,
    expanded_folders: &HashSet<(i64, String)>,
    out: &mut Vec<SidebarScope>,
) {
    let self_matches = query_matches(&node.name, query);
    let child_matches = !query.is_empty() && node.children.iter().any(|c| folder_node_matches(c, query));
    if !query.is_empty() && !self_matches && !child_matches && !ancestor_matched {
        return;
    }
    out.push(SidebarScope::Folder {
        root_key: node.root_key,
        rel_prefix: node.rel_prefix.clone(),
    });
    let key = (node.root_key, node.rel_prefix.clone());
    let is_expanded = (!query.is_empty() && child_matches) || expanded_folders.contains(&key);
    if !node.children.is_empty() && is_expanded {
        for child in &node.children {
            push_visible_folder_scopes(child, query, ancestor_matched || self_matches, expanded_folders, out);
        }
    }
}

pub(crate) fn album_group_node_matches(
    sd: &mirume_ui::chrome::SidebarData,
    group: &AlbumGroupEntry,
    query: &str,
) -> bool {
    if query_matches(&group.name, query) {
        return true;
    }
    sd.smart_albums
        .iter()
        .any(|s| s.parent_key == Some(group.key) && query_matches(&s.name, query))
        || sd
            .albums
            .iter()
            .any(|a| a.parent_key == Some(group.key) && query_matches(&a.name, query))
        || sd
            .album_groups
            .iter()
            .any(|g| g.parent_key == Some(group.key) && album_group_node_matches(sd, g, query))
}

pub(crate) fn push_visible_album_group_scopes(
    sd: &mirume_ui::chrome::SidebarData,
    group: &AlbumGroupEntry,
    query: &str,
    ancestor_matched: bool,
    expanded_album_groups: &HashSet<i64>,
    out: &mut Vec<SidebarScope>,
) {
    let self_matches = query_matches(&group.name, query);
    let child_smarts: Vec<&SmartAlbumEntry> =
        sd.smart_albums.iter().filter(|s| s.parent_key == Some(group.key)).collect();
    let child_groups: Vec<&AlbumGroupEntry> =
        sd.album_groups.iter().filter(|g| g.parent_key == Some(group.key)).collect();
    let child_albums: Vec<&AlbumEntry> =
        sd.albums.iter().filter(|a| a.parent_key == Some(group.key)).collect();
    let any_child_matches = !query.is_empty()
        && (child_smarts.iter().any(|s| query_matches(&s.name, query))
            || child_albums.iter().any(|a| query_matches(&a.name, query))
            || child_groups.iter().any(|g| album_group_node_matches(sd, g, query)));
    if !query.is_empty() && !self_matches && !any_child_matches && !ancestor_matched {
        return;
    }
    let is_open = (!query.is_empty() && any_child_matches) || expanded_album_groups.contains(&group.key);
    if is_open {
        let matched = ancestor_matched || self_matches;
        for s in child_smarts {
            if query.is_empty() || matched || query_matches(&s.name, query) {
                out.push(SidebarScope::SmartAlbum(s.key));
            }
        }
        for sub in child_groups {
            push_visible_album_group_scopes(sd, sub, query, matched, expanded_album_groups, out);
        }
        for a in child_albums {
            if query.is_empty() || matched || query_matches(&a.name, query) {
                out.push(SidebarScope::Album(a.key));
            }
        }
    }
}

pub(crate) fn flatten_visible_sidebar_scopes(
    ui: &WindowUi,
    snap: &LibrarySnapshot,
    camera_cards: &[CameraCardUi],
) -> Vec<SidebarScope> {
    let sd = &snap.sidebar_data;
    let query = ui.sidebar_search.trim().to_ascii_lowercase();
    let mut out = vec![SidebarScope::AllMedia];

    for card in camera_cards {
        if query_matches(&card.name, &query) {
            out.push(SidebarScope::CameraCard(card.mount_path.clone()));
        }
    }

    for root in &sd.roots {
        let root_matches = query_matches(&root.name, &query);
        let any_child_matches = !query.is_empty() && root.folders.iter().any(|n| folder_node_matches(n, &query));
        if !root_matches && !any_child_matches {
            continue;
        }
        out.push(SidebarScope::Root(root.key));
        let key = (root.key, String::new());
        let is_expanded = (!query.is_empty() && any_child_matches) || ui.expanded_folders.contains(&key);
        if !root.folders.is_empty() && is_expanded {
            for child in &root.folders {
                push_visible_folder_scopes(child, &query, root_matches, &ui.expanded_folders, &mut out);
            }
        }
    }

    if sd.missing_count > 0 {
        out.push(SidebarScope::MissingFiles);
    }

    let group_keys: HashSet<i64> = sd.album_groups.iter().map(|g| g.key).collect();
    for smart in &sd.smart_albums {
        let is_top = smart.parent_key.is_none_or(|pk| !group_keys.contains(&pk));
        if is_top && query_matches(&smart.name, &query) {
            out.push(SidebarScope::SmartAlbum(smart.key));
        }
    }
    for group in &sd.album_groups {
        let is_top = group.parent_key.is_none_or(|pk| !group_keys.contains(&pk));
        if is_top {
            push_visible_album_group_scopes(sd, group, &query, false, &ui.expanded_album_groups, &mut out);
        }
    }
    for album in &sd.albums {
        let is_top = album.parent_key.is_none_or(|pk| !group_keys.contains(&pk));
        if is_top && query_matches(&album.name, &query) {
            out.push(SidebarScope::Album(album.key));
        }
    }

    let show_immich = snap.immich_connected
        || !snap.immich_albums.is_empty()
        || snap.immich_all_count > 0
        || snap.immich_bin_count > 0;
    if show_immich {
        out.push(SidebarScope::ImmichAll);
        for album in &snap.immich_albums {
            if query_matches(&album.name, &query) {
                out.push(SidebarScope::ImmichAlbum(album.id.clone()));
            }
        }
        out.push(SidebarScope::ImmichBin);
    }

    for (model, _) in &sd.cameras {
        if query_matches(model, &query) {
            out.push(SidebarScope::Camera(model.clone()));
        }
    }
    if sd.unknown_camera_count > 0 {
        out.push(SidebarScope::UnknownCamera);
    }

    out.push(SidebarScope::Bin);
    out.push(SidebarScope::OsTrash);
    out
}


/// Commands that stay live while a modal sheet / confirmation is open.
/// Text-editing commands only count while a text field in the sheet has focus:
/// otherwise ⌘A/⌘Z/⌘C would act on the grid or edit history behind the sheet.
pub(crate) fn command_allowed_under_modal(id: CommandId, text_focus: bool) -> bool {
    match id {
        catalog::APP_QUIT
        | catalog::APP_SETTINGS
        | catalog::WINDOW_CLOSE
        | catalog::WINDOW_FULL_SCREEN
        | catalog::VIEW_SHORTCUTS
        | catalog::APP_ABOUT => true,
        catalog::EDIT_CUT
        | catalog::EDIT_COPY
        | catalog::EDIT_PASTE
        | catalog::EDIT_SELECT_ALL
        | catalog::EDIT_UNDO
        | catalog::EDIT_REDO => text_focus,
        _ => false,
    }
}


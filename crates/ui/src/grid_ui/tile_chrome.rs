use egui::{
    Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_core::{MediaKind, catalog};
use mirume_session::Item as SessionItem;

use crate::ctx_menu;
use crate::icons::{self, Icon};
use crate::lucide::Lucide;
use crate::state::{Action, CopyRailRole, Frame, Output, SidebarScope, WindowUi};
use crate::theme::{self, Palette, color_label_rgb, semibold};

use super::toolbar::display_color_label;
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_tile_overlay(
    ui: &Ui,
    p: &Palette,
    st: &WindowUi,
    all_items: &[SessionItem],
    item_idx: usize,
    cell: Rect,
    clipped_cell: Rect,
    item: &SessionItem,
    thumb_aspect: Option<f32>,
    selected: bool,
) {
    // 1. Filename caption cleanly BELOW the image, faded in across a size range
    //    (the image box shrinks by the same `caption_height`, so nothing pops).
    let caption_fade = caption_fade(cell.width());
    if caption_fade > 0.02 {
        let caption_strip = Rect::from_min_max(
            Pos2::new(cell.left() + 3.0, (cell.bottom() - 20.0).max(cell.top())),
            Pos2::new(cell.right() - 3.0, cell.bottom() - 2.0),
        );
        let clipped_cap = caption_strip.intersect(clipped_cell);
        if clipped_cap.width() >= 20.0 && clipped_cap.height() >= 8.0 {
            let filename = item
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !filename.is_empty() {
                let painter = ui.painter().with_clip_rect(clipped_cap);
                let font = FontId::new(10.0, FontFamily::Proportional);
                let color = if item.is_rejected { p.tertiary } else { p.secondary };
                let color = color.gamma_multiply(caption_fade);
                let truncated = middle_truncate_to_width(&painter, &filename, &font, caption_strip.width());
                let galley = painter.layout_no_wrap(truncated, font, color);
                let tx = caption_strip.center().x - galley.size().x * 0.5;
                let ty = caption_strip.center().y - galley.size().y * 0.5;
                painter.galley(Pos2::new(tx, ty), galley, color);
            }
        }
    }

    // 2. Image-hugging badges matching `crates/grid/src/render.rs`'s exact geometry
    // (connected virtual-copy backdrop + 2.5 pt top accent rail are rendered directly by GPU `GridRenderer`).
    let img = fitted_image_rect(cell, item, thumb_aspect);
    let clipped_img = img.intersect(clipped_cell);
    if clipped_img.width() < 24.0 || clipped_img.height() < 24.0 {
        return;
    }
    let painter = ui.painter().with_clip_rect(clipped_img);

    if item.is_rejected {
        painter.rect_filled(img, CornerRadius::same(3), Color32::from_black_alpha(115));
    }

    let tile_hov_id = ui.make_persistent_id(("grid-tile-hov", item.key));
    let tile_hovered = ui.rect_contains_pointer(clipped_img);
    let tile_hov_t = theme::anim_bool(ui.ctx(), tile_hov_id, tile_hovered, TILE_HOVER_SECS, st.extra.reduce_motion);
    if tile_hov_t > 0.01 {
        // A soft lift: the photograph brightens a touch under the pointer.
        let lift = if p.dark { Color32::from_white_alpha((tile_hov_t * 16.0).round() as u8) } else { Color32::from_black_alpha((tile_hov_t * 9.0).round() as u8) };
        painter.rect_filled(img, CornerRadius::same(3), lift);
        let stroke_alpha = (tile_hov_t * if p.dark { 110.0 } else { 130.0 }).round().clamp(0.0, 255.0) as u8;
        let stroke_col = if p.dark {
            Color32::from_white_alpha(stroke_alpha)
        } else {
            Color32::from_black_alpha(stroke_alpha)
        };
        painter.rect_stroke(img, CornerRadius::same(3), Stroke::new(1.5, stroke_col), StrokeKind::Inside);
    }

    if img.width() < 46.0 || img.height() < 34.0 {
        return;
    }

    let badge_bg = Color32::from_black_alpha(152);
    let badge_h = 15.0;

    // Top-right `RAW+JPG` companion pill badge (shows `JPG` only on the selected tile when showing companion)
    let mut top_right_x = img.right() - 5.0;
    let is_raw_jpg_paired = st.extra.raw_jpg_paired_keys.contains(&item.key);
    if is_raw_jpg_paired {
        let lbl = if st.extra.showing_jpeg_companion && selected {
            "JPG"
        } else {
            "RAW+JPG"
        };
        let g = painter.layout_no_wrap(lbl.to_owned(), FontId::new(8.5, semibold()), Color32::WHITE);
        let bw = g.size().x + 8.0;
        let r = Rect::from_min_size(Pos2::new(top_right_x - bw, img.top() + 5.0), Vec2::new(bw, badge_h));
        painter.rect_filled(r, CornerRadius::same(3), badge_bg);
        painter.galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, Color32::WHITE);
        top_right_x = r.left() - 4.0;
    }

    // Top-right Virtual-Copy group pill badge with dynamic 1-based position (1, 2, 3, …)
    if let Some(&role) = st.extra.copy_group_positions.get(&item.key)
        && role != CopyRailRole::Solo
    {
        let mut copy_num = 1usize;
        if role != CopyRailRole::Leading && item_idx < all_items.len() {
            let mut cursor = item_idx;
            while cursor > 0 {
                cursor -= 1;
                let prev_role = st.extra.copy_group_positions.get(&all_items[cursor].key).copied();
                match prev_role {
                    Some(CopyRailRole::Leading) => {
                        copy_num += 1;
                        break;
                    }
                    Some(CopyRailRole::Middle) => {
                        copy_num += 1;
                    }
                    _ => break,
                }
            }
        }
        let label = copy_num.to_string();
        let g = painter.layout_no_wrap(label, FontId::new(8.5, semibold()), Color32::WHITE);
        let bw = 11.0 + g.size().x + 6.0;
        let r = Rect::from_min_size(Pos2::new(top_right_x - bw, img.top() + 5.0), Vec2::new(bw, badge_h));
        painter.rect_filled(r, CornerRadius::same(3), p.accent.gamma_multiply(0.82));
        icons::paint(
            &painter,
            Rect::from_center_size(Pos2::new(r.left() + 7.0, r.center().y), Vec2::splat(9.0)),
            Icon::VirtualCopy,
            Color32::WHITE,
        );
        painter.galley(Pos2::new(r.left() + 13.0, r.center().y - g.size().y * 0.5), g, Color32::WHITE);
    }

    // Top-left badges: `\` original badge + `Offline` badge for unmounted volumes
    let mut top_left_x = img.left() + 5.0;
    if st.diagnostics.grid_show_original && item.has_edit {
        let g = painter.layout_no_wrap("ORIG".to_owned(), FontId::new(8.5, semibold()), Color32::WHITE);
        let bw = g.size().x + 8.0;
        let r = Rect::from_min_size(Pos2::new(top_left_x, img.top() + 5.0), Vec2::new(bw, badge_h));
        painter.rect_filled(r, CornerRadius::same(3), p.warning.gamma_multiply(0.88));
        painter.galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, Color32::WHITE);
        top_left_x = r.right() + 4.0;
    }
    if item.root_key >= 0 && st.extra.offline_roots.contains(&item.root_key) {
        let g = painter.layout_no_wrap("Offline".to_owned(), FontId::new(8.5, semibold()), Color32::WHITE);
        let bw = g.size().x + 8.0;
        let r = Rect::from_min_size(Pos2::new(top_left_x, img.top() + 5.0), Vec2::new(bw, badge_h));
        painter.rect_filled(r, CornerRadius::same(3), p.warning.gamma_multiply(0.82));
        painter.galley(Pos2::new(r.center().x - g.size().x * 0.5, r.center().y - g.size().y * 0.5), g, Color32::WHITE);
    }

    let badge_bottom = img.bottom() - 5.0;
    let badge_top = badge_bottom - badge_h;

    // Bottom-right format badge (omit redundant `RAW` when top-right `RAW+JPG` / `JPG` companion pill is already shown)
    let mut format_left = img.right() - 5.0;
    if !is_raw_jpg_paired
        && let Some(fmt_label) = format_badge_label(item)
    {
        let galley = painter.layout_no_wrap(fmt_label, FontId::new(9.0, semibold()), Color32::WHITE);
        let bw = galley.size().x + 8.0;
        let badge_rect = Rect::from_min_size(Pos2::new(img.right() - 5.0 - bw, badge_top), Vec2::new(bw, badge_h));
        painter.rect_filled(badge_rect, CornerRadius::same(3), badge_bg);
        painter.galley(
            Pos2::new(
                badge_rect.center().x - galley.size().x * 0.5,
                badge_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            Color32::WHITE,
        );
        format_left = badge_rect.left() - 4.0;
    }

    // Bottom-left user marks pill (color label dot, stars/reject, edited, note)
    let color_rgb = item.label.as_deref().and_then(color_label_rgb);
    let stars = item.rating.unwrap_or(0).min(5);
    let has_rating_mark = item.is_rejected || stars > 0;
    let has_any_mark = color_rgb.is_some() || has_rating_mark || item.has_edit || item.has_note;

    if has_any_mark {
        let star_galley = if !item.is_rejected && stars > 0 {
            Some(painter.layout_no_wrap(stars.to_string(), FontId::new(9.5, semibold()), Color32::WHITE))
        } else {
            None
        };

        let mut content_w = 0.0f32;
        let mut items_n = 0usize;
        let mut add_part = |w: f32| {
            if items_n > 0 {
                content_w += 4.0;
            }
            content_w += w;
            items_n += 1;
        };
        if color_rgb.is_some() {
            add_part(8.0);
        }
        if item.is_rejected {
            add_part(9.5);
        } else if let Some(ref g) = star_galley {
            add_part(9.5 + 2.0 + g.size().x);
        }
        if item.has_edit {
            add_part(9.5);
        }
        if item.has_note {
            add_part(9.0);
        }

        let pill_w = content_w + 8.0;
        let pill_left = img.left() + 5.0;
        if pill_left + pill_w <= format_left + 1.0 {
            let pill_rect = Rect::from_min_size(Pos2::new(pill_left, badge_top), Vec2::new(pill_w, badge_h));
            painter.rect_filled(pill_rect, CornerRadius::same(3), badge_bg);

            let cy = pill_rect.center().y;
            let mut x = pill_rect.left() + 4.0;
            let mut first = true;
            let mut advance = |x: &mut f32| {
                if !first {
                    *x += 4.0;
                }
                first = false;
            };

            if let Some(rgb) = color_rgb {
                advance(&mut x);
                let center = Pos2::new(x + 4.0, cy);
                painter.circle_filled(center, 3.8, rgb);
                painter.circle_stroke(center, 3.8, Stroke::new(0.6, Color32::from_white_alpha(150)));
                x += 8.0;
            }

            if item.is_rejected {
                advance(&mut x);
                icons::paint(
                    &painter,
                    Rect::from_center_size(Pos2::new(x + 4.75, cy), Vec2::splat(9.5)),
                    Icon::Reject,
                    p.danger,
                );
                x += 9.5;
            } else if let Some(g) = star_galley {
                advance(&mut x);
                icons::paint(
                    &painter,
                    Rect::from_center_size(Pos2::new(x + 4.75, cy), Vec2::splat(9.5)),
                    Icon::StarFilled,
                    p.star_gold,
                );
                x += 9.5 + 2.0;
                let gw = g.size().x;
                let gh = g.size().y;
                painter.galley(Pos2::new(x, cy - gh * 0.5), g, Color32::WHITE);
                x += gw;
            }

            if item.has_edit {
                advance(&mut x);
                icons::paint(
                    &painter,
                    Rect::from_center_size(Pos2::new(x + 4.75, cy), Vec2::splat(9.5)),
                    Icon::Sliders,
                    Color32::WHITE,
                );
                x += 9.5;
            }

            if item.has_note {
                advance(&mut x);
                let stroke = Stroke::new(1.05, Color32::WHITE);
                let cx = x + 4.5;
                painter.line_segment([Pos2::new(cx - 3.2, cy - 2.3), Pos2::new(cx + 3.2, cy - 2.3)], stroke);
                painter.line_segment([Pos2::new(cx - 3.2, cy), Pos2::new(cx + 3.2, cy)], stroke);
                painter.line_segment([Pos2::new(cx - 3.2, cy + 2.3), Pos2::new(cx + 1.2, cy + 2.3)], stroke);
            }
        }
    }
}

pub(super) fn format_badge_label(item: &SessionItem) -> Option<String> {
    match item.kind {
        MediaKind::Raw => Some("RAW".to_owned()),
        MediaKind::Video => Some(match item.duration_seconds {
            Some(secs) if secs.is_finite() && secs >= 0.0 => format!("MOV {}", format_duration(secs)),
            _ => "VID".to_owned(),
        }),
        MediaKind::Image => {
            let ext = item
                .path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_uppercase())
                .unwrap_or_default();
            let norm = match ext.as_str() {
                "JPEG" | "JPE" => "JPG",
                "TIFF" => "TIF",
                "HEIF" => "HEIC",
                "" => "IMG",
                other => other,
            };
            Some(norm.to_owned())
        }
        MediaKind::Sidecar => None,
    }
}

// ---- Rich Context Menu -----------------------------------------------------------

pub(super) fn tile_hit_at(f: &Frame<'_>, local: [f32; 2]) -> Option<(usize, bool)> {
    for vt in f.visible_tiles {
        let r = Rect::from_min_size(Pos2::new(vt.rect[0], vt.rect[1]), Vec2::new(vt.rect[2], vt.rect[3]));
        if r.contains(Pos2::new(local[0], local[1])) {
            return Some((vt.index, vt.selected));
        }
    }
    None
}

pub(super) fn grid_context_menu(
    ui: &mut Ui,
    st: &mut WindowUi,
    f: &Frame<'_>,
    target: Option<&SessionItem>,
    local_pos: Option<[f32; 2]>,
    new_album_modal_id: egui::Id,
    out: &mut Output,
) {
    let lang = f.tr.language();
    let cur_rating = target.and_then(|i| i.rating).unwrap_or(0);
    let cur_label = target.and_then(|i| i.label.as_deref());
    let in_bin_scope = *f.scope == SidebarScope::Bin;
    let is_binned = target.is_some_and(|i| i.is_binned) || in_bin_scope;

    if let Some(item) = target {
        if ctx_menu::item(ui, Lucide::Maximize2, f.tr.t("grid-open-full-view")).clicked() {
            out.actions.push(Action::Command(catalog::VIEW_OPEN_SELECTED, Vec::new()));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::AppWindowPlus, f.tr.t("sidebar-open-new-tab")).clicked() {
            out.actions.push(Action::OpenItemInNewTab(item.key));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Columns2, f.tr.t("sidebar-open-split")).clicked() {
            out.actions.push(Action::OpenItemInSplit(item.key));
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::AppWindowMac, f.tr.t("ctx-open-new-window")).clicked() {
            out.actions.push(Action::OpenItemInNewWindow(item.key));
            ui.close();
        }
        ctx_menu::separator(ui);
    }

    ctx_menu::submenu(ui, Lucide::Star, f.tr.t("ctx-rate"), |ui| {
        if ctx_menu::check(ui, f.tr.t("filter-none"), cur_rating == 0).clicked() {
            out.actions.push(Action::SetRating(0));
            ui.close();
        }
        for r in 1u8..=5 {
            let stars = "★".repeat(usize::from(r));
            if ctx_menu::check(ui, stars, cur_rating == r).clicked() {
                out.actions.push(Action::SetRating(r));
                ui.close();
            }
        }
    });

    ctx_menu::submenu(ui, Lucide::Palette, f.tr.t("ctx-label"), |ui| {
        if ctx_menu::check(ui, f.tr.t("filter-none"), cur_label.is_none()).clicked() {
            out.actions.push(Action::SetColorLabel(None));
            ui.close();
        }
        for key in COLOR_LABEL_KEYS {
            let selected = cur_label.is_some_and(|l| l.eq_ignore_ascii_case(key));
            let rgb = color_label_rgb(key).unwrap_or(f.palette.accent);
            if ctx_menu::swatch(ui, rgb, display_color_label(key, lang), selected).clicked() {
                out.actions.push(Action::SetColorLabel(Some(key.to_owned())));
                ui.close();
            }
        }
    });

    if ctx_menu::item(ui, Lucide::Ban, f.tr.t("ctx-reject")).clicked() {
        out.actions.push(Action::ToggleReject);
        ui.close();
    }

    if ctx_menu::item(ui, Lucide::StickyNote, f.tr.t("ctx-write-note")).clicked() {
        out.actions.push(Action::Command(catalog::ITEM_NOTE_POPOVER, Vec::new()));
        ui.close();
    }

    ctx_menu::separator(ui);

    ctx_menu::submenu(ui, Lucide::Images, f.tr.t("ctx-add-to-album"), |ui| {
        if f.sidebar_data.albums.is_empty() {
            ctx_menu::plain_enabled(ui, false, f.tr.t("filter-no-albums"));
        } else {
            for album in &f.sidebar_data.albums {
                if ctx_menu::plain(ui, &album.name).clicked() {
                    out.actions.push(Action::AddSelectedToAlbum(album.key));
                    ui.close();
                }
            }
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::Plus, f.tr.t("ctx-new-album-selection")).clicked() {
            st.new_album_with_selection_open = true;
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    new_album_modal_id,
                    NewAlbumSelectionModal { open: true, name: String::new(), just_opened: true },
                );
            });
            ui.close();
        }
    });

    if let SidebarScope::Album(album_key) = f.scope
        && ctx_menu::item(ui, Lucide::ImageMinus, f.tr.t("ctx-remove-from-album")).clicked()
    {
        out.actions.push(Action::RemoveSelectedFromAlbum(*album_key));
        ui.close();
    }

    ctx_menu::separator(ui);

    if ctx_menu::item(ui, Lucide::CopyPlus, f.tr.t("ctx-create-copy")).clicked() {
        out.actions.push(Action::CreateVirtualCopy);
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::ClipboardCopy, f.tr.t("inspector-copy-edits")).clicked() {
        out.actions.push(Action::CopyEdits);
        ui.close();
    }
    if ctx_menu::item_enabled(ui, f.has_copied_recipe, Lucide::ClipboardPaste, f.tr.t("ctx-paste-edits")).clicked() {
        out.actions.push(Action::Command(catalog::DEVELOP_PASTE_SELECTIVE, Vec::new()));
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::Share, f.tr.t("ctx-export")).clicked() {
        out.actions.push(Action::OpenExportSheet);
        ui.close();
    }

    ctx_menu::separator(ui);

    if ctx_menu::item(ui, Lucide::Copy, f.tr.t("ctx-copy-media")).clicked() {
        out.actions.push(Action::CopyMediaToClipboard);
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::Type, f.tr.t("cmd-edit-copy-filename")).clicked() {
        out.actions.push(Action::CopyFilenameToClipboard);
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::Link, f.tr.t("cmd-edit-copy-path")).clicked() {
        out.actions.push(Action::CopyPathToClipboard);
        ui.close();
    }
    if ctx_menu::item(ui, Lucide::FolderSearch, f.tr.t("sidebar-reveal")).clicked() {
        if let Some(item) = target {
            out.actions.push(Action::Reveal(item.path.clone()));
        } else if let Some(pos) = local_pos {
            out.actions.push(Action::GridContextReveal { pos });
        }
        ui.close();
    }

    ctx_menu::separator(ui);

    if is_binned {
        if ctx_menu::item(ui, Lucide::Undo2, f.tr.t("ctx-restore-from-bin")).clicked() {
            out.actions.push(Action::ToggleBin);
            ui.close();
        }
        if ctx_menu::item(ui, Lucide::Trash, f.tr.t("ctx-move-to-trash")).clicked() {
            out.actions.push(Action::RequestConfirmTrashSelected);
            ui.close();
        }
        if in_bin_scope {
            ctx_menu::separator(ui);
            if ctx_menu::item(ui, Lucide::Trash, f.tr.t("ctx-empty-bin")).clicked() {
                out.actions.push(Action::RequestConfirmTrashAllCulled);
                ui.close();
            }
        }
    } else if ctx_menu::item(ui, Lucide::Inbox, f.tr.t("ctx-move-to-bin")).clicked() {
        out.actions.push(Action::ToggleBin);
        ui.close();
    }
}

// ---- Geometry & Formatting helpers -----------------------------------------------

pub(super) fn item_aspect(item: &SessionItem) -> f32 {
    match item.pixel_size {
        Some((w, h)) if w > 0 && h > 0 => {
            if matches!(item.orientation, Some(5..=8)) { h as f32 / w as f32 } else { w as f32 / h as f32 }
        }
        _ => 1.5,
    }
}

pub(super) fn fitted_image_rect(cell: Rect, item: &SessionItem, thumb_aspect: Option<f32>) -> Rect {
    let aspect = thumb_aspect
        .filter(|a| a.is_finite() && *a > 0.05 && *a < 20.0)
        .unwrap_or_else(|| item_aspect(item));
    let tile_w = cell.width();
    let caption_h = CAPTION_STRIP * caption_fade(tile_w);
    let img_h_box = (cell.height() - caption_h).max(16.0);
    let (w, h) = if tile_w / img_h_box <= aspect {
        (tile_w, tile_w / aspect)
    } else {
        (img_h_box * aspect, img_h_box)
    };
    let x = cell.left() + (tile_w - w) * 0.5;
    let y = cell.top() + (img_h_box - h) * 0.5;
    Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h))
}


pub(crate) fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[derive(Clone, Default)]
struct MiddleTruncateCache {
    map: std::collections::HashMap<(u16, u16, String), String>,
}

pub(super) fn middle_truncate_to_width(painter: &egui::Painter, text: &str, font: &FontId, max_width: f32) -> String {
    let w_bucket = (max_width.max(0.0).round() as u32).min(u16::MAX as u32) as u16;
    let font_bucket = ((font.size * 10.0).round() as u32).min(u16::MAX as u32) as u16;
    let cache_id = egui::Id::unique("grid-middle-truncate-cache");
    let key = (w_bucket, font_bucket, text.to_owned());

    let cached = painter.ctx().data(|d| {
        d.get_temp::<std::sync::Arc<std::sync::Mutex<MiddleTruncateCache>>>(cache_id)
            .and_then(|c| c.lock().ok().and_then(|g| g.map.get(&key).cloned()))
    });
    if let Some(hit) = cached {
        return hit;
    }

    let computed = if painter.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE).size().x <= max_width {
        text.to_owned()
    } else {
        let chars: Vec<char> = text.chars().collect();
        if chars.len() <= 3 {
            text.to_owned()
        } else {
            let mut lo = 1usize;
            let mut hi = chars.len() - 1;
            let mut best = "…".to_owned();
            while lo <= hi {
                let mid = (lo + hi) / 2;
                let head = mid.div_ceil(2);
                let tail = mid / 2;
                let mut candidate = String::with_capacity(mid + 3);
                for &c in &chars[..head] {
                    candidate.push(c);
                }
                candidate.push('…');
                if tail > 0 {
                    for &c in &chars[chars.len() - tail..] {
                        candidate.push(c);
                    }
                }
                let w = painter.layout_no_wrap(candidate.clone(), font.clone(), Color32::WHITE).size().x;
                if w <= max_width {
                    best = candidate;
                    lo = mid + 1;
                } else if mid == 1 {
                    break;
                } else {
                    hi = mid - 1;
                }
            }
            best
        }
    };

    painter.ctx().data_mut(|d| {
        let cache = d
            .get_temp_mut_or_insert_with(cache_id, || {
                std::sync::Arc::new(std::sync::Mutex::new(MiddleTruncateCache::default()))
            })
            .clone();
        if let Ok(mut g) = cache.lock() {
            if g.map.len() > 4096 {
                g.map.clear();
            }
            g.map.insert(key, computed.clone());
        }
    });
    computed
}


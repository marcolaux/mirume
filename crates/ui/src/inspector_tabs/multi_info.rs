use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::TAU;

use egui::epaint::{Mesh, Vertex};
use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Popup, PopupCloseBehavior, Pos2, Rect, Response, RichText,
    Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use mirume_core::MediaKind;
use mirume_session::Item as SessionItem;

use super::{COLOR_LABELS, compact_pill, opaque_tint};
use crate::design;
use crate::icons::{self, Icon};
use crate::state::{Action, Frame, Output, WindowUi};
use crate::theme::{Palette, color_label_rgb, semibold};
use crate::widgets;

// ============================================================================
// 4. MultiSelectionInspectorView (Fanned 3-Thumb Stack, Tri-State Labels,
//    Shared vs Partial Batch Tags, Min–Max Ranges, Sync & Selective Paste)
// ============================================================================

/// Renders the Finder/Swift-parity Multi-Selection Info Inspector when `f.selected_count > 1`.
pub fn show_multi_selection_inspector(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let items: &[SessionItem] = if !f.selected_items.is_empty() {
        f.selected_items
    } else if let Some(it) = f.selected_item {
        std::slice::from_ref(it)
    } else {
        &[]
    };

    // 1. Fanned 3-Thumbnail Stack (-4°, 0°, +4° with live textures)
    paint_fanned_thumbnail_stack(ui, p, items, f);
    ui.add_space(6.0);

    // Headline + kind breakdown
    ui.label(
        RichText::new(f.tr.count("inspector-multi-selected", f.selected_count))
            .font(FontId::new(14.0, semibold()))
            .color(p.text),
    );
    let mut raw_n = 0usize;
    let mut img_n = 0usize;
    let mut vid_n = 0usize;
    let mut min_stars: Option<u8> = None;
    let mut max_stars: Option<u8> = None;
    let mut first_rating: Option<u8> = None;
    let mut all_same_rating = !items.is_empty();
    let mut first_label: Option<Option<String>> = None;
    let mut all_same_label = !items.is_empty();
    let mut present_labels: BTreeSet<String> = BTreeSet::new();
    let mut cameras: BTreeSet<String> = BTreeSet::new();
    let mut min_date: Option<f64> = None;
    let mut max_date: Option<f64> = None;
    let mut rejected_n = 0usize;
    let mut binned_n = 0usize;

    for (idx, it) in items.iter().enumerate() {
        match it.kind {
            MediaKind::Raw => raw_n += 1,
            MediaKind::Image => img_n += 1,
            MediaKind::Video => vid_n += 1,
            MediaKind::Sidecar => {}
        }
        let s = it.rating.unwrap_or(0);
        min_stars = Some(min_stars.map_or(s, |m| m.min(s)));
        max_stars = Some(max_stars.map_or(s, |m| m.max(s)));
        if idx == 0 {
            first_rating = Some(s);
        } else if first_rating != Some(s) {
            all_same_rating = false;
        }
        let lbl = it.label.as_deref().map(|l| l.trim().to_ascii_lowercase()).filter(|l| !l.is_empty());
        if let Some(ref l) = lbl {
            present_labels.insert(l.clone());
        }
        if idx == 0 {
            first_label = Some(lbl);
        } else if first_label.as_ref() != Some(&lbl) {
            all_same_label = false;
        }
        if it.is_rejected {
            rejected_n += 1;
        }
        if it.is_binned {
            binned_n += 1;
        }
        if let Some(cam) = it.camera_model.as_deref().filter(|c| !c.trim().is_empty()) {
            cameras.insert(cam.trim().to_owned());
        }
        if let Some(ts) = it.modified_secs {
            min_date = Some(min_date.map_or(ts, |m| m.min(ts)));
            max_date = Some(max_date.map_or(ts, |m| m.max(ts)));
        }
    }

    let mut kind_parts = Vec::new();
    if raw_n > 0 { kind_parts.push(format!("{raw_n} RAW")); }
    if img_n > 0 { kind_parts.push(format!("{img_n} Photos")); }
    if vid_n > 0 { kind_parts.push(format!("{vid_n} Videos")); }
    kind_parts.push(crate::chrome::format_size(f.selected_total_bytes));
    ui.label(RichText::new(kind_parts.join(" · ")).size(11.5).color(p.secondary));

    ui.add_space(8.0);

    // 2. Rating (0★ clear button + star bar + mixed indicator) & Tri-State Color Label Picker
    let uniform_stars = if all_same_rating { first_rating.unwrap_or(0) } else { 0 };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let zero_active = all_same_rating && uniform_stars == 0 && !items.is_empty();
        if compact_pill(ui, p, None, "0★", zero_active)
            .on_hover_text("Clear rating on all selected items")
            .clicked()
        {
            out.actions.push(Action::SetRating(0));
        }
        if let Some(new_r) = widgets::star_rating_bar(ui, p, uniform_stars, 15.0) {
            out.actions.push(Action::SetRating(new_r));
        }
    });
    if !all_same_rating && !items.is_empty() {
        let range_label = match (min_stars, max_stars) {
            (Some(lo), Some(hi)) if lo != hi => format!("Mixed ratings ({lo}–{hi}★)"),
            _ => "Mixed ratings".to_owned(),
        };
        ui.label(RichText::new(range_label).size(10.5).color(p.tertiary));
    }

    ui.add_space(6.0);
    let uniform_label = if all_same_label { first_label.as_ref().map(|o| o.as_deref()) } else { None };
    if let Some(next_lbl) = tristate_color_label_picker(ui, p, uniform_label, &present_labels) {
        out.actions.push(Action::SetColorLabel(next_lbl.map(str::to_owned)));
    }

    ui.add_space(8.0);

    // 3. Shared (solid) vs Partial (n/m outlined — click applies to all!) Batch Tag Chips
    //    STRICT INVARIANT: Uses `st.extra.multi_tag_counts` (never `f.sidebar_data.tags`).
    widgets::collapsible_section(ui, p, "multi-tags-sec", "Batch Tags", true, None, |ui| {
        let total = f.selected_count.max(items.len()).max(1);
        let resolved_counts: Vec<(&str, usize)> = if !st.extra.multi_tag_counts.is_empty() {
            st.extra
                .multi_tag_counts
                .iter()
                .filter(|(t, c)| *c > 0 && !t.trim().is_empty())
                .map(|(t, c)| (t.as_str(), *c))
                .collect()
        } else {
            let mut fallback: BTreeMap<&str, usize> = BTreeMap::new();
            for t in f.selected_tags {
                if !t.trim().is_empty() {
                    *fallback.entry(t.as_str()).or_insert(0) += 1;
                }
            }
            fallback.into_iter().collect()
        };

        let shared_tags: Vec<(&str, usize)> = resolved_counts
            .iter()
            .copied()
            .filter(|&(_, cnt)| cnt >= total)
            .collect();
        let partial_tags: Vec<(&str, usize)> = resolved_counts
            .iter()
            .copied()
            .filter(|&(_, cnt)| cnt > 0 && cnt < total)
            .collect();

        if !shared_tags.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                for (tag, _) in shared_tags {
                    if widgets::filter_chip(ui, p, tag) {
                        out.actions.push(Action::RemoveTag(tag.to_owned()));
                    }
                }
            });
            ui.add_space(4.0);
        }

        if !partial_tags.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for (tag, cnt) in partial_tags {
                    let lbl = format!("{tag} ({cnt}/{total})");
                    if outlined_partial_tag_chip(ui, p, &lbl).clicked() {
                        out.actions.push(Action::AddTag(tag.to_owned()));
                    }
                }
            });
            ui.add_space(4.0);
        }

        ui.horizontal(|ui| {
            let te = ui.add(
                egui::TextEdit::singleline(&mut st.new_tag_text)
                    .id_salt("multi-add-tag-input")
                    .hint_text("Add tag to all selected…")
                    .desired_width((ui.available_width() - 48.0).max(60.0)),
            );
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (enter || compact_pill(ui, p, Some(Icon::Plus), "", false).clicked())
                && !st.new_tag_text.trim().is_empty()
            {
                out.actions.push(Action::AddTag(st.new_tag_text.trim().to_owned()));
                st.new_tag_text.clear();
            }
        });
    });

    // 4. Min–Max Capture / EXIF Summary & Camera List (`st.extra.multi_exif_summary` preferred)
    widgets::collapsible_section(ui, p, "multi-exif-range-sec", "Summary & Ranges", true, None, |ui| {
        egui::Grid::new("multi-exif-range-grid").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            let row = |ui: &mut Ui, key: &str, val: &str, mono: bool| {
                ui.label(RichText::new(key).size(11.0).color(p.secondary));
                let rt = if mono {
                    RichText::new(val).font(FontId::new(11.0, FontFamily::Monospace)).color(p.text)
                } else {
                    RichText::new(val).size(11.0).color(p.text)
                };
                ui.add(egui::Label::new(rt).wrap());
                ui.end_row();
            };

            if let Some(ref summary) = st.extra.multi_exif_summary {
                if let Some(dr) = summary.date_range.as_ref().filter(|s| !s.is_empty()) {
                    row(ui, "Date", dr, true);
                } else if let (Some(lo), Some(hi)) = (min_date, max_date) {
                    let d0 = crate::chrome::format_day((lo / 86_400.0).floor() as i32);
                    let d1 = crate::chrome::format_day((hi / 86_400.0).floor() as i32);
                    let range_s = if d0 == d1 { d0 } else { format!("{d0} – {d1}") };
                    row(ui, "Date", &range_s, true);
                }
                if !summary.cameras.is_empty() {
                    row(ui, "Cameras", &summary.cameras.join(", "), false);
                } else if !cameras.is_empty() {
                    let cam_list: Vec<&str> = cameras.iter().map(String::as_str).collect();
                    row(ui, "Cameras", &cam_list.join(", "), false);
                }
                if !summary.lenses.is_empty() {
                    row(ui, "Lenses", &summary.lenses.join(", "), false);
                }
                if let Some(focal) = summary.focal_range.as_ref().filter(|s| !s.is_empty()) {
                    row(ui, "Focal Length", focal, true);
                }
                if let Some(ap) = summary.aperture_range.as_ref().filter(|s| !s.is_empty()) {
                    row(ui, "Aperture", ap, true);
                }
                if let Some(sh) = summary.shutter_range.as_ref().filter(|s| !s.is_empty()) {
                    row(ui, "Shutter", sh, true);
                }
                if let Some(iso) = summary.iso_range.as_ref().filter(|s| !s.is_empty()) {
                    row(ui, "ISO", iso, true);
                }
            } else {
                if !cameras.is_empty() {
                    let cam_list: Vec<&str> = cameras.iter().map(String::as_str).collect();
                    row(ui, "Cameras", &cam_list.join(", "), false);
                }
                if let (Some(lo), Some(hi)) = (min_date, max_date) {
                    let d0 = crate::chrome::format_day((lo / 86_400.0).floor() as i32);
                    let d1 = crate::chrome::format_day((hi / 86_400.0).floor() as i32);
                    let range_s = if d0 == d1 { d0 } else { format!("{d0} – {d1}") };
                    row(ui, "Date", &range_s, true);
                }
                if let Some(ex) = f.selected_exif {
                    if let Some(iso) = ex.iso {
                        row(ui, "ISO", &format!("ISO {iso}"), true);
                    }
                    if let Some(ap) = ex.f_number {
                        row(ui, "Aperture", &format!("f/{ap:.1}"), true);
                    }
                    if let Some(sh) = ex.exposure_time_seconds
                        && sh > 0.0
                    {
                        let s_txt = if sh < 1.0 {
                            format!("1/{:.0} s", (1.0 / sh).round())
                        } else {
                            format!("{sh:.1} s")
                        };
                        row(ui, "Shutter", &s_txt, true);
                    }
                }
            }
        });
    });

    ui.add_space(6.0);

    // 5. Sync Edits to Selected, Selective Paste, Reject (with Mixed state) / Bin, Add to Album
    let total_items = items.len().max(f.selected_count);
    let reject_mixed = rejected_n > 0 && rejected_n < items.len();
    let all_rejected = !items.is_empty() && rejected_n == items.len();
    let reject_lbl = if reject_mixed {
        format!("Reject ({rejected_n}/{total_items})")
    } else if all_rejected {
        "Rejected".to_owned()
    } else {
        "Reject".to_owned()
    };

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
        if compact_pill(ui, p, Some(Icon::Sliders), "Sync Edits to Selected", true).clicked() {
            out.actions.push(Action::DevelopSyncToSelected);
        }
        if compact_pill(ui, p, Some(Icon::Paste), "Selective Paste…", false).clicked() {
            st.paste_sheet.open = true;
        }
        let rej_btn = compact_pill(ui, p, Some(Icon::Reject), &reject_lbl, all_rejected || reject_mixed);
        let rej_btn = if reject_mixed {
            rej_btn.on_hover_text("Mixed reject state across selection — click to toggle")
        } else {
            rej_btn
        };
        if rej_btn.clicked() {
            out.actions.push(Action::ToggleReject);
        }
        let bin_lbl = if binned_n == items.len() && !items.is_empty() { "Restore" } else { "Bin" };
        if compact_pill(ui, p, Some(Icon::Trash), bin_lbl, binned_n > 0).clicked() {
            out.actions.push(Action::ToggleBin);
        }
    });

    ui.add_space(6.0);
    let add_album_btn = widgets::toolbar_pill_button(ui, p, Some(Icon::Album), &f.tr.t("ctx-add-to-album"), false);
    Popup::menu(&add_album_btn)
        .id(ui.make_persistent_id("multi-add-album-popup"))
        .style(design::macos_menu_style(p))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(168.0);
            if f.sidebar_data.albums.is_empty() {
                ui.label(RichText::new(f.tr.t("filter-no-albums")).size(12.0).color(p.tertiary));
            } else {
                for album in &f.sidebar_data.albums {
                    if ui.button(format!("{} ({})", album.name, album.count)).clicked() {
                        out.actions.push(Action::AddSelectedToAlbum(album.key));
                        ui.close();
                    }
                }
            }
        });
}

fn paint_fanned_thumbnail_stack(ui: &mut Ui, p: &Palette, items: &[SessionItem], f: &Frame<'_>) {
    let w = ui.available_width().max(120.0);
    let h = 92.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let center = rect.center();
    let card_w = 80.0f32;
    let card_h = 60.0f32;

    // Back-to-front staggered cards: -4° (item 2), +4° (item 1), 0° (item 0)
    let cards: [(usize, f32, Vec2); 3] = [
        (2, -4.0f32.to_radians(), Vec2::new(-16.0, 2.5)),
        (1, 4.0f32.to_radians(), Vec2::new(16.0, 2.5)),
        (0, 0.0, Vec2::ZERO),
    ];

    for (item_idx, angle, offset) in cards {
        if item_idx > 0 && items.len() <= item_idx {
            continue;
        }
        let c = center + offset;
        let (sin_a, cos_a) = angle.sin_cos();
        let hw = card_w * 0.5;
        let hh = card_h * 0.5;
        let corners = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];
        let rot = |dx: f32, dy: f32, shift_y: f32| -> Pos2 {
            Pos2::new(c.x + dx * cos_a - dy * sin_a, c.y + dx * sin_a + dy * cos_a + shift_y)
        };

        // Soft drop shadow polygon
        let shadow_pts: Vec<Pos2> = corners.iter().map(|&(dx, dy)| rot(dx, dy, 3.0)).collect();
        painter.add(Shape::convex_polygon(
            shadow_pts,
            Color32::from_black_alpha(if p.dark { 95 } else { 42 }),
            Stroke::NONE,
        ));

        let fill = if p.dark { Color32::from_rgb(0x28, 0x28, 0x2d) } else { Color32::from_rgb(0xe8, 0xe8, 0xee) };
        let card_pts: Vec<Pos2> = corners.iter().map(|&(dx, dy)| rot(dx, dy, 0.0)).collect();
        painter.add(Shape::convex_polygon(card_pts.clone(), fill, Stroke::NONE));

        // Render rotated thumbnail texture on ALL fanned cards when available in `f.filmstrip_thumbs`
        if let Some(item) = items.get(item_idx)
            && let Some(&tex) = f.filmstrip_thumbs.get(&item.key)
        {
            let ihw = (card_w - 4.0) * 0.5;
            let ihh = (card_h - 4.0) * 0.5;
            let card_aspect = (card_w - 4.0) / (card_h - 4.0);
            let (u0, v0, u1, v1) = if let Some(&[tw, th]) = f.filmstrip_thumb_sizes.get(&item.key)
                && tw > 0
                && th > 0
            {
                let tex_aspect = tw as f32 / th as f32;
                if tex_aspect > card_aspect {
                    let frac = card_aspect / tex_aspect;
                    let pad = (1.0 - frac) * 0.5;
                    (pad, 0.0, 1.0 - pad, 1.0)
                } else {
                    let frac = tex_aspect / card_aspect;
                    let pad = (1.0 - frac) * 0.5;
                    (0.0, pad, 1.0, 1.0 - pad)
                }
            } else {
                (0.0, 0.0, 1.0, 1.0)
            };

            let mut mesh = Mesh::with_texture(tex);
            let inner = [
                ((-ihw, -ihh), Pos2::new(u0, v0)),
                ((ihw, -ihh), Pos2::new(u1, v0)),
                ((ihw, ihh), Pos2::new(u1, v1)),
                ((-ihw, ihh), Pos2::new(u0, v1)),
            ];
            for &((dx, dy), uv) in &inner {
                mesh.vertices.push(Vertex { pos: rot(dx, dy, 0.0), uv, color: Color32::WHITE });
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            painter.add(Shape::mesh(mesh));
        }

        // Crisp card frame border above thumbnail
        painter.add(Shape::convex_polygon(
            card_pts,
            Color32::TRANSPARENT,
            Stroke::new(1.0, p.pill_stroke),
        ));
    }

    // Count pill badge at bottom-right of front card
    let badge_text = format!("{}", f.selected_count.max(items.len()));
    let badge_w = (18.0 + (badge_text.len().saturating_sub(1) as f32) * 6.0).max(26.0);
    let badge_rect = Rect::from_center_size(
        Pos2::new(center.x + card_w * 0.45, center.y + card_h * 0.42),
        Vec2::new(badge_w, 18.0),
    );
    painter.rect_filled(badge_rect, CornerRadius::same(9), p.accent);
    painter.text(
        badge_rect.center(),
        Align2::CENTER_CENTER,
        badge_text,
        FontId::new(10.5, semibold()),
        p.on_accent,
    );
}

/// Tri-state color label picker: solid ring + check when uniform, dashed ring when mixed!
fn tristate_color_label_picker(
    ui: &mut Ui,
    p: &Palette,
    uniform: Option<Option<&str>>,
    present: &BTreeSet<String>,
) -> Option<Option<&'static str>> {
    let dot_d = 13.0;
    let cell = 20.0;
    let gap = 3.0;
    let total_w = cell * (COLOR_LABELS.len() as f32) + gap * ((COLOR_LABELS.len() - 1) as f32);
    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_w, cell), Sense::hover());

    let mut result = None;
    for (i, &name) in COLOR_LABELS.iter().enumerate() {
        let x = outer_rect.left() + (i as f32) * (cell + gap);
        let cell_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top()), Vec2::splat(cell));
        let resp = ui.interact(cell_rect, outer_resp.id.with(("tri_color_lbl", i)), Sense::click());
        let is_uniform = uniform.flatten().is_some_and(|c| c.eq_ignore_ascii_case(name));
        let is_mixed = uniform.is_none() && present.contains(name);

        if resp.clicked() {
            result = Some(if is_uniform { None } else { Some(name) });
        }

        if ui.is_rect_visible(cell_rect) {
            let fill = color_label_rgb(name).unwrap_or(p.accent);
            let r = if resp.hovered() { dot_d * 0.5 + 0.6 } else { dot_d * 0.5 };
            let c = cell_rect.center();

            if is_uniform {
                ui.painter().circle_stroke(c, r + 2.4, Stroke::new(1.5, fill));
            } else if is_mixed {
                // Dashed ring when mixed across selection!
                let ring_r = r + 2.4;
                let segs = 8usize;
                for s in 0..segs {
                    let a0 = (s as f32 / segs as f32) * TAU;
                    let a1 = a0 + (TAU / segs as f32) * 0.55;
                    ui.painter().line_segment(
                        [
                            Pos2::new(c.x + a0.cos() * ring_r, c.y + a0.sin() * ring_r),
                            Pos2::new(c.x + a1.cos() * ring_r, c.y + a1.sin() * ring_r),
                        ],
                        Stroke::new(1.4, fill),
                    );
                }
            }
            ui.painter().circle_filled(c, r, fill);
            if is_uniform {
                icons::paint(ui.painter(), Rect::from_center_size(c, Vec2::splat(8.0)), Icon::Check, Color32::WHITE);
            } else if is_mixed {
                ui.painter().line_segment(
                    [Pos2::new(c.x - 3.0, c.y), Pos2::new(c.x + 3.0, c.y)],
                    Stroke::new(1.4, Color32::WHITE),
                );
            }
        }
    }
    result
}

fn outlined_partial_tag_chip(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let font = FontId::new(11.0, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, p.secondary);
    let w = 14.0 + galley.size().x;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(10);
        if resp.hovered() {
            ui.painter().rect_filled(rect, r, p.hover);
        }
        ui.painter().rect_stroke(rect, r, Stroke::new(1.0, opaque_tint(p, p.accent, 0.55)), StrokeKind::Inside);
        ui.painter().galley(
            Pos2::new(rect.left() + 7.0, rect.center().y - galley.size().y * 0.5),
            galley,
            if resp.hovered() { p.accent } else { p.secondary },
        );
    }
    resp.on_hover_text("Partial tag — click to apply to all selected items")
}

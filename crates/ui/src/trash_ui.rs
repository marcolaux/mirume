//! Dedicated Visual OS Trash View (`SidebarScope::OsTrash`) and shared
//! human-readable formatting helpers for the two-stage Culled → OS Trash flow.
//!
//! Displays every media file Mirume moved to the system Trash (persisted in
//! `trash_history` and reconciled live against Finder) as a responsive visual
//! thumbnail grid with selection, per-item or bulk **Put Back**, **Show in
//! Finder**, **Show Original Folder**, and **Open Trash in Finder**.
//!
//! Upkeeps Mirume's non-destructive invariant: permanent deletion is always
//! delegated to macOS Finder (`Open Trash in Finder`).

use std::time::{SystemTime, UNIX_EPOCH};

use egui::text::LayoutJob;
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, TextFormat, Ui, UiBuilder, Vec2,
};
use fluent_bundle::FluentValue;

use crate::ctx_menu;
use crate::design::{self, ButtonVariant, SemanticTone};
use crate::i18n::Language;
use crate::icons::{self, Icon};
use crate::lucide::Lucide;
use crate::state::{Action, Frame, KeyboardFocusArea, Output, SortMode, TrashedItemUi, WindowUi};
use crate::theme::{self, Palette, lerp_color, semibold};

pub const ACTION_BAR_HEIGHT: f32 = 32.0;

/// Formats a byte count cleanly with decimal SI units (`14.2 MB`, `1.84 GB`, `420 KB`).
pub fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    const TB: f64 = 1_000_000_000_000.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        if b >= 100.0 * MB {
            format!("{:.0} MB", b / MB)
        } else {
            format!("{:.1} MB", b / MB)
        }
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Human-friendly relative timestamp for a trashed file (`Just now`, `5 min ago`, `vor 2 Std.`).
pub fn format_relative_time(trashed_at: f64, lang: Language) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(trashed_at);
    let delta = (now - trashed_at).max(0.0);
    if delta < 60.0 {
        return match lang {
            Language::German => "Gerade eben".to_owned(),
            Language::English => "Just now".to_owned(),
        };
    }
    let mins = (delta / 60.0).floor() as u64;
    if mins < 60 {
        return match lang {
            Language::German => format!("vor {mins} Min."),
            Language::English => format!("{mins} min ago"),
        };
    }
    let hours = (delta / 3600.0).floor() as u64;
    if hours < 24 {
        return match lang {
            Language::German => format!("vor {hours} Std."),
            Language::English => format!("{hours} h ago"),
        };
    }
    let days = (delta / 86_400.0).floor() as u64;
    if days == 1 {
        return match lang {
            Language::German => "Gestern".to_owned(),
            Language::English => "Yesterday".to_owned(),
        };
    }
    match lang {
        Language::German => format!("vor {days} Tg."),
        Language::English => format!("{days} d ago"),
    }
}

/// Strictly-opaque `32 pt` top action bar rendered inside `SidebarScope::Bin` (`Culled`).
/// Adapts between Selection mode (`Restore Selected` / `Move Selected to Trash…`)
/// and Scope mode (`Restore All` / `Move All to Trash…`).
pub fn culled_action_bar(ui: &mut Ui, st: &WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let selected_n = f.selected_count;
    let total_n = f.sidebar_data.binned_count.max(f.total_items);

    let title = if selected_n > 0 {
        let sz = format_byte_size(f.selected_total_bytes);
        f.tr.t_args(
            "culled-bar-selected",
            &[
                ("count", FluentValue::from(selected_n as i64)),
                ("size", FluentValue::from(sz)),
            ],
        )
    } else {
        let sz = format_byte_size(f.sidebar_data.binned_bytes);
        f.tr.t_args(
            "culled-bar-summary",
            &[
                ("count", FluentValue::from(total_n as i64)),
                ("size", FluentValue::from(sz)),
            ],
        )
    };

    let restore_lbl = if selected_n > 0 {
        f.tr.count("culled-bar-restore-selected", selected_n)
    } else {
        f.tr.t("culled-bar-restore-all")
    };
    let trash_lbl = if selected_n > 0 {
        f.tr.t("culled-bar-trash-selected")
    } else {
        f.tr.t("culled-bar-trash-all")
    };

    let _ = st;
    design::notice_bar(ui, p, ACTION_BAR_HEIGHT, SemanticTone::Warning, Icon::StagingTray, &title, None, |ui| {
        // Right-to-left layout: destructive action on far right, safe restore to its left.
        if design::button_small_icon(ui, p, Icon::Trash, &trash_lbl, ButtonVariant::Destructive).clicked() {
            if selected_n > 0 {
                out.actions.push(Action::RequestConfirmTrashSelected);
            } else {
                out.actions.push(Action::RequestConfirmTrashAllCulled);
            }
        }
        if design::button_small_icon(ui, p, Icon::Undo, &restore_lbl, ButtonVariant::Secondary).clicked() {
            if selected_n > 0 {
                out.actions.push(Action::ToggleBin);
            } else {
                out.actions.push(Action::RestoreAllCulled);
            }
        }
    });
}

/// Strictly-opaque `32 pt` top action bar rendered inside `SidebarScope::OsTrash` (`Trash`).
/// Highlights **Put Back** as the primary action and delegates permanent emptying to Finder.
pub fn trash_action_bar(ui: &mut Ui, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let items = &st.extra.trashed_items;

    // Collect currently selected online items.
    let mut sel_ids: Vec<i64> = Vec::new();
    let mut sel_online_ids: Vec<i64> = Vec::new();
    let mut sel_bytes: u64 = 0;
    let mut online_total = 0usize;
    let mut total_bytes: u64 = 0;

    for item in items {
        total_bytes = total_bytes.saturating_add(item.size_bytes);
        if !item.is_offline {
            online_total += 1;
        }
        if st.trash_selected_ids.contains(&item.id) {
            sel_ids.push(item.id);
            sel_bytes = sel_bytes.saturating_add(item.size_bytes);
            if !item.is_offline {
                sel_online_ids.push(item.id);
            }
        }
    }

    let title = if !sel_ids.is_empty() {
        let sz = format_byte_size(sel_bytes);
        f.tr.t_args(
            "trash-bar-selected",
            &[
                ("count", FluentValue::from(sel_ids.len() as i64)),
                ("size", FluentValue::from(sz)),
            ],
        )
    } else {
        let sz = format_byte_size(total_bytes.max(f.sidebar_data.os_trash_bytes));
        f.tr.t_args(
            "trash-bar-summary",
            &[
                ("count", FluentValue::from(items.len() as i64)),
                ("size", FluentValue::from(sz)),
            ],
        )
    };

    let put_back_lbl = if !sel_ids.is_empty() {
        f.tr.count("trash-bar-put-back-selected", sel_online_ids.len().max(sel_ids.len()))
    } else {
        f.tr.t("trash-bar-put-back-all")
    };
    let open_finder_lbl = f.tr.t("trash-bar-open-finder");
    let can_put_back = if !sel_ids.is_empty() {
        !sel_online_ids.is_empty()
    } else {
        online_total > 0
    };

    design::notice_bar(ui, p, ACTION_BAR_HEIGHT, SemanticTone::Danger, Icon::Trash, &title, None, |ui| {
        if design::button_small_icon(ui, p, Icon::FolderOpen, &open_finder_lbl, ButtonVariant::Secondary).clicked() {
            out.actions.push(Action::OpenOsTrashInFinder);
        }
        ui.add_enabled_ui(can_put_back, |ui| {
            if design::button_small_icon(ui, p, Icon::Undo, &put_back_lbl, ButtonVariant::Primary).clicked() {
                if !sel_online_ids.is_empty() {
                    out.actions.push(Action::PutBackFromTrash(sel_online_ids));
                } else {
                    out.actions.push(Action::PutBackFromTrash(Vec::new()));
                }
            }
        });
    });
}

/// Renders the full visual thumbnail card grid for `SidebarScope::OsTrash` inside `below_rect`.
pub fn show_trash_pane(ui: &mut Ui, below_rect: Rect, st: &mut WindowUi, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    ui.painter().rect_filled(below_rect, CornerRadius::ZERO, p.content);

    // Prune stale selections if items were restored or emptied in Finder.
    let live_ids: std::collections::HashSet<i64> = st.extra.trashed_items.iter().map(|i| i.id).collect();
    st.trash_selected_ids.retain(|id| live_ids.contains(id));

    // Apply header search & sort to trashed items.
    let query = f.filter.search.trim().to_ascii_lowercase();
    let mut visible: Vec<TrashedItemUi> = st
        .extra
        .trashed_items
        .iter()
        .filter(|it| {
            query.is_empty()
                || it.filename.to_ascii_lowercase().contains(&query)
                || it.parent_folder.to_ascii_lowercase().contains(&query)
        })
        .cloned()
        .collect();

    match f.filter.sort {
        SortMode::DateOldest => visible.sort_by(|a, b| a.trashed_at.total_cmp(&b.trashed_at)),
        SortMode::DateNewest | SortMode::Rating => visible.sort_by(|a, b| b.trashed_at.total_cmp(&a.trashed_at)),
        SortMode::Filename => {
            visible.sort_by_key(|a| a.filename.to_ascii_lowercase());
        }
        SortMode::Size => visible.sort_by_key(|a| std::cmp::Reverse(a.size_bytes)),
    }

    // Empty state (either genuinely empty Trash or search yielded zero matches).
    if visible.is_empty() {
        show_empty_trash_state(ui, below_rect, !st.extra.trashed_items.is_empty(), f, out);
        return;
    }

    // Keyboard shortcuts inside Trash view (only when focused & no modal).
    if st.rendering_pane_focused
        && st.focus_area == KeyboardFocusArea::Grid
        && !st.has_open_modal()
        && !ui.ctx().egui_wants_keyboard_input()
    {
        ui.ctx().input_mut(|input| {
            let cmd = egui::Modifiers::COMMAND;
            let shift_cmd = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
            if input.consume_key(cmd, Key::A) {
                st.trash_selected_ids = visible.iter().map(|it| it.id).collect();
            }
            let put_back_pressed = input.consume_key(egui::Modifiers::NONE, Key::Enter)
                || input.consume_key(shift_cmd, Key::Backspace);
            if put_back_pressed && !st.trash_selected_ids.is_empty() {
                let online_sel: Vec<i64> = visible
                    .iter()
                    .filter(|it| !it.is_offline && st.trash_selected_ids.contains(&it.id))
                    .map(|it| it.id)
                    .collect();
                if !online_sel.is_empty() {
                    out.actions.push(Action::PutBackFromTrash(online_sel));
                }
            }
        });
    }

    let pad = 16.0;
    let gutter = 12.0;
    let inner_w = (below_rect.width() - pad * 2.0).max(120.0);
    let desired_card_w = f.grid_tile.clamp(148.0, 280.0);
    let cols = (((inner_w + gutter) / (desired_card_w + gutter)).floor() as usize).max(1);
    let card_w = ((inner_w - gutter * (cols.saturating_sub(1) as f32)) / cols as f32).max(120.0);
    let thumb_h = (card_w * 0.72).clamp(96.0, 210.0);
    let footer_h = 44.0;
    let card_h = thumb_h + footer_h;

    let visible_ids: Vec<i64> = visible.iter().map(|it| it.id).collect();
    let lang = f.tr.language();
    let reduce_motion = st.extra.reduce_motion;

    // Click on empty background clears selection.
    let bg_resp = ui.interact(below_rect, ui.make_persistent_id("trash-view-bg"), Sense::click());
    if bg_resp.clicked() {
        st.focus_area = KeyboardFocusArea::Grid;
        st.trash_selected_ids.clear();
        st.trash_last_clicked_id = None;
    }

    ui.scope_builder(UiBuilder::new().max_rect(below_rect), |ui| {
        ui.set_clip_rect(below_rect.intersect(ui.clip_rect()));
        egui::ScrollArea::vertical()
            .id_salt("trash-grid-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(pad);
                for row_items in visible.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.add_space(pad);
                        ui.spacing_mut().item_spacing.x = gutter;
                        for item in row_items {
                            render_trash_card(
                                ui,
                                p,
                                card_w,
                                thumb_h,
                                card_h,
                                item,
                                &visible_ids,
                                lang,
                                reduce_motion,
                                st,
                                f,
                                out,
                            );
                        }
                    });
                    ui.add_space(gutter);
                }
                ui.add_space(pad);
            });
    });
}

#[allow(clippy::too_many_arguments)]
fn render_trash_card(
    ui: &mut Ui,
    p: &Palette,
    card_w: f32,
    thumb_h: f32,
    card_h: f32,
    item: &TrashedItemUi,
    visible_ids: &[i64],
    lang: Language,
    reduce_motion: bool,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let selected = st.trash_selected_ids.contains(&item.id);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());

    if resp.clicked() {
        st.focus_area = KeyboardFocusArea::Grid;
        let (cmd, shift) = ui.ctx().input(|i| (i.modifiers.command, i.modifiers.shift));
        if shift && let Some(anchor) = st.trash_last_clicked_id {
            if let (Some(a), Some(b)) = (
                visible_ids.iter().position(|&x| x == anchor),
                visible_ids.iter().position(|&x| x == item.id),
            ) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                if !cmd {
                    st.trash_selected_ids.clear();
                }
                for &id in &visible_ids[lo..=hi] {
                    st.trash_selected_ids.insert(id);
                }
            }
        } else if cmd {
            if !st.trash_selected_ids.remove(&item.id) {
                st.trash_selected_ids.insert(item.id);
            }
            st.trash_last_clicked_id = Some(item.id);
        } else {
            st.trash_selected_ids.clear();
            st.trash_selected_ids.insert(item.id);
            st.trash_last_clicked_id = Some(item.id);
        }
    }

    if resp.secondary_clicked() && !selected {
        st.focus_area = KeyboardFocusArea::Grid;
        st.trash_selected_ids.clear();
        st.trash_selected_ids.insert(item.id);
        st.trash_last_clicked_id = Some(item.id);
    }

    if ui.is_rect_visible(rect) {
        let hov_t = theme::anim_bool(ui.ctx(), resp.id.with("hov"), resp.hovered(), 0.10, reduce_motion);
        let card_bg = lerp_color(p.panel, p.surface_elevated, if selected { 0.85 } else { hov_t * 0.65 });
        let radius = CornerRadius::same(8);

        ui.painter().rect_filled(rect, radius, card_bg);

        // Image well
        let well_rect = Rect::from_min_size(rect.min, Vec2::new(card_w, thumb_h)).shrink(4.0);
        let well_bg = design::blend_over_opaque(p.content, p.surface_elevated, 0.45);
        ui.painter().rect_filled(well_rect, CornerRadius::same(6), well_bg);

        if let Some(&tex_id) = st.extra.trashed_thumbs.get(&item.id) {
            let aspect = st
                .extra
                .trashed_thumb_sizes
                .get(&item.id)
                .filter(|s| s[0] > 0 && s[1] > 0)
                .map(|s| s[0] as f32 / s[1] as f32)
                .unwrap_or(item.aspect)
                .clamp(0.25, 4.0);
            let box_w = well_rect.width();
            let box_h = well_rect.height();
            let (iw, ih) = if box_w / box_h <= aspect {
                (box_w, box_w / aspect)
            } else {
                (box_h * aspect, box_h)
            };
            let img_rect = Rect::from_center_size(well_rect.center(), Vec2::new(iw, ih));
            let tint = if item.is_offline {
                Color32::from_rgba_unmultiplied(255, 255, 255, 140)
            } else {
                Color32::WHITE
            };
            ui.painter().image(
                tex_id,
                img_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                tint,
            );
        } else {
            // Subtle placeholder icon while thumbnail loads or for un-thumbnailed media.
            let icon = if item.kind_badge.eq_ignore_ascii_case("MOV")
                || item.kind_badge.eq_ignore_ascii_case("MP4")
                || item.kind_badge.eq_ignore_ascii_case("VIDEO")
            {
                Icon::Film
            } else {
                Icon::Camera
            };
            let ic_r = Rect::from_center_size(well_rect.center(), Vec2::splat(24.0));
            icons::paint(ui.painter(), ic_r, icon, p.tertiary.gamma_multiply(0.75));
        }

        // Top-left format + companion badges
        let mut bx = well_rect.left() + 6.0;
        let by = well_rect.top() + 6.0;
        let badge_bg = Color32::from_rgba_unmultiplied(16, 16, 18, 204);
        bx = paint_mini_badge(ui, Pos2::new(bx, by), &item.kind_badge, badge_bg, Color32::WHITE);
        if item.has_jpeg_companion {
            bx = paint_mini_badge(ui, Pos2::new(bx + 4.0, by), "+JPG", badge_bg, Color32::from_rgb(220, 224, 232));
        }
        if item.has_xmp_sidecar {
            let _ = paint_mini_badge(ui, Pos2::new(bx + 4.0, by), "+XMP", badge_bg, Color32::from_rgb(200, 210, 224));
        }

        // Top-right Offline badge when external volume is disconnected
        if item.is_offline {
            let lbl = f.tr.t("trash-offline-badge");
            let galley = ui.painter().layout_no_wrap(lbl, FontId::new(9.5, semibold()), Color32::WHITE);
            let bw = galley.size().x + 10.0;
            let brect = Rect::from_min_size(Pos2::new(well_rect.right() - bw - 6.0, by), Vec2::new(bw, 16.0));
            ui.painter().rect_filled(brect, CornerRadius::same(4), p.warning);
            ui.painter().galley(
                Pos2::new(brect.left() + 5.0, brect.center().y - galley.size().y * 0.5),
                galley,
                Color32::WHITE,
            );
        }

        // 2-line metadata footer
        let foot = Rect::from_min_max(Pos2::new(rect.left() + 8.0, rect.top() + thumb_h + 2.0), rect.max - Vec2::new(8.0, 5.0));
        let size_str = format_byte_size(item.size_bytes);
        let size_galley = ui
            .painter()
            .layout_no_wrap(size_str, FontId::new(10.5, FontFamily::Monospace), p.secondary);
        let size_w = size_galley.size().x;
        let line1_y = foot.top() + 2.0;

        // Filename (left, truncated before size)
        let name_max_w = (foot.width() - size_w - 8.0).max(20.0);
        let mut name_job = LayoutJob::single_section(
            item.filename.clone(),
            TextFormat { font_id: FontId::new(11.5, semibold()), color: p.text, ..Default::default() },
        );
        name_job.wrap = egui::text::TextWrapping {
            max_width: name_max_w,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let name_galley = ui.painter().layout_job(name_job);
        ui.painter().galley(Pos2::new(foot.left(), line1_y), name_galley, p.text);
        ui.painter().galley(Pos2::new(foot.right() - size_w, line1_y + 1.0), size_galley, p.secondary);

        // Line 2: Original parent folder (left) + relative time (right)
        let line2_y = foot.top() + 21.0;
        let time_str = format_relative_time(item.trashed_at, lang);
        let time_galley = ui
            .painter()
            .layout_no_wrap(time_str, FontId::new(10.0, FontFamily::Proportional), p.tertiary);
        let time_w = time_galley.size().x;
        let folder_max_w = (foot.width() - time_w - 8.0).max(20.0);
        let mut folder_job = LayoutJob::single_section(
            item.parent_folder.clone(),
            TextFormat {
                font_id: FontId::new(10.5, FontFamily::Proportional),
                color: p.secondary,
                ..Default::default()
            },
        );
        folder_job.wrap = egui::text::TextWrapping {
            max_width: folder_max_w,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let folder_galley = ui.painter().layout_job(folder_job);
        ui.painter().galley(Pos2::new(foot.left(), line2_y), folder_galley, p.secondary);
        ui.painter().galley(Pos2::new(foot.right() - time_w, line2_y + 0.5), time_galley, p.tertiary);

        // Border / selection ring
        let border = if selected {
            Stroke::new(2.0, p.accent)
        } else if hov_t > 0.01 {
            Stroke::new(1.0, lerp_color(p.hairline, p.secondary, hov_t * 0.55))
        } else {
            Stroke::new(1.0, p.hairline.gamma_multiply(0.75))
        };
        ui.painter().rect_stroke(rect, radius, border, StrokeKind::Inside);
    }

    let hover_tip = if item.is_offline {
        format!(
            "{}\n{}",
            item.original_path.display(),
            f.tr.t_args("trash-offline-tip", &[("volume", FluentValue::from(item.volume_label.as_str()))])
        )
    } else {
        item.original_path.display().to_string()
    };
    let resp = resp.on_hover_text(hover_tip);

    ctx_menu::context_menu(&resp, p, |ui| {
        let target_ids: Vec<i64> = if st.trash_selected_ids.contains(&item.id) && st.trash_selected_ids.len() > 1 {
            st.extra
                .trashed_items
                .iter()
                .filter(|it| !it.is_offline && st.trash_selected_ids.contains(&it.id))
                .map(|it| it.id)
                .collect()
        } else if !item.is_offline {
            vec![item.id]
        } else {
            Vec::new()
        };

        ui.add_enabled_ui(!target_ids.is_empty(), |ui| {
            if ctx_menu::item(ui, Lucide::Undo2, f.tr.t("ctx-put-back")).clicked() {
                out.actions.push(Action::PutBackFromTrash(target_ids));
                ui.close();
            }
        });
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::FolderSearch, f.tr.t("inspector-show-in-finder")).clicked() {
            out.actions.push(Action::Reveal(item.trashed_path.clone()));
            ui.close();
        }
        if let Some(parent) = item.original_path.parent()
            && ctx_menu::item(ui, Lucide::FolderOpen, f.tr.t("ctx-show-original-folder")).clicked()
        {
            out.actions.push(Action::Reveal(parent.to_path_buf()));
            ui.close();
        }
        ctx_menu::separator(ui);
        if ctx_menu::item(ui, Lucide::Trash, f.tr.t("ctx-open-trash-finder")).clicked() {
            out.actions.push(Action::OpenOsTrashInFinder);
            ui.close();
        }
    });
}

fn paint_mini_badge(ui: &Ui, pos: Pos2, text: &str, bg: Color32, fg: Color32) -> f32 {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::new(9.5, semibold()), fg);
    let w = galley.size().x + 8.0;
    let rect = Rect::from_min_size(pos, Vec2::new(w, 16.0));
    ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
    ui.painter().galley(
        Pos2::new(rect.left() + 4.0, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    rect.right()
}

fn show_empty_trash_state(ui: &mut Ui, rect: Rect, is_search_filtered: bool, f: &Frame<'_>, out: &mut Output) {
    let p = f.palette;
    let box_rect = Rect::from_center_size(rect.center(), Vec2::new(rect.width().min(380.0) - 24.0, 200.0));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(box_rect)
            .layout(Layout::top_down(Align::Center)),
        |ui| {
            ui.add_space(16.0);
            let icon = if is_search_filtered { Icon::Filter } else { Icon::Trash };
            let (ic_rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
            icons::paint(ui.painter(), ic_rect, icon, p.tertiary);
            ui.add_space(10.0);

            if is_search_filtered {
                ui.label(
                    RichText::new(f.tr.t("empty-matches-title"))
                        .font(FontId::new(15.5, semibold()))
                        .color(p.text),
                );
                ui.add_space(4.0);
                ui.label(RichText::new(f.tr.t("empty-matches-body")).size(12.5).color(p.secondary));
            } else {
                ui.label(
                    RichText::new(f.tr.t("empty-trash-title"))
                        .font(FontId::new(15.5, semibold()))
                        .color(p.text),
                );
                ui.add_space(4.0);
                ui.label(RichText::new(f.tr.t("empty-trash-body")).size(12.5).color(p.secondary));
                ui.add_space(14.0);
                if design::button_small_icon(
                    ui,
                    p,
                    Icon::FolderOpen,
                    &f.tr.t("trash-bar-open-finder"),
                    ButtonVariant::Secondary,
                )
                .clicked()
                {
                    out.actions.push(Action::OpenOsTrashInFinder);
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_byte_size_covers_units_cleanly() {
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(420_000), "420 KB");
        assert_eq!(format_byte_size(14_200_000), "14.2 MB");
        assert_eq!(format_byte_size(240_000_000), "240 MB");
        assert_eq!(format_byte_size(1_840_000_000), "1.84 GB");
    }

    #[test]
    fn format_relative_time_localizes_en_and_de() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(1_700_000_000.0);
        assert_eq!(format_relative_time(now - 10.0, Language::English), "Just now");
        assert_eq!(format_relative_time(now - 10.0, Language::German), "Gerade eben");
        assert_eq!(format_relative_time(now - 300.0, Language::English), "5 min ago");
        assert_eq!(format_relative_time(now - 300.0, Language::German), "vor 5 Min.");
        assert_eq!(format_relative_time(now - 7200.0, Language::English), "2 h ago");
        assert_eq!(format_relative_time(now - 7200.0, Language::German), "vor 2 Std.");
        assert_eq!(format_relative_time(now - 90_000.0, Language::English), "Yesterday");
        assert_eq!(format_relative_time(now - 90_000.0, Language::German), "Gestern");
    }
}

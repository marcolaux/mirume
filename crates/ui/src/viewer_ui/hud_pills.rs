use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Layout, Pos2, Rect, Response, RichText, Sense, Shape,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use mirume_core::catalog;
use mirume_session::Item as SessionItem;

use crate::ctx_menu;
use crate::design;
use crate::icons::{self, Icon};
use crate::state::{Action, CompareChoice, Frame, InspectorFace, Output, SurroundBg, WindowUi};
use crate::theme::{Palette, color_label_rgb, lerp_color, semibold};
use crate::widgets;

use super::*;

// ---- Serene Floating Bottom Pill & Focus Pill ------------------------------

pub(super) fn paint_floating_capsule_shell(
    ui: &Ui,
    rect: Rect,
    is_light_surround: bool,
    opacity: f32,
    interactive_press: f32,
    out: &mut Output,
) {
    widgets::paint_glass_pill_shell(
        ui.painter(),
        out,
        rect,
        ui.ctx().pixels_per_point(),
        is_light_surround,
        interactive_press,
        0.0,
        opacity,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_floating_focus_pill(
    ui: &mut Ui,
    photo: Rect,
    pane_id: u64,
    is_multi_view: bool,
    multi_items: &[SessionItem],
    st: &WindowUi,
    chrome_alpha: f32,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let max_pill_w = (photo.width() - 28.0).max(0.0);
    if max_pill_w < 120.0 {
        return false;
    }

    let is_light = f.surround_bg.is_light();
    let glass_p = hud_glass_palette(p, f.surround_bg);
    let name = if is_multi_view {
        f.tr.count("viewer-multi-selected", multi_items.len())
    } else {
        f.selected_item
            .and_then(|it| it.path.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let counter_str = if is_multi_view {
        None
    } else {
        f.selected_index.map(|idx| format!("{} / {}", idx + 1, f.total_items))
    };
    let exit_label = format!("{}  ⇧F", f.tr.t("viewer-exit-focus"));
    let is_video = !is_multi_view && f.video_playing.is_some();

    let exit_w = ui
        .painter()
        .layout_no_wrap(exit_label.clone(), FontId::new(10.5, semibold()), glass_p.accent)
        .size()
        .x
        + 14.0;
    let counter_w = counter_str.as_deref().map_or(0.0, |c| {
        ui.painter()
            .layout_no_wrap(c.to_owned(), FontId::new(11.0, FontFamily::Monospace), glass_p.secondary)
            .size()
            .x
    });
    let show_inspector_btn = !st.inspector && !st.inspector_peeked;
    let video_w = if is_video { 5.0 + 6.0 + 28.0 + 6.0 + 28.0 } else { 0.0 };
    let right_fixed = 5.0 + 6.0 + if show_inspector_btn { 28.0 + 6.0 } else { 0.0 } + exit_w;
    let show_name = !name.is_empty() && max_pill_w >= (24.0 + counter_w + video_w + right_fixed + 72.0);
    let name_max_w = if show_name {
        (max_pill_w - 24.0 - counter_w - video_w - right_fixed - 18.0).clamp(56.0, 180.0)
    } else {
        0.0
    };
    let name_w = if show_name {
        ui.painter()
            .layout_no_wrap(name.clone(), FontId::new(11.5, FontFamily::Proportional), glass_p.text)
            .size()
            .x
            .min(name_max_w)
    } else {
        0.0
    };

    let gap = 6.0;
    let mut content_w = 0.0f32;
    let mut add_item = |w: f32| {
        if w > 0.0 {
            if content_w > 0.0 {
                content_w += gap;
            }
            content_w += w;
        }
    };
    add_item(name_w);
    add_item(counter_w);
    if is_video {
        add_item(5.0);
        add_item(28.0);
        add_item(28.0);
    }
    add_item(5.0);
    if show_inspector_btn {
        add_item(28.0);
    }
    add_item(exit_w);

    let pill_w = (content_w + 22.0).min(max_pill_w);
    let pill_h = FOCUS_PILL_HEIGHT;
    let pill_rect = Rect::from_center_size(
        Pos2::new(photo.center().x, photo.max.y - FLOATING_PILL_BOTTOM_MARGIN - pill_h * 0.5),
        Vec2::new(pill_w, pill_h),
    );

    let pointer_in_pill = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| pill_rect.contains(pos));
    let mut blocked = pointer_in_pill;

    ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
        ui.multiply_opacity(chrome_alpha);
        ui.set_clip_rect(photo);

        let bg_resp = ui.interact(pill_rect, ui.make_persistent_id(("viewer-focus-pill-bg", pane_id)), Sense::click());
        if bg_resp.hovered() || bg_resp.is_pointer_button_down_on() {
            blocked = true;
        }

        paint_floating_capsule_shell(ui, pill_rect, is_light, chrome_alpha, 0.0, out);

        let inner = pill_rect.shrink2(Vec2::new(11.0, 2.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;

            if show_name {
                paint_truncated_inline_label(
                    ui,
                    &name,
                    name_max_w,
                    FontId::new(11.5, FontFamily::Proportional),
                    glass_p.text,
                );
            }
            if let Some(counter) = counter_str {
                ui.label(
                    RichText::new(counter)
                        .font(FontId::new(11.0, FontFamily::Monospace))
                        .color(glass_p.secondary),
                );
            }

            if !is_multi_view && let Some(playing) = f.video_playing {
                paint_vertical_hairline(ui, &glass_p, 14.0);
                let play_icon = if playing { Icon::Pause } else { Icon::Play };
                if widgets::chrome_icon_button(ui, &glass_p, play_icon, playing, &f.tr.t("cmd-video-toggle-play"))
                    .clicked()
                {
                    out.actions.push(Action::VideoTogglePlay);
                }
                let vol_icon = if f.video_muted || f.video_volume <= 0.001 { Icon::Mute } else { Icon::Volume };
                if widgets::chrome_icon_button(ui, &glass_p, vol_icon, f.video_muted, &f.tr.t("viewer-mute"))
                    .clicked()
                {
                    out.actions.push(Action::VideoToggleMute);
                }
            }

            paint_vertical_hairline(ui, &glass_p, 14.0);

            if show_inspector_btn
                && widgets::chrome_icon_button(
                    ui,
                    &glass_p,
                    Icon::Inspector,
                    st.inspector,
                    &f.tr.t("toolbar-inspector-tip"),
                )
                .clicked()
            {
                out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
            }

            if paint_glass_micro_pill(ui, &glass_p, &exit_label, true).clicked() {
                out.actions.push(Action::ToggleFocusMode);
            }
        });
    });

    blocked
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_floating_bottom_pill(
    ui: &mut Ui,
    photo: Rect,
    pane_id: u64,
    is_linked_to_grid: bool,
    is_multi_view: bool,
    bottom_overlay_lift: f32,
    pane_peeked: &mut bool,
    st: &mut WindowUi,
    chrome_alpha: f32,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let max_pill_w = (photo.width() - 28.0).max(0.0);
    if max_pill_w < 120.0 {
        return false;
    }

    let is_light = f.surround_bg.is_light();
    let glass_p = hud_glass_palette(p, f.surround_bg);
    let is_video = !is_multi_view && f.video_playing.is_some();
    let has_edit = !is_multi_view
        && (f.selected_item.is_some_and(|it| it.has_edit)
            || f.recipe.is_some_and(|r| !r.is_visually_neutral()));
    let show_filmstrip_pin = !is_linked_to_grid && !f.items.is_empty();
    let show_zoom = !is_multi_view;

    let zoom_text = match f.viewer_zoom_pct {
        Some(100) => f.tr.t("viewer-zoom-actual"),
        Some(pct) => format!("{pct}%"),
        None => f.tr.t("viewer-fit"),
    };
    let zoom_w = if show_zoom {
        (ui.painter()
            .layout_no_wrap(zoom_text.clone(), FontId::new(11.0, FontFamily::Monospace), glass_p.secondary)
            .size()
            .x
            + 14.0)
            .max(40.0)
    } else {
        0.0
    };

    let compact_overflow = max_pill_w < 460.0;
    let show_inline_secondary = !compact_overflow || max_pill_w >= 300.0;
    let show_inline_log = is_video && !compact_overflow;

    let show_video_step_shuttle = is_video && !compact_overflow;
    let shuttle_rate = st.extra.video_shuttle_rate;
    let shuttle_label = if shuttle_rate.abs() < 0.05 {
        "1×".to_owned()
    } else {
        format!("{shuttle_rate:.0}×")
    };
    let shuttle_w = if show_video_step_shuttle {
        (ui
            .painter()
            .layout_no_wrap(shuttle_label.clone(), FontId::new(10.5, semibold()), glass_p.text)
            .size()
            .x
            + 12.0)
            .max(28.0)
    } else {
        0.0
    };

    let show_scrub = is_video
        && !compact_overflow
        && f.video_time.is_some_and(|(_, dur)| dur > 0.05)
        && max_pill_w >= 520.0;
    let scrub_w = if show_scrub { (max_pill_w * 0.16).clamp(64.0, 128.0) } else { 0.0 };
    let timecode_str = if show_scrub {
        f.video_time.map(|(pos, dur)| format!("{} / {}", format_mm_ss(pos), format_mm_ss(dur)))
    } else {
        None
    };
    let timecode_w = timecode_str.as_deref().map_or(0.0, |tc| {
        ui.painter()
            .layout_no_wrap(tc.to_owned(), FontId::new(11.0, FontFamily::Monospace), glass_p.secondary)
            .size()
            .x
    });
    let show_volume_slider = is_video && !compact_overflow && max_pill_w >= 680.0;
    let log_text = match f.log_label {
        Some(lbl) => format!("LOG · {lbl}"),
        None => "LOG".to_owned(),
    };
    let log_w = if show_inline_log {
        ui.painter()
            .layout_no_wrap(log_text.clone(), FontId::new(10.5, semibold()), glass_p.text)
            .size()
            .x
            + 12.0
    } else {
        0.0
    };

    let show_compare = !is_multi_view && !compact_overflow && (has_edit || f.compare != CompareChoice::Off);
    let compare_w = if show_compare { measure_compare_pill_width(ui, &glass_p, f) } else { 0.0 };
    let show_diag = !is_multi_view && !is_video && !compact_overflow;
    let diag_w = if show_diag { 24.0 + 4.0 + 24.0 + 4.0 + 44.0 } else { 0.0 };
    let overflow_w = if compact_overflow {
        ui.painter()
            .layout_no_wrap("•••".to_owned(), FontId::new(10.5, semibold()), glass_p.secondary)
            .size()
            .x
            + 12.0
    } else {
        0.0
    };

    let gap = 6.0;
    let mut content_w = 0.0f32;
    let mut add_item = |w: f32| {
        if w > 0.0 {
            if content_w > 0.0 {
                content_w += gap;
            }
            content_w += w;
        }
    };

    if is_video {
        if show_video_step_shuttle {
            add_item(22.0); // `<` prev frame
        }
        add_item(28.0); // play/pause
        if show_video_step_shuttle {
            add_item(22.0); // `>` next frame
            add_item(shuttle_w); // J/K/L shuttle speed pill
        }
        if show_scrub {
            add_item(scrub_w);
            add_item(timecode_w);
        }
        add_item(28.0); // mute
        if show_volume_slider {
            add_item(52.0);
        }
        if show_inline_log {
            add_item(log_w);
        }
        add_item(5.0); // hairline
    }
    if show_compare {
        add_item(compare_w);
        add_item(5.0); // hairline
    }
    if show_diag {
        add_item(diag_w);
        add_item(5.0); // hairline
    }
    if show_inline_secondary {
        add_item(26.0); // surround bg swatch
        if show_filmstrip_pin {
            add_item(28.0); // filmstrip pin toggle
        }
        add_item(28.0); // focus mode
    }
    if compact_overflow {
        add_item(overflow_w); // `•••` overflow menu
    }
    if show_zoom {
        add_item(5.0); // hairline
        add_item(zoom_w);
    }

    let pill_w = (content_w + 22.0).min(max_pill_w);
    let pill_h = FLOATING_PILL_HEIGHT;
    let center_y = (photo.max.y - FLOATING_PILL_BOTTOM_MARGIN - bottom_overlay_lift - pill_h * 0.5)
        .max(photo.min.y + 44.0);
    let pill_rect = Rect::from_center_size(Pos2::new(photo.center().x, center_y), Vec2::new(pill_w, pill_h));

    let pointer_in_pill = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| pill_rect.contains(pos));
    let mut blocked = pointer_in_pill;

    ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
        ui.multiply_opacity(chrome_alpha);
        ui.set_clip_rect(photo);

        let bg_resp = ui.interact(pill_rect, ui.make_persistent_id(("viewer-bottom-pill-bg", pane_id)), Sense::click());
        if bg_resp.hovered() || bg_resp.is_pointer_button_down_on() {
            blocked = true;
        }

        paint_floating_capsule_shell(ui, pill_rect, is_light, chrome_alpha, 0.0, out);

        let inner = pill_rect.shrink2(Vec2::new(11.0, 2.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;

            // Video transport (ONLY when single-image video): `<`, Play/Pause, `>`, J/K/L Shuttle, Scrub, Volume, LOG.
            if is_video && let Some(playing) = f.video_playing {
                if show_video_step_shuttle
                    && paint_glass_micro_pill(ui, &glass_p, "<", false)
                        .on_hover_text("Previous frame (<)")
                        .clicked()
                {
                    out.actions.push(Action::VideoStepFrames(-1));
                }

                let play_icon = if playing { Icon::Pause } else { Icon::Play };
                if widgets::chrome_icon_button(ui, &glass_p, play_icon, playing, &f.tr.t("cmd-video-toggle-play"))
                    .clicked()
                {
                    out.actions.push(Action::VideoTogglePlay);
                }

                if show_video_step_shuttle {
                    if paint_glass_micro_pill(ui, &glass_p, ">", false)
                        .on_hover_text("Next frame (>)")
                        .clicked()
                    {
                        out.actions.push(Action::VideoStepFrames(1));
                    }
                    let shuttle_active = (shuttle_rate - 1.0).abs() > 0.05 && shuttle_rate.abs() > 0.05;
                    if paint_glass_micro_pill(ui, &glass_p, &shuttle_label, shuttle_active)
                        .on_hover_text("Shuttle speed (J / K / L, -8×..+8×)")
                        .clicked()
                    {
                        let next_rate = next_shuttle_forward(shuttle_rate);
                        st.extra.video_shuttle_rate = next_rate;
                        out.actions.push(Action::VideoShuttle(next_rate));
                    }
                }

                if show_scrub
                    && let Some((pos_s, dur_s)) = f.video_time
                    && dur_s > 0.05
                {
                    if let Some(seek_to) = paint_video_scrub_bar(ui, &glass_p, pos_s, dur_s, scrub_w) {
                        out.actions.push(Action::VideoSeek(seek_to));
                    }
                    if let Some(tc) = &timecode_str {
                        ui.label(
                            RichText::new(tc)
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .color(glass_p.secondary),
                        );
                    }
                }

                let vol_icon = if f.video_muted || f.video_volume <= 0.001 { Icon::Mute } else { Icon::Volume };
                if widgets::chrome_icon_button(ui, &glass_p, vol_icon, f.video_muted, &f.tr.t("viewer-mute"))
                    .clicked()
                {
                    out.actions.push(Action::VideoToggleMute);
                }

                if show_volume_slider {
                    let effective_vol = if f.video_muted { 0.0 } else { f.video_volume };
                    if let Some(next_vol) = paint_volume_slider(ui, &glass_p, effective_vol, 52.0, &f.tr.t("viewer-volume"))
                    {
                        out.actions.push(Action::VideoSetVolume(next_vol));
                    }
                }

                if show_inline_log
                    && paint_glass_micro_pill(ui, &glass_p, &log_text, f.log_label.is_some())
                        .on_hover_text(f.tr.t("cmd-view-cycle-log"))
                        .clicked()
                {
                    out.actions.push(Action::CycleLogProfile);
                }

                paint_vertical_hairline(ui, &glass_p, 14.0);
            }

            // Compare pill (`Off | Side | Wipe | Before`) ONLY when edited or active.
            if show_compare {
                paint_compare_pill(ui, &glass_p, f, out);
                paint_vertical_hairline(ui, &glass_p, 14.0);
            }

            // Diagnostics quick toggles (`P` Focus Peaking, `W` Clipping, `Loupe`).
            if show_diag {
                let mut next_diag = st.diagnostics;
                let mut diag_changed = false;
                if paint_glass_micro_pill(ui, &glass_p, "P", st.diagnostics.focus_peaking)
                    .on_hover_text("Focus Peaking (P)")
                    .clicked()
                {
                    next_diag.focus_peaking = !next_diag.focus_peaking;
                    diag_changed = true;
                }
                if paint_glass_micro_pill(ui, &glass_p, "W", st.diagnostics.clipping_warnings)
                    .on_hover_text("Shadow & Highlight Clipping (W)")
                    .clicked()
                {
                    next_diag.clipping_warnings = !next_diag.clipping_warnings;
                    diag_changed = true;
                }
                if paint_glass_micro_pill(ui, &glass_p, "Loupe", st.diagnostics.loupe_100)
                    .on_hover_text("100% Inspection Loupe")
                    .clicked()
                {
                    next_diag.loupe_100 = !next_diag.loupe_100;
                    diag_changed = true;
                }
                if diag_changed {
                    st.diagnostics = next_diag;
                    out.actions.push(Action::SetDiagnostics(next_diag));
                }
                paint_vertical_hairline(ui, &glass_p, 14.0);
            }

            if show_inline_secondary {
                // Surround Background 5-step neutral picker (`Black / Dark / MidGrey / LightGrey / White`).
                let next_bg = next_surround_bg(f.surround_bg);
                let bg_tip = format!("{}: {}", f.tr.t("viewer-bg"), surround_bg_label(f, f.surround_bg));
                let bg_btn = paint_surround_bg_button(ui, &glass_p, f.surround_bg, &bg_tip);
                if bg_btn.clicked() {
                    out.actions.push(Action::SetSurroundBg(next_bg));
                }
                ctx_menu::context_menu(&bg_btn, &glass_p, |ui| {
                    for choice in SurroundBg::ALL {
                        let lbl = surround_bg_label(f, choice);
                        if ctx_menu::check(ui, lbl, f.surround_bg == choice).clicked() {
                            out.actions.push(Action::SetSurroundBg(choice));
                            ui.close();
                        }
                    }
                });

                // Filmstrip Pin toggle (shows active when `st.filmstrip_pinned`).
                if show_filmstrip_pin {
                    let pin_tip = if st.filmstrip_pinned {
                        f.tr.t("viewer-unpin-filmstrip")
                    } else {
                        f.tr.t("viewer-pin-filmstrip")
                    };
                    if widgets::chrome_icon_button(ui, &glass_p, Icon::Filmstrip, st.filmstrip_pinned, &pin_tip).clicked() {
                        st.filmstrip_pinned = !st.filmstrip_pinned;
                        if !st.filmstrip_pinned {
                            *pane_peeked = false;
                        }
                    }
                }

                // Focus Mode (`⇧F`).
                if widgets::chrome_icon_button(
                    ui,
                    &glass_p,
                    Icon::Focus,
                    st.focus_mode,
                    &format!("{} (⇧F)", f.tr.t("viewer-focus")),
                )
                .clicked()
                {
                    out.actions.push(Action::ToggleFocusMode);
                }
            }

            // Compact overflow `•••` menu when Viewer bottom pill narrows below 460 px.
            if compact_overflow {
                let any_overflow_active = f.compare != CompareChoice::Off
                    || st.diagnostics.focus_peaking
                    || st.diagnostics.clipping_warnings
                    || st.diagnostics.loupe_100
                    || (is_video && f.log_label.is_some());
                let overflow_btn = paint_glass_micro_pill(ui, &glass_p, "•••", any_overflow_active)
                    .on_hover_text(f.tr.t("viewer-more-controls"));
                egui::Popup::menu(&overflow_btn)
                    .id(ui.make_persistent_id(("viewer-bottom-overflow-menu", pane_id)))
                    .style(design::macos_menu_style(p))
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(188.0);
                        let mut needs_sep = false;

                        if !is_multi_view && (has_edit || f.compare != CompareChoice::Off) {
                            let cmp_items = [
                                (f.tr.t("viewer-compare-off"), matches!(f.compare, CompareChoice::Off), CompareChoice::Off),
                                (f.tr.t("viewer-compare-side-by-side"), matches!(f.compare, CompareChoice::SideBySide), CompareChoice::SideBySide),
                                (f.tr.t("viewer-compare-split-wipe"), matches!(f.compare, CompareChoice::Split(_)), CompareChoice::Split(0.5)),
                                (f.tr.t("viewer-before"), matches!(f.compare, CompareChoice::Before), CompareChoice::Before),
                            ];
                            for (lbl, active, choice) in cmp_items {
                                if ctx_menu::check(ui, lbl, active).clicked() {
                                    out.actions.push(Action::SetCompare(choice));
                                    ui.close();
                                }
                            }
                            needs_sep = true;
                        }

                        if !is_multi_view && !is_video {
                            if needs_sep {
                                design::menu_separator(ui, p);
                            }
                            let mut next_diag = st.diagnostics;
                            let mut diag_changed = false;
                            if ctx_menu::check(ui, f.tr.t("viewer-focus-peaking-shortcut"), st.diagnostics.focus_peaking).clicked() {
                                next_diag.focus_peaking = !next_diag.focus_peaking;
                                diag_changed = true;
                            }
                            if ctx_menu::check(ui, f.tr.t("viewer-clipping-warnings-shortcut"), st.diagnostics.clipping_warnings).clicked() {
                                next_diag.clipping_warnings = !next_diag.clipping_warnings;
                                diag_changed = true;
                            }
                            if ctx_menu::check(ui, f.tr.t("viewer-inspection-loupe"), st.diagnostics.loupe_100).clicked() {
                                next_diag.loupe_100 = !next_diag.loupe_100;
                                diag_changed = true;
                            }
                            if diag_changed {
                                st.diagnostics = next_diag;
                                out.actions.push(Action::SetDiagnostics(next_diag));
                                ui.close();
                            }
                            needs_sep = true;
                        } else if is_video {
                            if needs_sep {
                                design::menu_separator(ui, p);
                            }
                            if ctx_menu::plain(ui, f.tr.t("viewer-prev-frame-shortcut")).clicked() {
                                out.actions.push(Action::VideoStepFrames(-1));
                                ui.close();
                            }
                            if ctx_menu::plain(ui, f.tr.t("viewer-next-frame-shortcut")).clicked() {
                                out.actions.push(Action::VideoStepFrames(1));
                                ui.close();
                            }
                            if ctx_menu::check(ui, &log_text, f.log_label.is_some()).clicked() {
                                out.actions.push(Action::CycleLogProfile);
                                ui.close();
                            }
                            needs_sep = true;
                        }

                        if !show_inline_secondary {
                            if needs_sep {
                                design::menu_separator(ui, p);
                            }
                            for choice in SurroundBg::ALL {
                                let lbl = format!("{}: {}", f.tr.t("viewer-bg"), surround_bg_label(f, choice));
                                if ctx_menu::check(ui, lbl, f.surround_bg == choice).clicked() {
                                    out.actions.push(Action::SetSurroundBg(choice));
                                    ui.close();
                                }
                            }
                            if show_filmstrip_pin {
                                design::menu_separator(ui, p);
                                let pin_lbl = if st.filmstrip_pinned {
                                    f.tr.t("viewer-unpin-filmstrip")
                                } else {
                                    f.tr.t("viewer-pin-filmstrip")
                                };
                                if ctx_menu::check(ui, pin_lbl, st.filmstrip_pinned).clicked() {
                                    st.filmstrip_pinned = !st.filmstrip_pinned;
                                    if !st.filmstrip_pinned {
                                        *pane_peeked = false;
                                    }
                                    ui.close();
                                }
                            }
                            if ctx_menu::check(ui, format!("{} (⇧F)", f.tr.t("viewer-focus")), st.focus_mode).clicked() {
                                out.actions.push(Action::ToggleFocusMode);
                                ui.close();
                            }
                        }
                    });
            }

            if show_zoom {
                paint_vertical_hairline(ui, &glass_p, 14.0);

                // Zoom badge (`Fit` / `100%`).
                if paint_zoom_badge(
                    ui,
                    &glass_p,
                    &zoom_text,
                    f.viewer_zoom_pct.is_some(),
                    &f.tr.t("cmd-view-zoom-toggle"),
                )
                .clicked()
                {
                    if f.viewer_zoom_pct.is_some() {
                        out.actions.push(Action::ViewerSetFit);
                    } else {
                        out.actions.push(Action::ViewerSetActual);
                    }
                }
            }
        });
    });

    blocked
}

pub(super) fn paint_volume_slider(ui: &mut Ui, p: &Palette, volume: f32, width: f32, tooltip: &str) -> Option<f32> {
    let height = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let thumb_r = 4.2;
    let left = rect.min.x + thumb_r;
    let right = (rect.max.x - thumb_r).max(left + 1.0);
    let track_w = (right - left).max(1.0);

    let mut next_vol = None;
    if (resp.clicked() || resp.dragged())
        && let Some(ptr) = resp.interact_pointer_pos()
    {
        next_vol = Some(((ptr.x - left) / track_w).clamp(0.0, 1.0));
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let cy = rect.center().y;
        let frac = next_vol.unwrap_or(volume).clamp(0.0, 1.0);
        let fill_x = left + frac * track_w;

        let groove = Rect::from_min_max(Pos2::new(left, cy - 1.5), Pos2::new(right, cy + 1.5));
        painter.rect_filled(groove, CornerRadius::same(2), p.slider_track);

        if fill_x > left + 0.5 {
            let filled = Rect::from_min_max(Pos2::new(left, cy - 1.5), Pos2::new(fill_x, cy + 1.5));
            painter.rect_filled(filled, CornerRadius::same(2), p.accent);
        }

        let hot = ui.ctx().animate_bool_with_time(resp.id.with("vol-hot"), resp.hovered() || resp.dragged(), 0.10);
        let r = thumb_r + 0.7 * hot;
        let thumb_fill = if p.dark { Color32::from_rgb(0xf2, 0xf2, 0xf5) } else { Color32::WHITE };
        painter.circle_filled(Pos2::new(fill_x, cy), r, thumb_fill);
        painter.circle_stroke(
            Pos2::new(fill_x, cy),
            r,
            Stroke::new(1.0, if resp.dragged() { p.accent } else { Color32::from_black_alpha(100) }),
        );
    }

    let _ = resp.on_hover_text(tooltip);
    next_vol
}

pub(super) fn paint_video_scrub_bar(ui: &mut Ui, p: &Palette, pos_s: f64, dur_s: f64, width: f32) -> Option<f64> {
    let height = 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let thumb_r = 5.0;
    let left = rect.min.x + thumb_r;
    let right = (rect.max.x - thumb_r).max(left + 1.0);
    let track_w = (right - left).max(1.0);

    let mut seek = None;
    if (resp.clicked() || resp.dragged())
        && let Some(ptr) = resp.interact_pointer_pos()
    {
        let t = f64::from(((ptr.x - left) / track_w).clamp(0.0, 1.0));
        seek = Some(t * dur_s);
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let cy = rect.center().y;
        let frac = (seek.unwrap_or(pos_s) / dur_s).clamp(0.0, 1.0) as f32;
        let fill_x = left + frac * track_w;

        let groove = Rect::from_min_max(Pos2::new(left, cy - 1.5), Pos2::new(right, cy + 1.5));
        painter.rect_filled(groove, CornerRadius::same(2), p.slider_track);

        if fill_x > left + 0.5 {
            let played = Rect::from_min_max(Pos2::new(left, cy - 1.5), Pos2::new(fill_x, cy + 1.5));
            painter.rect_filled(played, CornerRadius::same(2), p.accent);
        }

        let hot = ui.ctx().animate_bool_with_time(resp.id.with("scrub-hot"), resp.hovered() || resp.dragged(), 0.10);
        let r = 4.4 + 1.1 * hot;
        let thumb_fill = if p.dark { Color32::from_rgb(0xf2, 0xf2, 0xf5) } else { Color32::WHITE };
        painter.circle_filled(Pos2::new(fill_x, cy), r, thumb_fill);
        painter.circle_stroke(
            Pos2::new(fill_x, cy),
            r,
            Stroke::new(1.0, if resp.dragged() { p.accent } else { Color32::from_black_alpha(100) }),
        );
    }

    seek
}

pub(super) fn next_shuttle_forward(cur: f32) -> f32 {
    if !(1.0..8.0).contains(&cur) {
        1.0
    } else if cur < 2.0 {
        2.0
    } else if cur < 4.0 {
        4.0
    } else {
        8.0
    }
}

pub(super) fn measure_compare_pill_width(ui: &Ui, p: &Palette, f: &Frame<'_>) -> f32 {
    let labels = [
        (matches!(f.compare, CompareChoice::Off), f.tr.t("viewer-compare-off")),
        (matches!(f.compare, CompareChoice::SideBySide), "Side".to_owned()),
        (matches!(f.compare, CompareChoice::Split(_)), "Wipe".to_owned()),
        (matches!(f.compare, CompareChoice::Before), f.tr.t("viewer-before")),
    ];
    let mut sum = 0.0f32;
    for (active, lbl) in labels {
        let font = if active { FontId::new(11.0, semibold()) } else { FontId::new(11.0, FontFamily::Proportional) };
        sum += ui.painter().layout_no_wrap(lbl, font, p.text).size().x + 12.0;
    }
    4.0 + sum + 6.0
}

pub(super) fn paint_compare_pill(ui: &mut Ui, p: &Palette, f: &Frame<'_>, out: &mut Output) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CmpSeg {
        Off,
        SideBySide,
        Wipe,
        Before,
    }

    let current = match f.compare {
        CompareChoice::Off => CmpSeg::Off,
        CompareChoice::SideBySide => CmpSeg::SideBySide,
        CompareChoice::Split(_) => CmpSeg::Wipe,
        CompareChoice::Before => CmpSeg::Before,
    };

    let labels = [
        (CmpSeg::Off, f.tr.t("viewer-compare-off")),
        (CmpSeg::SideBySide, "Side".to_owned()),
        (CmpSeg::Wipe, "Wipe".to_owned()),
        (CmpSeg::Before, f.tr.t("viewer-before")),
    ];

    let outer_pad = 2.0;
    let seg_h = 18.0;
    let total_h = seg_h + outer_pad * 2.0;
    let mut widths = [0.0f32; 4];
    let mut galleys = Vec::with_capacity(4);

    for (i, (seg, lbl)) in labels.iter().enumerate() {
        let active = *seg == current;
        let font = if active { FontId::new(11.0, semibold()) } else { FontId::new(11.0, FontFamily::Proportional) };
        let col = if active { p.text } else { p.secondary };
        let g = ui.painter().layout_no_wrap(lbl.clone(), font, col);
        widths[i] = g.size().x + 12.0;
        galleys.push(g);
    }

    let total_w = outer_pad * 2.0 + widths.iter().sum::<f32>() + 6.0;
    let (outer_rect, outer_resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());
    let outer_r = CornerRadius::same(11);

    if ui.is_rect_visible(outer_rect) {
        ui.painter().rect_filled(outer_rect, outer_r, p.pill_bg);
        ui.painter().rect_stroke(outer_rect, outer_r, Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
    }

    let mut x = outer_rect.left() + outer_pad;
    let seg_r = CornerRadius::same(9);
    for (i, ((seg, _), galley)) in labels.iter().zip(galleys).enumerate() {
        let seg_rect = Rect::from_min_size(Pos2::new(x, outer_rect.top() + outer_pad), Vec2::new(widths[i], seg_h));
        let resp = ui.interact(seg_rect, outer_resp.id.with(("cmp", i)), Sense::click());
        let active = *seg == current;
        if resp.clicked() && !active {
            let next = match seg {
                CmpSeg::Off => CompareChoice::Off,
                CmpSeg::SideBySide => CompareChoice::SideBySide,
                CmpSeg::Wipe => CompareChoice::Split(0.5),
                CmpSeg::Before => CompareChoice::Before,
            };
            out.actions.push(Action::SetCompare(next));
        }

        if ui.is_rect_visible(seg_rect) {
            let hover_t = ui.ctx().animate_bool_with_time(resp.id.with("cmp-hov"), resp.hovered(), 0.11);
            if active {
                let fill = if *seg == CmpSeg::Off {
                    p.pill_active
                } else {
                    p.accent.gamma_multiply(if p.dark { 0.34 } else { 0.22 })
                };
                ui.painter().rect_filled(seg_rect, seg_r, fill);
                if *seg != CmpSeg::Off {
                    ui.painter().rect_stroke(
                        seg_rect,
                        seg_r,
                        Stroke::new(1.0, p.accent.gamma_multiply(0.55)),
                        StrokeKind::Inside,
                    );
                }
            } else if hover_t > 0.01 {
                ui.painter().rect_filled(seg_rect, seg_r, p.hover.gamma_multiply(hover_t));
            }
            let fg = if active && *seg != CmpSeg::Off {
                p.accent
            } else if active {
                p.text
            } else {
                lerp_color(p.secondary, p.text, hover_t)
            };
            let pos = Pos2::new(seg_rect.center().x - galley.size().x * 0.5, seg_rect.center().y - galley.size().y * 0.5);
            ui.painter().galley(pos, galley, fg);
        }
        x += widths[i] + 2.0;
    }
}

pub(super) fn paint_surround_bg_button(ui: &mut Ui, p: &Palette, bg: SurroundBg, tooltip: &str) -> Response {
    let size = Vec2::new(26.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hover_t = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("bg-hov"), resp.hovered() || resp.is_pointer_button_down_on(), 0.11);
        if hover_t > 0.01 {
            ui.painter().rect_filled(rect, CornerRadius::same(6), p.hover.gamma_multiply(hover_t));
        }
        let swatch = match bg {
            SurroundBg::Black => Color32::from_rgb(0x00, 0x00, 0x00),
            SurroundBg::Dark => Color32::from_rgb(0x33, 0x33, 0x33),
            SurroundBg::MidGrey => Color32::from_rgb(0x80, 0x80, 0x80),
            SurroundBg::LightGrey => Color32::from_rgb(0xcc, 0xcc, 0xcc),
            SurroundBg::White => Color32::from_rgb(0xff, 0xff, 0xff),
        };
        let center = rect.center();
        ui.painter().circle_filled(center, 5.5, swatch);
        let rim = lerp_color(p.secondary, p.text, hover_t);
        ui.painter().circle_stroke(center, 5.5, Stroke::new(1.2, rim));
    }
    resp = resp.on_hover_text(tooltip);
    resp
}

pub(super) fn paint_zoom_badge(ui: &mut Ui, p: &Palette, label: &str, zoomed: bool, tooltip: &str) -> Response {
    let font = FontId::new(11.0, FontFamily::Monospace);
    let color = if zoomed { p.accent } else { p.secondary };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let w = (galley.size().x + 14.0).max(40.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::click());

    if ui.is_rect_visible(rect) {
        let hover_t = ui.ctx().animate_bool_with_time(resp.id.with("zoom-hov"), resp.hovered(), 0.11);
        let radius = CornerRadius::same(10);
        let bg = if zoomed {
            p.accent.gamma_multiply(0.20 + 0.08 * hover_t)
        } else {
            lerp_color(p.pill_bg, p.hover, hover_t)
        };
        let stroke = if zoomed {
            Stroke::new(1.0, p.accent.gamma_multiply(0.48))
        } else {
            Stroke::new(1.0, p.pill_stroke)
        };
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        let fg = if zoomed { p.accent } else { lerp_color(p.secondary, p.text, hover_t) };
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, fg);
    }

    resp.on_hover_text(tooltip)
}

pub(super) fn next_surround_bg(bg: SurroundBg) -> SurroundBg {
    bg.next()
}

pub(super) fn surround_bg_label(f: &Frame<'_>, bg: SurroundBg) -> String {
    match bg {
        SurroundBg::Black => f.tr.t("viewer-bg-black"),
        SurroundBg::Dark => f.tr.t("viewer-bg-dark"),
        SurroundBg::MidGrey => f.tr.t("viewer-bg-grey"),
        SurroundBg::LightGrey => f.tr.t("viewer-bg-light-grey"),
        SurroundBg::White => f.tr.t("viewer-bg-white"),
    }
}

/// Paints the subtle top-left Back-to-Grid (`←`) pill button, centered
/// floating translucent `StatusStrip` capsule (ONLY when `!chrome_in_panel` —
/// Swift's two-home rule), and (ONLY when `!st.focus_mode && !st.inspector && !st.inspector_peeked`)
/// the top-right `[Info][Edit][Inspector]` quick capsule over `photo`.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_floating_top_chrome(
    ui: &mut Ui,
    photo: Rect,
    pane_id: u64,
    is_linked_to_grid: bool,
    multi_items: &[SessionItem],
    st: &mut WindowUi,
    left_fs_docked: bool,
    chrome_in_panel: bool,
    chrome_alpha: f32,
    top_pill_alpha: f32,
    p: &Palette,
    f: &Frame<'_>,
    out: &mut Output,
) -> bool {
    let mut blocked = false;
    let is_light = f.surround_bg.is_light();
    let glass_p = hud_glass_palette(p, f.surround_bg);
    let center_y = photo.min.y + 18.0;
    let is_multi_view = multi_items.len() >= 2;
    let touches_top_left = !st.focus_mode && photo.min.y <= 2.0 && photo.min.x <= 2.0 && !st.sidebar && !left_fs_docked;
    let touches_top_right = !st.focus_mode && photo.min.y <= 2.0 && (photo.max.x - ui.ctx().content_rect().max.x).abs() <= 2.0;

    // Back-to-grid button (`←`) on top-left whenever this Viewer pane is NOT linked to a Grid pane
    // (including unlinked split Viewer panes!). Clears `[Sidebar][+]` with `leading_inset + 74.0`.
    let back_left = if touches_top_left {
        photo.min.x + f.leading_inset.max(10.0) + 74.0
    } else {
        photo.min.x + 12.0
    };
    let back_rect = Rect::from_min_size(Pos2::new(back_left, center_y - 12.0), Vec2::new(28.0, 24.0));
    let show_back = !st.focus_mode && chrome_alpha > 0.01 && !is_linked_to_grid && back_rect.max.x < photo.max.x - 16.0;
    if show_back {
        let pointer_in_back = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| back_rect.contains(pos));
        if pointer_in_back {
            blocked = true;
        }
        ui.scope_builder(UiBuilder::new().max_rect(back_rect), |ui| {
            ui.multiply_opacity(chrome_alpha);
            ui.set_clip_rect(photo);

            let back_resp = ui
                .interact(back_rect, ui.make_persistent_id(("viewer-back-to-grid", pane_id)), Sense::click())
                .on_hover_text(f.tr.t("viewer-back-to-grid"));
            if back_resp.hovered() || back_resp.is_pointer_button_down_on() {
                blocked = true;
            }
            if back_resp.clicked() {
                if !st.rendering_pane_focused {
                    out.actions.push(Action::FocusPane(pane_id));
                }
                out.actions.push(Action::ViewerClose);
            }
            let hover_t = ui.ctx().animate_bool_with_time(back_resp.id.with("back-hov"), back_resp.hovered(), 0.12);
            let press_t = ui
                .ctx()
                .animate_bool_with_time(back_resp.id.with("back-press"), back_resp.is_pointer_button_down_on(), 0.08);
            paint_floating_capsule_shell(ui, back_rect, is_light, chrome_alpha, press_t, out);
            let painter = ui.painter();
            let c = back_rect.center();
            let fg = lerp_color(glass_p.secondary, glass_p.text, hover_t);
            let sw = Stroke::new(1.5, fg);
            painter.line_segment([Pos2::new(c.x - 4.5, c.y), Pos2::new(c.x + 5.0, c.y)], sw);
            painter.add(Shape::line(
                vec![
                    Pos2::new(c.x - 0.8, c.y - 3.8),
                    Pos2::new(c.x - 4.8, c.y),
                    Pos2::new(c.x - 0.8, c.y + 3.8),
                ],
                sw,
            ));
        });
    }

    let left_bound = if show_back {
        back_rect.max.x + 10.0
    } else if touches_top_left {
        photo.min.x + f.leading_inset.max(10.0) + 74.0
    } else {
        photo.min.x + 12.0
    };

    // Reserve clearance for the relocated top-right `[Grip?][Link]` pill in split-pane mode
    // so `[Info][Edit]` and `StatusStrip` never collide with pane controls.
    let right_pane_controls_w =
        crate::workspace_ui::viewer_top_right_reserved_width(&st.extra.workspace_tree, pane_id);
    let base_right_pad = if touches_top_right && !st.inspector { 48.0 } else { 10.0 };
    let mut trailing_used_left = photo.max.x - base_right_pad - right_pane_controls_w;

    // Two-Home Rule: floating top-right viewer `[Info][Edit][Inspector]` controls ONLY appear
    // when the Inspector panel is CLOSED (`!st.inspector && !st.inspector_peeked`). When open,
    // the Inspector's own header & mode switch own those controls so they are never duplicated!
    if !st.focus_mode && chrome_alpha > 0.01 && !st.inspector && !st.inspector_peeked {
        let window_has_floating_inspector = !st.focus_mode
            && !st.inspector
            && (photo.max.x - ui.ctx().content_rect().max.x).abs() <= 2.0
            && photo.min.y <= crate::workspace_ui::LEAF_TAB_BAR_HEIGHT + 4.0;
        let include_inspector_btn = !touches_top_right && !window_has_floating_inspector;
        let btn_count = if include_inspector_btn { 3 } else { 2 };
        let tr_w = 12.0 + (btn_count as f32) * 28.0 + ((btn_count - 1) as f32) * 4.0;
        let tr_right = trailing_used_left;
        let tr_left = tr_right - tr_w;
        if tr_left > left_bound + 130.0 {
            let tr_rect = Rect::from_min_size(Pos2::new(tr_left, center_y - 13.0), Vec2::new(tr_w, 26.0));
            trailing_used_left = tr_left - 10.0;
            let ptr_in_tr = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| tr_rect.contains(pos));
            if ptr_in_tr {
                blocked = true;
            }
            ui.scope_builder(UiBuilder::new().max_rect(tr_rect), |ui| {
                ui.multiply_opacity(chrome_alpha);
                ui.set_clip_rect(photo);
                let bg_resp = ui.interact(
                    tr_rect,
                    ui.make_persistent_id(("viewer-top-right-chrome-bg", pane_id)),
                    Sense::click(),
                );
                if bg_resp.hovered() || bg_resp.is_pointer_button_down_on() {
                    blocked = true;
                }
                paint_floating_capsule_shell(ui, tr_rect, is_light, chrome_alpha, 0.0, out);
                let inner = tr_rect.shrink2(Vec2::new(6.0, 2.0));
                ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if widgets::chrome_icon_button(ui, &glass_p, Icon::Info, false, &f.tr.t("inspector-info"))
                        .clicked()
                    {
                        st.inspector_face = InspectorFace::Info;
                        out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
                    }
                    if st.extra.edit_mode_disabled {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(28.0, 22.0), Sense::hover());
                        if ui.is_rect_visible(r) {
                            let icon_rect = Rect::from_center_size(r.center(), Vec2::splat(13.5));
                            icons::paint(
                                ui.painter(),
                                icon_rect,
                                Icon::Sliders,
                                glass_p.secondary.gamma_multiply(0.35),
                            );
                        }
                        let _ = resp.on_hover_text(f.tr.t("viewer-edit-disabled-multi"));
                    } else if widgets::chrome_icon_button(
                        ui,
                        &glass_p,
                        Icon::Sliders,
                        false,
                        &f.tr.t("cmd-view-toggle-edit"),
                    )
                    .clicked()
                    {
                        st.inspector_face = InspectorFace::Edit;
                        out.actions.push(cmd(catalog::VIEW_TOGGLE_EDIT));
                    }
                    if include_inspector_btn
                        && widgets::chrome_icon_button(
                            ui,
                            &glass_p,
                            Icon::Inspector,
                            false,
                            &f.tr.t("toolbar-inspector-tip"),
                        )
                        .clicked()
                    {
                        out.actions.push(cmd(catalog::VIEW_TOGGLE_INSPECTOR));
                    }
                });
            });
        }
    }

    // Two-Home Rule: when the right Inspector sidebar is open for this focused
    // Viewer pane, the StatusStrip lives in the Inspector's top header, never
    // duplicated over the photo.
    if chrome_in_panel || top_pill_alpha <= 0.01 {
        return blocked;
    }

    let right_bound = trailing_used_left;
    let avail_w = (right_bound - left_bound).max(0.0);
    if avail_w < 110.0 {
        return blocked;
    }

    // Multi-Image StatusStrip (`"N selected" · shared 5-star rating bar`).
    if is_multi_view {
        let count_label = f.tr.count("viewer-multi-selected", multi_items.len());
        let first_r = multi_items.first().and_then(|i| i.rating).unwrap_or(0);
        let shared_rating = if multi_items.iter().all(|i| i.rating.unwrap_or(0) == first_r) {
            first_r
        } else {
            0
        };
        let show_stars = avail_w >= 180.0;
        let label_w = ui
            .painter()
            .layout_no_wrap(count_label.clone(), FontId::new(12.0, semibold()), glass_p.text)
            .size()
            .x
            + 6.0;
        let stars_w = if show_stars { 5.0 * 14.0 + 4.0 * 2.0 + 6.0 } else { 0.0 };
        let pill_w = (22.0 + label_w + stars_w).min(avail_w);
        let pill_h = 26.0;
        let ideal_left = (photo.center().x - pill_w * 0.5).clamp(left_bound, (right_bound - pill_w).max(left_bound));
        let pill_rect = Rect::from_min_size(Pos2::new(ideal_left, center_y - pill_h * 0.5), Vec2::new(pill_w, pill_h));

        let pointer_in_pill = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| pill_rect.contains(pos));
        if pointer_in_pill {
            blocked = true;
        }

        ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
            ui.multiply_opacity(top_pill_alpha);
            ui.set_clip_rect(photo);

            let pill_bg_resp = ui.interact(
                pill_rect,
                ui.make_persistent_id(("viewer-status-strip-bg", pane_id)),
                Sense::click(),
            );
            if pill_bg_resp.hovered() || pill_bg_resp.is_pointer_button_down_on() {
                blocked = true;
            }

            paint_floating_capsule_shell(ui, pill_rect, is_light, top_pill_alpha, 0.0, out);

            let inner = pill_rect.shrink2(Vec2::new(10.0, 2.0));
            ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new(&count_label)
                        .font(FontId::new(12.0, semibold()))
                        .color(glass_p.text),
                );
                if show_stars
                    && let Some(next_rating) = widgets::star_rating_bar(ui, &glass_p, shared_rating, 12.5)
                {
                    out.actions.push(Action::SetRating(next_rating));
                }
            });
        });

        return blocked;
    }

    // Centered floating StatusStrip capsule (TitleBand home: animated JPG|RAW,
    // LOG|709, and macOS glitter 5-star RatingPill; plus filename/counter in
    // normal full view when space permits).
    let Some(item) = f.selected_item else {
        return blocked;
    };

    let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let label_rgb = item.label.as_deref().and_then(color_label_rgb);
    let counter_str = f.selected_index.map(|i| format!("{} / {}", i + 1, f.total_items));

    let show_log_chip = f.video_playing.is_some() && f.log_label.is_some() && avail_w >= 210.0;
    let controls_w = crate::status_strip::measure_controls_width(
        ui,
        item,
        st,
        f,
        crate::status_strip::StatusStripHome::TitleBand,
        show_log_chip,
    );
    let dot_w = if !st.focus_mode && label_rgb.is_some() { 10.0 } else { 0.0 };
    let show_counter = !st.focus_mode && counter_str.is_some() && avail_w >= controls_w + 74.0;
    let counter_w = if show_counter {
        counter_str.as_deref().map_or(0.0, |c| {
            ui.painter()
                .layout_no_wrap(c.to_owned(), FontId::new(11.0, FontFamily::Monospace), glass_p.secondary)
                .size()
                .x
        })
    } else {
        0.0
    };
    let show_name = !st.focus_mode && !name.is_empty() && avail_w >= controls_w + dot_w + counter_w + 96.0;
    let name_max_w = if show_name {
        (avail_w - controls_w - dot_w - counter_w - 48.0).clamp(56.0, 200.0)
    } else {
        0.0
    };
    let name_w = if show_name {
        ui.painter()
            .layout_no_wrap(name.clone(), FontId::new(12.0, semibold()), glass_p.text)
            .size()
            .x
            .min(name_max_w)
    } else {
        0.0
    };

    let gap = 6.0;
    let mut content_w = 0.0f32;
    let mut add_part = |w: f32| {
        if w > 0.0 {
            if content_w > 0.0 {
                content_w += gap;
            }
            content_w += w;
        }
    };
    add_part(name_w);
    add_part(dot_w);
    add_part(controls_w);
    add_part(counter_w);

    let pill_w = (22.0 + content_w).min(avail_w);
    let pill_h = 26.0;
    let ideal_left = (photo.center().x - pill_w * 0.5).clamp(left_bound, (right_bound - pill_w).max(left_bound));
    let pill_rect = Rect::from_min_size(Pos2::new(ideal_left, center_y - pill_h * 0.5), Vec2::new(pill_w, pill_h));

    let pointer_in_pill = ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| pill_rect.contains(pos));
    if pointer_in_pill {
        blocked = true;
    }

    ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
        ui.multiply_opacity(top_pill_alpha);
        ui.set_clip_rect(photo);

        let pill_bg_resp = ui.interact(
            pill_rect,
            ui.make_persistent_id(("viewer-status-strip-bg", pane_id)),
            Sense::click(),
        );
        if pill_bg_resp.hovered() || pill_bg_resp.is_pointer_button_down_on() {
            blocked = true;
        }

        paint_floating_capsule_shell(ui, pill_rect, is_light, top_pill_alpha, 0.0, out);

        let inner = pill_rect.shrink2(Vec2::new(10.0, 2.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;

            if show_name {
                paint_truncated_inline_label(
                    ui,
                    &name,
                    name_max_w,
                    FontId::new(12.0, semibold()),
                    glass_p.text,
                );
            }

            if !st.focus_mode && let Some(rgb) = label_rgb {
                let (dr, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(dr.center(), 4.2, rgb);
                ui.painter().circle_stroke(dr.center(), 4.2, Stroke::new(0.8, glass_p.pill_stroke));
            }

            let _ = crate::status_strip::paint_status_controls(
                ui,
                &glass_p,
                pane_id,
                item,
                st,
                f,
                crate::status_strip::StatusStripHome::TitleBand,
                top_pill_alpha,
                show_log_chip,
                out,
            );

            if show_counter && let Some(counter) = counter_str {
                ui.label(
                    RichText::new(counter)
                        .font(FontId::new(11.0, FontFamily::Monospace))
                        .color(glass_p.secondary),
                );
            }
        });
    });

    blocked
}

pub(super) fn paint_glass_micro_pill(ui: &mut Ui, p: &Palette, text: &str, active: bool) -> Response {
    let font = FontId::new(10.5, semibold());
    let fg = if active { p.accent } else { p.secondary };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let size = Vec2::new(galley.size().x + 12.0, 18.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hover_t = ui.ctx().animate_bool_with_time(resp.id.with("mpill-hov"), resp.hovered(), 0.11);
        let radius = CornerRadius::same(9);
        let fill = if active {
            p.accent.gamma_multiply(if p.dark { 0.26 + 0.08 * hover_t } else { 0.18 + 0.08 * hover_t })
        } else {
            lerp_color(p.pill_bg, p.hover, hover_t)
        };
        ui.painter().rect_filled(rect, radius, fill);
        if active {
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.accent.gamma_multiply(0.55)), StrokeKind::Inside);
        }
        let draw_fg = if active { p.accent } else { lerp_color(p.secondary, p.text, hover_t) };
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, draw_fg);
    }
    resp
}

pub(super) fn paint_compare_glass_badge(
    ui: &Ui,
    painter: &egui::Painter,
    anchor: Pos2,
    align: Align2,
    text: &str,
    surround_bg: SurroundBg,
    out: &mut Output,
) {
    let is_light = surround_bg.is_light();
    let fg = if is_light { Color32::from_rgb(0x16, 0x16, 0x1a) } else { Color32::WHITE };
    let font = FontId::new(11.5, semibold());
    let galley = painter.layout_no_wrap(text.to_owned(), font, fg);
    let size = Vec2::new(galley.size().x + 18.0, 22.0);
    let rect = align.anchor_size(anchor, size);
    // Use `paint_glass_pill_shell` so NO opaque egui fills/borders are painted behind
    // `LiquidGlassPass` pills when `liquid_glass_transparency && !reduce_transparency` is active.
    widgets::paint_glass_pill_shell(painter, out, rect, ui.ctx().pixels_per_point(), is_light, 0.0, 0.0, 1.0);
    let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
    painter.galley(pos, galley, fg);
}


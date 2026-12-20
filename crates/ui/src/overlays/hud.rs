use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, Vec2,
};

use crate::state::{Frame, Output, OverlayTool, WindowUi};
use crate::theme::{Palette, semibold};
use crate::widgets;

use super::*;

// ---- Liquid Glass overlay helpers ------------------------------------------------

pub(super) fn liquid_glass_active(st: &WindowUi, f: &Frame<'_>) -> bool {
    f.settings.liquid_glass_transparency && !st.extra.reduce_transparency
}

pub(super) fn paint_overlay_glass_pill(
    ui: &Ui,
    out: &mut Output,
    rect: Rect,
    is_light_surround: bool,
    opacity: f32,
) {
    crate::theme::emit_glass_pill(ui, out, rect, is_light_surround, 0.0, 0.0, opacity);
}

pub(super) fn layer_slider_stack_rect_id() -> egui::Id {
    egui::Id::unique("mirume-layer-slider-stack-last-rect")
}

pub(super) fn active_tool_hud_rect_id() -> egui::Id {
    egui::Id::unique("mirume-active-tool-hud-rect")
}

pub(super) fn pointer_in_layer_slider_stack(ctx: &egui::Context, pos: Pos2) -> bool {
    ctx.data(|d| d.get_temp::<Rect>(layer_slider_stack_rect_id()))
        .is_some_and(|r| r.contains(pos))
}

pub(super) fn pointer_in_active_tool_hud(ctx: &egui::Context, pos: Pos2) -> bool {
    ctx.data(|d| d.get_temp::<Rect>(active_tool_hud_rect_id()))
        .is_some_and(|r| r.contains(pos))
}

pub(super) fn pointer_in_overlay_chrome(ctx: &egui::Context, pos: Pos2) -> bool {
    pointer_in_layer_slider_stack(ctx, pos) || pointer_in_active_tool_hud(ctx, pos)
}

/// Returns `(tool_name, shortcut_hints)` for the Liquid Glass floating bottom
/// Active Canvas Tool HUD (for tools without their own dedicated bottom pill).
pub(super) fn active_tool_hud_spec(st: &WindowUi, tr: &crate::i18n::Tr) -> Option<(String, String)> {
    match st.overlay_tool {
        OverlayTool::None | OverlayTool::Crop | OverlayTool::Keystone => None,
        OverlayTool::MaskBrush => Some(if st.brush_erase {
            (tr.t("hud-tool-eraser"), tr.t("hud-hint-eraser"))
        } else {
            (tr.t("hud-tool-brush"), tr.t("hud-hint-brush"))
        }),
        OverlayTool::Heal => Some((tr.t("hud-tool-heal"), tr.t("hud-hint-retouch"))),
        OverlayTool::Clone => Some((tr.t("hud-tool-clone"), tr.t("hud-hint-retouch"))),
        OverlayTool::MaskLinear => Some((tr.t("hud-tool-linear"), tr.t("hud-hint-mask-drag"))),
        OverlayTool::MaskRadial => Some((tr.t("hud-tool-radial"), tr.t("hud-hint-mask-drag"))),
        OverlayTool::MaskControlPoint => Some((tr.t("hud-tool-control-point"), tr.t("hud-hint-mask-drag"))),
        OverlayTool::MaskAiSelect => Some(if st.ai_select_exclude {
            (tr.t("hud-tool-ai-select-exclude"), tr.t("hud-hint-ai-select-exclude"))
        } else {
            (tr.t("hud-tool-ai-select"), tr.t("hud-hint-ai-select"))
        }),
        OverlayTool::EyedropperWb => Some((tr.t("hud-tool-wb-eyedropper"), tr.t("hud-hint-wb-eyedropper"))),
        OverlayTool::EyedropperColorRange => {
            Some((tr.t("hud-tool-color-range"), tr.t("hud-hint-color-range")))
        }
        OverlayTool::EyedropperLuminanceRange => {
            Some((tr.t("hud-tool-luma-range"), tr.t("hud-hint-luma-range")))
        }
        OverlayTool::EyedropperSkinTone => Some((tr.t("hud-tool-skin-tone"), tr.t("hud-hint-skin-tone"))),
    }
}

pub(super) struct ActiveToolHudLayout {
    pub(super) rect: Rect,
    pub(super) show_hint: bool,
    pub(super) title_font: FontId,
    pub(super) hint_font: FontId,
}

pub(super) fn layout_active_tool_hud(
    ui: &Ui,
    photo_rect: Rect,
    tool_name: &str,
    hint: &str,
    done_label: &str,
) -> Option<ActiveToolHudLayout> {
    let max_pill_w = (photo_rect.width() - 28.0).max(0.0);
    if max_pill_w < 110.0 {
        return None;
    }
    let title_font = FontId::new(11.5, semibold());
    let hint_font = FontId::new(11.0, FontFamily::Proportional);
    let done_font = FontId::new(10.5, semibold());

    let title_w = ui
        .painter()
        .layout_no_wrap(tool_name.to_owned(), title_font.clone(), Color32::WHITE)
        .size()
        .x;
    let hint_w = ui
        .painter()
        .layout_no_wrap(hint.to_owned(), hint_font.clone(), Color32::WHITE)
        .size()
        .x;
    let done_w = ui
        .painter()
        .layout_no_wrap(done_label.to_owned(), done_font, Color32::WHITE)
        .size()
        .x
        + 14.0;

    let pad_x = 22.0;
    let dot_and_gap = 6.0 + 6.0;
    let sep_and_gaps = 6.0 + 5.0 + 6.0;
    let gap = 6.0;
    let full_w = pad_x + dot_and_gap + title_w + sep_and_gaps + hint_w + gap + done_w;
    let compact_w = pad_x + dot_and_gap + title_w + gap + done_w;
    let show_hint = full_w <= max_pill_w;
    let pill_w = if show_hint { full_w } else { compact_w }.min(max_pill_w);
    let pill_h = 34.0;
    let center_y = (photo_rect.max.y - 14.0 - pill_h * 0.5).max(photo_rect.min.y + 44.0);
    let rect = Rect::from_center_size(Pos2::new(photo_rect.center().x, center_y), Vec2::new(pill_w, pill_h));
    Some(ActiveToolHudLayout { rect, show_hint, title_font, hint_font })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_active_tool_hud(
    ui: &mut Ui,
    photo_rect: Rect,
    layout: &ActiveToolHudLayout,
    tool_name: &str,
    hint: &str,
    done_label: &str,
    st: &mut WindowUi,
    f: &Frame<'_>,
    out: &mut Output,
) {
    let is_light = crate::theme::surround_is_light(f.surround_bg);
    let glass_p = widgets::glass_ink_palette(f.palette, is_light);
    let hud_opacity = if st.bare_photo_judging { 0.25 } else { 1.0 };
    let pill_rect = layout.rect;

    let mut done_clicked = false;
    ui.scope_builder(UiBuilder::new().max_rect(pill_rect), |ui| {
        ui.set_clip_rect(photo_rect);

        // Absorb pointer clicks on the pill background so canvas tools underneath never fire.
        let _bg = ui.interact(
            pill_rect,
            ui.make_persistent_id(("overlay-active-tool-hud-bg", st.overlay_tool as u8)),
            Sense::click(),
        );

        // Apply `hud_opacity` once to the glass/solid-fallback pill BEFORE `ui.multiply_opacity`,
        // otherwise solid fallback (Liquid Glass off / Reduce Transparency on) multiplies twice
        // (`0.25 * 0.25 = 6.25%` alpha).
        paint_overlay_glass_pill(ui, out, pill_rect, is_light, hud_opacity);

        ui.multiply_opacity(hud_opacity);

        let inner = pill_rect.shrink2(Vec2::new(11.0, 2.0));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                // Subtle active-tool accent indicator dot.
                let (dot_r, _) = ui.allocate_exact_size(Vec2::new(6.0, 14.0), Sense::hover());
                ui.painter().circle_filled(dot_r.center(), 3.0, glass_p.accent);

                ui.label(RichText::new(tool_name).font(layout.title_font.clone()).color(glass_p.text));

                if layout.show_hint {
                    let (sep_r, _) = ui.allocate_exact_size(Vec2::new(5.0, 14.0), Sense::hover());
                    ui.painter().vline(sep_r.center().x, sep_r.y_range(), Stroke::new(1.0, glass_p.hairline));
                    ui.label(RichText::new(hint).font(layout.hint_font.clone()).color(glass_p.secondary));
                }

                if overlay_pill_button(ui, &glass_p, done_label, true).clicked() {
                    done_clicked = true;
                }
            },
        );
    });

    if done_clicked {
        dismiss_overlay_tool(st, out);
    }
}


// ---- Geometry & UI micro helpers -------------------------------------------------

pub(super) fn overlay_pill_button(ui: &mut Ui, p: &Palette, label: &str, primary: bool) -> egui::Response {
    let font = FontId::new(10.5, semibold());
    let fg = if primary { Color32::WHITE } else { p.text };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 14.0, 20.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if primary {
            p.accent
        } else if resp.hovered() {
            p.hover
        } else {
            p.pill_bg
        };
        ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
        if !primary {
            ui.painter().rect_stroke(rect, CornerRadius::same(10), Stroke::new(1.0, p.pill_stroke), StrokeKind::Inside);
        }
        let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, fg);
    }
    resp
}

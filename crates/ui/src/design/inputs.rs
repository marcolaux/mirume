use egui::{
    Align, Color32, CornerRadius, Key, Layout, Modifiers, Pos2, Rect, Response, RichText, Sense, Shape, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};

use super::tokens::{Radius, Type, blend_over_opaque, card_fill, mix_color};
use crate::icons::{self, Icon};
use crate::state::SurroundBg;
use crate::theme::{self, Palette, lerp_color};

// ============================================================================
// 4. Native macOS Toggle Switch & Segmented Control
// ============================================================================

/// Native macOS-style 34 × 19 pt animated pill toggle switch.
/// Returns `true` when `*on` changed.
pub fn toggle_switch(ui: &mut Ui, p: &Palette, on: &mut bool) -> Response {
    let size = Vec2::new(34.0, 19.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let reduce_motion = theme::is_reduce_motion(ui.ctx());
        let t = theme::anim_bool(ui.ctx(), resp.id.with("sw"), *on, 0.14, reduce_motion);
        let hov = theme::anim_bool(ui.ctx(), resp.id.with("sw_hov"), resp.hovered(), 0.09, reduce_motion);
        let radius = CornerRadius::same((size.y * 0.5).round() as u8);

        let off_track = if p.dark {
            Color32::from_rgb(0x42, 0x42, 0x48)
        } else {
            Color32::from_rgb(0xd0, 0xd0, 0xd6)
        };
        let off_hover = if p.dark {
            Color32::from_rgb(0x4d, 0x4d, 0x54)
        } else {
            Color32::from_rgb(0xc3, 0xc3, 0xca)
        };
        let on_hover = blend_over_opaque(p.accent, Color32::WHITE, 0.08);
        let track_col = mix_color(mix_color(off_track, off_hover, hov), mix_color(p.accent, on_hover, hov), t);

        ui.painter().rect_filled(rect, radius, track_col);
        let rim = if p.dark {
            Color32::from_white_alpha(20)
        } else {
            Color32::from_black_alpha(18)
        };
        ui.painter().rect_stroke(rect, radius, Stroke::new(0.75, rim), StrokeKind::Inside);

        // Crisp circular white thumb with subtle drop shadow.
        let pad = 2.0;
        let thumb_r = (size.y * 0.5) - pad;
        let x_off = rect.left() + pad + thumb_r;
        let x_on = rect.right() - pad - thumb_r;
        let cx = x_off + (x_on - x_off) * t;
        let center = Pos2::new(cx, rect.center().y);

        ui.painter()
            .circle_filled(center + Vec2::new(0.0, 0.75), thumb_r, Color32::from_black_alpha(52));
        ui.painter().circle_filled(center, thumb_r, Color32::WHITE);
    }
    resp
}

/// Native macOS-style sliding segmented control. Returns `true` when `*current` changed.
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    current: &mut T,
    items: &[(T, &str)],
) -> bool {
    if items.is_empty() {
        return false;
    }
    let outer_pad = 2.5;
    let seg_h = 21.0;
    let total_h = seg_h + outer_pad * 2.0;
    let seg_gap = 2.0;

    let mut widths = Vec::with_capacity(items.len());
    let mut galleys = Vec::with_capacity(items.len());
    for &(val, label) in items {
        let selected = *current == val;
        let measure = ui
            .painter()
            .layout_no_wrap(label.to_owned(), Type::control_semibold(), Color32::PLACEHOLDER)
            .size()
            .x;
        let font = if selected { Type::control_semibold() } else { Type::control() };
        let g = ui.painter().layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
        widths.push((measure + 20.0).max(52.0));
        galleys.push(g);
    }

    let total_w = outer_pad * 2.0 + widths.iter().sum::<f32>() + seg_gap * (items.len().saturating_sub(1) as f32);
    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());
    let base_id = ui.make_persistent_id(id_salt);
    let outer_r = CornerRadius::same(7);
    let seg_r = CornerRadius::same(5);

    let mut seg_rects = Vec::with_capacity(items.len());
    let mut hovered = Vec::with_capacity(items.len());
    let mut changed = false;
    let mut x = outer_rect.left() + outer_pad;
    for (idx, (&(val, _), &w)) in items.iter().zip(widths.iter()).enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, outer_rect.top() + outer_pad), Vec2::new(w, seg_h));
        let resp = ui.interact(r, base_id.with(("seg", idx)), Sense::click());
        if resp.clicked() && *current != val {
            *current = val;
            changed = true;
        }
        seg_rects.push(r);
        hovered.push(resp.hovered());
        x += w + seg_gap;
    }

    let sel_idx = items.iter().position(|&(v, _)| *current == v).unwrap_or(0);
    let reduce_motion = theme::is_reduce_motion(ui.ctx());
    let slide = if reduce_motion {
        sel_idx as f32
    } else {
        ui.ctx().animate_value_with_time(base_id.with("slide"), sel_idx as f32, 0.14)
    };

    if ui.is_rect_visible(outer_rect) {
        let track = if p.dark {
            Color32::from_rgb(0x1b, 0x1b, 0x1e)
        } else {
            Color32::from_rgb(0xe6, 0xe6, 0xeb)
        };
        let track_rim = if p.dark {
            Color32::from_rgb(0x32, 0x32, 0x38)
        } else {
            Color32::from_rgb(0xd4, 0xd4, 0xdc)
        };
        ui.painter().rect_filled(outer_rect, outer_r, track);
        ui.painter().rect_stroke(outer_rect, outer_r, Stroke::new(1.0, track_rim), StrokeKind::Inside);

        let max_idx = seg_rects.len().saturating_sub(1);
        let c = slide.clamp(0.0, max_idx as f32);
        let lo = (c.floor() as usize).min(max_idx);
        let hi = (lo + 1).min(max_idx);
        let frac = c - lo as f32;
        let thumb_rect = Rect::from_min_max(
            Pos2::new(
                seg_rects[lo].min.x + (seg_rects[hi].min.x - seg_rects[lo].min.x) * frac,
                outer_rect.top() + outer_pad,
            ),
            Pos2::new(
                seg_rects[lo].max.x + (seg_rects[hi].max.x - seg_rects[lo].max.x) * frac,
                outer_rect.top() + outer_pad + seg_h,
            ),
        );
        let thumb_fill = if p.dark { Color32::from_rgb(0x46, 0x46, 0x4d) } else { Color32::WHITE };
        let thumb_rim = if p.dark {
            Color32::from_white_alpha(26)
        } else {
            Color32::from_black_alpha(18)
        };
        ui.painter().rect_filled(thumb_rect, seg_r, thumb_fill);
        ui.painter().rect_stroke(thumb_rect, seg_r, Stroke::new(1.0, thumb_rim), StrokeKind::Inside);

        for (idx, (g, &sr)) in galleys.into_iter().zip(seg_rects.iter()).enumerate() {
            let sel_t = (1.0 - (slide - idx as f32).abs()).clamp(0.0, 1.0);
            let fg = mix_color(if hovered[idx] { p.text } else { p.secondary }, p.text, sel_t);
            let pos = Pos2::new(sr.center().x - g.size().x * 0.5, sr.center().y - g.size().y * 0.5);
            ui.painter().galley(pos, g, fg);
        }
    }

    changed
}


// ============================================================================
// 8. Viewer Surround Swatch Picker
// ============================================================================

/// Refined 5-grey viewer surround swatch selector with active name caption.
pub fn surround_swatch_picker(
    ui: &mut Ui,
    p: &Palette,
    selection: &mut SurroundBg,
    label_for: impl Fn(SurroundBg) -> String,
) {
    ui.vertical(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for bg in SurroundBg::ALL.iter().rev().copied() {
                let v = bg.srgb_u8();
                let swatch = Color32::from_rgb(v, v, v);
                let selected = *selection == bg;
                let (outer, resp) = ui.allocate_exact_size(Vec2::new(34.0, 24.0), Sense::click());
                if resp.clicked() {
                    *selection = bg;
                }
                if ui.is_rect_visible(outer) {
                    if selected {
                        ui.painter().rect_stroke(
                            outer,
                            CornerRadius::same(6),
                            Stroke::new(2.0, p.accent),
                            StrokeKind::Inside,
                        );
                    }
                    let tile = outer.shrink(3.0);
                    let r = CornerRadius::same(4);
                    ui.painter().rect_filled(tile, r, swatch);
                    let rim = if resp.hovered() && !selected {
                        p.text.gamma_multiply(0.55)
                    } else if p.dark {
                        Color32::from_white_alpha(36)
                    } else {
                        Color32::from_black_alpha(36)
                    };
                    ui.painter().rect_stroke(tile, r, Stroke::new(1.0, rim), StrokeKind::Inside);
                }
                let _ = resp.on_hover_text(label_for(bg));
            }
        });
        ui.add_space(2.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(label_for(*selection)).font(Type::caption()).color(p.secondary));
        });
    });
}


// ============================================================================
// 10. Reusable TextField, SearchField & InlineTextSubmitRow
// ============================================================================

/// Configuration for [`text_field_with_config`].
#[derive(Clone, Copy, Debug)]
pub struct TextFieldConfig<'a> {
    pub hint: &'a str,
    pub width: f32,
    pub password: bool,
    pub clearable: bool,
    pub enabled: bool,
    pub explicit_id: Option<egui::Id>,
}

impl<'a> TextFieldConfig<'a> {
    pub const fn new(hint: &'a str, width: f32) -> Self {
        Self {
            hint,
            width,
            password: false,
            clearable: false,
            enabled: true,
            explicit_id: None,
        }
    }

    pub const fn password(mut self, password: bool) -> Self {
        self.password = password;
        self
    }

    pub const fn clearable(mut self, clearable: bool) -> Self {
        self.clearable = clearable;
        self
    }

    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub const fn id(mut self, id: egui::Id) -> Self {
        self.explicit_id = Some(id);
        self
    }
}

/// Output of [`text_field`] / [`text_field_with_config`].
#[derive(Debug)]
pub struct TextFieldOut {
    pub response: Response,
    pub changed: bool,
    pub submitted: bool,
    pub cleared: bool,
    pub escaped: bool,
}

/// Uniform macOS single-line text field with subtle rounded well and animated focus ring.
pub fn text_field(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    hint: &str,
    width: f32,
) -> TextFieldOut {
    text_field_with_config(ui, p, id_salt, text, TextFieldConfig::new(hint, width))
}

/// Uniform macOS single-line text field with full configuration (password,
/// clearable `×` button, `Esc`-to-clear, `Enter`-to-submit, disabled state,
/// and explicit focus ID).
pub fn text_field_with_config(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    cfg: TextFieldConfig<'_>,
) -> TextFieldOut {
    let base_id = ui.make_persistent_id(id_salt);
    let edit_id = cfg.explicit_id.unwrap_or_else(|| base_id.with("edit"));
    let height = 24.0;
    let width = cfg.width.max(48.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());

    let show_clear = cfg.clearable && cfg.enabled && !text.is_empty();
    let right_pad = if show_clear { 22.0 } else { 7.0 };
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 7.0, rect.top() + 2.0),
        Pos2::new((rect.right() - right_pad).max(rect.left() + 18.0), rect.bottom() - 2.0),
    );

    let outer_ring_idx = ui.painter().add(Shape::Noop);
    let bg_idx = ui.painter().add(Shape::Noop);
    let stroke_idx = ui.painter().add(Shape::Noop);

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add_enabled(
                    cfg.enabled,
                    egui::TextEdit::singleline(text)
                        .id(edit_id)
                        .password(cfg.password)
                        .frame(egui::Frame::NONE)
                        .font(Type::control())
                        .hint_text(RichText::new(cfg.hint).font(Type::control()).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let mut changed = edit_resp.changed();
    let mut cleared = false;
    let mut escaped = false;
    let mut clear_clicked = false;

    if show_clear {
        let clear_rect = Rect::from_center_size(Pos2::new(rect.right() - 11.0, rect.center().y), Vec2::splat(16.0));
        let clear_resp = ui.interact(clear_rect, base_id.with("clear"), Sense::click());
        let reduce_motion = theme::is_reduce_motion(ui.ctx());
        let hov = theme::anim_bool(ui.ctx(), clear_resp.id.with("hov"), clear_resp.hovered(), 0.10, reduce_motion);
        if hov > 0.01 {
            ui.painter()
                .circle_filled(clear_rect.center(), 7.0, p.hover.gamma_multiply(hov));
        }
        let fg = if clear_resp.hovered() { p.text } else { p.secondary };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(clear_rect.center(), Vec2::splat(9.0)),
            Icon::Close,
            fg,
        );
        if clear_resp.clicked() {
            text.clear();
            changed = true;
            cleared = true;
            clear_clicked = true;
            edit_resp.request_focus();
        }
    }

    // Clicking padding inside the well focuses the text input.
    if cfg.enabled
        && !clear_clicked
        && ui.ctx().input(|i| {
            i.pointer.primary_pressed() && i.pointer.press_origin().is_some_and(|pos| rect.contains(pos))
        })
    {
        edit_resp.request_focus();
    }

    let had_focus = edit_resp.has_focus() || edit_resp.lost_focus();
    let submitted = cfg.enabled && had_focus && ui.ctx().input(|i| i.key_pressed(Key::Enter));
    if cfg.enabled && cfg.clearable && had_focus && ui.ctx().input(|i| i.key_pressed(Key::Escape)) {
        ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if text.is_empty() {
            edit_resp.surrender_focus();
            escaped = true;
        } else {
            text.clear();
            changed = true;
            cleared = true;
            edit_resp.request_focus();
        }
    }

    let focused = cfg.enabled && edit_resp.has_focus();
    let reduce_motion = theme::is_reduce_motion(ui.ctx());
    let focus_t = theme::anim_bool(ui.ctx(), base_id.with("focus"), focused, 0.11, reduce_motion);

    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(Radius::CONTROL);
        let fill = if !cfg.enabled {
            blend_over_opaque(
                card_fill(p),
                if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::from_rgb(0xf4, 0xf4, 0xf7) },
                0.55,
            )
        } else if p.dark {
            Color32::from_rgb(0x1b, 0x1b, 0x1e)
        } else {
            Color32::WHITE
        };
        let rest_border = if p.dark {
            Color32::from_rgb(0x3a, 0x3a, 0x42)
        } else {
            Color32::from_rgb(0xd4, 0xd4, 0xdc)
        };
        let border_col = lerp_color(rest_border, p.accent.gamma_multiply(0.90), focus_t);
        if focus_t > 0.01 {
            ui.painter().set(
                outer_ring_idx,
                Shape::rect_stroke(
                    rect.expand(1.5),
                    CornerRadius::same(Radius::CONTROL + 1),
                    Stroke::new(2.0, p.accent.gamma_multiply(0.24 * focus_t)),
                    StrokeKind::Inside,
                ),
            );
        }
        ui.painter().set(bg_idx, Shape::rect_filled(rect, radius, fill));
        ui.painter().set(
            stroke_idx,
            Shape::rect_stroke(
                rect,
                radius,
                Stroke::new(if focus_t > 0.5 { 1.25 } else { 1.0 }, border_col),
                StrokeKind::Inside,
            ),
        );
    }

    TextFieldOut {
        response: edit_resp,
        changed,
        submitted,
        cleared,
        escaped,
    }
}

/// Output of [`search_field`].
#[derive(Debug)]
pub struct SearchFieldOut {
    pub response: Response,
    pub rect: Rect,
    pub changed: bool,
    pub cleared: bool,
    pub submitted: bool,
    /// `true` when `↓`, `Enter`, or a second `Esc` (on an already-empty field)
    /// requests handing keyboard focus to the associated list or grid.
    pub handoff_focus: bool,
}

/// Reusable macOS rounded search field with leading magnifying glass, uniform
/// focus ring, clear `×` button when non-empty, `Esc`-to-clear (first `Esc`
/// clears text while keeping focus; second `Esc` blurs and sets `handoff_focus`),
/// `Enter`-to-submit, and `↓`-to-list focus handoff.
pub fn search_field(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    hint: &str,
    width: f32,
    request_focus: bool,
) -> SearchFieldOut {
    let base_id = ui.make_persistent_id(id_salt);
    let edit_id = base_id.with("edit");
    let h = 25.0;
    let w = width.max(60.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());

    let has_text = !text.is_empty();
    let right_pad = if has_text { 22.0 } else { 8.0 };
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 24.0, rect.top() + 2.0),
        Pos2::new((rect.right() - right_pad).max(rect.left() + 30.0), rect.bottom() - 2.0),
    );

    let outer_ring_idx = ui.painter().add(Shape::Noop);
    let bg_idx = ui.painter().add(Shape::Noop);
    let stroke_idx = ui.painter().add(Shape::Noop);

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(text)
                        .id(edit_id)
                        .frame(egui::Frame::NONE)
                        .font(Type::control())
                        .hint_text(RichText::new(hint).font(Type::control()).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    let mut changed = edit_resp.changed();
    let mut cleared = false;
    let mut submitted = false;
    let mut handoff_focus = false;
    let mut clear_clicked = false;

    if has_text {
        let clear_rect = Rect::from_center_size(Pos2::new(rect.right() - 11.0, rect.center().y), Vec2::splat(16.0));
        let clear_resp = ui.interact(clear_rect, base_id.with("clear"), Sense::click());
        let reduce_motion = theme::is_reduce_motion(ui.ctx());
        let clear_hov = theme::anim_bool(ui.ctx(), clear_resp.id.with("hov"), clear_resp.hovered(), 0.10, reduce_motion);
        if clear_hov > 0.01 {
            ui.painter()
                .circle_filled(clear_rect.center(), 7.0, p.hover.gamma_multiply(clear_hov));
        }
        let fg = if clear_resp.hovered() { p.text } else { p.secondary };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(clear_rect.center(), Vec2::splat(9.0)),
            Icon::Close,
            fg,
        );
        if clear_resp.clicked() {
            text.clear();
            changed = true;
            cleared = true;
            clear_clicked = true;
            edit_resp.request_focus();
        }
    }

    if request_focus
        || (!clear_clicked
            && ui.ctx().input(|i| {
                i.pointer.primary_pressed() && i.pointer.press_origin().is_some_and(|pos| rect.contains(pos))
            }))
    {
        edit_resp.request_focus();
    }

    // macOS search-field keyboard rules:
    // - First Esc clears non-empty text and keeps focus.
    // - Second Esc (on empty text) blurs and hands focus to the list.
    // - ↓ or Enter blurs and hands focus to the list.
    let had_focus = edit_resp.has_focus() || edit_resp.lost_focus();
    let (esc, down, enter) = ui.ctx().input(|i| {
        (
            i.key_pressed(Key::Escape),
            i.key_pressed(Key::ArrowDown),
            i.key_pressed(Key::Enter),
        )
    });
    if had_focus && esc {
        ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if text.is_empty() {
            edit_resp.surrender_focus();
            handoff_focus = true;
        } else {
            text.clear();
            changed = true;
            cleared = true;
            edit_resp.request_focus();
        }
    } else if had_focus && down {
        edit_resp.surrender_focus();
        handoff_focus = true;
    } else if had_focus && enter {
        edit_resp.surrender_focus();
        submitted = true;
        handoff_focus = true;
    }

    let focused = edit_resp.has_focus();
    let reduce_motion = theme::is_reduce_motion(ui.ctx());
    let focus_t = theme::anim_bool(ui.ctx(), base_id.with("focus"), focused, 0.12, reduce_motion);

    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(11);
        let fill = if p.dark {
            Color32::from_white_alpha(15)
        } else {
            Color32::from_black_alpha(11)
        };
        let rest_border = if p.dark {
            Color32::from_white_alpha(18)
        } else {
            Color32::from_black_alpha(18)
        };
        let border = lerp_color(rest_border, p.accent.gamma_multiply(0.88), focus_t);
        if focus_t > 0.01 {
            ui.painter().set(
                outer_ring_idx,
                Shape::rect_stroke(
                    rect.expand(1.5),
                    CornerRadius::same(12),
                    Stroke::new(2.0, p.accent.gamma_multiply(0.24 * focus_t)),
                    StrokeKind::Inside,
                ),
            );
        }
        ui.painter().set(bg_idx, Shape::rect_filled(rect, radius, fill));
        ui.painter().set(
            stroke_idx,
            Shape::rect_stroke(
                rect,
                radius,
                Stroke::new(if focus_t > 0.5 { 1.25 } else { 1.0 }, border),
                StrokeKind::Inside,
            ),
        );

        let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + 13.0, rect.center().y), Vec2::splat(12.0));
        let icon_color = lerp_color(p.secondary.gamma_multiply(0.90), p.accent, focus_t);
        icons::paint(ui.painter(), icon_rect, Icon::Search, icon_color);
    }

    SearchFieldOut {
        response: edit_resp,
        rect,
        changed,
        cleared,
        submitted,
        handoff_focus,
    }
}

/// Outcome of [`inline_text_submit_row`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineSubmitOutcome {
    Pending,
    Submitted,
    Cancelled,
}

/// Compact 26 pt inline text entry row with uniform macOS focus ring,
/// trailing `Icon::Check` confirm button, `Enter`-to-submit, and `Esc`-to-cancel.
#[allow(clippy::too_many_arguments)]
pub fn inline_text_submit_row(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    draft: &mut String,
    hint: &str,
    indent: f32,
    request_focus: bool,
) -> InlineSubmitOutcome {
    let base_id = ui.make_persistent_id(id_salt);
    let w = ui.available_width().max(80.0);
    let h = 26.0;
    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let rect = Rect::from_min_max(
        Pos2::new((full_rect.left() + indent).min(full_rect.right() - 40.0), full_rect.top()),
        full_rect.max,
    );
    let radius = CornerRadius::same(Radius::CONTROL);
    let fill = if p.dark { Color32::from_rgb(0x1b, 0x1b, 0x1e) } else { Color32::WHITE };

    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.2, p.accent.gamma_multiply(0.80)),
        StrokeKind::Inside,
    );

    let confirm_rect = Rect::from_min_size(Pos2::new(rect.right() - 24.0, rect.top() + 2.0), Vec2::new(22.0, 22.0));
    let input_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 8.0, rect.top() + 2.0),
        Pos2::new((confirm_rect.left() - 2.0).max(rect.left() + 24.0), rect.bottom() - 2.0),
    );

    let edit_resp = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(input_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(draft)
                        .id(base_id.with("input"))
                        .frame(egui::Frame::NONE)
                        .font(Type::control())
                        .hint_text(RichText::new(hint).font(Type::control()).color(p.tertiary))
                        .desired_width(input_rect.width()),
                )
            },
        )
        .inner;

    if request_focus {
        edit_resp.request_focus();
    }

    let can_submit = !draft.trim().is_empty();
    let confirm_resp = ui.interact(confirm_rect, base_id.with("ok"), Sense::click());
    if confirm_resp.hovered() && can_submit {
        ui.painter()
            .rect_filled(confirm_rect, CornerRadius::same(Radius::MICRO), p.accent.gamma_multiply(0.22));
    }
    let check_color = if can_submit { p.accent } else { p.tertiary };
    icons::paint(
        ui.painter(),
        Rect::from_center_size(confirm_rect.center(), Vec2::splat(11.0)),
        Icon::Check,
        check_color,
    );

    let had_focus = edit_resp.has_focus() || edit_resp.lost_focus();
    let enter_pressed = had_focus && ui.ctx().input(|i| i.key_pressed(Key::Enter));
    let escape_pressed = had_focus && ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));

    if (enter_pressed || confirm_resp.clicked()) && can_submit {
        InlineSubmitOutcome::Submitted
    } else if escape_pressed {
        InlineSubmitOutcome::Cancelled
    } else {
        InlineSubmitOutcome::Pending
    }
}


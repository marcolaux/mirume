use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Margin, Modifiers, Order, RichText, Stroke, Ui, Vec2,
};

use super::buttons::{button_destructive, button_primary};
use super::tokens::{Radius, Type, card_stroke};
use crate::theme::{self, Palette, semibold};

// ============================================================================
// 9. ModalSheetFrame & HIG-Safe ConfirmDestructiveSheet
// ============================================================================

/// Duration of the sheet fade/slide-in, in seconds.
const SHEET_ANIM_SECS: f64 = 0.18;
/// Distance below the top edge of the window where a modal sheet attaches.
const SHEET_TOP_INSET: f32 = 40.0;
/// Vertical slide distance during the entrance animation.
const SHEET_SLIDE: f32 = 14.0;

/// Configuration for [`modal_sheet_frame`].
#[derive(Clone, Copy, Debug)]
pub struct ModalSheetConfig<'a> {
    pub key: &'static str,
    /// Heading drawn inside the sheet body when `Some` (15 pt semibold).
    pub title: Option<&'a str>,
    pub width: f32,
    pub default_height: Option<f32>,
    pub resizable: bool,
    pub allow_escape: bool,
    pub fill: Option<Color32>,
    pub inner_margin: Option<Margin>,
}

impl<'a> ModalSheetConfig<'a> {
    /// Fixed-width non-resizable sheet attached top-center.
    pub const fn fixed(key: &'static str, title: Option<&'a str>, width: f32) -> Self {
        Self {
            key,
            title,
            width,
            default_height: None,
            resizable: false,
            allow_escape: true,
            fill: None,
            inner_margin: None,
        }
    }

    /// Fixed-width and fixed-height sheet (e.g. Settings sheet or Shortcuts sheet).
    pub const fn fixed_size(key: &'static str, title: Option<&'a str>, width: f32, height: f32) -> Self {
        Self {
            key,
            title,
            width,
            default_height: Some(height),
            resizable: false,
            allow_escape: true,
            fill: None,
            inner_margin: None,
        }
    }

    /// Resizable sheet with a default width and height.
    pub const fn resizable(key: &'static str, title: Option<&'a str>, width: f32, height: f32) -> Self {
        Self {
            key,
            title,
            width,
            default_height: Some(height),
            resizable: true,
            allow_escape: true,
            fill: None,
            inner_margin: None,
        }
    }

    pub const fn with_allow_escape(mut self, allow: bool) -> Self {
        self.allow_escape = allow;
        self
    }

    pub const fn with_fill(mut self, fill: Color32) -> Self {
        self.fill = Some(fill);
        self
    }

    pub const fn with_inner_margin(mut self, margin: Margin) -> Self {
        self.inner_margin = Some(margin);
        self
    }
}

/// Per-frame handle passed into a [`modal_sheet_frame`] body closure.
#[derive(Clone, Copy, Debug)]
pub struct ModalSheetHandle {
    /// Eased entrance progress (`0.0..=1.0`, always `1.0` when `reduce_motion` is active).
    pub opacity: f32,
    /// `true` on the first frame the sheet opens (use with [`Self::focus_first`]).
    pub first_frame: bool,
}

impl ModalSheetHandle {
    /// Requests keyboard focus for `id` on the first frame the sheet appears.
    pub fn focus_first(self, ui: &Ui, id: egui::Id) {
        if self.first_frame {
            ui.memory_mut(|m| m.request_focus(id));
        }
    }
}

/// Outcome returned by [`modal_sheet_frame`].
#[derive(Debug)]
pub struct ModalSheetOutcome<R> {
    pub inner: Option<R>,
    /// `true` when `Escape` dismissed the sheet (no popup open and `allow_escape == true`).
    pub dismissed: bool,
}

/// Renders a macOS-style modal sheet with animated dimming scrim, modal focus
/// trap (`set_modal_layer`), `Escape` dismissal, opaque elevated card styling,
/// and full `reduce_motion` / `reduce_transparency` awareness.
pub fn modal_sheet_frame<R>(
    ctx: &egui::Context,
    p: &Palette,
    cfg: ModalSheetConfig<'_>,
    body: impl FnOnce(&mut Ui, ModalSheetHandle) -> R,
) -> ModalSheetOutcome<R> {
    let fx_id = egui::Id::unique(("mirume-sheet-fx", cfg.key));
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let (start, last) = ctx.data(|d| d.get_temp::<(f64, u64)>(fx_id)).unwrap_or((now, 0));
    let first_frame = last == 0 || last.saturating_add(1) < pass;
    let start = if first_frame { now } else { start };
    ctx.data_mut(|d| d.insert_temp(fx_id, (start, pass)));

    let reduce_motion = theme::is_reduce_motion(ctx);
    let reduce_transparency = theme::is_reduce_transparency(ctx);
    let raw = if reduce_motion {
        1.0
    } else {
        ((now - start) / SHEET_ANIM_SECS).clamp(0.0, 1.0) as f32
    };
    if raw < 1.0 {
        ctx.request_repaint();
    }
    let t = egui::emath::easing::cubic_out(raw);
    // Start visible immediately on frame 1 (15% -> 100%) so opening feels crisp
    // with zero blank flash frame and egui never culls first-frame shapes.
    let vis_t = if reduce_motion { 1.0 } else { 0.15 + 0.85 * t };

    // Dimming scrim over the owning window (higher contrast when Reduce Transparency is active).
    let base_scrim = if reduce_transparency {
        if p.dark { 155.0 } else { 96.0 }
    } else if p.dark {
        120.0
    } else {
        70.0
    };
    let scrim_alpha = (base_scrim * vis_t).round().clamp(0.0, 255.0) as u8;
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique((cfg.key, "scrim")))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(scrim_alpha));
        });

    if first_frame {
        // Any focused field behind the sheet (e.g. search bar) surrenders focus immediately.
        ctx.memory_mut(|m| {
            if let Some(focused) = m.focused() {
                m.surrender_focus(focused);
            }
        });
    }

    let dismissed = cfg.allow_escape
        && !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));

    let win_id = egui::Id::unique(("mirume-sheet", cfg.key));
    ctx.memory_mut(|m| m.set_modal_layer(egui::LayerId::new(Order::Foreground, win_id)));

    let style = ctx.global_style();
    let frame = egui::Frame::window(&style)
        .fill(cfg.fill.unwrap_or(p.surface_elevated))
        .stroke(Stroke::new(
            1.0,
            if reduce_transparency { card_stroke(p) } else { p.pill_stroke },
        ))
        .corner_radius(CornerRadius::same(Radius::SHEET + 2))
        .inner_margin(cfg.inner_margin.unwrap_or_else(|| Margin::same(20)))
        .multiply_with_opacity(vis_t);

    let slide_y = if reduce_motion { 0.0 } else { (1.0 - t) * SHEET_SLIDE };
    let mut win = egui::Window::new(cfg.title.unwrap_or(cfg.key).to_owned())
        .id(win_id)
        .order(Order::Foreground)
        .title_bar(false)
        .collapsible(false)
        .resizable(cfg.resizable)
        .anchor(Align2::CENTER_TOP, [0.0, SHEET_TOP_INSET - slide_y])
        .frame(frame);

    win = match (cfg.resizable, cfg.default_height) {
        (true, Some(h)) => win.default_size([cfg.width, h]),
        (true, None) => win.default_width(cfg.width),
        (false, Some(h)) => win.fixed_size([cfg.width, h]),
        (false, None) => win.fixed_size([cfg.width, 0.0]),
    };

    let handle = ModalSheetHandle { opacity: vis_t, first_frame };
    let resp = win.show(ctx, |ui| {
        ui.set_opacity(vis_t);
        if let Some(title) = cfg.title {
            ui.label(RichText::new(title).font(FontId::new(15.0, semibold())).color(p.text));
            ui.add_space(12.0);
        }
        body(ui, handle)
    });

    ModalSheetOutcome {
        inner: resp.and_then(|r| r.inner),
        dismissed,
    }
}

/// Outcome of [`confirm_destructive_sheet`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmOutcome {
    Pending,
    Confirmed,
    Cancelled,
}

/// Minimum time (seconds) a destructive confirmation sheet must remain open
/// before `⌘⌫` is armed, preventing key-hold / double-tap auto-confirmation.
const CONFIRM_CMD_BACKSPACE_ARM_SECS: f64 = 0.25;

/// True iff ONLY the primary Command modifier is pressed (no Shift, Alt, or
/// macOS Control), accepting both synthetic `Modifiers::COMMAND` and platform
/// `mac_cmd` / `ctrl` event flags.
fn is_exact_command_only(m: Modifiers) -> bool {
    let has_cmd = m.command || m.mac_cmd;
    let extra_ctrl = if cfg!(target_os = "macos") { m.ctrl } else { false };
    has_cmd && !m.shift && !m.alt && !extra_ctrl
}

/// Apple HIG–safe destructive confirmation modal sheet.
///
/// Enforces macOS destructive confirmation invariants everywhere:
/// - **Destructive button** (`ButtonVariant::Destructive`) is placed on the **LEFT**,
///   physically separated from the safe default button.
/// - **Cancel button** (`ButtonVariant::Primary`, accent-filled default) is placed in
///   the **RIGHTMOST** slot and **FIRST** in keyboard Tab focus order — the red
///   destructive action is NEVER in the rightmost, first-Tab, or Return/Enter slot.
/// - `Escape` cancels immediately.
/// - `Return` (`Enter`) cancels when no other widget has Tab focus (never destroys data).
/// - Non-repeat exact `⌘⌫` confirms only after the sheet has been open for ≥ 250 ms.
#[allow(clippy::too_many_arguments)]
pub fn confirm_destructive_sheet(
    ctx: &egui::Context,
    p: &Palette,
    key: &'static str,
    title: &str,
    body: &str,
    destructive_label: &str,
    cancel_label: &str,
) -> ConfirmOutcome {
    let now = ctx.input(|i| i.time);
    let frame_nr = ctx.cumulative_frame_nr();
    let arm_key = egui::Id::unique(("mirume-confirm-sheet-arm", key));
    let opened_at = ctx.data_mut(|d| {
        let prev = d.get_temp::<(f64, u64)>(arm_key);
        let opened = match prev {
            Some((t0, last_frame)) if frame_nr <= last_frame.saturating_add(1) && now >= t0 => t0,
            _ => now,
        };
        d.insert_temp(arm_key, (opened, frame_nr));
        opened
    });
    let cmd_backspace_armed = (now - opened_at) >= CONFIRM_CMD_BACKSPACE_ARM_SECS;

    let popup_open = egui::Popup::is_any_open(ctx);
    let enter_cancels = !popup_open
        && ctx.memory(|m| m.focused().is_none())
        && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    let cmd_backspace_confirms = !popup_open
        && !enter_cancels
        && cmd_backspace_armed
        && ctx.input_mut(|i| {
            if let Some(pos) = i.events.iter().position(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: Key::Backspace,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } if is_exact_command_only(*modifiers)
                )
            }) {
                i.events.remove(pos);
                true
            } else {
                false
            }
        });

    let mut clicked_confirm = false;
    let mut clicked_cancel = false;

    let outcome = modal_sheet_frame(
        ctx,
        p,
        ModalSheetConfig::fixed(key, None, 344.0),
        |ui, _handle| {
            ui.label(RichText::new(title).font(FontId::new(14.0, semibold())).color(p.text));
            if !body.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(body).font(Type::body()).color(p.secondary));
            }
            ui.add_space(16.0);
            let row_w = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(row_w, 26.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    // Safe Cancel button FIRST in Tab focus order and in the RIGHTMOST default HIG slot.
                    if button_primary(ui, p, cancel_label).clicked() {
                        clicked_cancel = true;
                    }
                    // Destructive action SECOND in Tab focus order and pushed to the LEFT edge per Apple HIG.
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if button_destructive(ui, p, destructive_label).clicked() {
                            clicked_confirm = true;
                        }
                    });
                },
            );
        },
    );

    let result = if outcome.dismissed || enter_cancels || clicked_cancel {
        ConfirmOutcome::Cancelled
    } else if clicked_confirm || cmd_backspace_confirms {
        ConfirmOutcome::Confirmed
    } else {
        ConfirmOutcome::Pending
    };
    if result != ConfirmOutcome::Pending {
        ctx.data_mut(|d| d.remove_temp::<(f64, u64)>(arm_key));
    }
    result
}


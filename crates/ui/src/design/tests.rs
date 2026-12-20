use egui::{Key, Modifiers, Pos2, Rect, Vec2};

use super::*;
use crate::theme::{self, Palette, SystemLook};


#[test]
fn blend_over_opaque_always_returns_full_alpha() {
    let dark = Palette::new(SystemLook { dark: true, accent: None });
    let light = Palette::new(SystemLook { dark: false, accent: None });
    for p in [&dark, &light] {
        for tone in [
            SemanticTone::Neutral,
            SemanticTone::Accent,
            SemanticTone::Success,
            SemanticTone::Warning,
            SemanticTone::Danger,
        ] {
            let c = notice_bar_fill(p, tone);
            assert_eq!(c.a(), 255, "notice_bar_fill must be strictly opaque");
            let b = notice_border_color(p, tone);
            assert_eq!(b.a(), 255, "notice_border_color must be strictly opaque");
        }
        assert_eq!(card_fill(p).a(), 255);
        assert_eq!(preferences_canvas(p).a(), 255);
    }
}

#[test]
fn confirm_destructive_sheet_blocks_repeat_and_premature_cmd_backspace_and_focuses_cancel_first() {
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
    let ctx = egui::Context::default();
    theme::apply(&ctx, &p);
    theme::set_reduce_motion(&ctx, true);

    let run_step = |time: f64, events: Vec<egui::Event>| -> ConfirmOutcome {
        let mut outcome = ConfirmOutcome::Pending;
        let raw = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, |ui| {
            outcome = confirm_destructive_sheet(
                ui.ctx(),
                &p,
                "test-arm-repeat-sheet",
                "Move to Bin?",
                "Original files are not deleted.",
                "Move to Bin",
                "Cancel",
            );
        });
        full.textures_delta.clear();
        outcome
    };

    // Frame 0 (t=0.00): sheet opens; immediate ⌘⌫ on same frame must NOT confirm.
    assert_eq!(
        run_step(
            0.0,
            vec![egui::Event::Key {
                key: Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }]
        ),
        ConfirmOutcome::Pending,
        "same-frame ⌘⌫ must not confirm immediately upon opening"
    );

    // Frame 1 (t=0.15 < 0.25): premature ⌘⌫ must NOT confirm.
    assert_eq!(
        run_step(
            0.15,
            vec![egui::Event::Key {
                key: Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }]
        ),
        ConfirmOutcome::Pending,
        "<250 ms ⌘⌫ must not confirm"
    );

    // Frame 2 (t=0.40 >= 0.25): auto-repeat `repeat: true` ⌘⌫ must NOT confirm.
    assert_eq!(
        run_step(
            0.40,
            vec![egui::Event::Key {
                key: Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: true,
                modifiers: Modifiers::COMMAND,
            }]
        ),
        ConfirmOutcome::Pending,
        "auto-repeat ⌘⌫ must never confirm destructive sheet"
    );

    // Frame 3 (t=0.45): extra modifier (⌘⇧⌫) must NOT confirm.
    assert_eq!(
        run_step(
            0.45,
            vec![egui::Event::Key {
                key: Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
            }]
        ),
        ConfirmOutcome::Pending,
        "⌘⇧⌫ must not confirm destructive sheet"
    );

    // Release Backspace before sending a fresh non-repeat ⌘⌫ press.
    assert_eq!(
        run_step(
            0.48,
            vec![egui::Event::Key {
                key: Key::Backspace,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }]
        ),
        ConfirmOutcome::Pending
    );

    // Frame 4 (t=0.50 >= 0.25): fresh non-repeat exact ⌘⌫ confirms!
    assert_eq!(
        run_step(
            0.50,
            vec![egui::Event::Key {
                key: Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }]
        ),
        ConfirmOutcome::Confirmed,
        "armed non-repeat exact ⌘⌫ must confirm"
    );

    // Focus order: Tab once focuses safe Cancel first, then Enter activates Cancel (never Destructive!).
    let ctx_tab = egui::Context::default();
    theme::apply(&ctx_tab, &p);
    theme::set_reduce_motion(&ctx_tab, true);
    let run_tab = |time: f64, events: Vec<egui::Event>| -> ConfirmOutcome {
        let mut outcome = ConfirmOutcome::Pending;
        let raw = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut full = ctx_tab.run_ui(raw, |ui| {
            outcome = confirm_destructive_sheet(
                ui.ctx(),
                &p,
                "test-tab-order-sheet",
                "Empty Bin?",
                "Cannot be undone.",
                "Empty Bin",
                "Cancel",
            );
        });
        full.textures_delta.clear();
        outcome
    };
    assert_eq!(run_tab(0.0, vec![]), ConfirmOutcome::Pending);
    assert_eq!(
        run_tab(
            0.10,
            vec![egui::Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]
        ),
        ConfirmOutcome::Pending
    );
    assert!(ctx_tab.memory(|m| m.focused().is_some()), "Tab must focus first button");
    assert_eq!(
        run_tab(
            0.20,
            vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]
        ),
        ConfirmOutcome::Cancelled,
        "First Tab stop must be safe Cancel, never Destructive"
    );
}

#[test]
fn inline_text_submit_row_unfocused_does_not_swallow_escape() {
    let p = Palette::new(SystemLook { dark: true, accent: None });
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0));
    let ctx = egui::Context::default();
    theme::apply(&ctx, &p);

    let mut draft = String::new();
    let mut outcome = InlineSubmitOutcome::Pending;
    let mut esc_still_available = false;
    let mut raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
    raw.events.push(egui::Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let mut full = ctx.run_ui(raw, |ui| {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            outcome = inline_text_submit_row(ui, &p, "unfocused-inline-row", &mut draft, "Name", 0.0, false);
            esc_still_available = ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        });
    });
    full.textures_delta.clear();
    assert_eq!(outcome, InlineSubmitOutcome::Pending, "unfocused inline row must not cancel on Esc");
    assert!(esc_still_available, "unfocused inline row must not swallow global Esc");
}

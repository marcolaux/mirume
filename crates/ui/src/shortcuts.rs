//! Keyboard shortcuts egui sees. On macOS the menu bar owns every shortcut
//! with a command/control/alt modifier (AppKit key equivalents), so bare keys
//! and Shift-only keys (like `⇧F`) arrive here; elsewhere this handles the
//! catalogue's modified shortcuts too. Bare keys, Shift-only keys, and the
//! session/window tab/export shortcuts never fire while a text field has focus.

use mirume_core::{CommandId, Key, catalog};

fn egui_key(key: Key) -> Option<egui::Key> {
    Some(match key {
        Key::Left => egui::Key::ArrowLeft,
        Key::Right => egui::Key::ArrowRight,
        Key::Up => egui::Key::ArrowUp,
        Key::Down => egui::Key::ArrowDown,
        Key::Home => egui::Key::Home,
        Key::End => egui::Key::End,
        Key::Space => egui::Key::Space,
        Key::Enter => egui::Key::Enter,
        Key::Escape => egui::Key::Escape,
        Key::Char(c) => egui::Key::from_name(&c.to_ascii_uppercase().to_string()).or(match c {
            ',' => Some(egui::Key::Comma),
            '.' => Some(egui::Key::Period),
            _ => None,
        })?,
    })
}

/// Commands triggered by this frame's key presses.
pub fn collect(ctx: &egui::Context, menus_own_modified: bool, viewing: bool) -> Vec<CommandId> {
    let typing = ctx.egui_wants_keyboard_input();
    let mut out = Vec::new();
    ctx.input_mut(|input| {
        for spec in catalog::ALL {
            let Some(s) = spec.shortcut else { continue };
            // Mirrors `menu::accelerator`: AppKit only registers shortcuts that
            // include Cmd, Ctrl, or Alt so bare and Shift-only shortcuts (such
            // as `⇧F`) never steal text input.
            let menu_owned = s.primary || s.ctrl || s.alt;
            let suppress_while_typing = !menu_owned
                || matches!(
                    spec.id,
                    catalog::VIEW_TOGGLE_FOCUS
                        | catalog::TAB_NEW
                        | catalog::TAB_SPLIT
                        | catalog::DEVELOP_EXPORT_SHEET
                );
            if (suppress_while_typing && typing) || (menu_owned && menus_own_modified) {
                continue;
            }
            // In Browse mode, `grid_overlay` handles 2D arrow/Home/End navigation
            // (with Shift/Cmd selection modifiers) directly on `GridModel`.
            if !viewing && matches!(s.key, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End) {
                continue;
            }
            let Some(key) = egui_key(s.key) else { continue };
            let mods = egui::Modifiers { alt: s.alt, ctrl: s.ctrl, shift: s.shift, mac_cmd: false, command: s.primary };
            if input.consume_key(mods, key) {
                out.push(spec.id);
            }
        }
        if !typing {
            if viewing && input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                out.push(catalog::VIEW_OPEN_SELECTED);
            }
            if !viewing && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
                out.push(catalog::VIEW_OPEN_SELECTED);
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(ctx: &egui::Context, key: egui::Key, modifiers: egui::Modifiers, menus_own_modified: bool, viewing: bool) -> Vec<CommandId> {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        let mut got = Vec::new();
        let mut full = ctx.run_ui(raw, |ui| {
            got = collect(ui.ctx(), menus_own_modified, viewing);
        });
        full.textures_delta.clear();
        got
    }

    #[test]
    fn collects_focus_tab_split_and_export_shortcuts() {
        let ctx = egui::Context::default();
        let shift = egui::Modifiers { shift: true, ..Default::default() };
        let cmd = egui::Modifiers { command: true, ..Default::default() };
        let cmd_shift = egui::Modifiers { command: true, shift: true, ..Default::default() };

        // Shift-only Focus shortcut fires on macOS (menu bar does not own Shift-only keys).
        assert_eq!(press(&ctx, egui::Key::F, shift, true, false), vec![catalog::VIEW_TOGGLE_FOCUS]);
        assert_eq!(press(&ctx, egui::Key::F, shift, false, false), vec![catalog::VIEW_TOGGLE_FOCUS]);

        // Cmd shortcuts fire when menus do not own modified shortcuts.
        assert_eq!(press(&ctx, egui::Key::T, cmd, false, false), vec![catalog::TAB_NEW]);
        assert_eq!(press(&ctx, egui::Key::D, cmd, false, false), vec![catalog::TAB_SPLIT]);
        assert_eq!(press(&ctx, egui::Key::E, cmd_shift, false, false), vec![catalog::DEVELOP_EXPORT_SHEET]);

        // When macOS menu bar owns modified shortcuts, egui does not double-fire them.
        assert!(press(&ctx, egui::Key::T, cmd, true, false).is_empty());
        assert!(press(&ctx, egui::Key::D, cmd, true, false).is_empty());
        assert!(press(&ctx, egui::Key::E, cmd_shift, true, false).is_empty());
    }

    #[test]
    fn suppresses_shortcuts_while_text_field_has_focus() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        // Focus a TextEdit on frame 1 so `egui_wants_keyboard_input()` is true.
        let mut init = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let resp = ui.text_edit_singleline(&mut text);
                resp.request_focus();
            });
        });
        init.textures_delta.clear();

        let cases = [
            (egui::Key::F, egui::Modifiers { shift: true, ..Default::default() }),
            (egui::Key::T, egui::Modifiers { command: true, ..Default::default() }),
            (egui::Key::D, egui::Modifiers { command: true, ..Default::default() }),
            (egui::Key::E, egui::Modifiers { command: true, shift: true, ..Default::default() }),
        ];
        for (key, modifiers) in cases {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            });
            let mut got = Vec::new();
            let mut full = ctx.run_ui(raw, |ui| {
                got = collect(ui.ctx(), false, false);
                egui::CentralPanel::default().show(ui, |ui| {
                    let resp = ui.text_edit_singleline(&mut text);
                    resp.request_focus();
                });
            });
            full.textures_delta.clear();
            assert!(got.is_empty(), "expected {key:?} with {modifiers:?} to be suppressed while typing, got {got:?}");
        }
    }
}

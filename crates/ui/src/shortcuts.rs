//! Keyboard shortcuts egui sees. On macOS the menu bar owns every shortcut
//! with a modifier (AppKit key equivalents), so only bare keys arrive here;
//! elsewhere this handles the catalogue's modified shortcuts too. Bare keys
//! never fire while a text field has focus.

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
            let bare = !(s.primary || s.ctrl || s.alt || s.shift);
            if (bare && typing) || (!bare && menus_own_modified) {
                continue;
            }
            let Some(key) = egui_key(s.key) else { continue };
            let mods = egui::Modifiers { alt: s.alt, ctrl: s.ctrl, shift: s.shift, mac_cmd: false, command: s.primary };
            if input.consume_key(mods, key) {
                out.push(spec.id);
            }
        }
        if !typing {
            // List navigation and leaving the viewer, beyond the catalogue's keys.
            if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                out.push(catalog::SELECT_NEXT);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                out.push(catalog::SELECT_PREVIOUS);
            }
            if viewing && input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                out.push(catalog::VIEW_OPEN_SELECTED);
            }
        }
    });
    out
}

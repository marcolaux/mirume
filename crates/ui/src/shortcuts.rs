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
            '/' => Some(egui::Key::Slash),
            '\\' => Some(egui::Key::Backslash),
            '[' => Some(egui::Key::OpenBracket),
            ']' => Some(egui::Key::CloseBracket),
            '\'' => Some(egui::Key::Quote),
            '0' => Some(egui::Key::Num0),
            '1' => Some(egui::Key::Num1),
            '2' => Some(egui::Key::Num2),
            '3' => Some(egui::Key::Num3),
            '4' => Some(egui::Key::Num4),
            '5' => Some(egui::Key::Num5),
            '6' => Some(egui::Key::Num6),
            '7' => Some(egui::Key::Num7),
            '8' => Some(egui::Key::Num8),
            '9' => Some(egui::Key::Num9),
            _ => None,
        })?,
    })
}

/// Layout-aware character match for symbol shortcuts that require `Option` /
/// `Shift` / `AltGr` on non-US keyboards (e.g. German macOS `⌥5`=`[`, `⌥6`=`]`,
/// `⌥⇧7`=`\`, `⇧ß`=`?`, ISO `<`/`>`).
fn consume_text_char(input: &mut egui::InputState, wanted: &[char]) -> bool {
    if input.modifiers.command || input.modifiers.mac_cmd {
        return false;
    }
    let mut matched = false;
    input.events.retain(|ev| {
        if !matched
            && let egui::Event::Text(text) = ev
            && text.chars().count() == 1
            && let Some(ch) = text.chars().next()
            && wanted.contains(&ch)
        {
            matched = true;
            return false;
        }
        true
    });
    matched
}

fn push_unique(out: &mut Vec<CommandId>, id: CommandId) {
    if !out.contains(&id) {
        out.push(id);
    }
}

/// Commands triggered by this frame's key presses.
pub fn collect(ctx: &egui::Context, menus_own_modified: bool, viewing: bool) -> Vec<CommandId> {
    let typing = ctx.egui_wants_keyboard_input();
    let mut out = Vec::new();
    ctx.input_mut(|input| {
        // Match shortcuts with more modifiers first so e.g. `⇧⌘T` / `⌥⇧⌘V` / `⇧⌘W`
        // / `⌃⌥⌘C` / `⇧⌘\` take precedence over fewer-modifier chords.
        let mut specs: Vec<_> = catalog::ALL.iter().filter(|s| s.shortcut.is_some()).collect();
        specs.sort_by_key(|spec| {
            let count = spec
                .shortcut
                .map_or(0u8, |s| u8::from(s.primary) + u8::from(s.shift) + u8::from(s.alt) + u8::from(s.ctrl));
            std::cmp::Reverse(count)
        });
        for spec in specs {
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
                        | catalog::TAB_REOPEN
                        | catalog::TAB_SPLIT
                        | catalog::DEVELOP_EXPORT_SHEET
                        | catalog::DEVELOP_COPY
                        | catalog::DEVELOP_PASTE
                        | catalog::DEVELOP_PASTE_SELECTIVE
                        | catalog::COPY_CREATE
                );
            if (suppress_while_typing && typing) || (menu_owned && menus_own_modified) {
                continue;
            }
            // In Browse mode, `grid_overlay` handles bare 2D arrow/Home/End navigation
            // (with Shift/Cmd selection modifiers) directly on `GridModel`.
            if !viewing
                && !menu_owned
                && matches!(s.key, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End)
            {
                continue;
            }
            let Some(key) = egui_key(s.key) else { continue };
            let mods = egui::Modifiers { alt: s.alt, ctrl: s.ctrl, shift: s.shift, mac_cmd: false, command: s.primary };
            if input.consume_key(mods, key) {
                push_unique(&mut out, spec.id);
            }
        }
        if !typing {
            // Cross-platform pane focus cycle fallback (`F6` / `⇧F6`).
            if input.consume_key(egui::Modifiers::SHIFT, egui::Key::F6) {
                push_unique(&mut out, catalog::PANE_FOCUS_PREV);
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::F6) {
                push_unique(&mut out, catalog::PANE_FOCUS_NEXT);
            }

            // Global single-key photography & chrome shortcuts (never fire while editing text).
            if input.consume_key(egui::Modifiers::NONE, egui::Key::I) {
                push_unique(&mut out, catalog::VIEW_TOGGLE_INSPECTOR);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::E) {
                push_unique(&mut out, catalog::VIEW_TOGGLE_EDIT);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::T) {
                push_unique(&mut out, catalog::ITEM_NOTE_POPOVER);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::P) {
                push_unique(&mut out, catalog::VIEW_FOCUS_PEAKING);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::W) {
                push_unique(&mut out, catalog::VIEW_CLIPPING_WARNING);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::M) {
                push_unique(&mut out, catalog::VIEW_MASK_OVERLAY);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::C) {
                push_unique(&mut out, catalog::TOOL_CROP);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::B) {
                push_unique(&mut out, catalog::TOOL_BRUSH);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::H) {
                push_unique(&mut out, catalog::TOOL_HEAL);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Questionmark)
                || input.consume_key(egui::Modifiers::SHIFT, egui::Key::Questionmark)
                || input.consume_key(egui::Modifiers::SHIFT, egui::Key::Slash)
                || consume_text_char(input, &['?'])
            {
                push_unique(&mut out, catalog::VIEW_SHORTCUTS);
            }

            // Layout-aware symbol shortcuts (`[`, `]`, `\`) work identically on US,
            // macOS German (`⌥5`, `⌥6`, `⌥⇧7`), and Windows/Linux AltGr layouts.
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Backslash)
                || consume_text_char(input, &['\\'])
            {
                push_unique(&mut out, catalog::VIEW_BEFORE_TOGGLE);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::OpenBracket)
                || consume_text_char(input, &['['])
            {
                push_unique(&mut out, catalog::TOOL_BRUSH_SIZE_DEC);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::CloseBracket)
                || consume_text_char(input, &[']'])
            {
                push_unique(&mut out, catalog::TOOL_BRUSH_SIZE_INC);
            }

            if viewing {
                if input.consume_key(egui::Modifiers::NONE, egui::Key::Z) {
                    push_unique(&mut out, catalog::VIEW_ZOOM_TOGGLE);
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::Y) {
                    push_unique(&mut out, catalog::VIEW_TOGGLE_COMPARE);
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    push_unique(&mut out, catalog::VIEW_TOGGLE_RAW_JPEG);
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::J) {
                    push_unique(&mut out, catalog::VIDEO_SHUTTLE_REVERSE);
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::K) {
                    push_unique(&mut out, catalog::VIDEO_SHUTTLE_PAUSE);
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::L) {
                    push_unique(&mut out, catalog::VIDEO_SHUTTLE_FORWARD);
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::Comma)
                    || input.consume_key(egui::Modifiers::SHIFT, egui::Key::Comma)
                    || consume_text_char(input, &['<', ','])
                {
                    push_unique(&mut out, catalog::VIDEO_STEP_BACK);
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::Period)
                    || input.consume_key(egui::Modifiers::SHIFT, egui::Key::Period)
                    || consume_text_char(input, &['>', '.'])
                {
                    push_unique(&mut out, catalog::VIDEO_STEP_FORWARD);
                }
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || input.consume_key(egui::Modifiers::NONE, egui::Key::Space)
            {
                push_unique(&mut out, catalog::VIEW_OPEN_SELECTED);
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
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers { shift: true, ..Default::default() };
        let cmd = egui::Modifiers { command: true, ..Default::default() };
        let cmd_shift = egui::Modifiers { command: true, shift: true, ..Default::default() };
        let cmd_shift_alt = egui::Modifiers { command: true, shift: true, alt: true, ..Default::default() };

        // Shift-only Focus shortcut fires on macOS (menu bar does not own Shift-only keys).
        assert_eq!(press(&ctx, egui::Key::F, shift, true, false), vec![catalog::VIEW_TOGGLE_FOCUS]);
        assert_eq!(press(&ctx, egui::Key::F, shift, false, false), vec![catalog::VIEW_TOGGLE_FOCUS]);

        // Global bare shortcuts fire in both grid and viewer modes.
        assert_eq!(press(&ctx, egui::Key::I, none, true, false), vec![catalog::VIEW_TOGGLE_INSPECTOR]);
        assert_eq!(press(&ctx, egui::Key::E, none, true, false), vec![catalog::VIEW_TOGGLE_EDIT]);
        assert_eq!(press(&ctx, egui::Key::T, none, true, true), vec![catalog::ITEM_NOTE_POPOVER]);
        assert_eq!(press(&ctx, egui::Key::Questionmark, shift, true, false), vec![catalog::VIEW_SHORTCUTS]);

        // Grid-only open shortcuts (`Space` / `Enter`).
        assert_eq!(press(&ctx, egui::Key::Space, none, true, false), vec![catalog::VIEW_OPEN_SELECTED]);
        assert_eq!(press(&ctx, egui::Key::Enter, none, true, false), vec![catalog::VIEW_OPEN_SELECTED]);
        // In viewer, Space is left to `viewer_ui` (video play/pause vs next photo).
        assert!(press(&ctx, egui::Key::Space, none, true, true).is_empty());

        // Viewer-only shortcuts (`Z`, `Y`).
        assert_eq!(press(&ctx, egui::Key::Z, none, true, true), vec![catalog::VIEW_ZOOM_TOGGLE]);
        assert_eq!(press(&ctx, egui::Key::Y, none, true, true), vec![catalog::VIEW_TOGGLE_COMPARE]);
        assert!(press(&ctx, egui::Key::Z, none, true, false).is_empty());

        // Cmd shortcuts fire when menus do not own modified shortcuts.
        assert_eq!(press(&ctx, egui::Key::T, cmd, false, false), vec![catalog::TAB_NEW]);
        assert_eq!(press(&ctx, egui::Key::T, cmd_shift, false, false), vec![catalog::TAB_REOPEN]);
        assert_eq!(press(&ctx, egui::Key::W, cmd, false, false), vec![catalog::TAB_CLOSE]);
        assert_eq!(press(&ctx, egui::Key::W, cmd_shift, false, false), vec![catalog::WINDOW_CLOSE]);
        assert_eq!(press(&ctx, egui::Key::D, cmd, false, false), vec![catalog::TAB_SPLIT]);
        assert_eq!(press(&ctx, egui::Key::E, cmd, false, false), vec![catalog::DEVELOP_EXPORT_SHEET]);
        assert_eq!(press(&ctx, egui::Key::I, cmd, false, false), vec![catalog::VIEW_TOGGLE_INSPECTOR]);
        assert_eq!(press(&ctx, egui::Key::F, cmd, false, false), vec![catalog::VIEW_FOCUS_SEARCH]);
        assert_eq!(press(&ctx, egui::Key::Slash, cmd, false, false), vec![catalog::VIEW_SHORTCUTS]);
        assert_eq!(press(&ctx, egui::Key::Quote, cmd, false, false), vec![catalog::COPY_CREATE]);
        assert_eq!(press(&ctx, egui::Key::C, cmd_shift, false, false), vec![catalog::DEVELOP_COPY]);
        assert_eq!(press(&ctx, egui::Key::V, cmd_shift, false, false), vec![catalog::DEVELOP_PASTE]);
        assert_eq!(press(&ctx, egui::Key::V, cmd_shift_alt, false, false), vec![catalog::DEVELOP_PASTE_SELECTIVE]);

        // When macOS menu bar owns modified shortcuts, egui does not double-fire them.
        assert!(press(&ctx, egui::Key::T, cmd, true, false).is_empty());
        assert!(press(&ctx, egui::Key::D, cmd, true, false).is_empty());
        assert!(press(&ctx, egui::Key::E, cmd, true, false).is_empty());
        assert!(press(&ctx, egui::Key::Slash, cmd, true, false).is_empty());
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
            (egui::Key::I, egui::Modifiers::NONE),
            (egui::Key::E, egui::Modifiers::NONE),
            (egui::Key::T, egui::Modifiers::NONE),
            (egui::Key::Space, egui::Modifiers::NONE),
            (egui::Key::T, egui::Modifiers { command: true, ..Default::default() }),
            (egui::Key::D, egui::Modifiers { command: true, ..Default::default() }),
            (egui::Key::E, egui::Modifiers { command: true, ..Default::default() }),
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

    #[test]
    fn supports_german_and_international_text_symbols_and_photography_keys() {
        let ctx = egui::Context::default();
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers { shift: true, ..Default::default() };

        // Single-key photography shortcuts
        assert_eq!(press(&ctx, egui::Key::P, none, true, true), vec![catalog::VIEW_FOCUS_PEAKING]);
        assert_eq!(press(&ctx, egui::Key::W, none, true, true), vec![catalog::VIEW_CLIPPING_WARNING]);
        assert_eq!(press(&ctx, egui::Key::M, none, true, true), vec![catalog::VIEW_MASK_OVERLAY]);
        assert_eq!(press(&ctx, egui::Key::C, none, true, true), vec![catalog::TOOL_CROP]);
        assert_eq!(press(&ctx, egui::Key::B, none, true, true), vec![catalog::TOOL_BRUSH]);
        assert_eq!(press(&ctx, egui::Key::H, none, true, true), vec![catalog::TOOL_HEAL]);
        assert_eq!(press(&ctx, egui::Key::ArrowDown, none, true, true), vec![catalog::VIEW_TOGGLE_RAW_JPEG]);
        assert_eq!(press(&ctx, egui::Key::J, none, true, true), vec![catalog::VIDEO_SHUTTLE_REVERSE]);
        assert_eq!(press(&ctx, egui::Key::K, none, true, true), vec![catalog::VIDEO_SHUTTLE_PAUSE]);
        assert_eq!(press(&ctx, egui::Key::L, none, true, true), vec![catalog::VIDEO_SHUTTLE_FORWARD]);
        assert_eq!(press(&ctx, egui::Key::Comma, none, true, true), vec![catalog::VIDEO_STEP_BACK]);
        assert_eq!(press(&ctx, egui::Key::Period, none, true, true), vec![catalog::VIDEO_STEP_FORWARD]);
        assert_eq!(press(&ctx, egui::Key::F6, none, true, false), vec![catalog::PANE_FOCUS_NEXT]);
        assert_eq!(press(&ctx, egui::Key::F6, shift, true, false), vec![catalog::PANE_FOCUS_PREV]);

        // macOS German layout: Option+5 -> `[`, Option+6 -> `]`, Option+Shift+7 -> `\`.
        let press_text = |key: egui::Key, text: &str, modifiers: egui::Modifiers, viewing: bool| -> Vec<CommandId> {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
            raw.events.push(egui::Event::Text(text.to_owned()));
            let mut got = Vec::new();
            let mut full = ctx.run_ui(raw, |ui| {
                got = collect(ui.ctx(), true, viewing);
            });
            full.textures_delta.clear();
            got
        };
        let opt = egui::Modifiers { alt: true, ..Default::default() };
        let opt_shift = egui::Modifiers { alt: true, shift: true, ..Default::default() };
        let alt_gr = egui::Modifiers { ctrl: true, alt: true, ..Default::default() };
        assert_eq!(press_text(egui::Key::Num5, "[", opt, true), vec![catalog::TOOL_BRUSH_SIZE_DEC]);
        assert_eq!(press_text(egui::Key::Num6, "]", opt, true), vec![catalog::TOOL_BRUSH_SIZE_INC]);
        assert_eq!(press_text(egui::Key::Num7, "\\", opt_shift, true), vec![catalog::VIEW_BEFORE_TOGGLE]);
        assert_eq!(press_text(egui::Key::Num7, "\\", alt_gr, false), vec![catalog::VIEW_BEFORE_TOGGLE]);
        assert_eq!(press_text(egui::Key::Comma, "<", none, true), vec![catalog::VIDEO_STEP_BACK]);
        assert_eq!(press_text(egui::Key::Period, ">", shift, true), vec![catalog::VIDEO_STEP_FORWARD]);
    }
}

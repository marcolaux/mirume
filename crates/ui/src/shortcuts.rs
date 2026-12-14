//! Keyboard shortcuts egui sees. On macOS the menu bar owns every shortcut
//! with a command/control/alt modifier that carries an AppKit key equivalent,
//! so bare keys, Shift-only keys (like `⇧F`), and non-menu chords (`⌃Tab`,
//! `⌘⌫`, `⇧⌘N`, `⌘Y`, `⌥↑`/`⌥↓`) arrive here; elsewhere this handles the
//! entire catalogue's modified shortcuts too. Bare keys, Shift-only keys, and
//! session/window tab/export shortcuts never fire while a text field has focus.

use mirume_core::{CommandId, Key, catalog};

/// Context flags describing the active pane/viewer state so single-key and
/// `Esc` shortcuts never collide across Grid, Still Viewer, Video Viewer,
/// Focus Mode, and active canvas overlays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShortcutContext {
    pub viewer: bool,
    pub is_video: bool,
    pub focus_mode: bool,
    pub has_active_overlay: bool,
    pub selected_has_edit: bool,
    pub modal_open: bool,
    pub compare_active: bool,
    pub brush_tool_active: bool,
    pub has_active_layer: bool,
    pub edit_disabled: bool,
}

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

fn is_edit_or_diagnostic_command(id: CommandId) -> bool {
    matches!(
        id,
        catalog::VIEW_TOGGLE_EDIT
            | catalog::TOOL_CROP
            | catalog::TOOL_BRUSH
            | catalog::TOOL_HEAL
            | catalog::VIEW_MASK_OVERLAY
            | catalog::TOOL_BRUSH_SIZE_DEC
            | catalog::TOOL_BRUSH_SIZE_INC
            | catalog::VIEW_TOGGLE_COMPARE
            | catalog::VIEW_BEFORE_TOGGLE
            | catalog::VIEW_FOCUS_PEAKING
            | catalog::VIEW_CLIPPING_WARNING
    )
}

/// Backwards-compatible entry point delegating to [`collect_with_context`].
pub fn collect(ctx: &egui::Context, menus_own_modified: bool, viewing: bool) -> Vec<CommandId> {
    collect_with_context(
        ctx,
        menus_own_modified,
        ShortcutContext {
            viewer: viewing,
            is_video: false,
            focus_mode: false,
            has_active_overlay: false,
            selected_has_edit: true,
            modal_open: false,
            compare_active: false,
            brush_tool_active: false,
            has_active_layer: true,
            edit_disabled: false,
        },
    )
}

/// Context-aware command collection for this frame's key presses.
pub fn collect_with_context(
    ctx: &egui::Context,
    menus_own_modified: bool,
    sc: ShortcutContext,
) -> Vec<CommandId> {
    let typing = ctx.egui_wants_keyboard_input();
    let popup_open = egui::Popup::is_any_open(ctx);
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
            if (suppress_while_typing && typing)
                || (!menu_owned && (sc.modal_open || popup_open))
                || (menu_owned && menus_own_modified)
                || (sc.edit_disabled && is_edit_or_diagnostic_command(spec.id))
            {
                continue;
            }
            // In Browse mode, `grid_overlay` handles bare 2D arrow/Home/End navigation
            // (with Shift/Cmd selection modifiers) directly on `GridModel`.
            if !sc.viewer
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

        if !typing && !sc.modal_open {
            // Additional Swift parity modified chords that do not carry a primary AppKit menu accelerator:
            let ctrl_shift = egui::Modifiers { ctrl: true, shift: true, ..Default::default() };
            let ctrl_only = egui::Modifiers { ctrl: true, ..Default::default() };
            let cmd_only = egui::Modifiers { command: true, ..Default::default() };
            let cmd_shift = egui::Modifiers { command: true, shift: true, ..Default::default() };

            if input.consume_key(ctrl_shift, egui::Key::Tab) {
                push_unique(&mut out, catalog::TAB_PREVIOUS);
            } else if input.consume_key(ctrl_only, egui::Key::Tab) {
                push_unique(&mut out, catalog::TAB_NEXT);
            }
            // Note: `⌘⌫` (macOS) / `⌫` / `Del` (non-macOS) image removal is handled
            // exclusively in `grid_ui` when the Grid owns focus, with a confirmation dialog,
            // so it never removes images while focus is in the Viewer, Inspector, or Sidebar.
            // Note: Wave 2B (`main.rs`) intercepts empty-args `ALBUM_CREATE` to open the inline New Album prompt.
            if input.consume_key(cmd_shift, egui::Key::N) {
                push_unique(&mut out, catalog::ALBUM_CREATE);
            }
            if !sc.edit_disabled && input.consume_key(cmd_only, egui::Key::Y) {
                push_unique(&mut out, catalog::VIEW_TOGGLE_COMPARE);
            }

            // Gate all bare-key shortcuts and `Esc` when any context menu / dropdown popup is open
            // so the popup owns `Esc` and keys never mutate the grid or viewer underneath.
            if popup_open {
                return;
            }

            // Cross-platform pane focus cycle fallback (`F6` / `⇧F6`).
            if input.consume_key(egui::Modifiers::SHIFT, egui::Key::F6) {
                push_unique(&mut out, catalog::PANE_FOCUS_PREV);
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::F6) {
                push_unique(&mut out, catalog::PANE_FOCUS_NEXT);
            }

            // Bare `F` -> Toggle Full Screen (`Shift+F` is already handled above as `VIEW_TOGGLE_FOCUS`).
            if input.consume_key(egui::Modifiers::NONE, egui::Key::F) {
                push_unique(&mut out, catalog::WINDOW_FULL_SCREEN);
            }

            // Layered `Esc`:
            // 1. Active canvas overlay cancels first (left to `overlays.rs` / `viewer_ui.rs`).
            // 2. Focus Mode exits BEFORE closing Viewer (`VIEW_TOGGLE_FOCUS`).
            // 3. Viewer closes back to Grid (`VIEW_OPEN_SELECTED`).
            if !sc.has_active_overlay {
                if sc.focus_mode {
                    if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                        push_unique(&mut out, catalog::VIEW_TOGGLE_FOCUS);
                    }
                } else if sc.viewer && input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                    push_unique(&mut out, catalog::VIEW_OPEN_SELECTED);
                }
            }

            // Global single-key chrome shortcuts (active in both Grid and Viewer).
            if input.consume_key(egui::Modifiers::NONE, egui::Key::I) {
                push_unique(&mut out, catalog::VIEW_TOGGLE_INSPECTOR);
            }
            if !sc.edit_disabled && input.consume_key(egui::Modifiers::NONE, egui::Key::E) {
                push_unique(&mut out, catalog::VIEW_TOGGLE_EDIT);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::T) {
                push_unique(&mut out, catalog::ITEM_NOTE_POPOVER);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Questionmark)
                || input.consume_key(egui::Modifiers::SHIFT, egui::Key::Questionmark)
                || input.consume_key(egui::Modifiers::SHIFT, egui::Key::Slash)
                || consume_text_char(input, &['?'])
            {
                push_unique(&mut out, catalog::VIEW_SHORTCUTS);
            }

            // `\` toggles Original preview in Grid and Before/After in Viewer.
            if !sc.edit_disabled
                && (input.consume_key(egui::Modifiers::NONE, egui::Key::Backslash)
                    || consume_text_char(input, &['\\']))
            {
                push_unique(&mut out, catalog::VIEW_BEFORE_TOGGLE);
            }

            if sc.viewer {
                // Viewer-only develop & diagnostic tool keys (gated on `sc.viewer` and `!sc.edit_disabled`
                // so pressing `C`/`B`/`H`/`P`/`W`/`M` in Grid browse mode or multi-image full view never
                // toggles hidden viewer edit state).
                if !sc.edit_disabled {
                    if input.consume_key(egui::Modifiers::NONE, egui::Key::P) {
                        push_unique(&mut out, catalog::VIEW_FOCUS_PEAKING);
                    }
                    if input.consume_key(egui::Modifiers::NONE, egui::Key::W) {
                        push_unique(&mut out, catalog::VIEW_CLIPPING_WARNING);
                    }
                    // On Video, leave `M` unconsumed so `viewer_ui` toggles `Action::VideoToggleMute`.
                    // On stills, gate `M` on an active mask layer (or shown mask overlay).
                    if !sc.is_video && sc.has_active_layer && input.consume_key(egui::Modifiers::NONE, egui::Key::M) {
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
                    if sc.brush_tool_active {
                        let dec_key = input.consume_key(egui::Modifiers::NONE, egui::Key::OpenBracket);
                        let dec_txt = consume_text_char(input, &['[']);
                        if dec_key || dec_txt {
                            push_unique(&mut out, catalog::TOOL_BRUSH_SIZE_DEC);
                        }
                        let inc_key = input.consume_key(egui::Modifiers::NONE, egui::Key::CloseBracket);
                        let inc_txt = consume_text_char(input, &[']']);
                        if inc_key || inc_txt {
                            push_unique(&mut out, catalog::TOOL_BRUSH_SIZE_INC);
                        }
                    }
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::Z) {
                    push_unique(&mut out, catalog::VIEW_ZOOM_TOGGLE);
                }
                // Gate `Y` (Split/Compare toggle) when edit is disabled or neither edited nor already comparing.
                if !sc.edit_disabled
                    && (sc.selected_has_edit || sc.compare_active)
                    && input.consume_key(egui::Modifiers::NONE, egui::Key::Y)
                {
                    push_unique(&mut out, catalog::VIEW_TOGGLE_COMPARE);
                }

                if sc.is_video {
                    // Video Viewer: `↓` cycles LOG profile; `J`/`K`/`L` shuttle; `<`/`>` (`Shift+,`/`Shift+.`) step 1 frame
                    // (bare `,`/`.` are left to `viewer_ui` for transport handling).
                    if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                        push_unique(&mut out, catalog::VIEW_CYCLE_LOG);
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
                    if input.consume_key(egui::Modifiers::SHIFT, egui::Key::Comma)
                        || consume_text_char(input, &['<'])
                    {
                        push_unique(&mut out, catalog::VIDEO_STEP_BACK);
                    }
                    if input.consume_key(egui::Modifiers::SHIFT, egui::Key::Period)
                        || consume_text_char(input, &['>'])
                    {
                        push_unique(&mut out, catalog::VIDEO_STEP_FORWARD);
                    }
                } else {
                    // Still Photo Viewer: `↓` toggles RAW/JPEG companion; `,`/`.` step previous/next photo.
                    if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                        push_unique(&mut out, catalog::VIEW_TOGGLE_RAW_JPEG);
                    }
                    if input.consume_key(egui::Modifiers::NONE, egui::Key::Comma)
                        || consume_text_char(input, &[','])
                    {
                        push_unique(&mut out, catalog::SELECT_PREVIOUS);
                    }
                    if input.consume_key(egui::Modifiers::NONE, egui::Key::Period)
                        || consume_text_char(input, &['.'])
                    {
                        push_unique(&mut out, catalog::SELECT_NEXT);
                    }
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

    fn press_ctx(
        ctx: &egui::Context,
        key: egui::Key,
        modifiers: egui::Modifiers,
        menus_own_modified: bool,
        sc: ShortcutContext,
    ) -> Vec<CommandId> {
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
            got = collect_with_context(ui.ctx(), menus_own_modified, sc);
        });
        full.textures_delta.clear();
        got
    }

    #[test]
    fn collects_focus_fullscreen_tab_split_and_export_shortcuts() {
        let ctx = egui::Context::default();
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers { shift: true, ..Default::default() };
        let ctrl = egui::Modifiers { ctrl: true, ..Default::default() };
        let ctrl_shift = egui::Modifiers { ctrl: true, shift: true, ..Default::default() };
        let alt = egui::Modifiers { alt: true, ..Default::default() };
        let cmd = egui::Modifiers { command: true, ..Default::default() };
        let cmd_shift = egui::Modifiers { command: true, shift: true, ..Default::default() };
        let cmd_shift_alt = egui::Modifiers { command: true, shift: true, alt: true, ..Default::default() };

        // Bare `F` -> Full Screen; `Shift+F` -> Focus Mode.
        assert_eq!(press(&ctx, egui::Key::F, none, true, false), vec![catalog::WINDOW_FULL_SCREEN]);
        assert_eq!(press(&ctx, egui::Key::F, shift, true, false), vec![catalog::VIEW_TOGGLE_FOCUS]);
        assert_eq!(press(&ctx, egui::Key::F, shift, false, false), vec![catalog::VIEW_TOGGLE_FOCUS]);

        // Swift parity chords (`Ctrl+Tab`, `Ctrl+Shift+Tab`, `Shift+Cmd+N`, `Cmd+Y`;
        // `Alt+Up/Down` is left to `grid_ui`/`viewer_ui` for `Action::NavigateDay`,
        // and `Cmd+Backspace` is left to `grid_ui` so it is strictly Grid-focus-gated
        // and opens the confirmation dialog).
        assert_eq!(press(&ctx, egui::Key::Tab, ctrl, true, false), vec![catalog::TAB_NEXT]);
        assert_eq!(press(&ctx, egui::Key::Tab, ctrl_shift, true, false), vec![catalog::TAB_PREVIOUS]);
        assert!(press(&ctx, egui::Key::ArrowUp, alt, true, false).is_empty());
        assert!(press(&ctx, egui::Key::ArrowDown, alt, true, false).is_empty());
        assert!(press(&ctx, egui::Key::Backspace, cmd, true, false).is_empty());
        assert_eq!(press(&ctx, egui::Key::N, cmd_shift, true, false), vec![catalog::ALBUM_CREATE]);
        assert_eq!(press(&ctx, egui::Key::Y, cmd, true, false), vec![catalog::VIEW_TOGGLE_COMPARE]);

        // Global bare shortcuts fire in both grid and viewer modes.
        assert_eq!(press(&ctx, egui::Key::I, none, true, false), vec![catalog::VIEW_TOGGLE_INSPECTOR]);
        assert_eq!(press(&ctx, egui::Key::E, none, true, false), vec![catalog::VIEW_TOGGLE_EDIT]);
        assert_eq!(press(&ctx, egui::Key::T, none, true, true), vec![catalog::ITEM_NOTE_POPOVER]);
        assert_eq!(press(&ctx, egui::Key::Questionmark, shift, true, false), vec![catalog::VIEW_SHORTCUTS]);

        // Grid-only open shortcuts (`Space` / `Enter`).
        assert_eq!(press(&ctx, egui::Key::Space, none, true, false), vec![catalog::VIEW_OPEN_SELECTED]);
        assert_eq!(press(&ctx, egui::Key::Enter, none, true, false), vec![catalog::VIEW_OPEN_SELECTED]);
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
    fn context_gates_viewer_tools_video_collisions_unescaped_overlays_and_unedited_compare() {
        let ctx = egui::Context::default();
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers { shift: true, ..Default::default() };

        // 1. Grid browse mode (`viewer: false`) gates viewer-only tools (`C`, `B`, `H`, `P`, `W`, `M`).
        let grid_sc = ShortcutContext { viewer: false, ..Default::default() };
        for key in [egui::Key::C, egui::Key::B, egui::Key::H, egui::Key::P, egui::Key::W, egui::Key::M] {
            assert!(
                press_ctx(&ctx, key, none, true, grid_sc).is_empty(),
                "{key:?} must not fire viewer tool in Grid mode"
            );
        }

        // 2. Video viewer (`viewer: true, is_video: true`):
        // - `M` is NOT hijacked by `VIEW_MASK_OVERLAY` (left to `viewer_ui` for `VideoToggleMute`)
        // - `ArrowDown` cycles LOG profile (`VIEW_CYCLE_LOG`) instead of RAW/JPEG
        // - `Shift+,` / `Shift+.` step 1 frame (`VIDEO_STEP_BACK` / `VIDEO_STEP_FORWARD`).
        let vid_sc = ShortcutContext {
            viewer: true,
            is_video: true,
            selected_has_edit: false,
            ..Default::default()
        };
        assert!(press_ctx(&ctx, egui::Key::M, none, true, vid_sc).is_empty());
        assert_eq!(press_ctx(&ctx, egui::Key::ArrowDown, none, true, vid_sc), vec![catalog::VIEW_CYCLE_LOG]);
        assert_eq!(press_ctx(&ctx, egui::Key::Comma, shift, true, vid_sc), vec![catalog::VIDEO_STEP_BACK]);
        assert_eq!(press_ctx(&ctx, egui::Key::Period, shift, true, vid_sc), vec![catalog::VIDEO_STEP_FORWARD]);
        // `Y` is gated when `!selected_has_edit`.
        assert!(press_ctx(&ctx, egui::Key::Y, none, true, vid_sc).is_empty());

        // 3. Layered `Esc`: active overlay -> left to overlay; focus_mode -> `VIEW_TOGGLE_FOCUS`; viewer -> `VIEW_OPEN_SELECTED`.
        let overlay_sc = ShortcutContext {
            viewer: true,
            focus_mode: true,
            has_active_overlay: true,
            ..Default::default()
        };
        assert!(press_ctx(&ctx, egui::Key::Escape, none, true, overlay_sc).is_empty());

        let focus_sc = ShortcutContext {
            viewer: true,
            focus_mode: true,
            has_active_overlay: false,
            ..Default::default()
        };
        assert_eq!(press_ctx(&ctx, egui::Key::Escape, none, true, focus_sc), vec![catalog::VIEW_TOGGLE_FOCUS]);

        let viewer_sc = ShortcutContext {
            viewer: true,
            focus_mode: false,
            has_active_overlay: false,
            ..Default::default()
        };
        assert_eq!(press_ctx(&ctx, egui::Key::Escape, none, true, viewer_sc), vec![catalog::VIEW_OPEN_SELECTED]);
    }

    #[test]
    fn suppresses_shortcuts_while_text_field_has_focus() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let mut init = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let resp = ui.text_edit_singleline(&mut text);
                resp.request_focus();
            });
        });
        init.textures_delta.clear();

        let cases = [
            (egui::Key::F, egui::Modifiers::NONE),
            (egui::Key::F, egui::Modifiers { shift: true, ..Default::default() }),
            (egui::Key::I, egui::Modifiers::NONE),
            (egui::Key::E, egui::Modifiers::NONE),
            (egui::Key::T, egui::Modifiers::NONE),
            (egui::Key::Space, egui::Modifiers::NONE),
            (egui::Key::T, egui::Modifiers { command: true, ..Default::default() }),
            (egui::Key::D, egui::Modifiers { command: true, ..Default::default() }),
            (egui::Key::E, egui::Modifiers { command: true, ..Default::default() }),
            (egui::Key::Backspace, egui::Modifiers { command: true, ..Default::default() }),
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

        // Still viewer single-key photography shortcuts
        assert_eq!(press(&ctx, egui::Key::P, none, true, true), vec![catalog::VIEW_FOCUS_PEAKING]);
        assert_eq!(press(&ctx, egui::Key::W, none, true, true), vec![catalog::VIEW_CLIPPING_WARNING]);
        assert_eq!(press(&ctx, egui::Key::M, none, true, true), vec![catalog::VIEW_MASK_OVERLAY]);
        assert_eq!(press(&ctx, egui::Key::C, none, true, true), vec![catalog::TOOL_CROP]);
        assert_eq!(press(&ctx, egui::Key::B, none, true, true), vec![catalog::TOOL_BRUSH]);
        assert_eq!(press(&ctx, egui::Key::H, none, true, true), vec![catalog::TOOL_HEAL]);
        assert_eq!(press(&ctx, egui::Key::ArrowDown, none, true, true), vec![catalog::VIEW_TOGGLE_RAW_JPEG]);
        assert_eq!(press(&ctx, egui::Key::Comma, none, true, true), vec![catalog::SELECT_PREVIOUS]);
        assert_eq!(press(&ctx, egui::Key::Period, none, true, true), vec![catalog::SELECT_NEXT]);
        assert_eq!(press(&ctx, egui::Key::F6, none, true, false), vec![catalog::PANE_FOCUS_NEXT]);
        assert_eq!(press(&ctx, egui::Key::F6, shift, true, false), vec![catalog::PANE_FOCUS_PREV]);

        // Video viewer J/K/L shuttle
        let vid_sc = ShortcutContext { viewer: true, is_video: true, selected_has_edit: true, ..Default::default() };
        assert_eq!(press_ctx(&ctx, egui::Key::J, none, true, vid_sc), vec![catalog::VIDEO_SHUTTLE_REVERSE]);
        assert_eq!(press_ctx(&ctx, egui::Key::K, none, true, vid_sc), vec![catalog::VIDEO_SHUTTLE_PAUSE]);
        assert_eq!(press_ctx(&ctx, egui::Key::L, none, true, vid_sc), vec![catalog::VIDEO_SHUTTLE_FORWARD]);

        // macOS German layout: Option+5 -> `[`, Option+6 -> `]`, Option+Shift+7 -> `\`, ISO `<`/`>`.
        let press_text = |key: egui::Key, text: &str, modifiers: egui::Modifiers, sc: ShortcutContext| -> Vec<CommandId> {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
            raw.events.push(egui::Event::Text(text.to_owned()));
            let mut got = Vec::new();
            let mut full = ctx.run_ui(raw, |ui| {
                got = collect_with_context(ui.ctx(), true, sc);
            });
            full.textures_delta.clear();
            got
        };
        let opt = egui::Modifiers { alt: true, ..Default::default() };
        let opt_shift = egui::Modifiers { alt: true, shift: true, ..Default::default() };
        let alt_gr = egui::Modifiers { ctrl: true, alt: true, ..Default::default() };
        let still_sc = ShortcutContext {
            viewer: true,
            is_video: false,
            selected_has_edit: true,
            brush_tool_active: true,
            has_active_layer: true,
            ..Default::default()
        };
        let grid_sc = ShortcutContext { viewer: false, ..Default::default() };
        assert_eq!(press_text(egui::Key::Num5, "[", opt, still_sc), vec![catalog::TOOL_BRUSH_SIZE_DEC]);
        assert_eq!(press_text(egui::Key::Num6, "]", opt, still_sc), vec![catalog::TOOL_BRUSH_SIZE_INC]);
        assert_eq!(press_text(egui::Key::Num7, "\\", opt_shift, still_sc), vec![catalog::VIEW_BEFORE_TOGGLE]);
        assert_eq!(press_text(egui::Key::Num7, "\\", alt_gr, grid_sc), vec![catalog::VIEW_BEFORE_TOGGLE]);
        assert_eq!(press_text(egui::Key::Comma, "<", none, vid_sc), vec![catalog::VIDEO_STEP_BACK]);
        assert_eq!(press_text(egui::Key::Period, ">", shift, vid_sc), vec![catalog::VIDEO_STEP_FORWARD]);
        // Bare `,`/`.` on video are left unconsumed for `viewer_ui` (±5s skip).
        assert!(press_ctx(&ctx, egui::Key::Comma, none, true, vid_sc).is_empty());
        assert!(press_ctx(&ctx, egui::Key::Period, none, true, vid_sc).is_empty());
    }

    #[test]
    fn modal_open_suppresses_escape_and_single_key_shortcuts_and_gates_compare_brush_layer() {
        let ctx = egui::Context::default();
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers { shift: true, ..Default::default() };
        let cmd = egui::Modifiers { command: true, ..Default::default() };

        // 1. `modal_open = true` does NOT consume Escape or fire single-key non-cmd shortcuts.
        let modal_sc = ShortcutContext {
            viewer: true,
            focus_mode: true,
            selected_has_edit: true,
            modal_open: true,
            brush_tool_active: true,
            has_active_layer: true,
            ..Default::default()
        };
        for key in [
            egui::Key::Escape,
            egui::Key::I,
            egui::Key::E,
            egui::Key::F,
            egui::Key::Z,
            egui::Key::Y,
            egui::Key::M,
            egui::Key::P,
            egui::Key::W,
            egui::Key::OpenBracket,
            egui::Key::CloseBracket,
            egui::Key::ArrowRight,
        ] {
            assert!(
                press_ctx(&ctx, key, none, true, modal_sc).is_empty(),
                "{key:?} must not be consumed when modal_open is true"
            );
        }
        assert!(press_ctx(&ctx, egui::Key::F, shift, true, modal_sc).is_empty());

        // 2. `Cmd+Y` emits `VIEW_TOGGLE_COMPARE`.
        assert_eq!(
            press_ctx(&ctx, egui::Key::Y, cmd, true, ShortcutContext { viewer: true, ..Default::default() }),
            vec![catalog::VIEW_TOGGLE_COMPARE]
        );

        // 3. `Y` still works when `compare_active = true && !selected_has_edit` (e.g. after Undo).
        let compare_exit_sc = ShortcutContext {
            viewer: true,
            selected_has_edit: false,
            compare_active: true,
            ..Default::default()
        };
        assert_eq!(press_ctx(&ctx, egui::Key::Y, none, true, compare_exit_sc), vec![catalog::VIEW_TOGGLE_COMPARE]);
        assert!(
            press_ctx(
                &ctx,
                egui::Key::Y,
                none,
                true,
                ShortcutContext { viewer: true, selected_has_edit: false, compare_active: false, ..Default::default() }
            )
            .is_empty()
        );

        // 4. `[` / `]` are gated on `brush_tool_active` and `M` on `has_active_layer`.
        let no_brush_no_layer = ShortcutContext {
            viewer: true,
            is_video: false,
            brush_tool_active: false,
            has_active_layer: false,
            ..Default::default()
        };
        assert!(press_ctx(&ctx, egui::Key::OpenBracket, none, true, no_brush_no_layer).is_empty());
        assert!(press_ctx(&ctx, egui::Key::CloseBracket, none, true, no_brush_no_layer).is_empty());
        assert!(press_ctx(&ctx, egui::Key::M, none, true, no_brush_no_layer).is_empty());

        let brush_and_layer = ShortcutContext {
            viewer: true,
            is_video: false,
            brush_tool_active: true,
            has_active_layer: true,
            ..Default::default()
        };
        assert_eq!(press_ctx(&ctx, egui::Key::OpenBracket, none, true, brush_and_layer), vec![catalog::TOOL_BRUSH_SIZE_DEC]);
        assert_eq!(press_ctx(&ctx, egui::Key::CloseBracket, none, true, brush_and_layer), vec![catalog::TOOL_BRUSH_SIZE_INC]);
        assert_eq!(press_ctx(&ctx, egui::Key::M, none, true, brush_and_layer), vec![catalog::VIEW_MASK_OVERLAY]);
    }

    #[test]
    fn edit_disabled_blocks_edit_and_diagnostic_keys_while_allowing_info_triage_and_draining_brackets() {
        let ctx = egui::Context::default();
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers { shift: true, ..Default::default() };
        let cmd = egui::Modifiers { command: true, ..Default::default() };

        let multi_sc = ShortcutContext {
            viewer: true,
            is_video: false,
            focus_mode: false,
            has_active_overlay: false,
            selected_has_edit: true,
            modal_open: false,
            compare_active: true,
            brush_tool_active: true,
            has_active_layer: true,
            edit_disabled: true,
        };

        // Blocked edit/diagnostic shortcuts when `edit_disabled` is true.
        for key in [
            egui::Key::E,
            egui::Key::C,
            egui::Key::B,
            egui::Key::H,
            egui::Key::M,
            egui::Key::OpenBracket,
            egui::Key::CloseBracket,
            egui::Key::Y,
            egui::Key::Backslash,
            egui::Key::P,
            egui::Key::W,
        ] {
            assert!(
                press_ctx(&ctx, key, none, true, multi_sc).is_empty(),
                "{key:?} must be blocked when edit_disabled is true"
            );
        }
        assert!(press_ctx(&ctx, egui::Key::Y, cmd, true, multi_sc).is_empty());

        // Allowed Info, Focus Mode, Esc, and rating keys (`0..=5` remain unconsumed for viewer/grid triage).
        assert_eq!(press_ctx(&ctx, egui::Key::I, none, true, multi_sc), vec![catalog::VIEW_TOGGLE_INSPECTOR]);
        assert_eq!(press_ctx(&ctx, egui::Key::F, shift, true, multi_sc), vec![catalog::VIEW_TOGGLE_FOCUS]);
        assert_eq!(press_ctx(&ctx, egui::Key::Escape, none, true, multi_sc), vec![catalog::VIEW_OPEN_SELECTED]);

        for rating_key in [
            egui::Key::Num0,
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
        ] {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::Key {
                key: rating_key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: none,
            });
            let mut remaining = false;
            let mut got = Vec::new();
            let mut full = ctx.run_ui(raw, |ui| {
                got = collect_with_context(ui.ctx(), true, multi_sc);
                remaining = ui.ctx().input_mut(|i| i.consume_key(none, rating_key));
            });
            full.textures_delta.clear();
            assert!(got.is_empty());
            assert!(remaining, "rating key {rating_key:?} must stay available when edit_disabled is true");
        }

        // Consuming `[` / `]` in `shortcuts.rs` also drains matching `Event::Text` so nothing double-fires.
        let brush_sc = ShortcutContext {
            viewer: true,
            brush_tool_active: true,
            edit_disabled: false,
            ..Default::default()
        };
        for (key, ch, expected) in [
            (egui::Key::OpenBracket, "[", catalog::TOOL_BRUSH_SIZE_DEC),
            (egui::Key::CloseBracket, "]", catalog::TOOL_BRUSH_SIZE_INC),
        ] {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: none,
            });
            raw.events.push(egui::Event::Text(ch.to_owned()));
            let mut got = Vec::new();
            let mut leftover_text = false;
            let mut full = ctx.run_ui(raw, |ui| {
                got = collect_with_context(ui.ctx(), true, brush_sc);
                leftover_text = ui.ctx().input(|i| {
                    i.events.iter().any(|ev| matches!(ev, egui::Event::Text(t) if t == ch))
                });
            });
            full.textures_delta.clear();
            assert_eq!(got, vec![expected]);
            assert!(!leftover_text, "Event::Text({ch:?}) must be drained alongside {key:?}");
        }
    }
}

//! The native macOS menu bar, built from the command catalogue with `muda`.
//!
//! Items with a modifier carry the catalogue shortcut as a key equivalent,
//! so AppKit handles them (and shows them) like any Mac app. Bare-key
//! commands (arrows, Space) are listed without a key equivalent: a key
//! equivalent without a modifier would steal the key from text fields.

use std::collections::HashMap;

use mirume_core::{CommandId, CommandSpec, Key, catalog};
use muda::accelerator::{Key as MKey, KeyAccelerator, Modifiers, NamedKey};
use muda::{Menu, MenuId, MenuItemBuilder, PredefinedMenuItem, Submenu};

use crate::i18n::Tr;

pub struct MenuBar {
    pub menu: Menu,
    pub ids: HashMap<MenuId, CommandId>,
    /// Kept so the Window and Help submenus stay registered with AppKit.
    _submenus: Vec<Submenu>,
}

fn accelerator(spec: &CommandSpec) -> Option<KeyAccelerator> {
    let s = spec.shortcut?;
    if !(s.primary || s.ctrl || s.alt) {
        return None;
    }
    let mut mods = Modifiers::empty();
    if s.primary {
        mods |= Modifiers::META;
    }
    if s.ctrl {
        mods |= Modifiers::CONTROL;
    }
    if s.alt {
        mods |= Modifiers::ALT;
    }
    if s.shift {
        mods |= Modifiers::SHIFT;
    }
    let key = match s.key {
        Key::Char(c) => MKey::Character(c.to_string()),
        Key::Left => MKey::Named(NamedKey::ArrowLeft),
        Key::Right => MKey::Named(NamedKey::ArrowRight),
        Key::Up => MKey::Named(NamedKey::ArrowUp),
        Key::Down => MKey::Named(NamedKey::ArrowDown),
        Key::Home => MKey::Named(NamedKey::Home),
        Key::End => MKey::Named(NamedKey::End),
        Key::Space => MKey::Character(" ".into()),
        Key::Enter => MKey::Named(NamedKey::Enter),
        Key::Escape => MKey::Named(NamedKey::Escape),
    };
    Some(KeyAccelerator::new(mods, key))
}

/// Declarative command order for the menus built from the command catalogue
/// (`None` marks a separator). Kept as data so menu composition and `MenuId`
/// mapping can be verified off the AppKit main thread in unit tests.
const FILE_ITEMS: &[Option<CommandId>] = &[
    Some(catalog::PROJECT_NEW),
    Some(catalog::PROJECT_OPEN),
    Some(catalog::PROJECT_SAVE_AS),
    None,
    Some(catalog::LIBRARY_ADD_FOLDER),
    Some(catalog::LIBRARY_IMPORT_MEDIA),
    Some(catalog::LIBRARY_SCAN),
    None,
    Some(catalog::LIBRARY_RELINK),
    Some(catalog::LIBRARY_DUPLICATES),
    Some(catalog::LIBRARY_IMPORT_CAPTURE_ONE),
    None,
    Some(catalog::DEVELOP_EXPORT_SHEET),
    Some(catalog::DEVELOP_EXPORT_LUT),
    None,
    Some(catalog::WINDOW_NEW),
    Some(catalog::TAB_NEW),
    Some(catalog::TAB_CLOSE),
    Some(catalog::WINDOW_CLOSE),
];

const EDIT_ITEMS: &[Option<CommandId>] = &[
    Some(catalog::EDIT_UNDO),
    Some(catalog::EDIT_REDO),
    None,
    Some(catalog::EDIT_CUT),
    Some(catalog::EDIT_COPY),
    Some(catalog::EDIT_COPY_FILENAME),
    Some(catalog::EDIT_COPY_PATH),
    Some(catalog::EDIT_PASTE),
    Some(catalog::EDIT_SELECT_ALL),
    None,
    Some(catalog::DEVELOP_COPY),
    Some(catalog::DEVELOP_PASTE),
    Some(catalog::DEVELOP_PASTE_SELECTIVE),
    Some(catalog::DEVELOP_SYNC_SELECTED),
    None,
    Some(catalog::ITEM_NOTE_POPOVER),
    Some(catalog::ITEM_BIN),
];

const IMAGE_ITEMS: &[Option<CommandId>] = &[
    Some(catalog::DEVELOP_AUTO_LIGHT),
    Some(catalog::DEVELOP_AUTO_WB),
    Some(catalog::DEVELOP_AUTO_STRAIGHTEN),
    Some(catalog::DEVELOP_RESET),
    None,
    Some(catalog::ITEM_RATE),
    Some(catalog::ITEM_REJECT),
    Some(catalog::ITEM_LABEL),
    None,
    Some(catalog::COPY_CREATE),
];

const VIEW_ITEMS: &[Option<CommandId>] = &[
    Some(catalog::VIEW_TOGGLE_SIDEBAR),
    Some(catalog::VIEW_TOGGLE_INSPECTOR),
    Some(catalog::VIEW_TOGGLE_EDIT),
    Some(catalog::VIEW_FOCUS_SEARCH),
    None,
    Some(catalog::PANE_SPLIT_RIGHT),
    Some(catalog::PANE_SPLIT_DOWN),
    Some(catalog::TAB_SPLIT),
    Some(catalog::VIEWER_LINK_TOGGLE),
    None,
    Some(catalog::PANE_FOCUS_LEFT),
    Some(catalog::PANE_FOCUS_RIGHT),
    Some(catalog::PANE_FOCUS_UP),
    Some(catalog::PANE_FOCUS_DOWN),
    None,
    Some(catalog::VIEW_TOGGLE_FOCUS),
    Some(catalog::VIEW_FOCUS_PEAKING),
    Some(catalog::VIEW_CLIPPING_WARNING),
    Some(catalog::VIEW_TOGGLE_COMPARE),
    Some(catalog::VIEW_BEFORE_TOGGLE),
    Some(catalog::VIEW_SURROUND_CYCLE),
    Some(catalog::VIEW_TOGGLE_FILMSTRIP),
    None,
    Some(catalog::VIEW_CYCLE_LOG),
    Some(catalog::WINDOW_FULL_SCREEN),
];

const GO_ITEMS: &[Option<CommandId>] = &[
    Some(catalog::SELECT_NEXT),
    Some(catalog::SELECT_PREVIOUS),
    Some(catalog::SELECT_FIRST),
    Some(catalog::SELECT_LAST),
];

const WINDOW_ITEMS: &[Option<CommandId>] = &[
    Some(catalog::VIEW_ACTIVITY),
    None,
    Some(catalog::TAB_NEXT),
    Some(catalog::TAB_PREVIOUS),
    Some(catalog::TAB_REOPEN),
];

#[cfg(test)]
const HELP_ITEMS: &[Option<CommandId>] = &[Some(catalog::VIEW_SHORTCUTS)];

fn build_command_submenu(
    title: String,
    entries: &[Option<CommandId>],
    tr: &Tr,
    ids: &mut HashMap<MenuId, CommandId>,
) -> Result<Submenu, muda::Error> {
    let submenu = Submenu::new(title, true);
    for entry in entries {
        match entry {
            Some(id) => {
                let built = build_item(*id, tr, ids);
                submenu.append(&built)?;
            }
            None => {
                submenu.append(&PredefinedMenuItem::separator())?;
            }
        }
    }
    Ok(submenu)
}

fn build_item(id: CommandId, tr: &Tr, ids: &mut HashMap<MenuId, CommandId>) -> muda::MenuItem {
    let spec = catalog::ALL.iter().find(|s| s.id == id).copied();
    let mut b = MenuItemBuilder::new().id(MenuId::new(id.0)).enabled(true);
    if let Some(spec) = spec {
        b = b.text(tr.t(spec.title));
    }
    ids.insert(MenuId::new(id.0), id);
    let built = b.build();
    if let Some(acc) = spec.and_then(|s| accelerator(&s)) {
        let _ = built.set_key_accelerator(Some(acc));
    }
    built
}

pub fn build(tr: &Tr) -> Result<MenuBar, muda::Error> {
    let mut ids = HashMap::new();
    let sep = PredefinedMenuItem::separator;

    let app = Submenu::with_items(
        tr.t("app-name"),
        true,
        &[
            &build_item(catalog::APP_ABOUT, tr, &mut ids),
            &build_item(catalog::APP_CHECK_UPDATES, tr, &mut ids),
            &sep(),
            &build_item(catalog::APP_SETTINGS, tr, &mut ids),
            &sep(),
            &PredefinedMenuItem::services(Some(&tr.t("menu-services"))),
            &sep(),
            &PredefinedMenuItem::hide(Some(&tr.t("menu-hide"))),
            &PredefinedMenuItem::hide_others(Some(&tr.t("menu-hide-others"))),
            &PredefinedMenuItem::show_all(Some(&tr.t("menu-show-all"))),
            &sep(),
            &build_item(catalog::APP_QUIT, tr, &mut ids),
        ],
    )?;
    let file = build_command_submenu(tr.t("menu-file"), FILE_ITEMS, tr, &mut ids)?;
    let edit = build_command_submenu(tr.t("menu-edit"), EDIT_ITEMS, tr, &mut ids)?;
    let image = build_command_submenu(tr.t("menu-image"), IMAGE_ITEMS, tr, &mut ids)?;
    let view = build_command_submenu(tr.t("menu-view"), VIEW_ITEMS, tr, &mut ids)?;
    let go = build_command_submenu(tr.t("menu-go"), GO_ITEMS, tr, &mut ids)?;
    let window = Submenu::new(tr.t("menu-window"), true);
    window.append(&PredefinedMenuItem::minimize(Some(&tr.t("menu-minimize"))))?;
    window.append(&PredefinedMenuItem::maximize(Some(&tr.t("menu-zoom"))))?;
    window.append(&sep())?;
    for entry in WINDOW_ITEMS {
        match entry {
            Some(id) => window.append(&build_item(*id, tr, &mut ids))?,
            None => window.append(&sep())?,
        }
    }
    window.append(&sep())?;
    window.append(&PredefinedMenuItem::bring_all_to_front(Some(&tr.t("menu-bring-all-to-front"))))?;
    let help = Submenu::with_items(
        tr.t("menu-help"),
        true,
        &[
            &build_item(catalog::VIEW_SHORTCUTS, tr, &mut ids),
            &sep(),
            &MenuItemBuilder::new().text(tr.t("menu-help-item")).enabled(false).build(),
        ],
    )?;
    let menu = Menu::with_items(&[&app, &file, &edit, &image, &view, &go, &window, &help])?;
    Ok(MenuBar { menu, ids, _submenus: vec![window, help] })
}

impl MenuBar {
    /// Installs the bar as the app's main menu. Call on the main thread once
    /// the application exists.
    pub fn install(&self) {
        self.menu.init_for_nsapp();
        if let Some(window) = self._submenus.first() {
            window.set_as_windows_menu_for_nsapp();
        }
        if let Some(help) = self._submenus.get(1) {
            help.set_as_help_menu_for_nsapp();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(id: CommandId) -> CommandSpec {
        *catalog::ALL.iter().find(|s| s.id == id).unwrap()
    }

    #[test]
    fn accelerator_matches_cmd_and_excludes_shift_only() {
        let export = accelerator(&spec(catalog::DEVELOP_EXPORT_SHEET)).unwrap();
        assert_eq!(export, KeyAccelerator::new(Modifiers::META, MKey::Character("e".into())));

        let inspector = accelerator(&spec(catalog::VIEW_TOGGLE_INSPECTOR)).unwrap();
        assert_eq!(inspector, KeyAccelerator::new(Modifiers::META, MKey::Character("i".into())));

        let new_tab = accelerator(&spec(catalog::TAB_NEW)).unwrap();
        assert_eq!(new_tab, KeyAccelerator::new(Modifiers::META, MKey::Character("t".into())));

        let close_tab = accelerator(&spec(catalog::TAB_CLOSE)).unwrap();
        assert_eq!(close_tab, KeyAccelerator::new(Modifiers::META, MKey::Character("w".into())));

        let close_win = accelerator(&spec(catalog::WINDOW_CLOSE)).unwrap();
        assert_eq!(close_win, KeyAccelerator::new(Modifiers::META | Modifiers::SHIFT, MKey::Character("w".into())));

        let reopen = accelerator(&spec(catalog::TAB_REOPEN)).unwrap();
        assert_eq!(reopen, KeyAccelerator::new(Modifiers::META | Modifiers::SHIFT, MKey::Character("t".into())));

        let shortcuts = accelerator(&spec(catalog::VIEW_SHORTCUTS)).unwrap();
        assert_eq!(shortcuts, KeyAccelerator::new(Modifiers::META, MKey::Character("/".into())));

        let split = accelerator(&spec(catalog::TAB_SPLIT)).unwrap();
        assert_eq!(split, KeyAccelerator::new(Modifiers::META, MKey::Character("d".into())));

        let split_right = accelerator(&spec(catalog::PANE_SPLIT_RIGHT)).unwrap();
        assert_eq!(split_right, KeyAccelerator::new(Modifiers::META, MKey::Character("\\".into())));

        let split_down = accelerator(&spec(catalog::PANE_SPLIT_DOWN)).unwrap();
        assert_eq!(split_down, KeyAccelerator::new(Modifiers::META | Modifiers::SHIFT, MKey::Character("\\".into())));

        let link = accelerator(&spec(catalog::VIEWER_LINK_TOGGLE)).unwrap();
        assert_eq!(link, KeyAccelerator::new(Modifiers::META | Modifiers::ALT, MKey::Character("l".into())));

        let copy_fn = accelerator(&spec(catalog::EDIT_COPY_FILENAME)).unwrap();
        assert_eq!(
            copy_fn,
            KeyAccelerator::new(Modifiers::META | Modifiers::ALT | Modifiers::CONTROL, MKey::Character("c".into()))
        );

        let copy_path = accelerator(&spec(catalog::EDIT_COPY_PATH)).unwrap();
        assert_eq!(copy_path, KeyAccelerator::new(Modifiers::META | Modifiers::ALT, MKey::Character("c".into())));

        let activity = accelerator(&spec(catalog::VIEW_ACTIVITY)).unwrap();
        assert_eq!(activity, KeyAccelerator::new(Modifiers::META | Modifiers::ALT, MKey::Character("0".into())));

        let focus_left = accelerator(&spec(catalog::PANE_FOCUS_LEFT)).unwrap();
        assert_eq!(focus_left, KeyAccelerator::new(Modifiers::META | Modifiers::ALT, MKey::Named(NamedKey::ArrowLeft)));

        let vcopy = accelerator(&spec(catalog::COPY_CREATE)).unwrap();
        assert_eq!(vcopy, KeyAccelerator::new(Modifiers::META, MKey::Character("'".into())));

        // Shift-only and bare shortcuts must not register AppKit key equivalents.
        assert!(accelerator(&spec(catalog::VIEW_TOGGLE_FOCUS)).is_none());
        assert!(accelerator(&spec(catalog::VIEW_CYCLE_LOG)).is_none());
        assert!(accelerator(&spec(catalog::ITEM_NOTE_POPOVER)).is_none());
        assert!(accelerator(&spec(catalog::VIEW_FOCUS_PEAKING)).is_none());
        assert!(accelerator(&spec(catalog::VIEW_CLIPPING_WARNING)).is_none());
    }

    #[test]
    fn menu_ids_map_all_expected_commands_and_localize() {
        let tr_en = Tr::new(crate::i18n::Language::English);
        let tr_de = Tr::new(crate::i18n::Language::German);
        let mut ids = HashMap::new();
        for id in [catalog::APP_ABOUT, catalog::APP_CHECK_UPDATES, catalog::APP_SETTINGS, catalog::APP_QUIT] {
            let prev = ids.insert(MenuId::new(id.0), id);
            assert!(prev.is_none(), "duplicate menu id {id}");
        }
        for list in [FILE_ITEMS, EDIT_ITEMS, IMAGE_ITEMS, VIEW_ITEMS, GO_ITEMS, WINDOW_ITEMS, HELP_ITEMS] {
            for id in list.iter().copied().flatten() {
                let prev = ids.insert(MenuId::new(id.0), id);
                assert!(prev.is_none(), "duplicate menu id {id}");
            }
        }
        let expected = [
            catalog::APP_ABOUT,
            catalog::APP_CHECK_UPDATES,
            catalog::APP_SETTINGS,
            catalog::APP_QUIT,
            catalog::PROJECT_NEW,
            catalog::PROJECT_OPEN,
            catalog::PROJECT_SAVE_AS,
            catalog::LIBRARY_ADD_FOLDER,
            catalog::LIBRARY_IMPORT_MEDIA,
            catalog::LIBRARY_SCAN,
            catalog::LIBRARY_RELINK,
            catalog::LIBRARY_DUPLICATES,
            catalog::LIBRARY_IMPORT_CAPTURE_ONE,
            catalog::DEVELOP_EXPORT_SHEET,
            catalog::DEVELOP_EXPORT_LUT,
            catalog::WINDOW_NEW,
            catalog::TAB_NEW,
            catalog::TAB_CLOSE,
            catalog::WINDOW_CLOSE,
            catalog::EDIT_UNDO,
            catalog::EDIT_REDO,
            catalog::EDIT_CUT,
            catalog::EDIT_COPY,
            catalog::EDIT_COPY_FILENAME,
            catalog::EDIT_COPY_PATH,
            catalog::EDIT_PASTE,
            catalog::EDIT_SELECT_ALL,
            catalog::DEVELOP_COPY,
            catalog::DEVELOP_PASTE,
            catalog::DEVELOP_PASTE_SELECTIVE,
            catalog::DEVELOP_SYNC_SELECTED,
            catalog::ITEM_NOTE_POPOVER,
            catalog::ITEM_BIN,
            catalog::DEVELOP_AUTO_LIGHT,
            catalog::DEVELOP_AUTO_WB,
            catalog::DEVELOP_AUTO_STRAIGHTEN,
            catalog::DEVELOP_RESET,
            catalog::ITEM_RATE,
            catalog::ITEM_REJECT,
            catalog::ITEM_LABEL,
            catalog::COPY_CREATE,
            catalog::VIEW_TOGGLE_SIDEBAR,
            catalog::VIEW_TOGGLE_INSPECTOR,
            catalog::VIEW_TOGGLE_EDIT,
            catalog::VIEW_FOCUS_SEARCH,
            catalog::PANE_SPLIT_RIGHT,
            catalog::PANE_SPLIT_DOWN,
            catalog::TAB_SPLIT,
            catalog::VIEWER_LINK_TOGGLE,
            catalog::PANE_FOCUS_LEFT,
            catalog::PANE_FOCUS_RIGHT,
            catalog::PANE_FOCUS_UP,
            catalog::PANE_FOCUS_DOWN,
            catalog::VIEW_TOGGLE_FOCUS,
            catalog::VIEW_FOCUS_PEAKING,
            catalog::VIEW_CLIPPING_WARNING,
            catalog::VIEW_TOGGLE_COMPARE,
            catalog::VIEW_BEFORE_TOGGLE,
            catalog::VIEW_SURROUND_CYCLE,
            catalog::VIEW_TOGGLE_FILMSTRIP,
            catalog::VIEW_CYCLE_LOG,
            catalog::WINDOW_FULL_SCREEN,
            catalog::SELECT_NEXT,
            catalog::SELECT_PREVIOUS,
            catalog::SELECT_FIRST,
            catalog::SELECT_LAST,
            catalog::VIEW_ACTIVITY,
            catalog::TAB_NEXT,
            catalog::TAB_PREVIOUS,
            catalog::TAB_REOPEN,
            catalog::VIEW_SHORTCUTS,
        ];
        assert_eq!(ids.len(), expected.len());
        for id in expected {
            assert_eq!(ids.get(&MenuId::new(id.0)), Some(&id), "missing menu_id for {id}");
            let s = spec(id);
            for tr in [&tr_en, &tr_de] {
                let title = tr.t(s.title);
                assert!(!title.is_empty() && title != s.title, "missing localization for {id} ({})", s.title);
            }
        }
    }
}

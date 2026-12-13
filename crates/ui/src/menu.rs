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
    Some(catalog::LIBRARY_ADD_FOLDER),
    Some(catalog::LIBRARY_SCAN),
    None,
    Some(catalog::DEVELOP_EXPORT_SHEET),
    None,
    Some(catalog::WINDOW_NEW),
    Some(catalog::TAB_NEW),
    Some(catalog::TAB_REOPEN),
    Some(catalog::TAB_CLOSE),
    Some(catalog::WINDOW_CLOSE),
];

const EDIT_ITEMS: &[Option<CommandId>] = &[
    Some(catalog::EDIT_UNDO),
    Some(catalog::EDIT_REDO),
    None,
    Some(catalog::EDIT_CUT),
    Some(catalog::EDIT_COPY),
    Some(catalog::EDIT_PASTE),
    Some(catalog::EDIT_SELECT_ALL),
    None,
    Some(catalog::DEVELOP_COPY),
    Some(catalog::DEVELOP_PASTE),
    Some(catalog::DEVELOP_PASTE_SELECTIVE),
    None,
    Some(catalog::ITEM_NOTE_POPOVER),
    Some(catalog::COPY_CREATE),
    Some(catalog::ITEM_BIN),
];

const VIEW_ITEMS: &[Option<CommandId>] = &[
    Some(catalog::VIEW_TOGGLE_SIDEBAR),
    Some(catalog::VIEW_TOGGLE_INSPECTOR),
    Some(catalog::VIEW_TOGGLE_EDIT),
    Some(catalog::VIEW_FOCUS_SEARCH),
    None,
    Some(catalog::TAB_SPLIT),
    Some(catalog::VIEW_TOGGLE_FOCUS),
    Some(catalog::VIEW_TOGGLE_COMPARE),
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
    let view = build_command_submenu(tr.t("menu-view"), VIEW_ITEMS, tr, &mut ids)?;
    let go = build_command_submenu(tr.t("menu-go"), GO_ITEMS, tr, &mut ids)?;
    let window = Submenu::with_items(
        tr.t("menu-window"),
        true,
        &[
            &PredefinedMenuItem::minimize(Some(&tr.t("menu-minimize"))),
            &PredefinedMenuItem::maximize(Some(&tr.t("menu-zoom"))),
            &sep(),
            &PredefinedMenuItem::bring_all_to_front(Some(&tr.t("menu-bring-all-to-front"))),
        ],
    )?;
    let help = Submenu::with_items(
        tr.t("menu-help"),
        true,
        &[
            &build_item(catalog::VIEW_SHORTCUTS, tr, &mut ids),
            &sep(),
            &MenuItemBuilder::new().text(tr.t("menu-help-item")).enabled(false).build(),
        ],
    )?;
    let menu = Menu::with_items(&[&app, &file, &edit, &view, &go, &window, &help])?;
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

        let vcopy = accelerator(&spec(catalog::COPY_CREATE)).unwrap();
        assert_eq!(vcopy, KeyAccelerator::new(Modifiers::META, MKey::Character("'".into())));

        // Shift-only and bare shortcuts must not register AppKit key equivalents.
        assert!(accelerator(&spec(catalog::VIEW_TOGGLE_FOCUS)).is_none());
        assert!(accelerator(&spec(catalog::VIEW_CYCLE_LOG)).is_none());
        assert!(accelerator(&spec(catalog::ITEM_NOTE_POPOVER)).is_none());
    }

    #[test]
    fn menu_ids_map_all_expected_commands_and_localize() {
        let tr = Tr::new(crate::i18n::Language::English);
        let mut ids = HashMap::new();
        for id in [catalog::APP_ABOUT, catalog::APP_CHECK_UPDATES, catalog::APP_SETTINGS, catalog::APP_QUIT] {
            ids.insert(MenuId::new(id.0), id);
        }
        for list in [FILE_ITEMS, EDIT_ITEMS, VIEW_ITEMS, GO_ITEMS, HELP_ITEMS] {
            for id in list.iter().copied().flatten() {
                ids.insert(MenuId::new(id.0), id);
            }
        }
        let expected = [
            catalog::APP_ABOUT,
            catalog::APP_CHECK_UPDATES,
            catalog::APP_SETTINGS,
            catalog::APP_QUIT,
            catalog::LIBRARY_ADD_FOLDER,
            catalog::LIBRARY_SCAN,
            catalog::DEVELOP_EXPORT_SHEET,
            catalog::WINDOW_NEW,
            catalog::TAB_NEW,
            catalog::TAB_REOPEN,
            catalog::TAB_CLOSE,
            catalog::WINDOW_CLOSE,
            catalog::EDIT_UNDO,
            catalog::EDIT_REDO,
            catalog::EDIT_CUT,
            catalog::EDIT_COPY,
            catalog::EDIT_PASTE,
            catalog::EDIT_SELECT_ALL,
            catalog::DEVELOP_COPY,
            catalog::DEVELOP_PASTE,
            catalog::DEVELOP_PASTE_SELECTIVE,
            catalog::ITEM_NOTE_POPOVER,
            catalog::COPY_CREATE,
            catalog::ITEM_BIN,
            catalog::VIEW_TOGGLE_SIDEBAR,
            catalog::VIEW_TOGGLE_INSPECTOR,
            catalog::VIEW_TOGGLE_EDIT,
            catalog::VIEW_FOCUS_SEARCH,
            catalog::TAB_SPLIT,
            catalog::VIEW_TOGGLE_FOCUS,
            catalog::VIEW_TOGGLE_COMPARE,
            catalog::VIEW_TOGGLE_FILMSTRIP,
            catalog::VIEW_CYCLE_LOG,
            catalog::WINDOW_FULL_SCREEN,
            catalog::SELECT_NEXT,
            catalog::SELECT_PREVIOUS,
            catalog::SELECT_FIRST,
            catalog::SELECT_LAST,
            catalog::VIEW_SHORTCUTS,
        ];
        assert_eq!(ids.len(), expected.len());
        for id in expected {
            assert_eq!(ids.get(&MenuId::new(id.0)), Some(&id), "missing menu_id for {id}");
            let s = spec(id);
            let title = tr.t(s.title);
            assert!(!title.is_empty() && title != s.title, "missing localization for {id} ({})", s.title);
        }
    }
}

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

pub fn build(tr: &Tr) -> Result<MenuBar, muda::Error> {
    let mut ids = HashMap::new();
    let mut item = |id: CommandId| {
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
    };
    let sep = PredefinedMenuItem::separator;

    let app = Submenu::with_items(
        tr.t("app-name"),
        true,
        &[
            &item(catalog::APP_ABOUT),
            &item(catalog::APP_CHECK_UPDATES),
            &sep(),
            &item(catalog::APP_SETTINGS),
            &sep(),
            &PredefinedMenuItem::services(Some(&tr.t("menu-services"))),
            &sep(),
            &PredefinedMenuItem::hide(Some(&tr.t("menu-hide"))),
            &PredefinedMenuItem::hide_others(Some(&tr.t("menu-hide-others"))),
            &PredefinedMenuItem::show_all(Some(&tr.t("menu-show-all"))),
            &sep(),
            &item(catalog::APP_QUIT),
        ],
    )?;
    let file = Submenu::with_items(
        tr.t("menu-file"),
        true,
        &[
            &item(catalog::WINDOW_NEW),
            &item(catalog::LIBRARY_ADD_FOLDER),
            &sep(),
            &item(catalog::LIBRARY_SCAN),
            &sep(),
            &item(catalog::WINDOW_CLOSE),
        ],
    )?;
    let edit = Submenu::with_items(
        tr.t("menu-edit"),
        true,
        &[
            &item(catalog::EDIT_UNDO),
            &item(catalog::EDIT_REDO),
            &sep(),
            &item(catalog::EDIT_CUT),
            &item(catalog::EDIT_COPY),
            &item(catalog::EDIT_PASTE),
            &item(catalog::EDIT_SELECT_ALL),
        ],
    )?;
    let view = Submenu::with_items(
        tr.t("menu-view"),
        true,
        &[
            &item(catalog::VIEW_TOGGLE_SIDEBAR),
            &item(catalog::VIEW_TOGGLE_INSPECTOR),
            &sep(),
            &item(catalog::VIEW_OPEN_SELECTED),
            &item(catalog::VIEW_TOGGLE_TEST_ANIMATION),
            &sep(),
            &item(catalog::WINDOW_FULL_SCREEN),
        ],
    )?;
    let go = Submenu::with_items(
        tr.t("menu-go"),
        true,
        &[&item(catalog::SELECT_NEXT), &item(catalog::SELECT_PREVIOUS), &item(catalog::SELECT_FIRST), &item(catalog::SELECT_LAST)],
    )?;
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
    let help = Submenu::with_items(tr.t("menu-help"), true, &[&MenuItemBuilder::new().text(tr.t("menu-help-item")).enabled(false).build()])?;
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

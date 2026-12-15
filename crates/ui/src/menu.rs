//! The native macOS menu bar, built from the command catalogue with `muda`.
//!
//! Items with a modifier carry the catalogue shortcut as a key equivalent,
//! so AppKit handles them (and shows them) like any Mac app. Bare-key
//! commands (arrows, Space) are listed without a key equivalent: a key
//! equivalent without a modifier would steal the key from text fields.
//!
//! `Image ▸ Rate` and `Image ▸ Color Label` are real nested `Submenu`s whose
//! child items carry explicit command arguments (`["5"]`..`["0"]`, `["red"]`..
//! `["pink"]`, `["none"]`) so clicking a submenu entry never dispatches bare
//! `(ITEM_LABEL, [])` or `(ITEM_RATE, [])`.

use std::collections::HashMap;

use mirume_core::{CommandId, CommandSpec, Key, catalog};
use muda::accelerator::{Key as MKey, KeyAccelerator, Modifiers, NamedKey};
use muda::{Menu, MenuId, MenuItemBuilder, PredefinedMenuItem, Submenu};

use crate::i18n::Tr;

pub struct MenuBar {
    pub menu: Menu,
    pub ids: HashMap<MenuId, CommandId>,
    pub args: HashMap<MenuId, Vec<String>>,
    items_by_cmd: HashMap<CommandId, Vec<muda::MenuItem>>,
    submenus_by_cmd: HashMap<CommandId, Submenu>,
    /// True while a modal sheet has greyed out the bar (see [`MenuBar::block_for_modal`]).
    modal_blocked: std::cell::Cell<bool>,
    /// Kept so Window (0), Help (1), and nested Image submenus stay registered with AppKit.
    _submenus: Vec<Submenu>,
}

/// Declarative parameterized submenu entry (`Image ▸ Rate`, `Image ▸ Color Label`).
#[derive(Clone, Copy, Debug)]
struct SubmenuCommandEntry {
    menu_id: &'static str,
    cmd: CommandId,
    arg: &'static str,
    /// Either a literal glyph string (when `is_i18n_key == false`, e.g. `"★★★★★"`)
    /// or a Fluent translation key (when `is_i18n_key == true`).
    label: &'static str,
    is_i18n_key: bool,
}

const RATE_SUBMENU_ITEMS: &[Option<SubmenuCommandEntry>] = &[
    Some(SubmenuCommandEntry {
        menu_id: "item.rate.5",
        cmd: catalog::ITEM_RATE,
        arg: "5",
        label: "★★★★★",
        is_i18n_key: false,
    }),
    Some(SubmenuCommandEntry {
        menu_id: "item.rate.4",
        cmd: catalog::ITEM_RATE,
        arg: "4",
        label: "★★★★",
        is_i18n_key: false,
    }),
    Some(SubmenuCommandEntry {
        menu_id: "item.rate.3",
        cmd: catalog::ITEM_RATE,
        arg: "3",
        label: "★★★",
        is_i18n_key: false,
    }),
    Some(SubmenuCommandEntry {
        menu_id: "item.rate.2",
        cmd: catalog::ITEM_RATE,
        arg: "2",
        label: "★★",
        is_i18n_key: false,
    }),
    Some(SubmenuCommandEntry {
        menu_id: "item.rate.1",
        cmd: catalog::ITEM_RATE,
        arg: "1",
        label: "★",
        is_i18n_key: false,
    }),
    None,
    Some(SubmenuCommandEntry {
        menu_id: "item.rate.0",
        cmd: catalog::ITEM_RATE,
        arg: "0",
        label: "menu-rate-clear",
        is_i18n_key: true,
    }),
    None,
    Some(SubmenuCommandEntry {
        menu_id: "item.reject",
        cmd: catalog::ITEM_REJECT,
        arg: "toggle",
        label: "cmd-item-reject",
        is_i18n_key: true,
    }),
];

const LABEL_SUBMENU_ITEMS: &[Option<SubmenuCommandEntry>] = &[
    Some(SubmenuCommandEntry {
        menu_id: "item.label.red",
        cmd: catalog::ITEM_LABEL,
        arg: "red",
        label: "label-red",
        is_i18n_key: true,
    }),
    Some(SubmenuCommandEntry {
        menu_id: "item.label.orange",
        cmd: catalog::ITEM_LABEL,
        arg: "orange",
        label: "label-orange",
        is_i18n_key: true,
    }),
    Some(SubmenuCommandEntry {
        menu_id: "item.label.yellow",
        cmd: catalog::ITEM_LABEL,
        arg: "yellow",
        label: "label-yellow",
        is_i18n_key: true,
    }),
    Some(SubmenuCommandEntry {
        menu_id: "item.label.green",
        cmd: catalog::ITEM_LABEL,
        arg: "green",
        label: "label-green",
        is_i18n_key: true,
    }),
    Some(SubmenuCommandEntry {
        menu_id: "item.label.blue",
        cmd: catalog::ITEM_LABEL,
        arg: "blue",
        label: "label-blue",
        is_i18n_key: true,
    }),
    Some(SubmenuCommandEntry {
        menu_id: "item.label.purple",
        cmd: catalog::ITEM_LABEL,
        arg: "purple",
        label: "label-purple",
        is_i18n_key: true,
    }),
    Some(SubmenuCommandEntry {
        menu_id: "item.label.pink",
        cmd: catalog::ITEM_LABEL,
        arg: "pink",
        label: "label-pink",
        is_i18n_key: true,
    }),
    None,
    Some(SubmenuCommandEntry {
        menu_id: "item.label.none",
        cmd: catalog::ITEM_LABEL,
        arg: "none",
        label: "filter-none",
        is_i18n_key: true,
    }),
];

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

const IMAGE_LEADING_ITEMS: &[Option<CommandId>] = &[
    Some(catalog::DEVELOP_AUTO_LIGHT),
    Some(catalog::DEVELOP_AUTO_WB),
    Some(catalog::DEVELOP_AUTO_STRAIGHTEN),
    Some(catalog::DEVELOP_RESET),
];

const IMAGE_TRAILING_ITEMS: &[Option<CommandId>] = &[Some(catalog::COPY_CREATE)];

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

fn resolve_from_maps(
    ids: &HashMap<MenuId, CommandId>,
    args: &HashMap<MenuId, Vec<String>>,
    menu_id: &MenuId,
) -> Option<(CommandId, Vec<String>)> {
    let cmd = *ids.get(menu_id)?;
    let cmd_args = args.get(menu_id).cloned().unwrap_or_default();
    Some((cmd, cmd_args))
}

fn build_command_submenu(
    title: String,
    entries: &[Option<CommandId>],
    tr: &Tr,
    ids: &mut HashMap<MenuId, CommandId>,
    items_by_cmd: &mut HashMap<CommandId, Vec<muda::MenuItem>>,
) -> Result<Submenu, muda::Error> {
    let submenu = Submenu::new(title, true);
    for entry in entries {
        match entry {
            Some(id) => {
                let built = build_item(*id, tr, ids, items_by_cmd);
                submenu.append(&built)?;
            }
            None => {
                submenu.append(&PredefinedMenuItem::separator())?;
            }
        }
    }
    Ok(submenu)
}

fn build_parameterized_submenu(
    title: String,
    entries: &[Option<SubmenuCommandEntry>],
    tr: &Tr,
    ids: &mut HashMap<MenuId, CommandId>,
    args: &mut HashMap<MenuId, Vec<String>>,
    items_by_cmd: &mut HashMap<CommandId, Vec<muda::MenuItem>>,
) -> Result<Submenu, muda::Error> {
    let submenu = Submenu::new(title, true);
    for entry in entries {
        match entry {
            Some(spec) => {
                let text = if spec.is_i18n_key {
                    tr.t(spec.label)
                } else {
                    spec.label.to_owned()
                };
                let mid = MenuId::new(spec.menu_id);
                let built = MenuItemBuilder::new().id(mid.clone()).text(text).enabled(true).build();
                ids.insert(mid.clone(), spec.cmd);
                args.insert(mid, vec![spec.arg.to_owned()]);
                items_by_cmd.entry(spec.cmd).or_default().push(built.clone());
                submenu.append(&built)?;
            }
            None => {
                submenu.append(&PredefinedMenuItem::separator())?;
            }
        }
    }
    Ok(submenu)
}

fn build_item(
    id: CommandId,
    tr: &Tr,
    ids: &mut HashMap<MenuId, CommandId>,
    items_by_cmd: &mut HashMap<CommandId, Vec<muda::MenuItem>>,
) -> muda::MenuItem {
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
    items_by_cmd.entry(id).or_default().push(built.clone());
    built
}

pub fn build(tr: &Tr) -> Result<MenuBar, muda::Error> {
    let mut ids = HashMap::new();
    let mut args = HashMap::new();
    let mut items_by_cmd = HashMap::new();
    let mut submenus_by_cmd = HashMap::new();
    let sep = PredefinedMenuItem::separator;

    let app = Submenu::with_items(
        tr.t("app-name"),
        true,
        &[
            &build_item(catalog::APP_ABOUT, tr, &mut ids, &mut items_by_cmd),
            &build_item(catalog::APP_CHECK_UPDATES, tr, &mut ids, &mut items_by_cmd),
            &sep(),
            &build_item(catalog::APP_SETTINGS, tr, &mut ids, &mut items_by_cmd),
            &sep(),
            &PredefinedMenuItem::services(Some(&tr.t("menu-services"))),
            &sep(),
            &PredefinedMenuItem::hide(Some(&tr.t("menu-hide"))),
            &PredefinedMenuItem::hide_others(Some(&tr.t("menu-hide-others"))),
            &PredefinedMenuItem::show_all(Some(&tr.t("menu-show-all"))),
            &sep(),
            &build_item(catalog::APP_QUIT, tr, &mut ids, &mut items_by_cmd),
        ],
    )?;
    let file = build_command_submenu(tr.t("menu-file"), FILE_ITEMS, tr, &mut ids, &mut items_by_cmd)?;
    let edit = build_command_submenu(tr.t("menu-edit"), EDIT_ITEMS, tr, &mut ids, &mut items_by_cmd)?;

    // `Image` menu with real nested `Rate` and `Color Label` submenus.
    let image = Submenu::new(tr.t("menu-image"), true);
    for entry in IMAGE_LEADING_ITEMS {
        match entry {
            Some(id) => image.append(&build_item(*id, tr, &mut ids, &mut items_by_cmd))?,
            None => image.append(&sep())?,
        }
    }
    image.append(&sep())?;
    let rate_submenu = build_parameterized_submenu(
        tr.t("cmd-item-rate"),
        RATE_SUBMENU_ITEMS,
        tr,
        &mut ids,
        &mut args,
        &mut items_by_cmd,
    )?;
    let label_submenu = build_parameterized_submenu(
        tr.t("cmd-item-label"),
        LABEL_SUBMENU_ITEMS,
        tr,
        &mut ids,
        &mut args,
        &mut items_by_cmd,
    )?;
    image.append(&rate_submenu)?;
    image.append(&label_submenu)?;
    submenus_by_cmd.insert(catalog::ITEM_RATE, rate_submenu.clone());
    submenus_by_cmd.insert(catalog::ITEM_LABEL, label_submenu.clone());
    image.append(&sep())?;
    for entry in IMAGE_TRAILING_ITEMS {
        match entry {
            Some(id) => image.append(&build_item(*id, tr, &mut ids, &mut items_by_cmd))?,
            None => image.append(&sep())?,
        }
    }

    let view = build_command_submenu(tr.t("menu-view"), VIEW_ITEMS, tr, &mut ids, &mut items_by_cmd)?;
    let go = build_command_submenu(tr.t("menu-go"), GO_ITEMS, tr, &mut ids, &mut items_by_cmd)?;
    let window = Submenu::new(tr.t("menu-window"), true);
    window.append(&PredefinedMenuItem::minimize(Some(&tr.t("menu-minimize"))))?;
    window.append(&PredefinedMenuItem::maximize(Some(&tr.t("menu-zoom"))))?;
    window.append(&sep())?;
    for entry in WINDOW_ITEMS {
        match entry {
            Some(id) => window.append(&build_item(*id, tr, &mut ids, &mut items_by_cmd))?,
            None => window.append(&sep())?,
        }
    }
    window.append(&sep())?;
    window.append(&PredefinedMenuItem::bring_all_to_front(Some(&tr.t("menu-bring-all-to-front"))))?;
    let help = Submenu::with_items(
        tr.t("menu-help"),
        true,
        &[
            &build_item(catalog::VIEW_SHORTCUTS, tr, &mut ids, &mut items_by_cmd),
            &sep(),
            &MenuItemBuilder::new().text(tr.t("menu-help-item")).enabled(false).build(),
        ],
    )?;
    let menu = Menu::with_items(&[&app, &file, &edit, &image, &view, &go, &window, &help])?;
    Ok(MenuBar {
        menu,
        ids,
        args,
        items_by_cmd,
        submenus_by_cmd,
        modal_blocked: std::cell::Cell::new(false),
        _submenus: vec![window, help, rate_submenu, label_submenu],
    })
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

    /// Resolves a clicked [`MenuId`] into its `(CommandId, args)` pair so
    /// parameterized submenu items (`Image ▸ Rate ▸ ★★★` -> `(ITEM_RATE, ["3"])`,
    /// `Image ▸ Color Label ▸ Pink` -> `(ITEM_LABEL, ["pink"])`) carry their
    /// exact target argument instead of an empty slice.
    pub fn resolve(&self, menu_id: &MenuId) -> Option<(CommandId, Vec<String>)> {
        resolve_from_maps(&self.ids, &self.args, menu_id)
    }

    /// Call at the *start* of a menu-state sync: when a modal sheet just closed,
    /// re-enables every command so the per-command pass that follows starts clean.
    pub fn release_modal(&self, modal: bool) {
        if !modal && self.modal_blocked.replace(false) {
            for items in self.items_by_cmd.values() {
                for item in items {
                    item.set_enabled(true);
                }
            }
            for submenu in self.submenus_by_cmd.values() {
                submenu.set_enabled(true);
            }
        }
    }

    /// Call at the *end* of a menu-state sync: while a modal sheet is open,
    /// disables every command `allowed` does not list (close/cancel, quit,
    /// text editing stay live).
    pub fn block_for_modal(&self, modal: bool, allowed: impl Fn(CommandId) -> bool) {
        if !modal {
            return;
        }
        self.modal_blocked.set(true);
        for (cmd, items) in &self.items_by_cmd {
            if !allowed(*cmd) {
                for item in items {
                    item.set_enabled(false);
                }
            }
        }
        for (cmd, submenu) in &self.submenus_by_cmd {
            if !allowed(*cmd) {
                submenu.set_enabled(false);
            }
        }
    }

    /// Dynamically enables or disables all menu items (and nested submenus)
    /// bound to `cmd`.
    pub fn set_command_enabled(&self, cmd: CommandId, enabled: bool) {
        if let Some(submenu) = self.submenus_by_cmd.get(&cmd) {
            submenu.set_enabled(enabled);
        }
        if let Some(items) = self.items_by_cmd.get(&cmd) {
            for item in items {
                item.set_enabled(enabled);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(id: CommandId) -> CommandSpec {
        *catalog::ALL.iter().find(|s| s.id == id).unwrap()
    }

    fn build_declarative_maps() -> (HashMap<MenuId, CommandId>, HashMap<MenuId, Vec<String>>) {
        let mut ids = HashMap::new();
        let mut args = HashMap::new();

        for id in [catalog::APP_ABOUT, catalog::APP_CHECK_UPDATES, catalog::APP_SETTINGS, catalog::APP_QUIT] {
            let prev = ids.insert(MenuId::new(id.0), id);
            assert!(prev.is_none(), "duplicate menu id {id}");
        }
        for list in [
            FILE_ITEMS,
            EDIT_ITEMS,
            IMAGE_LEADING_ITEMS,
            IMAGE_TRAILING_ITEMS,
            VIEW_ITEMS,
            GO_ITEMS,
            WINDOW_ITEMS,
            HELP_ITEMS,
        ] {
            for id in list.iter().copied().flatten() {
                let prev = ids.insert(MenuId::new(id.0), id);
                assert!(prev.is_none(), "duplicate menu id {id}");
            }
        }
        for sub_list in [RATE_SUBMENU_ITEMS, LABEL_SUBMENU_ITEMS] {
            for entry in sub_list.iter().copied().flatten() {
                let mid = MenuId::new(entry.menu_id);
                let prev = ids.insert(mid.clone(), entry.cmd);
                assert!(prev.is_none(), "duplicate submenu id {}", entry.menu_id);
                args.insert(mid, vec![entry.arg.to_owned()]);
            }
        }
        (ids, args)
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
    fn menu_ids_and_rate_label_submenus_resolve_with_exact_arguments_and_localize() {
        let tr_en = Tr::new(crate::i18n::Language::English);
        let tr_de = Tr::new(crate::i18n::Language::German);
        let (ids, args) = build_declarative_maps();

        // Bare `ITEM_RATE` / `ITEM_LABEL` must NOT exist as top-level argumentless items
        // (preventing the label-wipe & rating no-op bug!).
        assert!(!ids.contains_key(&MenuId::new(catalog::ITEM_RATE.0)));
        assert!(!ids.contains_key(&MenuId::new(catalog::ITEM_LABEL.0)));

        // Every Rate submenu item resolves to `(ITEM_RATE, ["0".."5"])` or `(ITEM_REJECT, ["toggle"])`.
        for stars in ["0", "1", "2", "3", "4", "5"] {
            let mid = MenuId::new(format!("item.rate.{stars}"));
            assert_eq!(
                resolve_from_maps(&ids, &args, &mid),
                Some((catalog::ITEM_RATE, vec![stars.to_owned()]))
            );
        }
        assert_eq!(
            resolve_from_maps(&ids, &args, &MenuId::new("item.reject")),
            Some((catalog::ITEM_REJECT, vec!["toggle".to_owned()]))
        );

        // Every Color Label submenu item (including Pink and None) resolves with its non-empty argument!
        for color in ["red", "orange", "yellow", "green", "blue", "purple", "pink", "none"] {
            let mid = MenuId::new(format!("item.label.{color}"));
            assert_eq!(
                resolve_from_maps(&ids, &args, &mid),
                Some((catalog::ITEM_LABEL, vec![color.to_owned()]))
            );
        }

        // Verify all localized submenu keys resolve cleanly in both English and German.
        for sub_list in [RATE_SUBMENU_ITEMS, LABEL_SUBMENU_ITEMS] {
            for entry in sub_list.iter().copied().flatten().filter(|e| e.is_i18n_key) {
                let en = tr_en.t(entry.label);
                let de = tr_de.t(entry.label);
                assert!(!en.is_empty() && en != entry.label, "missing EN translation for {}", entry.label);
                assert!(!de.is_empty() && de != entry.label, "missing DE translation for {}", entry.label);
            }
        }

        // Verify all non-submenu commands still map 1:1.
        let expected_direct = [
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
        for cmd in expected_direct {
            assert_eq!(
                resolve_from_maps(&ids, &args, &MenuId::new(cmd.0)),
                Some((cmd, Vec::new())),
                "missing direct menu command {cmd}"
            );
            let s = spec(cmd);
            let en = tr_en.t(s.title);
            let de = tr_de.t(s.title);
            assert!(!en.is_empty() && en != s.title, "missing EN translation for {}", s.title);
            assert!(!de.is_empty() && de != s.title, "missing DE translation for {}", s.title);
        }
    }
}

//! The command registry. Every user action is a command with a stable id
//! (plan, design rule 1): menus, shortcuts, the toolbar, the headless runner,
//! the tests and the benchmarks all go through it.
//!
//! The catalogue ([`catalog`]) declares every command once, with its title
//! (a Fluent message id), shortcut and scope. Handlers are registered by the
//! layer that owns the state: `session` for [`Scope::Session`] commands, which
//! run headless; the UI for [`Scope::Window`] commands, which need a window.

use std::collections::HashMap;

use serde::Serialize;

/// A stable command id, such as `library.add-folder`. Ids are part of the
/// scripting surface: never rename one, add a new id instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct CommandId(pub &'static str);

impl std::fmt::Display for CommandId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// Where a command can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Changes the session model only; runs headless.
    Session,
    /// Needs a window (full screen, sidebar, new window, quit).
    Window,
}

/// A keyboard shortcut in platform-neutral terms. `primary` is ⌘ on macOS
/// and Ctrl elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Shortcut {
    pub primary: bool,
    pub shift: bool,
    pub alt: bool,
    /// The Control key on macOS (unused elsewhere).
    pub ctrl: bool,
    pub key: Key,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Key {
    Char(char),
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Space,
    Enter,
    Escape,
}

impl Shortcut {
    pub const fn primary(key: Key) -> Self {
        Self { primary: true, shift: false, alt: false, ctrl: false, key }
    }
    pub const fn bare(key: Key) -> Self {
        Self { primary: false, shift: false, alt: false, ctrl: false, key }
    }
    pub const fn with_shift(mut self) -> Self {
        self.shift = true;
        self
    }
    pub const fn with_ctrl(mut self) -> Self {
        self.ctrl = true;
        self
    }
    pub const fn with_alt(mut self) -> Self {
        self.alt = true;
        self
    }
}

/// One command's declaration.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct CommandSpec {
    pub id: CommandId,
    /// Fluent message id of the menu title.
    pub title: &'static str,
    pub shortcut: Option<Shortcut>,
    pub scope: Scope,
    /// Argument synopsis for the headless runner, e.g. `<folder>`.
    pub args: &'static str,
}

/// What a command did. `data` is machine-readable for the headless runner.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Outcome {
    pub data: serde_json::Value,
}

impl Outcome {
    pub fn none() -> Self {
        Self::default()
    }
    pub fn data(data: serde_json::Value) -> Self {
        Self { data }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "error", content = "detail", rename_all = "kebab-case")]
pub enum CommandError {
    Unknown(String),
    NeedsWindow(String),
    BadArguments(String),
    Failed(String),
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(id) => write!(f, "unknown command {id}"),
            Self::NeedsWindow(id) => write!(f, "{id} needs a window"),
            Self::BadArguments(m) => write!(f, "bad arguments: {m}"),
            Self::Failed(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for CommandError {}

pub type Handler<C> = Box<dyn Fn(&mut C, &[String]) -> Result<Outcome, CommandError> + Send + Sync>;

/// Specs plus the handlers one context `C` provides.
pub struct Registry<C> {
    specs: Vec<CommandSpec>,
    index: HashMap<&'static str, usize>,
    handlers: HashMap<&'static str, Handler<C>>,
}

impl<C> Default for Registry<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> Registry<C> {
    /// A registry holding the whole catalogue and no handlers.
    pub fn new() -> Self {
        let specs = catalog::ALL.to_vec();
        let mut index = HashMap::new();
        for (i, spec) in specs.iter().enumerate() {
            let previous = index.insert(spec.id.0, i);
            assert!(previous.is_none(), "command {} declared twice", spec.id);
        }
        Self { specs, index, handlers: HashMap::new() }
    }

    pub fn specs(&self) -> &[CommandSpec] {
        &self.specs
    }

    pub fn spec(&self, id: &str) -> Option<&CommandSpec> {
        self.index.get(id).map(|&i| &self.specs[i])
    }

    /// Registers the handler for a declared command.
    pub fn on(
        &mut self,
        id: CommandId,
        handler: impl Fn(&mut C, &[String]) -> Result<Outcome, CommandError> + Send + Sync + 'static,
    ) {
        assert!(self.index.contains_key(id.0), "command {id} is not in the catalogue");
        let previous = self.handlers.insert(id.0, Box::new(handler));
        assert!(previous.is_none(), "command {id} has two handlers");
    }

    pub fn has_handler(&self, id: &str) -> bool {
        self.handlers.contains_key(id)
    }

    /// Runs a command by id.
    pub fn run(&self, ctx: &mut C, id: &str, args: &[String]) -> Result<Outcome, CommandError> {
        let spec = self.spec(id).ok_or_else(|| CommandError::Unknown(id.to_owned()))?;
        match self.handlers.get(id) {
            Some(handler) => handler(ctx, args),
            None if spec.scope == Scope::Window => Err(CommandError::NeedsWindow(id.to_owned())),
            None => Err(CommandError::Failed(format!("{id} has no handler"))),
        }
    }
}

/// Splits a runner line into the command id and its arguments. Arguments may
/// be double-quoted; `\"` and `\\` escape inside quotes. `#` starts a comment
/// outside quotes. Returns `None` for a blank or comment line.
pub fn parse_line(line: &str) -> Result<Option<(String, Vec<String>)>, CommandError> {
    let mut words = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let Some(&first) = chars.peek() else { break };
        if first == '#' {
            break;
        }
        let mut word = String::new();
        if first == '"' {
            chars.next();
            let mut closed = false;
            while let Some(c) = chars.next() {
                match c {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\\' => match chars.next() {
                        Some(e @ ('"' | '\\')) => word.push(e),
                        Some(e) => {
                            word.push('\\');
                            word.push(e);
                        }
                        None => break,
                    },
                    c => word.push(c),
                }
            }
            if !closed {
                return Err(CommandError::BadArguments("unclosed quote".into()));
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                word.push(c);
                chars.next();
            }
        }
        words.push(word);
    }
    if words.is_empty() {
        return Ok(None);
    }
    let id = words.remove(0);
    Ok(Some((id, words)))
}

/// Every command Mirume has. Menus are built from this list.
pub mod catalog {
    use super::{CommandId, CommandSpec, Key, Scope, Shortcut};

    macro_rules! commands {
        ($($konst:ident = $id:literal, $title:literal, $scope:ident, $args:literal, $shortcut:expr;)*) => {
            $(pub const $konst: CommandId = CommandId($id);)*
            pub const ALL: &[CommandSpec] = &[
                $(CommandSpec { id: $konst, title: $title, shortcut: $shortcut, scope: Scope::$scope, args: $args },)*
            ];
        };
    }

    commands! {
        APP_ABOUT = "app.about", "cmd-app-about", Window, "", None;
        APP_CHECK_UPDATES = "app.check-updates", "cmd-app-check-updates", Window, "", None;
        APP_SETTINGS = "app.settings", "cmd-app-settings", Window, "", Some(Shortcut::primary(Key::Char(',')));
        APP_QUIT = "app.quit", "cmd-app-quit", Window, "", Some(Shortcut::primary(Key::Char('q')));
        WINDOW_NEW = "window.new", "cmd-window-new", Window, "", Some(Shortcut::primary(Key::Char('n')));
        WINDOW_CLOSE = "window.close", "cmd-window-close", Window, "",
            Some(Shortcut::primary(Key::Char('w')).with_shift());
        WINDOW_FULL_SCREEN = "window.toggle-full-screen", "cmd-window-full-screen", Window, "",
            Some(Shortcut::primary(Key::Char('f')).with_ctrl());
        VIEW_TOGGLE_SIDEBAR = "view.toggle-sidebar", "cmd-view-toggle-sidebar", Window, "",
            Some(Shortcut::primary(Key::Char('s')).with_ctrl());
        VIEW_TOGGLE_INSPECTOR = "view.toggle-inspector", "cmd-view-toggle-inspector", Window, "",
            Some(Shortcut::primary(Key::Char('i')));
        VIEW_TOGGLE_EDIT = "view.toggle-edit", "cmd-view-toggle-edit", Window, "", None;
        VIEW_FOCUS_SEARCH = "view.focus-search", "cmd-view-focus-search", Window, "",
            Some(Shortcut::primary(Key::Char('f')));
        VIEW_SHORTCUTS = "view.shortcuts", "cmd-view-shortcuts", Window, "",
            Some(Shortcut::primary(Key::Char('/')));
        VIEW_ZOOM_TOGGLE = "view.zoom-toggle", "cmd-view-zoom-toggle", Window, "", None;
        ITEM_NOTE_POPOVER = "item.note-popover", "cmd-item-note-popover", Window, "", None;
        LIBRARY_CLEAR_CACHE = "library.clear-cache", "cmd-library-clear-cache", Window, "", None;
        LIBRARY_ADD_FOLDER = "library.add-folder", "cmd-library-add-folder", Session, "<folder>",
            Some(Shortcut::primary(Key::Char('o')));
        LIBRARY_ADD_FILES = "library.add-files", "cmd-library-add-files", Session, "<file>…", None;
        LIBRARY_REMOVE_FOLDER = "library.remove-folder", "cmd-library-remove-folder", Session, "<folder>", None;
        LIBRARY_SCAN = "library.scan", "cmd-library-scan", Session, "", Some(Shortcut::primary(Key::Char('r')));
        LIBRARY_THUMBNAILS = "library.thumbnails", "cmd-library-thumbnails", Session, "", None;
        LIBRARY_STATUS = "library.status", "cmd-library-status", Session, "", None;
        TEAM_STATUS = "team.status", "cmd-team-status", Session, "", None;
        TEAM_CREATE = "team.create", "cmd-team-create", Session, "<folder> <name> <author>", None;
        TEAM_JOIN = "team.join", "cmd-team-join", Session, "<folder> <author>", None;
        TEAM_ADD_ROOT = "team.add-root", "cmd-team-add-root", Session, "<folder> <name>", None;
        TEAM_SYNC = "team.sync", "cmd-team-sync", Session, "", None;
        TEAM_LEAVE = "team.leave", "cmd-team-leave", Session, "", None;
        SELECT_NEXT = "select.next", "cmd-select-next", Session, "", Some(Shortcut::bare(Key::Right));
        SELECT_PREVIOUS = "select.previous", "cmd-select-previous", Session, "", Some(Shortcut::bare(Key::Left));
        SELECT_FIRST = "select.first", "cmd-select-first", Session, "", Some(Shortcut::bare(Key::Home));
        SELECT_LAST = "select.last", "cmd-select-last", Session, "", Some(Shortcut::bare(Key::End));
        SELECT_INDEX = "select.index", "cmd-select-index", Session, "<index>", None;
        ITEM_RATE = "item.rate", "cmd-item-rate", Session, "<0..5>", None;
        ITEM_REJECT = "item.reject", "cmd-item-reject", Session, "<true|false|toggle>", None;
        ITEM_LABEL = "item.label", "cmd-item-label", Session, "<none|red|orange|yellow|green|blue|purple|pink>", None;
        ITEM_BIN = "item.bin", "cmd-item-bin", Session, "<true|false|toggle>", None;
        ITEM_NOTE = "item.note", "cmd-item-note", Session, "<text>", None;
        ITEM_TAG_ADD = "item.tag-add", "cmd-item-tag-add", Session, "<tag>", None;
        ITEM_TAG_REMOVE = "item.tag-remove", "cmd-item-tag-remove", Session, "<tag>", None;
        ALBUM_CREATE = "album.create", "cmd-album-create", Session, "<name>", None;
        ALBUM_ADD_SELECTED = "album.add-selected", "cmd-album-add-selected", Session, "<album_key>", None;
        ALBUM_REMOVE_SELECTED = "album.remove-selected", "cmd-album-remove-selected", Session, "<album_key>", None;
        ALBUM_DELETE = "album.delete", "cmd-album-delete", Session, "<album_key>", None;
        DEVELOP_STATUS = "develop.status", "cmd-develop-status", Session, "", None;
        DEVELOP_SET = "develop.set", "cmd-develop-set", Session, "<param> <value>", None;
        DEVELOP_RESET = "develop.reset", "cmd-develop-reset", Session, "", None;
        DEVELOP_UNDO = "develop.undo", "cmd-develop-undo", Session, "", None;
        DEVELOP_REDO = "develop.redo", "cmd-develop-redo", Session, "", None;
        DEVELOP_MASK_ADD = "develop.mask-add", "cmd-develop-mask-add", Session, "<linear|radial|luma> [exposure]", None;
        DEVELOP_MASK_CLEAR = "develop.mask-clear", "cmd-develop-mask-clear", Session, "", None;
        DEVELOP_EXPORT = "develop.export", "cmd-develop-export", Session, "<output-file> [jpeg|png8|png16|tiff16]", None;
        DEVELOP_SNAPSHOT_CREATE = "develop.snapshot-create", "cmd-develop-snapshot-create", Session, "<name>", None;
        DEVELOP_STYLE_SAVE = "develop.style-save", "cmd-develop-style-save", Session, "<name>", None;
        COPY_CREATE = "copy.create", "cmd-copy-create", Session, "", Some(Shortcut::primary(Key::Char('\'')));
        VIEW_OPEN_SELECTED = "view.open-selected", "cmd-view-open-selected", Session, "", None;
        VIEW_TOGGLE_FOCUS = "view.toggle-focus", "cmd-view-toggle-focus", Window, "",
            Some(Shortcut::bare(Key::Char('f')).with_shift());
        VIEW_TOGGLE_COMPARE = "view.toggle-compare", "cmd-view-toggle-compare", Window, "", None;
        VIEW_TOGGLE_FILMSTRIP = "view.toggle-filmstrip", "cmd-view-toggle-filmstrip", Window, "", None;
        TAB_NEW = "tab.new", "cmd-tab-new", Window, "", Some(Shortcut::primary(Key::Char('t')));
        TAB_CLOSE = "tab.close", "cmd-tab-close", Window, "", Some(Shortcut::primary(Key::Char('w')));
        TAB_REOPEN = "tab.reopen", "cmd-tab-reopen", Window, "",
            Some(Shortcut::primary(Key::Char('t')).with_shift());
        TAB_SPLIT = "tab.split", "cmd-tab-split", Window, "", Some(Shortcut::primary(Key::Char('d')));
        DEVELOP_EXPORT_SHEET = "develop.export-sheet", "cmd-develop-export-sheet", Window, "",
            Some(Shortcut::primary(Key::Char('e')));
        DEVELOP_COPY = "develop.copy", "cmd-develop-copy", Window, "",
            Some(Shortcut::primary(Key::Char('c')).with_shift());
        DEVELOP_PASTE = "develop.paste", "cmd-develop-paste", Window, "",
            Some(Shortcut::primary(Key::Char('v')).with_shift());
        DEVELOP_PASTE_SELECTIVE = "develop.paste-selective", "cmd-develop-paste-selective", Window, "",
            Some(Shortcut::primary(Key::Char('v')).with_shift().with_alt());
        DEVELOP_SYNC_SELECTED = "develop.sync-selected", "cmd-develop-sync-selected", Window, "", None;
        VIEW_CYCLE_LOG = "view.cycle-log", "cmd-view-cycle-log", Window, "", None;
        VIDEO_TOGGLE_PLAY = "video.toggle-play", "cmd-video-toggle-play", Window, "", None;
        VIEW_TOGGLE_TEST_ANIMATION = "view.toggle-test-animation", "cmd-view-toggle-test-animation", Window, "",
            Some(Shortcut::primary(Key::Char('t')).with_alt());
        EDIT_UNDO = "edit.undo", "cmd-edit-undo", Window, "", Some(Shortcut::primary(Key::Char('z')));
        EDIT_REDO = "edit.redo", "cmd-edit-redo", Window, "", Some(Shortcut::primary(Key::Char('z')).with_shift());
        EDIT_CUT = "edit.cut", "cmd-edit-cut", Window, "", Some(Shortcut::primary(Key::Char('x')));
        EDIT_COPY = "edit.copy", "cmd-edit-copy", Window, "", Some(Shortcut::primary(Key::Char('c')));
        EDIT_COPY_FILENAME = "edit.copy-filename", "cmd-edit-copy-filename", Window, "",
            Some(Shortcut::primary(Key::Char('c')).with_alt().with_ctrl());
        EDIT_COPY_PATH = "edit.copy-path", "cmd-edit-copy-path", Window, "",
            Some(Shortcut::primary(Key::Char('c')).with_alt());
        EDIT_PASTE = "edit.paste", "cmd-edit-paste", Window, "", Some(Shortcut::primary(Key::Char('v')));
        EDIT_SELECT_ALL = "edit.select-all", "cmd-edit-select-all", Window, "", Some(Shortcut::primary(Key::Char('a')));
        PROJECT_NEW = "project.new", "cmd-project-new", Window, "", None;
        PROJECT_OPEN = "project.open", "cmd-project-open", Window, "",
            Some(Shortcut::primary(Key::Char('o')).with_shift());
        PROJECT_SAVE_AS = "project.save-as", "cmd-project-save-as", Window, "",
            Some(Shortcut::primary(Key::Char('s')).with_shift());
        LIBRARY_IMPORT_MEDIA = "library.import-media", "cmd-library-import-media", Window, "",
            Some(Shortcut::primary(Key::Char('i')).with_shift());
        LIBRARY_RELINK = "library.relink", "cmd-library-relink", Window, "", None;
        LIBRARY_DUPLICATES = "library.duplicates", "cmd-library-duplicates", Window, "", None;
        LIBRARY_IMPORT_CAPTURE_ONE = "library.import-capture-one", "cmd-library-import-capture-one", Window, "", None;
        PANE_SPLIT_RIGHT = "pane.split-right", "cmd-pane-split-right", Window, "",
            Some(Shortcut::primary(Key::Char('\\')));
        PANE_SPLIT_DOWN = "pane.split-down", "cmd-pane-split-down", Window, "",
            Some(Shortcut::primary(Key::Char('\\')).with_shift());
        PANE_FOCUS_LEFT = "pane.focus-left", "cmd-pane-focus-left", Window, "",
            Some(Shortcut::primary(Key::Left).with_alt());
        PANE_FOCUS_RIGHT = "pane.focus-right", "cmd-pane-focus-right", Window, "",
            Some(Shortcut::primary(Key::Right).with_alt());
        PANE_FOCUS_UP = "pane.focus-up", "cmd-pane-focus-up", Window, "",
            Some(Shortcut::primary(Key::Up).with_alt());
        PANE_FOCUS_DOWN = "pane.focus-down", "cmd-pane-focus-down", Window, "",
            Some(Shortcut::primary(Key::Down).with_alt());
        PANE_FOCUS_NEXT = "pane.focus-next", "cmd-pane-focus-next", Window, "", None;
        PANE_FOCUS_PREV = "pane.focus-prev", "cmd-pane-focus-prev", Window, "", None;
        TAB_NEXT = "tab.next", "cmd-tab-next", Window, "",
            Some(Shortcut::primary(Key::Char(']')).with_shift());
        TAB_PREVIOUS = "tab.previous", "cmd-tab-previous", Window, "",
            Some(Shortcut::primary(Key::Char('[')).with_shift());
        VIEWER_LINK_TOGGLE = "viewer.link-toggle", "cmd-viewer-link-toggle", Window, "",
            Some(Shortcut::primary(Key::Char('l')).with_alt());
        VIEW_FOCUS_PEAKING = "view.focus-peaking", "cmd-view-focus-peaking", Window, "", None;
        VIEW_CLIPPING_WARNING = "view.clipping-warning", "cmd-view-clipping-warning", Window, "", None;
        VIEW_BEFORE_TOGGLE = "view.before-toggle", "cmd-view-before-toggle", Window, "", None;
        VIEW_MASK_OVERLAY = "view.mask-overlay", "cmd-view-mask-overlay", Window, "", None;
        VIEW_SURROUND_CYCLE = "view.surround-cycle", "cmd-view-surround-cycle", Window, "", None;
        VIEW_TOGGLE_RAW_JPEG = "view.toggle-raw-jpeg", "cmd-view-toggle-raw-jpeg", Window, "", None;
        VIEW_ACTIVITY = "view.activity", "cmd-view-activity", Window, "",
            Some(Shortcut::primary(Key::Char('0')).with_alt());
        DEVELOP_AUTO_LIGHT = "develop.auto-light", "cmd-develop-auto-light", Window, "", None;
        DEVELOP_AUTO_WB = "develop.auto-wb", "cmd-develop-auto-wb", Window, "", None;
        DEVELOP_AUTO_STRAIGHTEN = "develop.auto-straighten", "cmd-develop-auto-straighten", Window, "", None;
        DEVELOP_EXPORT_LUT = "develop.export-lut", "cmd-develop-export-lut", Window, "", None;
        TOOL_CROP = "tool.crop", "cmd-tool-crop", Window, "", None;
        TOOL_BRUSH = "tool.brush", "cmd-tool-brush", Window, "", None;
        TOOL_HEAL = "tool.heal", "cmd-tool-heal", Window, "", None;
        TOOL_BRUSH_SIZE_DEC = "tool.brush-size-dec", "cmd-tool-brush-size-dec", Window, "", None;
        TOOL_BRUSH_SIZE_INC = "tool.brush-size-inc", "cmd-tool-brush-size-inc", Window, "", None;
        VIDEO_SHUTTLE_REVERSE = "video.shuttle-reverse", "cmd-video-shuttle-reverse", Window, "", None;
        VIDEO_SHUTTLE_PAUSE = "video.shuttle-pause", "cmd-video-shuttle-pause", Window, "", None;
        VIDEO_SHUTTLE_FORWARD = "video.shuttle-forward", "cmd-video-shuttle-forward", Window, "", None;
        VIDEO_STEP_BACK = "video.step-back", "cmd-video-step-back", Window, "", None;
        VIDEO_STEP_FORWARD = "video.step-forward", "cmd-video-step-forward", Window, "", None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lines() {
        assert_eq!(parse_line("  # comment").unwrap(), None);
        assert_eq!(parse_line("").unwrap(), None);
        let (id, args) = parse_line(r#"library.add-folder "/a b/\"c\"" x # tail"#).unwrap().unwrap();
        assert_eq!(id, "library.add-folder");
        assert_eq!(args, vec![r#"/a b/"c""#.to_owned(), "x".to_owned()]);
        assert!(parse_line(r#"x "open"#).is_err());
    }

    #[test]
    fn runs_and_scopes() {
        let mut reg: Registry<u32> = Registry::new();
        reg.on(catalog::SELECT_NEXT, |n, _| {
            *n += 1;
            Ok(Outcome::none())
        });
        let mut n = 0;
        reg.run(&mut n, "select.next", &[]).unwrap();
        assert_eq!(n, 1);
        assert_eq!(reg.run(&mut n, "nope", &[]).unwrap_err(), CommandError::Unknown("nope".into()));
        assert_eq!(reg.run(&mut n, "app.quit", &[]).unwrap_err(), CommandError::NeedsWindow("app.quit".into()));
    }

    #[test]
    fn ids_are_well_formed() {
        for spec in catalog::ALL {
            let id = spec.id.0;
            assert!(id.contains('.') && id.chars().all(|c| c.is_ascii_lowercase() || c == '.' || c == '-'), "{id}");
            assert!(spec.title.starts_with("cmd-"), "{id}");
        }
    }
}

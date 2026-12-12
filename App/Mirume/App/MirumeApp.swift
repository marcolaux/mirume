import AppKit
import MirumeCoordinator
import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI
import UniformTypeIdentifiers

extension UTType {
    /// Declared here as well as in the Info.plist: the save panels need a type
    /// to filter on, and a string literal at three call sites is a typo waiting
    /// to happen.
    static let mirumeProject = UTType(
        exportedAs: "wtf.laux.mirume.project"
    )
}

@main
struct MirumeApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        // The library window is AppKit now — `AppDelegate` owns the one
        // `LibraryWindowController` (docs/APPKIT-SHELL-PLAN.md, step 2), so
        // there is no `WindowGroup` any more. What stays in SwiftUI are the
        // secondary scenes and the menu bar. The commands attach to this
        // scene — the one always present — and read the app-level
        // `CommandSource`, so the AppKit window can be first without any
        // SwiftUI scene knowing about it.
        Settings {
            SettingsView(launch: delegate.launch, updater: delegate.updater)
        }
        // Every command reads `delegate.launch.commands` — the app-level
        // source — and gates on its key flag, instead of on `@FocusedValue`.
        // Nothing here changes a title or a shortcut: the menu delivers what
        // it did when the `WindowGroup` was here.
        .commands {
            CommandGroup(after: .appInfo) {
                CheckForUpdatesCommand(updater: delegate.updater)
            }
            CommandGroup(replacing: .newItem) {
                NewTabCommands(commands: delegate.launch.commands)
                Divider()
                ProjectCommands(commands: delegate.launch.commands)
                Divider()
                AddMediaCommand(commands: delegate.launch.commands)
                ImportCaptureOneCommand(commands: delegate.launch.commands)
                FindDuplicatesCommand(commands: delegate.launch.commands)
            }
            CommandGroup(replacing: .saveItem) {
                CloseTabCommands(commands: delegate.launch.commands)
                Divider()
                SaveProjectCommand(commands: delegate.launch.commands)
                Divider()
                ExportCommand(commands: delegate.launch.commands)
                ExportLookCommand(commands: delegate.launch.commands)
            }
            // Replaced rather than added to: the stock Undo/Redo pair is wired
            // to an `UndoManager` this app does not use, so it would sit there
            // permanently greyed out next to a working one.
            CommandGroup(replacing: .undoRedo) {
                UndoRedoCommands(commands: delegate.launch.commands)
            }
            // In the Edit menu, where a Mac user looks for it. Remove from
            // Library carries ⌘⌫; plain Delete stays the grid's and the
            // viewer's, and moves to the Bin (`LibraryProjectModel.requestDelete`).
            CommandGroup(after: .pasteboard) {
                CopyCommands(commands: delegate.launch.commands)
                Divider()
                AdjustmentCommands(commands: delegate.launch.commands)
                Divider()
                CreateVirtualCopyCommand(commands: delegate.launch.commands)
                RemoveFromLibraryCommand(commands: delegate.launch.commands)
            }
            CommandGroup(after: .textEditing) {
                FindCommand(commands: delegate.launch.commands)
            }
            CommandGroup(after: .sidebar) {
                ShowInfoCommand(commands: delegate.launch.commands)
                Divider()
                CompareCommands(commands: delegate.launch.commands)
                Divider()
                FocusModeCommand(commands: delegate.launch.commands)
                LinkFullViewCommand(commands: delegate.launch.commands)
                FilmstripEdgeCommand(commands: delegate.launch.commands)
                FilmstripPinCommand(commands: delegate.launch.commands)
                Divider()
                SplitCommands(commands: delegate.launch.commands)
                Divider()
                TabBarVisibilityCommand(commands: delegate.launch.commands)
            }
            CommandGroup(before: .windowList) {
                TabNavigationCommands(commands: delegate.launch.commands)
                Divider()
            }
            CommandGroup(after: .help) {
                KeyboardShortcutsCommand()
            }
        }

        // Window ▸ Activity, single-instance, ⌥⌘0 as in Mail. Declared as a
        // scene so the status bar can open it by id and the Window menu lists
        // it without a command of our own.
        Window("Activity", id: ActivityView.windowID) {
            ActivityView(launch: delegate.launch)
        }
        .keyboardShortcut("0", modifiers: [.option, .command])
        .defaultSize(width: 720, height: 520)

        // Help ▸ Keyboard Shortcuts (⌘/), and `?` in the viewer. Single-instance
        // so repeated presses bring the existing reference window forward.
        Window("Keyboard Shortcuts", id: KeyboardShortcutsView.windowID) {
            KeyboardShortcutsView()
        }
        .defaultSize(width: 740, height: 560)
    }
}

/// `Mirume ▸ Check for Updates…`, sitting directly below `About Mirume`.
private struct CheckForUpdatesCommand: View {
    let updater: UpdateController

    var body: some View {
        Button("Check for Updates…") {
            updater.checkForUpdates()
        }
        .disabled(!updater.canCheckForUpdates)
    }
}

/// `View ▸ Show Inspector` / `Hide Inspector`.
///
/// The grid and the viewer both answer to a bare `I`, which is what a
/// photographer's hand reaches for and what every other key in this app looks
/// like. A bare letter cannot be a menu shortcut — it would be swallowed by the
/// filename search field — so the menu carries ⌘I instead, and exists to make
/// the panel findable at all.
private struct ShowInfoCommand: View {
    let commands: CommandSource
    private var model: LibraryProjectModel? { commands.library }

    var body: some View {
        Button(model?.showsInspector == true ? "Hide Inspector" : "Show Inspector") {
            model?.toggleInspector()
        }
        .keyboardShortcut("i", modifiers: .command)
        .disabled(model == nil || !commands.libraryWindowIsKey)
    }
}

/// `Help ▸ Keyboard Shortcuts` (`⌘/`). Opens the single-instance reference
/// window; the viewer's `?` opens the same scene by id.
private struct KeyboardShortcutsCommand: View {
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        Button("Keyboard Shortcuts") {
            openWindow(id: KeyboardShortcutsView.windowID)
        }
        .keyboardShortcut("/", modifiers: .command)
    }
}

/// `Edit ▸ Find…` — ⌘F into the active grid pane's filename search bar.
/// Available whenever the focused pane is showing a grid (not a viewer or
/// Full-Window Focus Mode). (A bare `F` is full screen, in the grid and the
/// viewer alike; ⇧F is Focus Mode.)
private struct FindCommand: View {
    let commands: CommandSource

    var body: some View {
        Button("Find…") {
            commands.beginFilenameSearch?()
        }
        .keyboardShortcut("f", modifiers: .command)
        .disabled(commands.library == nil || !commands.libraryWindowIsKey
                   || commands.workspace?.isFocusModeActive == true
                   || commands.workspace?.activeTab.viewer.isOpen == true)
    }
}

/// `File ▸ Add to Import Session…` and `Add in Place…`: the two ways to add
/// (`AddMode`), each opening the Open panel set to it.
///
/// Reads the app-level command source, so it keeps meaning the library once
/// this window is one project and, from step 2 on, no SwiftUI scene at all.
private struct AddMediaCommand: View {
    let commands: CommandSource
    private var model: LibraryProjectModel? { commands.library }

    var body: some View {
        // Lightroom's Import key for the session; ⌘O keeps meaning what it
        // always did here, adding where things are.
        Button(AddMode.importSession.menuTitle) { model?.chooseMedia(.importSession) }
            .keyboardShortcut("i", modifiers: [.command, .shift])
            .disabled(model == nil || !commands.libraryWindowIsKey)
        Button(AddMode.inPlace.menuTitle) { model?.chooseMedia(.inPlace) }
            .keyboardShortcut("o", modifiers: .command)
            .disabled(model == nil || !commands.libraryWindowIsKey)
    }
}

/// `File ▸ New Window`, `New Project…`, `Open Project…` and the recent list.
///
/// Projects are documents but deliberately *not* `NSDocument`s: one is a live
/// SQLite file with an advisory lock, written continuously as the user works,
/// rather than something read into memory and written back. The stock document
/// architecture would fight that on every axis — dirty state, save panels,
/// autosave-in-place — for nothing it gives us.
private struct ProjectCommands: View {
    let commands: CommandSource
    private var model: LibraryProjectModel? { commands.library }
    private var services: AppServices? { commands.services }
    private var windows: WindowManager? { commands.windowManager }

    var body: some View {
        let history = services?.projects.history ?? []
        let legacy = services?.legacyRecents.urls ?? []

        // D1 & D2: ⌘N opens a new window duplicating the active window's
        // project (or restoring the last project when no window is open).
        Button("New Window") {
            windows?.openNewWindow()
        }
        .keyboardShortcut("n", modifiers: .command)
        .disabled(services == nil || windows == nil)

        Button("New Project…") {
            if let model, commands.libraryWindowIsKey {
                ProjectPanels.newProject(model)
            } else if let windows {
                ProjectPanels.newProjectInNewWindow(windows)
            }
        }
        .keyboardShortcut("n", modifiers: [.command, .shift])
        .disabled(services == nil)

        Button("Open Project…") {
            if let model, commands.libraryWindowIsKey {
                ProjectPanels.openProject(model)
            } else if let windows {
                ProjectPanels.openProjectInNewWindow(windows)
            }
        }
        .keyboardShortcut("o", modifiers: [.command, .shift])
        .disabled(services == nil)

        Button("Open Project in New Window…") {
            if let windows { ProjectPanels.openProjectInNewWindow(windows) }
        }
        .keyboardShortcut("o", modifiers: [.command, .shift, .option])
        .disabled(services == nil || windows == nil)

        // Finder's way with a shared name: the folder is appended. Over both
        // lists, so a name in each is told apart too.
        let titles = ProjectMenuTitles.titles(
            for: history.map { (name: $0.displayName, path: $0.path) }
                + legacy.map { (name: $0.deletingPathExtension().lastPathComponent, path: $0.path(percentEncoded: false)) }
        )
        Menu("Open Recent") {
            ForEach(Array(history.enumerated()), id: \.element.id) { index, entry in
                Button(titles[index]) {
                    let openInNew = NSEvent.modifierFlags.contains(.option)
                        || !commands.libraryWindowIsKey
                        || model == nil
                    if openInNew {
                        windows?.openNewWindow(for: entry)
                    } else if let model {
                        Task { await model.openProject(entry) }
                    }
                }
            }
            // The old list, until each entry is opened or the menu cleared.
            if !legacy.isEmpty {
                if !history.isEmpty { Divider() }
                ForEach(Array(legacy.enumerated()), id: \.element) { index, url in
                    Button(titles[history.count + index]) {
                        let openInNew = NSEvent.modifierFlags.contains(.option)
                            || !commands.libraryWindowIsKey
                            || model == nil
                        if openInNew {
                            windows?.openNewWindow(projectURL: url)
                        } else if let model {
                            Task { await model.openProject(url) }
                        }
                    }
                }
            }
            if !history.isEmpty || !legacy.isEmpty {
                Divider()
                Button("Clear Menu") {
                    guard let services else { return }
                    services.legacyRecents.clear()
                    Task { try? await services.projects.clearHistory() }
                }
            }
        }
        .disabled(services == nil || (history.isEmpty && legacy.isEmpty))
    }
}

/// `File ▸ Find Duplicates…`.
///
/// The library keeps two copies of one shot as two files, deliberately —
/// they are two files, and folding them together would make one vanish from
/// the grid along with whatever had been said about it. This is how somebody
/// finds them and decides.
private struct FindDuplicatesCommand: View {
    let commands: CommandSource
    private var model: LibraryProjectModel? { commands.library }

    var body: some View {
        Button("Find Duplicates…") { model?.findDuplicates() }
            .disabled(model == nil || !commands.libraryWindowIsKey)
    }
}

/// `File ▸ Import Capture One Catalog…`.
private struct ImportCaptureOneCommand: View {
    let commands: CommandSource
    private var model: LibraryProjectModel? { commands.library }

    var body: some View {
        Button("Import Capture One Catalog…") { model?.showsCaptureOneImport = true }
            .disabled(model == nil || !commands.libraryWindowIsKey)
    }
}

/// `File ▸ Save As…` — and only that.
///
/// There is no `Save`, because there is nothing to save: every change commits
/// as it is made (PLAN.md, "continuous save, not document-style save"). This
/// command gives an unnamed session a name and a place, which is a copy and a
/// reopen rather than a flush.
private struct SaveProjectCommand: View {
    let commands: CommandSource
    private var model: LibraryProjectModel? { commands.library }

    var body: some View {
        Button("Save As…") { if let model { ProjectPanels.saveAs(model) } }
            .keyboardShortcut("s", modifiers: [.command, .shift])
            .disabled(model == nil || !commands.libraryWindowIsKey)
    }
}

/// `Edit ▸ Undo` and `Redo`: one history per window — removals from the
/// library, edits, ratings, moves to the Bin and moves to the Trash
/// (`LibraryProjectModel.UndoEntry`). The item names the step it would take back —
/// "Undo Remove 42 Items" rather than a bare "Undo", which is no answer at all
/// when two changes happened seconds apart. While a text field has the
/// keyboard both items belong to the field instead (`typing`, below).
private struct UndoRedoCommands: View {
    let commands: CommandSource
    private var model: LibraryProjectModel? { commands.library }

    var body: some View {
        Button(undoTitle) {
            if typing { NSApp.sendAction(Selector(("undo:")), to: nil, from: nil) } else { model?.undo() }
        }
        .keyboardShortcut("z", modifiers: .command)
        .disabled(!typing && (!(model?.canUndo ?? false) || !commands.libraryWindowIsKey))
        Button(redoTitle) {
            if typing { NSApp.sendAction(Selector(("redo:")), to: nil, from: nil) } else { model?.redo() }
        }
        .keyboardShortcut("z", modifiers: [.command, .shift])
        .disabled(!typing && (!(model?.canRedo ?? false) || !commands.libraryWindowIsKey))
    }

    /// While a text field has the keyboard these two are its undo, as in any
    /// Mac app: sent down the responder chain, where the window hands them to
    /// the field's own undo manager. They replaced the stock items, so nothing
    /// else would. Asked of the window at the moment of the click as well: the
    /// flag is a render behind a field that has just taken focus.
    private var typing: Bool {
        commands.isEditingText || NSApp.keyWindow?.firstResponder is NSText
    }

    private var undoTitle: String {
        guard !typing, let name = model?.undoActionName else { return String(localized: "Undo") }
        return String(localized: "Undo \(name)")
    }

    private var redoTitle: String {
        guard !typing, let name = model?.redoActionName else { return String(localized: "Redo") }
        return String(localized: "Redo \(name)")
    }
}

/// `Edit ▸ Remove from Library…`.
///
/// Never "Delete", here least of all: this sits in the menu where Delete
/// normally means the file is gone. It removes our records and nothing else
/// (invariant 1), and the confirmation says which.
private struct RemoveFromLibraryCommand: View {
    let commands: CommandSource
    private var tab: WorkspaceTabModel? { commands.activeTab }

    var body: some View {
        Button(title) { tab?.requestRemoveSelection() }
            // ⌘⌫, not plain Delete: a menu key equivalent is matched before the
            // responder chain ever runs, so claiming Delete here would take it
            // away from the grid — where it has to work whether or not this
            // menu item happens to be enabled.
            .keyboardShortcut(.delete, modifiers: .command)
            .disabled((tab?.selection.isEmpty ?? true) || !commands.libraryWindowIsKey)
    }

    /// Counted, the way the grid's context menu words the same command.
    private var title: String {
        let count = tab?.selection.count ?? 0
        return count > 1
            ? String(localized: "Remove \(count) Items from Library…")
            : String(localized: "Remove from Library…")
    }
}

/// `Edit ▸ Create Virtual Copy`, ⌘' as in Lightroom.
///
/// Acts on the frame in front of you when the viewer is up, the selection
/// otherwise — the same rule, for the same reason, as `CopyCommands`: the
/// viewer does not write its position back to the selection as you arrow.
private struct CreateVirtualCopyCommand: View {
    let commands: CommandSource
    private var tab: WorkspaceTabModel? { commands.activeTab }
    private var viewer: ViewerModel? { commands.viewer }

    var body: some View {
        Button(title) { create() }
            .keyboardShortcut("'", modifiers: .command)
            .disabled(target.isEmpty || !commands.libraryWindowIsKey)
    }

    private var target: Set<AssetID> {
        guard let viewer else { return [] }
        if viewer.isOpen { return viewer.currentID.map { [$0] } ?? [] }
        return tab?.selection ?? []
    }

    private var title: String {
        target.count > 1
            ? String(localized: "Create \(target.count) Virtual Copies")
            : String(localized: "Create Virtual Copy")
    }

    private func create() {
        guard let tab, let viewer else { return }
        guard viewer.isOpen else {
            tab.createVirtualCopiesOfSelection()
            return
        }
        let ids = target
        let contents = tab.contents
        Task {
            if let made = await tab.project.makeVirtualCopies(of: ids, contents: contents).first {
                viewer.reveal(made)
            }
        }
    }
}

/// `View ▸ Filmstrip on Left` / `▸ Filmstrip at Bottom`.
///
/// The same stored edge the strip's own button writes, so the choice is
/// discoverable without hovering the strip to find its button first. The item
/// names where the strip will *go*, not where it is — a toggle that flipped
/// names and meanings between platforms has always read as a question about
/// state, and this skips the question entirely.
private struct FilmstripEdgeCommand: View {
    let commands: CommandSource
    @AppStorage(AppSettings.Key.filmstripEdge) private var filmstripOnLeft = true

    var body: some View {
        Button(filmstripOnLeft
            ? String(localized: "Filmstrip at Bottom")
            : String(localized: "Filmstrip on Left")) {
            filmstripOnLeft.toggle()
        }
        // No model behind this one — the choice is a stored setting — but the
        // strip it moves belongs to the library window, so it sits in front
        // with the rest. That is one deliberate change from `@FocusedValue`
        // scope, which left it enabled over Settings.
        .disabled(!commands.libraryWindowIsKey)
    }
}

/// `View ▸ Pin Filmstrip`, a checkmark item.
///
/// The same stored pin the strip's own button writes, one level above the
/// hover-to-find. Not a `Show`/`Hide` pair, and no title that flips: pinning
/// changes how the strip behaves, not whether it is on screen — the kind of
/// state macOS answers with a checkmark, as QuickTime answers Loop with one.
private struct FilmstripPinCommand: View {
    let commands: CommandSource
    @AppStorage(AppSettings.Key.filmstripPinned) private var filmstripPinned = false

    var body: some View {
        Toggle("Pin Filmstrip", isOn: $filmstripPinned)
            .disabled(!commands.libraryWindowIsKey)
    }
}

/// The app's delegate. Owns the single `LaunchState`, `WindowManager`, and
/// Sparkle `UpdateController` for all open `LibraryWindowController`s.
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    let launch: LaunchState
    let windowManager: WindowManager
    let updater: UpdateController

    override init() {
        let launch = LaunchState()
        let manager = WindowManager(launch: launch)
        self.launch = launch
        self.windowManager = manager
        self.updater = UpdateController()
        super.init()
        launch.windowManager = manager
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        AppNotifications.shared.activate()
        // The windows are visible before the library starts opening, matching
        // the launch spinner: every window of the last session where there is
        // one (`session.json`), else one on the last project. A project
        // Finder opened the app with arrives through `application(_:open:)`,
        // waits in `OpenRequests` until the library is open, and then finds
        // a restored window already showing it or opens beside them.
        windowManager.restoreSessionOrOpenInitialWindow()
        launch.openLibraryIfNeeded()
    }

    /// Dock click or `open -a`: restore miniaturized window or open a new one
    /// when none are visible.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        windowManager.handleReopen(hasVisibleWindows: flag)
        return true
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    /// The last edit reaches the library (and its sidecar) before the app
    /// exits; `LaunchState` bounds the wait.
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        // The session first, while every window is still open and in order —
        // and then nothing more: the windows AppKit closes on the way out
        // must not leave an empty `session.json` behind. Closing the last
        // window by hand quits too (see above); by then it is already gone,
        // the session saved here has no windows, and the next launch opens
        // the last project the way it always did.
        windowManager.saveSessionNow()
        windowManager.beginTermination()
        let now = launch.finishBeforeTerminating {
            sender.reply(toApplicationShouldTerminate: true)
        }
        return now ? .terminateNow : .terminateLater
    }

    func application(_ application: NSApplication, open urls: [URL]) {
        OpenRequests.shared.receive(urls)
    }
}

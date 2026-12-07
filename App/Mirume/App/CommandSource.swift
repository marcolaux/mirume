import AppKit
import MirumeDevelop
import Observation

/// The one place every menu command reads its models from, replacing
/// `@FocusedValue`.
///
/// Tracks whichever `LibraryWindowController` is currently key (and remembers
/// the most recently active one while Settings or Activity is in front), so
/// every menu command automatically targets the frontmost library window and
/// greys out when a secondary window is key.
@MainActor
@Observable
final class CommandSource {
    /// The library window that is currently key (or owns the key sheet/popover).
    /// Nil when Settings, Activity, Keyboard Shortcuts, or no window is key.
    private(set) var keyController: LibraryWindowController?

    /// The most recently active library window (survives while Settings or
    /// Activity is in front, so Settings ▸ Immich knows which project "Add to
    /// Mirume" targets). Cleared only when all library windows close.
    private(set) var lastActiveController: LibraryWindowController?

    /// App-scoped services, set once `.ready`. Allows File ▸ New Window and
    /// File ▸ Open Recent to work even when no library window is open.
    var services: AppServices?
    @ObservationIgnored weak var windowManager: WindowManager?

    /// Bumped whenever the active controller populates its workspace/project
    /// models (`LibraryWindowController` is not `@Observable`), so SwiftUI
    /// commands re-evaluate instead of staying stuck on launch's nil state.
    private(set) var targetRevision = 0

    var libraryWindowIsKey: Bool {
        _ = targetRevision
        return keyController != nil
    }

    /// Commands read from the key window when one is key, falling back to
    /// `lastActiveController` for menu titles and Settings/Activity queries.
    private var target: LibraryWindowController? {
        _ = targetRevision
        return keyController ?? lastActiveController
    }

    var project: LibraryProjectModel? { target?.projectModel }
    /// `project` under the name the library-wide commands use.
    var library: LibraryProjectModel? { target?.projectModel }
    var workspace: WorkspaceController? { target?.workspace }
    /// The window's focused tab: what selection, grid and viewer commands act
    /// on.
    var activeTab: WorkspaceTabModel? { target?.workspace?.activeTab }
    var viewer: ViewerModel? { target?.workspace?.activeTab.viewer }
    var develop: DevelopModel? { target?.workspace?.activeTab.develop }
    var export: ExportModel? { target?.windowModels?.export }
    var activeProject: ProjectSession? { target?.projectSession }
    var beginFilenameSearch: (() -> Void)? { target?.beginFilenameSearch }
    /// Focus to the pane visually next to the focused one. Through the window
    /// controller, which knows where the panes are and moves the keys along.
    var focusAdjacentPane: ((NavigationDirection) -> Void)? {
        guard let target else { return nil }
        return { [weak target] direction in _ = target?.focusAdjacentPane(direction) }
    }

    /// True while the key window's first responder is text being edited: a
    /// field editor or a text view, in whichever window. Edit ▸ Undo belongs
    /// to the typing then, not to the library's history.
    private(set) var isEditingText = false
    @ObservationIgnored private var responderObservation: NSKeyValueObservation?
    @ObservationIgnored private weak var responderWindow: NSWindow?

    init() {
        let center = NotificationCenter.default
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
            center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.refreshKeyFlag() }
            }
        }
    }

    func controllerClosed(_ controller: LibraryWindowController) {
        if keyController === controller { keyController = nil }
        if lastActiveController === controller {
            lastActiveController = windowManager?.controllers.last
        }
        refreshKeyFlag()
    }

    /// Resolves the currently key `LibraryWindowController` even if a window
    /// notification hasn't updated `keyController` yet.
    var activeKeyController: LibraryWindowController? {
        if let keyController { return keyController }
        guard let key = NSApp.keyWindow else { return nil }
        return (key.windowController as? LibraryWindowController)
            ?? (key.sheetParent?.windowController as? LibraryWindowController)
            ?? (key.parent?.windowController as? LibraryWindowController)
    }

    func noteTargetContentChanged() {
        targetRevision &+= 1
        refreshKeyFlag()
    }

    func refreshKeyFlag() {
        let key = NSApp.keyWindow
        let matched = windowManager?.controller(for: key)
        if keyController !== matched { keyController = matched }
        if let matched, lastActiveController !== matched {
            lastActiveController = matched
        } else if lastActiveController != nil,
                  let windowManager,
                  !windowManager.controllers.contains(where: { $0 === lastActiveController }) {
            lastActiveController = windowManager.controllers.last
        }

        if key !== responderWindow {
            responderWindow = key
            responderObservation = key?.observe(\.firstResponder) { [weak self] _, _ in
                Task { @MainActor in self?.refreshTextFlag() }
            }
        }
        refreshTextFlag()
    }

    private func refreshTextFlag() {
        let editing = NSApp.keyWindow?.firstResponder is NSText
        if editing != isEditingText { isEditingText = editing }
    }
}

import AppKit
import MirumeCoordinator
import MirumeCore
import MirumeDB
import MirumeDevelop
import Observation

/// Owns every open `LibraryWindowController`, manages window creation,
/// cascading, frame persistence, disambiguated titles when 2+ windows share a
/// project, external URL routing, Dock reopen, and multi-window quit flushing.
@MainActor
@Observable
final class WindowManager {
    enum InitialProject: Sendable {
        case restoreLast
        case open(URL)
        case create(URL)
    }

    private static let frameKey = "libraryWindowFrame"
    private static let legacyFrameKey = "NSWindow Frame Mirume Library"

    private let launch: LaunchState
    private(set) var controllers: [LibraryWindowController] = []

    @ObservationIgnored private var nextCascadePoint: NSPoint = .zero
    @ObservationIgnored private var hasResumedInterruptedScans = false
    /// Tracks in-flight recipe DB writes from recently closed windows' tabs so a
    /// quick `⌘W` followed by `⌘Q` still awaits them before exiting.
    @ObservationIgnored private var pendingClosedSaves: [UUID: Task<AssetID?, Never>] = [:]

    // Session restore (docs/MULTI-WINDOW-PLAN.md §3.8).
    @ObservationIgnored private let sessionStore: SessionSnapshotStore
    /// True while `restoreSessionOrOpenInitialWindow` builds the windows, so
    /// the half-restored set never overwrites the session being restored.
    @ObservationIgnored private(set) var isRestoringSession = false
    /// True from the moment a quit is asked for: the session was saved then,
    /// with every window alive and in order, and whatever AppKit closes on
    /// the way out must not write an emptier one over it.
    @ObservationIgnored private(set) var isTerminating = false
    @ObservationIgnored private var sessionSaveTask: Task<Void, Never>?
    /// What is on disk, so an unchanged session is not rewritten.
    @ObservationIgnored private var lastSavedSession: SessionSnapshot?
    /// Bookmarks of open projects by path, made off the main thread — a
    /// project on the NAS makes `bookmarkData` a network round trip. A nil
    /// value is a bookmark that could not be made; the path still restores.
    @ObservationIgnored private var projectBookmarks: [String: Data?] = [:]
    @ObservationIgnored private var bookmarksInFlight: Set<String> = []
    /// Restored full-screen windows, entered one at a time: each gets its own
    /// Space, and AppKit drops a second transition asked for mid-animation.
    @ObservationIgnored private var fullScreenQueue: [LibraryWindowController] = []
    @ObservationIgnored private weak var fullScreenRestoreCurrent: LibraryWindowController?
    /// The window a restore brings to the front once any full-screen entries
    /// are done, since each of those takes the screen for itself.
    @ObservationIgnored private weak var restoredActive: LibraryWindowController?

    init(launch: LaunchState) {
        self.launch = launch
        self.sessionStore = SessionSnapshotStore.forThisFlavour()
    }

    // MARK: - Window creation

    /// Opens the first library window at launch.
    @discardableResult
    func openInitialWindow() -> LibraryWindowController {
        let shouldResume = !hasResumedInterruptedScans
        hasResumedInterruptedScans = true
        return makeAndShowController(initialProject: .restoreLast, resumeInterruptedScans: shouldResume)
    }

    /// Opens a new library window.
    ///
    /// - Parameter projectURL: When `nil` (the `File ▸ New Window` / `⌘N`
    ///   default, D2), duplicates the currently active or last-active window's
    ///   project — falling back to restoring the last project if no window is
    ///   open.
    /// - Parameter creating: When `true` alongside a `projectURL`, creates a
    ///   brand-new empty `.mirume` project at `projectURL`.
    @discardableResult
    func openNewWindow(projectURL: URL? = nil, creating: Bool = false) -> LibraryWindowController {
        let initial: InitialProject
        if let projectURL {
            initial = creating ? .create(projectURL) : .open(projectURL)
        } else if let currentURL = preferredSourceController()?.projectSession?.url {
            initial = .open(currentURL)
        } else {
            initial = .restoreLast
        }
        return makeAndShowController(initialProject: initial, resumeInterruptedScans: false)
    }

    /// Opens a history entry in a new window (e.g. `⌥`-clicking an item in
    /// `Open Recent` or the sidebar switcher).
    @discardableResult
    func openNewWindow(for entry: ProjectHistoryEntry) -> LibraryWindowController {
        let controller = makeAndShowController(
            initialProject: .open(URL(filePath: entry.path)),
            resumeInterruptedScans: false
        )
        return controller
    }

    /// "Open in New Window": another window on `projectURL` — shared with
    /// whoever already has it open — starting at `initialView`.
    ///
    /// - Parameter source: the window that asked, whose size the new one takes.
    ///   A right-click does not make a window key, so it has to be named.
    /// - Parameter topLeft: where a tab or image torn off the window was let
    ///   go, in screen coordinates: the new window's top-left corner lands
    ///   near it, kept on that screen. Nil cascades off `source`.
    @discardableResult
    func openWindow(
        on projectURL: URL,
        initialView: InitialViewConfig,
        relativeTo source: LibraryWindowController?,
        topLeft: NSPoint? = nil
    ) -> LibraryWindowController {
        makeAndShowController(
            initialProject: .open(projectURL),
            resumeInterruptedScans: false,
            initialView: initialView,
            relativeTo: source,
            topLeft: topLeft
        )
    }

    private func makeAndShowController(
        initialProject: InitialProject,
        resumeInterruptedScans: Bool,
        initialView: InitialViewConfig? = nil,
        relativeTo source: LibraryWindowController? = nil,
        topLeft: NSPoint? = nil
    ) -> LibraryWindowController {
        let controller = LibraryWindowController(
            launch: launch,
            windowManager: self,
            initialProject: initialProject,
            resumeInterruptedScans: resumeInterruptedScans,
            initialView: initialView
        )
        if let window = controller.window {
            applyInitialFrame(to: window, relativeTo: source)
            if let topLeft { place(window, near: topLeft) }
        }
        controllers.append(controller)
        controller.showWindow(nil)
        controller.window?.makeKeyAndOrderFront(nil)
        refreshWindowTitles()
        launch.commands.refreshKeyFlag()
        scheduleSessionSave()
        return controller
    }

    // MARK: - External open & Dock reopen

    /// Routes an external `.mirume` project URL (Finder double-click, D7):
    /// brings an existing window showing that project to front; otherwise
    /// reuses a sole empty Untitled window; otherwise opens a new window.
    @discardableResult
    func openProjectURL(_ url: URL) async -> LibraryWindowController {
        let key = await ProjectRegistry.fileKey(for: url)
        // A window knows its project only once it has opened it. At launch
        // the restored windows are still opening theirs, and a Finder
        // double-click on one of them must find it rather than open a twin.
        for controller in controllers {
            await controller.waitForInitialLoad()
        }
        if let existing = controllers.first(where: { $0.projectSession?.fileKey == key }) {
            bringToFront(existing)
            return existing
        }
        if controllers.count == 1, let sole = controllers.first {
            await sole.waitForInitialLoad()
            if sole.isEmptyUntouchedUntitled, let model = sole.projectModel {
                await model.openProject(url)
                bringToFront(sole)
                refreshWindowTitles()
                return sole
            }
        }
        let created = openNewWindow(projectURL: url)
        await created.waitForInitialLoad()
        refreshWindowTitles()
        return created
    }

    /// Returns the active (or last-active) library window, opening one if none
    /// exists, and awaits its initial project load so scans or imports never
    /// race into an unloaded session.
    func activeOrCreateController() async -> LibraryWindowController {
        let controller = preferredSourceController() ?? openNewWindow()
        await controller.waitForInitialLoad()
        return controller
    }

    /// Dock click or `open -a Mirume`.
    func handleReopen(hasVisibleWindows: Bool) {
        if hasVisibleWindows { return }
        if let miniaturized = (preferredSourceController() ?? controllers.last),
           let window = miniaturized.window,
           window.isMiniaturized {
            window.deminiaturize(nil)
            window.makeKeyAndOrderFront(nil)
            return
        }
        if let existing = preferredSourceController() ?? controllers.last {
            existing.showWindow(nil)
            existing.window?.makeKeyAndOrderFront(nil)
            return
        }
        openNewWindow()
    }

    func bringToFront(_ controller: LibraryWindowController) {
        guard let window = controller.window else { return }
        if window.isMiniaturized { window.deminiaturize(nil) }
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    // MARK: - Lookup & teardown

    func controller(for window: NSWindow?) -> LibraryWindowController? {
        guard let window else { return nil }
        return controllers.first { controller in
            guard let own = controller.window else { return false }
            return own === window || window.sheetParent === own || window.parent === own
        }
    }

    private func preferredSourceController() -> LibraryWindowController? {
        if let key = launch.commands.keyController, controllers.contains(where: { $0 === key }) {
            return key
        }
        if let last = launch.commands.lastActiveController, controllers.contains(where: { $0 === last }) {
            return last
        }
        return controllers.last
    }

    func windowDidClose(_ controller: LibraryWindowController, saveTasks: [Task<AssetID?, Never>]) {
        controllers.removeAll { $0 === controller }
        for saveTask in saveTasks {
            let token = UUID()
            pendingClosedSaves[token] = saveTask
            Task { [weak self] in
                _ = await saveTask.value
                self?.pendingClosedSaves.removeValue(forKey: token)
            }
        }
        fullScreenQueue.removeAll { $0 === controller }
        refreshWindowTitles()
        launch.commands.controllerClosed(controller)
        // Closing windows one by one is the user's doing and is remembered;
        // the windows a quit takes down are not — that session was saved
        // when the quit began.
        if !isTerminating { scheduleSessionSave() }
    }

    // MARK: - Disambiguated titles (D3)

    /// Keeps clean titles when unique (`"Trip 2026"`), and appends `" — 1"`,
    /// `" — 2"`, … when 2+ windows currently display the same project so both
    /// the Window menu and the Edit Conflict banner distinguish them cleanly.
    func refreshWindowTitles() {
        var groups: [ProjectRegistry.FileKey: [LibraryWindowController]] = [:]
        for controller in controllers {
            guard let key = controller.projectSession?.fileKey else {
                controller.disambiguationIndex = nil
                controller.updateTitle()
                continue
            }
            groups[key, default: []].append(controller)
        }
        for (_, group) in groups {
            if group.count <= 1 {
                for controller in group {
                    controller.disambiguationIndex = nil
                    controller.updateTitle()
                }
            } else {
                // Keep existing distinct indices where possible; fill gaps sequentially.
                var used = Set<Int>()
                var unassigned: [LibraryWindowController] = []
                for controller in group {
                    if let existing = controller.disambiguationIndex, existing >= 1, used.insert(existing).inserted {
                        continue
                    }
                    unassigned.append(controller)
                }
                var next = 1
                for controller in unassigned {
                    while used.contains(next) { next += 1 }
                    controller.disambiguationIndex = next
                    used.insert(next)
                    next += 1
                }
                for controller in group {
                    controller.updateTitle()
                }
            }
        }
    }

    // MARK: - Frame persistence & cascading

    func recordFrame(of window: NSWindow) {
        UserDefaults.standard.set(window.frameDescriptor, forKey: Self.frameKey)
    }

    private func applyInitialFrame(to window: NSWindow, relativeTo source: LibraryWindowController?) {
        let visibleReference = source?.window
            ?? preferredSourceController()?.window
            ?? controllers.last?.window

        if let reference = visibleReference {
            // Secondary window: match the reference window's size and cascade
            // cleanly off it so windows never stack pixel-for-pixel.
            let refFrame = reference.frame
            window.setFrame(refFrame, display: false)
            if nextCascadePoint == .zero {
                nextCascadePoint = NSPoint(x: refFrame.minX, y: refFrame.maxY)
            }
            nextCascadePoint = window.cascadeTopLeft(from: nextCascadePoint)
            return
        }

        // First window: restore saved frame (seeded once from legacy autosave),
        // or center at the default 1280×840.
        let defaults = UserDefaults.standard
        if let saved = defaults.string(forKey: Self.frameKey)
            ?? defaults.string(forKey: Self.legacyFrameKey),
           !saved.isEmpty {
            window.setFrame(from: saved)
            nextCascadePoint = NSPoint(x: window.frame.minX, y: window.frame.maxY)
        } else {
            window.center()
            nextCascadePoint = NSPoint(x: window.frame.minX, y: window.frame.maxY)
        }
    }

    /// A torn-off window under the pointer that let it go: its top-left
    /// corner a little up and left of `point`, its size the cascade's, all
    /// of it inside the visible frame of the screen the pointer is on.
    private func place(_ window: NSWindow, near point: NSPoint) {
        let screen = NSScreen.screens.first { $0.frame.contains(point) } ?? window.screen ?? NSScreen.main
        guard let visible = screen?.visibleFrame else { return }
        var frame = window.frame
        frame.size.width = min(frame.width, visible.width)
        frame.size.height = min(frame.height, visible.height)
        frame.origin.x = point.x - 80
        frame.origin.y = point.y + 12 - frame.height
        frame.origin.x = min(max(frame.minX, visible.minX), visible.maxX - frame.width)
        frame.origin.y = min(max(frame.minY, visible.minY), visible.maxY - frame.height)
        window.setFrame(frame, display: false)
    }

    // MARK: - Session snapshot: saving

    /// A save half a second after the last change. Every window change asks
    /// for one; the session is read when it runs, not when it was asked for.
    func scheduleSessionSave() {
        guard !isRestoringSession, !isTerminating else { return }
        sessionSaveTask?.cancel()
        sessionSaveTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(500))
            guard !Task.isCancelled, let self, !self.isRestoringSession, !self.isTerminating else { return }
            self.sessionSaveTask = nil
            self.saveSessionNow()
        }
    }

    /// Captures every open window and writes `session.json` now, on the main
    /// thread: a few kilobytes to the local library folder, and a write that
    /// cannot be overtaken by an older one still in flight.
    func saveSessionNow() {
        sessionSaveTask?.cancel()
        sessionSaveTask = nil
        // Each project's layout from the window it follows — front to back,
        // so a project nobody has claimed yet follows its frontmost window.
        // The projects debounce and skip unchanged layouts, and the quit
        // path writes whatever is still pending (`ProjectRegistry.shutdownAll`).
        for controller in controllersFrontToBack() {
            controller.pushWorkspaceLayoutToProject()
        }
        let session = captureSession()
        guard session != lastSavedSession else { return }
        do {
            try sessionStore.save(session)
            lastSavedSession = session
        } catch {
            // The last good file stays; the next change tries again. Nothing
            // about the session is worth interrupting the user for.
        }
    }

    /// Called from `applicationShouldTerminate`, after the final save: from
    /// here on nothing writes the session.
    func beginTermination() {
        isTerminating = true
        sessionSaveTask?.cancel()
        sessionSaveTask = nil
    }

    /// Every window that has something to restore, front to back.
    private func captureSession() -> SessionSnapshot {
        let active = preferredSourceController()
        var windows: [WindowSnapshot] = []
        var activeIndex: Int?
        for controller in controllersFrontToBack() {
            guard var window = controller.sessionSnapshot(isPendingFullScreen: isPendingFullScreen(controller))
            else { continue }
            if window.projectBookmark == nil {
                window.projectBookmark = bookmark(forProjectAt: window.projectPath)
            }
            if controller === active { activeIndex = windows.count }
            windows.append(window)
        }
        return SessionSnapshot(windows: windows, activeWindowIndex: activeIndex)
    }

    /// Z-order from AppKit's window list; windows not in it (in the Dock, or
    /// on another Space) after the rest, the most recently opened first.
    private func controllersFrontToBack() -> [LibraryWindowController] {
        var depth: [Int: Int] = [:]
        for (index, window) in NSApp.orderedWindows.enumerated() where depth[window.windowNumber] == nil {
            depth[window.windowNumber] = index
        }
        return controllers.enumerated().sorted { lhs, rhs in
            let left = lhs.element.window.flatMap { depth[$0.windowNumber] } ?? Int.max
            let right = rhs.element.window.flatMap { depth[$0.windowNumber] } ?? Int.max
            if left != right { return left < right }
            return lhs.offset > rhs.offset
        }.map(\.element)
    }

    /// The cached bookmark for a project, starting one off the main thread
    /// the first time a path is seen. The save that runs before it lands
    /// stores the path alone, and the bookmark's arrival asks for another.
    private func bookmark(forProjectAt path: String) -> Data? {
        if let cached = projectBookmarks[path] { return cached }
        guard bookmarksInFlight.insert(path).inserted else { return nil }
        let url = URL(filePath: path)
        Task.detached(priority: .utility) { [weak self] in
            let data = try? url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
            await self?.storeBookmark(data, forProjectAt: path)
        }
        return nil
    }

    private func storeBookmark(_ data: Data?, forProjectAt path: String) {
        bookmarksInFlight.remove(path)
        projectBookmarks[path] = .some(data)
        if data != nil { scheduleSessionSave() }
    }

    // MARK: - Session snapshot: restoring

    /// The launch: every window of the last session, or — with no session, an
    /// unreadable one, or none of its projects still there — the one window
    /// on the last project that `openInitialWindow` has always opened.
    func restoreSessionOrOpenInitialWindow() {
        guard let session = sessionStore.load(), !session.windows.isEmpty else {
            openInitialWindow()
            return
        }
        lastSavedSession = session

        let ownUntitled = sessionStore.url.deletingLastPathComponent()
            .appending(path: ProjectRestore.untitledName, directoryHint: .notDirectory)
        // A project that is gone — deleted, or on a volume not mounted now —
        // is skipped rather than opened as an empty window with a banner.
        var entries: [(index: Int, snapshot: WindowSnapshot, url: URL)] = []
        for (index, snapshot) in session.windows.enumerated() {
            guard let url = Self.resolveProject(of: snapshot, ownUntitled: ownUntitled) else { continue }
            entries.append((index, snapshot, url))
        }
        guard !entries.isEmpty else {
            openInitialWindow()
            return
        }

        let wantedActive = session.validActiveWindowIndex ?? 0
        let active = entries.first { $0.index == wantedActive && !$0.snapshot.isMiniaturized }
            ?? entries.first { !$0.snapshot.isMiniaturized }
            ?? entries[0]

        isRestoringSession = true
        defer { isRestoringSession = false }
        hasResumedInterruptedScans = true

        let screens = NSScreen.screens.map { WindowFrameRect($0.visibleFrame) }
        var activeController: LibraryWindowController?
        var toMiniaturize: [LibraryWindowController] = []
        var toFullScreen: [LibraryWindowController] = []

        // Back to front, each ordered above the last, so the stack comes back
        // as it was.
        for entry in entries.reversed() {
            var snapshot = entry.snapshot
            snapshot.projectPath = entry.url.path(percentEncoded: false)
            snapshot.frame = snapshot.frame.clamped(onto: screens, minSize: (width: 880, height: 560))
            if let bookmark = snapshot.projectBookmark {
                projectBookmarks[snapshot.projectPath] = .some(bookmark)
            }
            let isActive = entry.index == active.index
            let controller = LibraryWindowController(
                launch: launch,
                windowManager: self,
                initialProject: .open(entry.url),
                // The interrupted scans resume once per launch, not per window.
                resumeInterruptedScans: isActive,
                initialView: InitialViewConfig(snapshot),
                restoredSnapshot: snapshot
            )
            controllers.append(controller)
            if let window = controller.window {
                // Exactly where it was, screen permitting — not cascaded.
                window.setFrame(snapshot.frame.nsRect, display: false)
                controller.noteRestoredFrame()
                window.orderFront(nil)
            }
            if isActive { activeController = controller }
            if snapshot.isFullScreen {
                toFullScreen.append(controller)
            } else if snapshot.isMiniaturized {
                toMiniaturize.append(controller)
            }
        }

        if let front = controllers.last?.window {
            nextCascadePoint = NSPoint(x: front.frame.minX, y: front.frame.maxY)
        }
        if let window = activeController?.window, !toMiniaturize.contains(where: { $0 === activeController }) {
            window.makeKeyAndOrderFront(nil)
        }
        for controller in toMiniaturize {
            controller.window?.miniaturize(nil)
        }
        refreshWindowTitles()
        launch.commands.refreshKeyFlag()

        // Full screen last, one window at a time, the active one last of all
        // so its Space is the one the user lands in.
        restoredActive = activeController
        fullScreenQueue = toFullScreen.filter { $0 !== activeController }
            + toFullScreen.filter { $0 === activeController }
        DispatchQueue.main.async { [weak self] in
            self?.advanceFullScreenRestore()
        }
    }

    /// The bookmark first — it follows a renamed or moved project — then the
    /// path. Neither mounts a volume: a NAS that is not mounted now means the
    /// window is skipped, not a login prompt at launch.
    private static func resolveProject(of snapshot: WindowSnapshot, ownUntitled: URL) -> URL? {
        var candidates: [URL] = []
        if let data = snapshot.projectBookmark {
            var isStale = false
            if let url = try? URL(
                resolvingBookmarkData: data,
                options: [.withoutUI, .withoutMounting],
                relativeTo: nil,
                bookmarkDataIsStale: &isStale
            ) {
                candidates.append(url)
            }
        }
        candidates.append(URL(filePath: snapshot.projectPath))
        return candidates.first { url in
            ProjectRestore.mayRestore(url, ownUntitled: ownUntitled)
                && FileManager.default.fileExists(atPath: url.path(percentEncoded: false))
        }
    }

    private func isPendingFullScreen(_ controller: LibraryWindowController) -> Bool {
        fullScreenRestoreCurrent === controller || fullScreenQueue.contains { $0 === controller }
    }

    private func advanceFullScreenRestore() {
        guard fullScreenRestoreCurrent == nil else { return }
        while !fullScreenQueue.isEmpty {
            let next = fullScreenQueue.removeFirst()
            guard controllers.contains(where: { $0 === next }),
                  let window = next.window, window.isVisible,
                  !window.styleMask.contains(.fullScreen)
            else { continue }
            fullScreenRestoreCurrent = next
            window.toggleFullScreen(nil)
            // A transition AppKit never starts reports nothing; this one moves on.
            Task { [weak self, weak next] in
                try? await Task.sleep(for: .seconds(3))
                guard let self, let next else { return }
                self.fullScreenTransitionEnded(next)
            }
            return
        }
        if let active = restoredActive, let window = active.window, !window.isMiniaturized,
           controllers.contains(where: { $0 === active }) {
            window.makeKeyAndOrderFront(nil)
        }
        restoredActive = nil
    }

    /// A window's full-screen entry finished or failed.
    func fullScreenTransitionEnded(_ controller: LibraryWindowController) {
        guard fullScreenRestoreCurrent === controller else { return }
        fullScreenRestoreCurrent = nil
        DispatchQueue.main.async { [weak self] in
            self?.advanceFullScreenRestore()
        }
    }

    // MARK: - Quit flushing

    /// Flushes pending debounced edits across every tab of every open window
    /// AND any recently closed window's in-flight save tasks concurrently,
    /// and every open project's pending workspace layout.
    func finishAllSaving() async -> Set<AssetID> {
        let saves = controllers.flatMap { $0.workspace?.flushAllSaves() ?? [] }
            + Array(pendingClosedSaves.values)
        // Every project's pending layout, beside the edits rather than after
        // them; `shutdownAll` still catches one this does not reach in time.
        let sessions = controllers.compactMap(\.projectSession)
        let layouts = Task {
            for session in sessions { await session.flushWorkspaceLayout() }
        }
        let savedIDs = await withTaskGroup(of: AssetID?.self) { group in
            for task in saves {
                group.addTask { await task.value }
            }
            var saved: Set<AssetID> = []
            for await id in group {
                if let id { saved.insert(id) }
            }
            return saved
        }
        await layouts.value
        return savedIDs
    }
}

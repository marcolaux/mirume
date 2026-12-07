import AppKit
import MirumeCoordinator
import MirumeCore
import MirumeDB
import MirumeDevelop
import Observation
import SwiftUI

/// The library window, owned by AppKit rather than a SwiftUI scene.
///
/// Step 2 of docs/APPKIT-SHELL-PLAN.md. The window is built the way Finder's
/// is — `.fullSizeContentView`, `.unified`, a split view with sidebar, content
/// and inspector items — and everything SwiftUI about the old window
/// (`WindowGroup`, `NavigationSplitView`, `.navigationTitle`, chrome state)
/// moved here. The three panes stay the existing SwiftUI views, hosted; the
/// toolbar lands in half 2b.
///
/// `WindowManager` creates one of these per library window. AppKit's own window
/// tabbing is off: the tabs inside the window are `WorkspaceController`'s.
@MainActor
final class LibraryWindowController: NSWindowController, NSWindowDelegate {
    private let launch: LaunchState
    private weak var windowManager: WindowManager?
    private let initialProject: WindowManager.InitialProject
    private let resumeInterruptedScans: Bool
    /// Where the window starts looking, in place of the project's saved view.
    private let initialView: InitialViewConfig?
    /// What a relaunch restored this window from. Stands in for the live state
    /// in `sessionSnapshot()` until the window's project has loaded, so a quit
    /// in that moment — or a launch whose library never opens — keeps the
    /// window in `session.json` instead of dropping it.
    private let restoredSnapshot: WindowSnapshot?
    /// This window's identity in `session.json`, kept across relaunches.
    let sessionWindowID: UUID
    /// The frame the window has when it is neither full screen nor on its way
    /// in or out, which is what a full-screen window's snapshot records.
    private var lastNormalFrame: NSRect?
    private var isInFullScreenTransition = false
    /// Set once `WorkspaceController.start` has applied the project or the
    /// restored view; until then the live models describe nothing worth saving.
    private var hasCompletedInitialLoad = false

    let windowID = WindowID()
    private(set) var projectSession: ProjectSession?
    private(set) var projectModel: LibraryProjectModel?
    /// The window's tabs. The project model's observations run once for the
    /// window; each tab has its own grid, viewer and editor.
    private(set) var workspace: WorkspaceController?
    private(set) var windowModels: LibraryWindowModels?
    /// Assigned by `WindowManager` when 2+ windows share the same project (D3).
    var disambiguationIndex: Int?
    private var initialLoadTask: Task<Void, Never>?
    private var isTornDown = false
    /// The layout last encoded and its bytes, so an unchanged window hands
    /// `session.json` and the project document the same bytes without
    /// encoding them again.
    private var encodedLayout: (layout: SavedWorkspaceLayout, data: Data)?

    var displayTitle: String {
        guard let project = projectSession else { return String(localized: "Mirume") }
        if let index = disambiguationIndex {
            return "\(project.title) — \(index)"
        }
        return project.title
    }

    var beginFilenameSearch: (() -> Void)? {
        guard let workspace else { return nil }
        return { [weak workspace] in workspace?.activeTab.requestFilenameSearch() }
    }

    /// True when this window is a fresh, empty `Untitled Project` with no roots
    /// and no viewer open — eligible to be reused by Finder double-click (D7).
    var isEmptyUntouchedUntitled: Bool {
        guard let session = projectSession, let workspace else { return false }
        let tab = workspace.activeTab
        return session.isUntitled && session.rootIDs.isEmpty && workspace.tree.tabCount == 1
            && !tab.viewer.isOpen && tab.items.isEmpty
    }
    private var splitController: LibrarySplitController?
    private var sidebarItem: NSSplitViewItem?
    private var inspectorItem: NSSplitViewItem?
    /// The sidebar's collapsed state as last seen, so only a real toggle —
    /// not every divider drag or window resize — asks for a session save.
    private var lastSidebarCollapsed: Bool?
    /// The content item's bottom accessories (step 3 of the shell plan): the
    /// result banner and the scan line, banner added first — measured, the
    /// first-added bottom accessory stacks above the later one, which preserves
    /// today's order. Their visibility is animated through the accessory's own
    /// animatable `isHidden`, from `trackAccessoryBars`. The tab strip, the
    /// chip row and the card importer's controls are not accessories: they
    /// belong to a pane, inside the content (`WorkspaceLeafViewController`).
    /// The card band here is a running import's progress and its result.
    private var bannerAccessory: NSSplitViewItemAccessoryViewController?
    private var scanAccessory: NSSplitViewItemAccessoryViewController?
    private var cardImportAccessory: NSSplitViewItemAccessoryViewController?
    private var searchCoordinator: SidebarSearchCoordinator?
    private var projectSwitcher: ProjectSwitcherCoordinator?
    /// The pane roots whose hosted SwiftUI scroll views carry the legacy
    /// scroller strip — assertOverlayScrollers() runs on these, at install and
    /// on every later re-assert. The grid's root is deliberately not among
    /// them: its scroll view is AppKit's own and never `.legacy`, and the
    /// whole point of scoping by root is that it only changes by construction,
    /// not by luck. This fixes the *hosting shell*, not any pane's own view.
    private var scrollerFixRoots: [NSView] = []
    /// Full-Window Focus Mode's hosting controller, created when the library
    /// is installed; its view enters and leaves the window with
    /// `WorkspaceController.focusedOverlayTabID`. A viewer in its pane lives
    /// in its tab's content instead (`TabContentController`).
    private var overlay: NSHostingController<ViewerOverlayRoot>?
    /// Compact top-corner chrome (sidebar toggle, add media, inspector toggle)
    /// replacing the global window toolbar so split viewer panes reclaim the
    /// full vertical height.
    private var windowChrome: WindowChromeController?
    private var overlayIsOnScreen = false
    /// Bumped on every open, so a close's fade-out completion can tell whether
    /// the viewer has been reopened under it.
    private var overlayGeneration = 0
    /// The content column: the window's split panes, each pane's grid and
    /// viewer — for handing the keys to the focused pane, and for the
    /// geometry ⌥⌘-arrows and the drop zones read (Wave 3B, Phase 4).
    private(set) var workspaceContainer: WorkspaceContainerController?
    /// The tab the viewer's state was last settled for, to tell a tab switch
    /// from a viewer opening or closing.
    private var overlayTabID: TabID?
    /// The tab the window's chrome was last settled for.
    private var settledTabID: TabID?
    /// The viewer has hidden the chrome at least once — and therefore owns the
    /// window's titlebar state. Until then nothing here touches it (the port
    /// of WindowChrome's `hasHidden` guard).
    private var overlayChromeHasApplied = false
    /// `Esc` for the viewer, ahead of the responder chain.
    private var escapeMonitor: Any?
    private var firstResponderObservation: NSKeyValueObservation?
    /// The timestamp of the last `Esc` left to a text field, so the same press
    /// cannot also close the viewer if the field sends it on up the chain.
    private var textEscapeTimestamp: TimeInterval?

    init(
        launch: LaunchState,
        windowManager: WindowManager,
        initialProject: WindowManager.InitialProject = .restoreLast,
        resumeInterruptedScans: Bool = false,
        initialView: InitialViewConfig? = nil,
        restoredSnapshot: WindowSnapshot? = nil
    ) {
        self.launch = launch
        self.windowManager = windowManager
        self.initialProject = initialProject
        self.resumeInterruptedScans = resumeInterruptedScans
        self.initialView = initialView
        self.restoredSnapshot = restoredSnapshot
        self.sessionWindowID = restoredSnapshot?.id ?? UUID()
        let window = LibraryWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1280, height: 840),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.contentMinSize = NSSize(width: 880, height: 560)
        window.tabbingMode = .disallowed
        super.init(window: window)
        window.delegate = self

        installLaunchContent()
        observePhase()
        applyPhase()
    }

    /// Drag-to-split (docs/TABS-AND-SPLITS-PLAN.md §4.4, D8): another window
    /// on this window's project, starting at `initialView`, its top-left
    /// corner near `screenPoint` — where a tab or image was let go outside
    /// every library window. Nil before the project is open.
    @discardableResult
    func openWindowOnThisProject(initialView: InitialViewConfig, near screenPoint: NSPoint?) -> LibraryWindowController? {
        guard !isTornDown, let url = projectSession?.url, let windowManager else { return nil }
        return windowManager.openWindow(on: url, initialView: initialView, relativeTo: self, topLeft: screenPoint)
    }

    func waitForInitialLoad() async {
        await initialLoadTask?.value
    }

    // MARK: - NSWindowDelegate

    func windowDidMove(_ notification: Notification) {
        guard !isTornDown, let window else { return }
        windowManager?.recordFrame(of: window)
        noteNormalFrame()
        windowManager?.scheduleSessionSave()
    }

    func windowDidResize(_ notification: Notification) {
        guard !isTornDown, let window, !window.inLiveResize else { return }
        windowManager?.recordFrame(of: window)
        noteNormalFrame()
        windowManager?.scheduleSessionSave()
    }

    func windowDidEndLiveResize(_ notification: Notification) {
        guard !isTornDown, let window else { return }
        windowManager?.recordFrame(of: window)
        noteNormalFrame()
        windowManager?.scheduleSessionSave()
    }

    func windowWillEnterFullScreen(_ notification: Notification) {
        // The last moment the frame is still the normal one.
        noteNormalFrame()
        isInFullScreenTransition = true
    }

    func windowDidEnterFullScreen(_ notification: Notification) {
        isInFullScreenTransition = false
        windowChrome?.layout()
        windowManager?.fullScreenTransitionEnded(self)
        windowManager?.scheduleSessionSave()
    }

    func windowDidFailToEnterFullScreen(_ window: NSWindow) {
        isInFullScreenTransition = false
        windowChrome?.layout()
        windowManager?.fullScreenTransitionEnded(self)
    }

    func windowWillExitFullScreen(_ notification: Notification) {
        isInFullScreenTransition = true
    }

    func windowDidExitFullScreen(_ notification: Notification) {
        isInFullScreenTransition = false
        noteNormalFrame()
        windowChrome?.layout()
        windowManager?.scheduleSessionSave()
    }

    func windowDidFailToExitFullScreen(_ window: NSWindow) {
        isInFullScreenTransition = false
    }

    /// Records the frame as the one to come back to, unless the window is
    /// full screen, on its way there or back, or in the Dock.
    private func noteNormalFrame() {
        guard let window, !isInFullScreenTransition,
              !window.styleMask.contains(.fullScreen), !window.isMiniaturized
        else { return }
        lastNormalFrame = window.frame
    }

    /// For `WindowManager`'s restore, after it has placed the window.
    func noteRestoredFrame() {
        noteNormalFrame()
    }

    func windowDidBecomeKey(_ notification: Notification) {
        // The most recently focused window on a project is the one whose
        // layout the project records (docs/TABS-AND-SPLITS-PLAN.md §5.3);
        // the session save this asks for hands it over.
        projectSession?.claimWorkspaceLayoutWriting()
        windowManager?.scheduleSessionSave()
        // Back from another window, a sheet or a popover. One turn later, so
        // AppKit has finished choosing a first responder of its own.
        Task { @MainActor [weak self] in
            guard let self, self.viewerHasTheWindow, self.textBeingEdited == nil else { return }
            // In a pane the rest of the window is live: the keys go back to
            // the viewer only if nobody — or the grid under it — has them.
            if self.paneViewerIsUp {
                self.reclaimViewerKeyboardIfUnclaimed()
                return
            }
            guard let window = self.window, let view = self.overlay?.view else { return }
            // Selected, read-only text in the panel keeps its selection.
            if let text = window.firstResponder as? NSText, text.isDescendant(of: view) { return }
            window.makeFirstResponder(view)
            self.workspace?.activeTab.viewerKeyboard.reclaimFocus?()
        }
    }

    func windowDidMiniaturize(_ notification: Notification) {
        // Drop multi-hundred-MB decoded RAW buffers while hidden in the Dock.
        workspace?.setWindowMiniaturized(true)
        windowManager?.scheduleSessionSave()
    }

    func windowDidDeminiaturize(_ notification: Notification) {
        workspace?.setWindowMiniaturized(false)
        windowManager?.scheduleSessionSave()
    }

    func windowWillClose(_ notification: Notification) {
        guard !isTornDown else { return }
        // Its layout, if the project follows this window, before the tabs go;
        // the session writes it as it lets go of the project. A quit has
        // already handed every window's over.
        if windowManager?.isTerminating != true { pushWorkspaceLayoutToProject() }
        isTornDown = true
        if let window { windowManager?.recordFrame(of: window) }
        stopWatchingViewerKeyboard()
        NotificationCenter.default.removeObserver(
            self, name: NSSplitView.didResizeSubviewsNotification, object: nil
        )
        initialLoadTask?.cancel()
        initialLoadTask = nil
        windowChrome?.teardown()
        windowChrome = nil
        searchCoordinator?.teardown()
        projectSwitcher?.teardown()
        splitController?.stopOverlayScrollerTimer()
        workspaceContainer?.teardown()
        // Every tab's viewer and editor, then the project's observations.
        let saveTasks = workspace?.teardown() ?? []
        if let session = projectSession {
            Task { await session.close() }
        }
        windowManager?.windowDidClose(self, saveTasks: saveTasks)
    }

    // Built strictly from code — `LibraryWindowController(launch:)`. There is
    // no storyboard and no second way in.
    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Init from code only") }

    // MARK: - Launch phases

    /// Until the library is open, the window hosts the waiting or failed view.
    /// `AppDelegate` starts the open itself, the way the old spinner's
    /// `.task` did.
    private func installLaunchContent() {
        let host = NSHostingController(rootView: LibraryLaunchView(launch: launch))
        host.sizingOptions = []
        install(content: host)
    }

    /// `contentViewController`'s setter resizes the window to the incoming
    /// view's frame — measured 2026-10-15 with an on-screen harness: the
    /// launch host (no frame) took a 1718×972 window down to its 880×560
    /// minimum, and the split view (its unlaid frame) took it to 520×1,
    /// below the minimum, which the setter does not apply. So the window
    /// opened tiny on every launch of the shell. The user owns the frame;
    /// every swap of the content goes through here and puts it back.
    private func install(content controller: NSViewController) {
        guard let window else {
            contentViewController = controller
            return
        }
        let frame = window.frame
        contentViewController = controller
        if window.frame != frame {
            window.setFrame(frame, display: false)
        }
    }

    private func observePhase() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = launch.phase
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                self.observePhase()
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.applyPhase()
                }
            }
        }
    }

    private func applyPhase() {
        switch launch.phase {
        case .opening, .upgrading:
            // `LibraryLaunchView` is already up and follows the phase by itself.
            break
        case .ready:
            installLibraryContent()
        case .failed(let message):
            showUnavailable(message: message)
        }
    }

    private func showUnavailable(message: String) {
        let host = NSHostingController(rootView: LibraryUnavailableView(message: message))
        host.sizingOptions = []
        install(content: host)
    }

    // MARK: - The library's split view

    private func installLibraryContent() {
        guard !isTornDown,
              case .ready(let services) = launch.phase,
              windowModels == nil else { return }

        let session = ProjectSession(registry: services.projects, legacyRecents: services.legacyRecents)
        let model = LibraryProjectModel(services: services, project: session, windowID: windowID)
        model.onOpenWindow = { [weak self] view in
            guard let self, let url = self.projectSession?.url else { return }
            self.windowManager?.openWindow(on: url, initialView: view, relativeTo: self)
        }
        let workspace = WorkspaceController(project: model)
        workspace.onCloseWindow = { [weak self] in self?.window?.performClose(nil) }
        // Any tab or pane changed, hidden tabs included: `session.json` and,
        // for the project's most recently focused window, the project's
        // layout — both from the one debounced session save.
        workspace.onLayoutChanged = { [weak self] in self?.windowManager?.scheduleSessionSave() }
        let export = ExportModel(project: model, workspace: workspace)
        let models = LibraryWindowModels(export: export)
        // A restored window's chrome, before anything is built from it: the
        // inspector item reads `showsInspector`, the toolbar's slider reads
        // `gridCellWidth`, the inspector pane reads `inspectorMode`.
        if let view = initialView { workspace.applyWindowChrome(from: view) }
        workspace.configureEditLeases(
            title: { [weak self] in self?.displayTitle ?? "" },
            windowOrder: { [weak self] in self?.window?.orderedIndex ?? Int.max },
            bringToFront: { [weak self] in
                guard let self else { return }
                self.windowManager?.bringToFront(self)
            }
        )

        self.projectSession = session
        self.projectModel = model
        self.workspace = workspace
        self.windowModels = models
        models.claimPaneKeyboard = { [weak self] in self?.claimPaneKeyboard() }

        let split = LibrarySplitController()
        splitController = split

        // Sidebar. 200/240/360 pt, as NavigationSplitView's column widths had.
        let sidebar = NSHostingController(rootView: SidebarView(project: model, workspace: workspace))
        sidebar.sizingOptions = []
        let sidebarItem = NSSplitViewItem(sidebarWithViewController: sidebar)
        sidebarItem.minimumThickness = 200
        sidebarItem.maximumThickness = 360
        if let shows = initialView?.sidebarVisible { sidebarItem.isCollapsed = !shows }
        split.addSplitViewItem(sidebarItem)
        self.sidebarItem = sidebarItem

        // The sidebar's filter field, as the pane's top accessory: an
        // `NSSearchField` above the folder tree, the way Mail's sidebar works,
        // instead of a `.searchable` field the AppKit shell would have to
        // route. The item keeps its default content insets, so the wrapper
        // draws the band's material and its air around the field — the same
        // decision the chip row's accessory makes. The coordinator writes
        // `model.sidebarSearch` per keystroke (whose `didSet` narrows the
        // tree, exactly as SwiftUI's binding did) and tracks the model for
        // searches that change without the field typing.
        //
        // The project switcher sits above it in the same accessory, one
        // vertical stack, so the order is the stack's and not a question of
        // how AppKit stacks two top accessories. Plain AppKit controls, no
        // hosting view: nothing here installs a maximum width (the cap
        // `accessoryHost` exists to avoid), and both controls give way
        // horizontally to whatever width the sidebar has.
        let searchCoordinator = SidebarSearchCoordinator(model: model)
        let switcher = ProjectSwitcherCoordinator(model: model, windowManager: windowManager)
        let sidebarTop = NSStackView(views: [switcher.button, searchCoordinator.field])
        sidebarTop.orientation = .vertical
        sidebarTop.alignment = .leading
        sidebarTop.spacing = 6
        sidebarTop.setHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        for control in sidebarTop.arrangedSubviews {
            control.widthAnchor.constraint(equalTo: sidebarTop.widthAnchor).isActive = true
        }
        let searchAccessory = NSSplitViewItemAccessoryViewController()
        searchAccessory.view = sidebarTop
        sidebarItem.addTopAlignedAccessoryViewController(searchAccessory)
        self.searchCoordinator = searchCoordinator
        self.projectSwitcher = switcher

        // Content: the window's split panes (`WorkspaceContainerController`),
        // laid out by frame inside the item, so nothing in them gives the
        // window a fitting size (`holdWindowFrame`). Otherwise left at
        // AppKit's defaults: the shell harness proved the Finder anatomy —
        // grid blurring under the toolbar — with exactly this construction
        // and no inset property set.
        let container = WorkspaceContainerController(workspace: workspace, models: models)
        workspaceContainer = container
        let contentItem = NSSplitViewItem(viewController: container)
        contentItem.canCollapse = false
        split.addSplitViewItem(contentItem)

        // The bottom bars: the result banner and the scan line, banner first
        // for the stacking order above. Both go edge to edge and keep their
        // `.bar` — their band carries no system material, so they draw their
        // own, as they always did in the overlay.
        let bannerAccessory = NSSplitViewItemAccessoryViewController()
        bannerAccessory.automaticallyAppliesContentInsets = false
        bannerAccessory.view = Self.accessoryHost(AlbumBannerAccessory(model: model))
        contentItem.addBottomAlignedAccessoryViewController(bannerAccessory)
        self.bannerAccessory = bannerAccessory

        let scanAccessory = NSSplitViewItemAccessoryViewController()
        scanAccessory.automaticallyAppliesContentInsets = false
        scanAccessory.view = Self.accessoryHost(ScanBarAccessory(model: model))
        contentItem.addBottomAlignedAccessoryViewController(scanAccessory)
        self.scanAccessory = scanAccessory

        // A running card import's progress, then its result: window-wide, as
        // the import goes on whichever pane the user turns to. The controls
        // that start one are the pane's own, at its foot.
        let cardImportAccessory = NSSplitViewItemAccessoryViewController()
        cardImportAccessory.automaticallyAppliesContentInsets = false
        cardImportAccessory.view = Self.accessoryHost(CardImportAccessory(workspace: workspace))
        contentItem.addBottomAlignedAccessoryViewController(cardImportAccessory)
        self.cardImportAccessory = cardImportAccessory
        trackAccessoryBars(workspace: workspace)

        // Inspector. 240/300/460 pt; the collapsed state is bound both ways to
        // `LibraryProjectModel.showsInspector` — model→AppKit below, AppKit→model
        // in the split controller's resize observation.
        let inspectorHost = NSHostingController(rootView: InspectorPaneRoot(workspace: workspace, models: models))
        inspectorHost.sizingOptions = []
        let item = NSSplitViewItem(inspectorWithViewController: inspectorHost)
        item.minimumThickness = 240
        item.maximumThickness = 460
        item.canCollapse = true
        item.isCollapsed = !model.showsInspector
        inspectorItem = item
        split.addSplitViewItem(item)

        // Before the split's first layout pass, and before the window sees
        // the split at all: the window's size stops being the split's fitting
        // size from here on — see `holdWindowFrame`.
        split.holdWindowFrame()
        // The accessories give the split an intrinsic height of their own —
        // their bands — and a below-stay-put fill cannot beat them:
        // harness-measured, the split collapsed to its bands' fitting size
        // (711×106) inside a full-size window, with chips at the top and the
        // content pane 0pt tall. Re-raising the *vertical* fill wins it back,
        // and the horizontal half stays below `windowSizeStayPut`, because
        // that half is `holdWindowFrame`'s own measured fix — a hidden sidebar
        // or inspector shrank the window by its width at 749. Vertical,
        // harness-measured safe: the window held through banner appearance,
        // growth and hiding.
        for constraint in split.view.constraints
        where (constraint.firstItem === split.splitView || constraint.secondItem === split.splitView)
            && [NSLayoutConstraint.Attribute.top, .bottom, .height, .centerY].contains(constraint.firstAttribute) {
            constraint.priority = NSLayoutConstraint.Priority(999)
        }
        install(content: split)

        // The scroller strip's fix, at install. It is a re-assert too, not a
        // one-shot: when SwiftUI has laid the panes out, the split controller
        // re-asserts on layout, and the inspector's content swaps re-assert
        // from `trackInspectorContentSwap` below. Reading `.view` here also
        // loads the roots, so the first assertion has something to walk. The
        // content root stays in the list with its grid — an AppKit scroll view
        // the fix's `== .legacy` guard can only pass over.
        scrollerFixRoots = [sidebar.view, container.view, inspectorHost.view]
        splitController?.trackOverlayScrollers(roots: scrollerFixRoots)
        splitController?.assertOverlayScrollers()
        // A pane or a tab's content mounted later brings hosted scroll views
        // of its own. Called a turn after the change, never inside a layout.
        container.onContentChanged = { [weak self] in self?.splitController?.assertOverlayScrollers() }
        // The focused pane's viewer mounted or went: the keys follow, once
        // SwiftUI has put it in place.
        container.onActiveViewerMountChanged = { [weak self] in
            DispatchQueue.main.async { [weak self] in
                guard let self, !self.isTornDown, let window = self.window else { return }
                if self.paneViewerIsUp {
                    self.reclaimViewerKeyboardIfUnclaimed()
                } else if !workspace.activeTab.viewer.isOpen {
                    self.focusGridIfUnclaimed(window: window)
                }
            }
        }

        // Compact top-corner window chrome (sidebar toggle, add media,
        // inspector toggle) over the split view — no global 52 pt `NSToolbar`
        // spanning the content panes.
        let chrome = WindowChromeController(
            hostView: split.view,
            splitController: split,
            sidebarItem: sidebarItem,
            inspectorItem: item,
            project: model
        )
        chrome.onContentInsetsChanged = { [weak container] leading, trailing in
            container?.setWindowChromeInsets(leading: leading, trailing: trailing)
        }
        windowChrome = chrome
        split.onLayout = { [weak chrome] in chrome?.layout() }
        chrome.layout()

        let viewerOverlay = NSHostingController(rootView: ViewerOverlayRoot(workspace: workspace, models: models))
        viewerOverlay.sizingOptions = []
        viewerOverlay.view.autoresizingMask = [.width, .height]
        overlay = viewerOverlay

        settledTabID = workspace.activeTab.id
        overlayTabID = workspace.activeTab.id
        trackProject(workspace: workspace)
        trackInspector(workspace: workspace)
        trackInspectorContentSwap(workspace: workspace)
        split.observeInspectorCollapses(workspace: workspace, item: item)
        split.configureDividerAutosave(inspector: item)
        restoreRestoredPaneVisibility(model: model)
        trackViewer(workspace: workspace)
        trackActiveTab(workspace: workspace)
        trackPointerIdle(workspace: workspace)
        watchViewerKeyboard()
        trackSessionState(workspace: workspace)
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(splitDidResizeSubviews),
            name: NSSplitView.didResizeSubviewsNotification,
            object: split.splitView
        )
        lastSidebarCollapsed = sidebarItem.isCollapsed
        launch.commands.noteTargetContentChanged()

        let initialProject = self.initialProject
        let shouldResume = self.resumeInterruptedScans
        let initialView = self.initialView
        initialLoadTask = Task { [weak self] in
            // The initial view names things of the asked-for project; a
            // fallback to the last one must not be given it.
            var openedAsked = true
            switch initialProject {
            case .restoreLast:
                await session.restore()
                await session.adoptLibraryIfEmpty(services.library)
            case .open(let url):
                await session.open(url)
                if session.shared == nil {
                    openedAsked = false
                    await session.restore()
                }
            case .create(let url):
                await session.create(at: url)
                if session.shared == nil {
                    await session.restore()
                }
            }
            guard let self, !self.isTornDown else { return }
            let layout = self.startingLayout(session: session, openedAsked: openedAsked)
            workspace.start(
                resumeInterruptedScans: shouldResume,
                initialView: openedAsked && layout == nil ? initialView : nil,
                layout: layout
            )
            // Key while its project was still opening: nothing to claim then.
            if self.window?.isKeyWindow == true { session.claimWorkspaceLayoutWriting() }
            self.hasCompletedInitialLoad = true
            self.windowManager?.refreshWindowTitles()
            self.windowManager?.scheduleSessionSave()
        }
    }

    // MARK: - Workspace layout

    /// Which tabs and panes the window starts with (§5.3, D7), once its
    /// project has opened:
    ///
    /// 1. A relaunch: the window's own layout from `session.json`, so two
    ///    windows on one project come back with two layouts. A snapshot from
    ///    before layouts has none and keeps its single-tab fields.
    /// 2. An explicit starting view ("Open in New Window", a tab moved to a
    ///    new window): that view alone, in one tab — nil here.
    /// 3. Anything else — a project opened fresh, or a fallback to the last
    ///    project — the project's own saved layout.
    ///
    /// Each resolved against the membership, so a viewer on a file that left
    /// the project comes back as its grid.
    private func startingLayout(session: ProjectSession, openedAsked: Bool) -> SavedWorkspaceLayout? {
        let membership = session.membership
        if openedAsked, let restored = restoredSnapshot {
            return WorkspaceController.layout(from: restored.workspaceLayoutData, membership: membership)
        }
        if openedAsked, initialView != nil { return nil }
        return WorkspaceController.layout(from: session.workspaceLayoutData, membership: membership)
    }

    /// This window's tabs and panes as JSON; nil until its project has
    /// loaded. Encoded again only when the layout changed.
    func currentWorkspaceLayoutData() -> Data? {
        guard !isTornDown, hasCompletedInitialLoad, let workspace else { return nil }
        let layout = workspace.savedWorkspaceLayout()
        if let encodedLayout, encodedLayout.layout == layout { return encodedLayout.data }
        guard let data = try? layout.encoded() else { return nil }
        encodedLayout = (layout, data)
        return data
    }

    /// Hands this window's layout to its project, when the project follows
    /// this window (its most recently focused one). The project writes it
    /// debounced, and not at all when read-only.
    func pushWorkspaceLayoutToProject() {
        guard let session = projectSession, session.mayWriteWorkspaceLayout,
              let data = currentWorkspaceLayoutData()
        else { return }
        session.saveWorkspaceLayout(data)
    }

    // MARK: - Session snapshot

    /// The split view's autosave puts back the panes as the *last* window to
    /// close left them, and it does so on its own schedule. A restored window
    /// has its own answer, put back one turn later — the same turn
    /// `placeInitialDividers` uses, measured as the first that holds.
    private func restoreRestoredPaneVisibility(model: LibraryProjectModel) {
        guard initialView?.sidebarVisible != nil || initialView?.inspectorVisible != nil else { return }
        let sidebarVisible = initialView?.sidebarVisible
        DispatchQueue.main.async { [weak self, weak model] in
            guard let self, !self.isTornDown else { return }
            if let sidebarVisible, let item = self.sidebarItem, item.isCollapsed == sidebarVisible {
                item.isCollapsed = !sidebarVisible
            }
            if let model, let item = self.inspectorItem, item.isCollapsed == model.showsInspector {
                item.isCollapsed = !model.showsInspector
            }
            self.lastSidebarCollapsed = self.sidebarItem?.isCollapsed
        }
    }

    /// Every piece of window state `session.json` records, observed: a change
    /// to any of them asks `WindowManager` for a debounced save. The save
    /// reads the state later, so the stale willSet read here never matters.
    /// The tab's half is the selected tab's: selecting another re-arms on it.
    private func trackSessionState(workspace: WorkspaceController) {
        guard !isTornDown else { return }
        withObservationTracking {
            let project = workspace.project
            let tab = workspace.activeTab
            _ = project.project.url
            _ = workspace.tree
            _ = tab.sidebarSelection
            _ = tab.filter
            _ = tab.sort
            _ = tab.selection
            _ = tab.sessionScrollAnchor
            _ = project.showsInspector
            _ = tab.viewer.isOpen
            _ = tab.viewer.currentID
            _ = tab.viewer.sessionRestriction
            _ = project.inspectorMode
            _ = tab.gridCellWidth
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                // Re-armed a turn later, so the new arming reads the new tab.
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.trackSessionState(workspace: workspace)
                    self.windowManager?.scheduleSessionSave()
                }
            }
        }
    }

    /// The sidebar toggle arrives as a split resize, like every divider drag
    /// and window resize does; only a change of its collapsed state counts for
    /// session saves, while our compact top-corner chrome re-lays out on every
    /// sidebar/inspector move.
    @objc private func splitDidResizeSubviews(_ notification: Notification) {
        guard !isTornDown else { return }
        windowChrome?.layout()
        guard let collapsed = sidebarItem?.isCollapsed, collapsed != lastSidebarCollapsed else { return }
        lastSidebarCollapsed = collapsed
        windowManager?.scheduleSessionSave()
    }

    /// This window as `session.json` records it, without the project bookmark
    /// (`WindowManager` keeps those). Nil for a window with nothing to restore:
    /// torn down, or never loaded and not itself restored.
    func sessionSnapshot(isPendingFullScreen: Bool) -> WindowSnapshot? {
        guard !isTornDown, let window else { return nil }
        let isFullScreen = isPendingFullScreen || window.styleMask.contains(.fullScreen)
        let frame = WindowFrameRect(
            (isFullScreen || isInFullScreenTransition || window.isMiniaturized)
                ? (lastNormalFrame ?? window.frame)
                : window.frame
        )
        guard hasCompletedInitialLoad,
              let model = projectModel, let workspace,
              let url = projectSession?.url
        else {
            // Not loaded yet: what it was restored from, where it is now.
            guard var restored = restoredSnapshot else { return nil }
            restored.frame = frame
            restored.isMiniaturized = window.isMiniaturized
            restored.isFullScreen = isFullScreen
            return restored
        }

        // The window's saved view is its selected tab's.
        let tab = workspace.activeTab
        let viewer = tab.viewer
        var viewerID: AssetID?
        var restriction: Set<AssetID>?
        if viewer.isOpen, let current = viewer.currentID {
            viewerID = current
            restriction = viewer.sessionRestriction
        } else if let pending = tab.sessionPendingViewer {
            viewerID = pending.primaryID
            restriction = pending.restriction.count > 1 ? pending.restriction : nil
        }
        // Sorted, so an unchanged window writes unchanged bytes and the
        // manager's equality check can skip the write.
        let sortedRestriction = restriction.map { $0.sorted { $0.description < $1.description } }
        let rows = tab.sidebarSelection.map(SidebarSnapshotRow.init)
            .sorted { String(describing: $0) < String(describing: $1) }

        return WindowSnapshot(
            id: sessionWindowID,
            projectPath: url.path(percentEncoded: false),
            frame: frame,
            isMiniaturized: window.isMiniaturized,
            isFullScreen: isFullScreen,
            sidebarVisible: !(sidebarItem?.isCollapsed ?? false),
            inspectorVisible: model.showsInspector,
            inspectorMode: model.inspectorMode.rawValue,
            gridCellWidth: tab.gridCellWidth,
            sidebarSelection: rows,
            filter: tab.filter,
            sort: tab.sort,
            scrollAnchor: tab.sessionScrollAnchor,
            selection: tab.sessionSelection,
            viewerAssetID: viewerID,
            viewerRestriction: sortedRestriction,
            // The whole tab and split tree. The fields above stay the
            // selected tab's, for a build that reads only those.
            workspaceLayoutData: currentWorkspaceLayoutData()
        )
    }

    /// A split-item accessory's hosting view: intrinsic size only. The
    /// default `standardBounds` also installs SwiftUI's *maximum* size as
    /// a constraint, and a leading-aligned chip row has a finite one — the
    /// content pane, whose width the accessory wrapper's structural
    /// constraints tie to the band, was capped at the row's width (20 pt
    /// with no chips), the split could reach only 840 pt of a 1043 pt
    /// window, and it sat at the trailing edge with the side panes pushed
    /// to their maxima. Measured 2026-10-15 from the running Debug app.
    /// Hugging goes to 249, one below the items' default holding
    /// priority, so nothing intrinsic of a band's can beat the split's
    /// window fill either; the wrapper's constraints still stretch the
    /// bands edge to edge.
    private static func accessoryHost<Content: View>(_ root: Content) -> NSHostingView<Content> {
        let host = NSHostingView(rootView: root)
        host.sizingOptions = [.intrinsicContentSize]
        host.setContentHuggingPriority(NSLayoutConstraint.Priority(249), for: .vertical)
        host.setContentHuggingPriority(NSLayoutConstraint.Priority(249), for: .horizontal)
        return host
    }

    // MARK: - Title

    /// The project's name, and under it what the selected tab holds, the way
    /// every document window titles itself. `.navigationTitle`/
    /// `.navigationSubtitle` before step 2; the window's own fields now. The
    /// count moved here from the chip row on 2026-11-06, Mail's convention,
    /// when the row started collapsing with nothing to say: it is the grid's
    /// count after scope and filter, read from the same `items` the row read.
    /// With the viewer up it is the frame on screen and its place. A read-only
    /// project says so first, the rest after it.
    func updateTitle() {
        guard let window, let model = projectModel, let workspace else { return }
        window.title = displayTitle
        let tab = workspace.activeTab
        let detail: String
        if tab.viewer.isOpen, let item = tab.viewer.current, let index = tab.viewer.currentIndex {
            detail = String(localized: "\(item.filename) · \(index + 1) of \(tab.viewer.items.count)")
        } else {
            detail = String(localized: "\(tab.items.count) items")
        }
        window.subtitle = model.project.isReadOnly
            ? String(localized: "Read only — open elsewhere") + " · " + detail
            : detail
    }

    private func trackProject(workspace: WorkspaceController) {
        guard !isTornDown else { return }
        withObservationTracking {
            let project = workspace.project.project
            let tab = workspace.activeTab
            _ = project.title
            _ = project.isReadOnly
            _ = project.fileKey
            _ = workspace.tree.activeTabID
            _ = tab.items.count
            _ = tab.viewer.isOpen
            _ = tab.viewer.currentID
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.trackProject(workspace: workspace)
                    self.windowManager?.refreshWindowTitles()
                }
            }
        }
        updateTitle()
    }

    // MARK: - Inspector

    /// Model → AppKit: `showsInspector` decides the item's collapsed state.
    /// AppKit → model happens on the split controller, for a user drag or
    /// panel toggle — not here, or the two observers would argue.
    private func trackInspector(workspace: WorkspaceController) {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = workspace.project.showsInspector
            _ = workspace.tree.activeTabID
            _ = workspace.activeTab.viewer.isOpen
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.trackInspector(workspace: workspace)
                    self.inspectorItem?.isCollapsed = !workspace.project.showsInspector
                }
            }
        }
    }

    /// The panel's content swapped — another face, or another tab's — brings
    /// new hosted scroll views for the scroller fix.
    private func trackInspectorContentSwap(workspace: WorkspaceController) {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = workspace.project.inspectorMode
            _ = workspace.tree.activeTabID
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                self.trackInspectorContentSwap(workspace: workspace)
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    DispatchQueue.main.async { [weak self] in
                        self?.splitController?.assertOverlayScrollers()
                    }
                }
            }
        }
    }

    private func trackAccessoryBars(workspace: WorkspaceController) {
        guard !isTornDown else { return }
        withObservationTracking {
            let model = workspace.project
            _ = model.albumBanner
            _ = model.localAlbumBanner
            _ = model.trashBanner
            _ = model.failureMessage
            _ = model.orphanedImmichMediaSources
            _ = model.scan
            _ = model.cardImport
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.trackAccessoryBars(workspace: workspace)
                    self.applyAccessoryVisibilities(workspace: workspace, animated: true)
                }
            }
        }
        applyAccessoryVisibilities(workspace: workspace, animated: false)
    }

    private func applyAccessoryVisibilities(workspace: WorkspaceController, animated: Bool) {
        let model = workspace.project
        let bannerVisible = model.albumBanner != nil
            || model.localAlbumBanner != nil
            || model.trashBanner != nil
            || model.failureMessage != nil
            || !model.orphanedImmichMediaSources.isEmpty
        let scanVisible = model.scan != nil
        for (accessory, visible) in [
            (bannerAccessory, bannerVisible),
            (scanAccessory, scanVisible),
            (cardImportAccessory, model.cardImport != nil),
        ] {
            guard let accessory, accessory.isHidden == visible else { continue }
            if animated {
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0.2
                    accessory.animator().isHidden = !visible
                }
            } else {
                accessory.isHidden = !visible
            }
        }
    }

    // MARK: - Viewer

    /// The active tab's viewer opening, closing, or moving between its pane
    /// and Full-Window Focus Mode. Only Focus Mode raises the overlay and
    /// hides the window's chrome (D2); a viewer in its pane is the content
    /// root's, and here it only needs the keys.
    private func trackViewer(workspace: WorkspaceController) {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = workspace.tree.activeTabID
            _ = workspace.activeTab.viewer.isOpen
            _ = workspace.fullWindowViewerTabID
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.trackViewer(workspace: workspace)
                    self.applyViewerState(workspace: workspace)
                }
            }
        }
    }

    private func applyViewerState(workspace: WorkspaceController) {
        workspace.settleFocusMode()
        let tab = workspace.activeTab
        // The same tab opening or closing its viewer fades; another tab being
        // selected changes what is there at once.
        let switched = tab.id != overlayTabID
        overlayTabID = tab.id
        let inFullWindow = workspace.fullWindowViewerTabID == tab.id
        setViewerOverlay(visible: inFullWindow, animated: !switched)
        // The pane's viewer mounting or going is its tab content's to do, a
        // turn later, and the keys follow from there
        // (`WorkspaceContainerController.onActiveViewerMountChanged`).
    }

    /// `ViewerView` over everything, with the opacity transition RootView had:
    /// 0.15 s in, and the window's chrome is back *before* the fade-out on
    /// close, because closing is not a hover and the controls must read as
    /// present the moment the grid is.
    private func setViewerOverlay(visible: Bool, animated: Bool) {
        guard let window else { return }
        if visible, let overlay {
            guard !overlayIsOnScreen else { return }
            overlayIsOnScreen = true
            overlayGeneration += 1
            guard let contentView = window.contentView else { return }
            let view = overlay.view
            // Reopened inside the last close's fade-out: the view is still
            // attached. Detached and re-added in this one turn, SwiftUI runs
            // `ViewerView`'s onDisappear then onAppear (harness-measured
            // 2026-10-15), so this open gets the same focus, playback and
            // titlebar-monitor setup as any other.
            if view.superview != nil { view.removeFromSuperview() }
            view.frame = contentView.bounds
            contentView.addSubview(view, positioned: .above, relativeTo: nil)
            if animated {
                view.alphaValue = 0
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0.15
                    view.animator().alphaValue = 1
                }
            } else {
                view.alphaValue = 1
            }
            // The picture now owns the keys: the viewer's `@FocusState` and
            // `.onKeyPress` sit inside this hosting view.
            window.makeFirstResponder(view)
            applyViewerChrome(hides: true, window: window)
        } else if !visible, let overlay, overlayIsOnScreen {
            overlayIsOnScreen = false
            overlayGeneration += 1
            applyViewerChrome(hides: false, window: window)
            let view = overlay.view
            guard animated else {
                view.removeFromSuperview()
                settleKeysAfterOverlay(window: window)
                return
            }
            let generation = overlayGeneration
            NSAnimationContext.runAnimationGroup({ context in
                context.duration = 0.15
                view.animator().alphaValue = 0
            }, completionHandler: { [weak self] in
                // The completion lands on the main thread without an actor
                // label; the view is main-actor state. A reopen inside the
                // fade owns the view now — removing it here left the viewer
                // open with nothing on screen and no way to close it.
                MainActor.assumeIsolated {
                    guard let self, self.overlayGeneration == generation, !self.overlayIsOnScreen else { return }
                    view.removeFromSuperview()
                    self.settleKeysAfterOverlay(window: window)
                }
            })
        }
    }

    /// Focus Mode left: the photo is still open in its pane, which takes the
    /// keys; or the viewer closed with it, and the grid does.
    private func settleKeysAfterOverlay(window: NSWindow) {
        if paneViewerIsUp {
            reclaimViewerKeyboardIfUnclaimed()
        } else {
            focusGridIfUnclaimed(window: window)
        }
    }

    // MARK: - Tab switches

    /// What a tab switch leaves for AppKit to settle: the keys, once SwiftUI
    /// has put the incoming tab's views in place.
    private func trackActiveTab(workspace: WorkspaceController) {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = workspace.tree.activeTabID
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.trackActiveTab(workspace: workspace)
                    guard self.settledTabID != workspace.activeTab.id else { return }
                    self.settledTabID = workspace.activeTab.id
                    // Another tab, in this pane or another: the focused
                    // pane's viewer or grid takes the keys unless someone is
                    // typing or the user put them outside the panes.
                    DispatchQueue.main.async { [weak self] in
                        guard let self, !self.isTornDown, !workspace.isFocusModeActive else { return }
                        self.workspaceContainer?.focusActiveLeaf()
                    }
                }
            }
        }
    }

    /// The overlay held the keys; once it is gone they fall to the window
    /// itself unless someone took them. The grid's post-close scroll usually
    /// has (`AssetGridController.applyPendingScroll`), but it returns early
    /// when the frame the viewer ended on has left the filter — rated or
    /// rejected out of it — and then nothing did.
    private func focusGridIfUnclaimed(window: NSWindow) {
        // The viewer's host held them for a viewer in its pane; with the
        // viewer gone that is nobody in particular either. So is a pane
        // that is no longer the focused one.
        let responder = window.firstResponder
        guard let container = workspaceContainer,
              responder == nil || responder === window
                || container.isInInactivePane(responder)
                || (responder as? NSView).map({ $0.isDescendant(of: container.splitRootView) }) == true,
              let grid = container.activeGridCollectionView
        else { return }
        if let held = responder as? NSView, held === grid || held.isDescendant(of: grid) { return }
        window.makeFirstResponder(grid)
    }

    // MARK: - Split panes

    /// ⌥⌘-arrows (Wave 3B wires the commands): the pane visually next to the
    /// focused one takes focus and the keys. False at the window's edge.
    @discardableResult
    func focusAdjacentPane(_ direction: NavigationDirection) -> Bool {
        workspaceContainer?.focusAdjacentPane(direction) ?? false
    }

    // MARK: - The viewer's keyboard

    /// Two things keep the viewer answering the keys whatever SwiftUI's focus
    /// is doing. `Esc` is taken from AppKit before it is dispatched, so it does
    /// not matter who is first responder; and when the keys end up with nobody
    /// in the viewer — a field committed or removed, a click that dropped
    /// focus — they are handed back.
    private func watchViewerKeyboard() {
        escapeMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            MainActor.assumeIsolated { self?.consumeViewerEscape(event) == true } ? nil : event
        }
        firstResponderObservation = window?.observe(\.firstResponder) { [weak self] _, _ in
            Task { @MainActor [weak self] in self?.reclaimViewerKeyboardIfUnclaimed() }
        }
        // A field that is removed while it has the keyboard ends its editing;
        // this is a second signal beside the observation above.
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(textDidEndEditing),
            name: NSText.didEndEditingNotification,
            object: nil
        )
    }

    private func stopWatchingViewerKeyboard() {
        if let escapeMonitor { NSEvent.removeMonitor(escapeMonitor) }
        escapeMonitor = nil
        firstResponderObservation?.invalidate()
        firstResponderObservation = nil
        NotificationCenter.default.removeObserver(self, name: NSText.didEndEditingNotification, object: nil)
        for tab in workspace?.orderedTabs ?? [] {
            tab.viewerKeyboard.escape = nil
            tab.viewerKeyboard.reclaimFocus = nil
        }
    }

    @objc private func textDidEndEditing(_ notification: Notification) {
        Task { @MainActor [weak self] in self?.reclaimViewerKeyboardIfUnclaimed() }
    }

    /// The active tab's viewer is up in its pane, not in full-window view.
    private var paneViewerIsUp: Bool {
        guard !isTornDown, let workspace else { return false }
        return workspace.activeTab.viewer.isOpen && workspace.fullWindowViewerTabID == nil
    }

    /// The hosting view the viewer on screen lives in: the full-window overlay,
    /// or the focused pane's viewer host for a viewer in its pane. Nil with
    /// no viewer up.
    private var viewerHostView: NSView? {
        guard !isTornDown, let workspace, workspace.activeTab.viewer.isOpen else { return nil }
        if workspace.fullWindowViewerTabID != nil {
            return overlayIsOnScreen ? overlay?.view : nil
        }
        return workspaceContainer?.activeViewerHostView
    }

    /// The viewer is up and nothing modal to this window is above it. A sheet,
    /// popover, open menu (`eventTracking`) or app-modal panel answers its own
    /// keys.
    private var viewerHasTheWindow: Bool {
        guard viewerHostView != nil,
              let window, window.attachedSheet == nil,
              NSApp.modalWindow == nil,
              RunLoop.current.currentMode != .eventTracking
        else { return false }
        return !(window.childWindows ?? []).contains { child in
            child.isVisible && child.className.contains("Popover")
        }
    }

    /// The text being typed into, if any, which takes `Esc` before the
    /// viewer does. Read-only text selected for copying is not editing. Over
    /// the whole window only the overlay's own fields count — the library
    /// underneath is covered; beside a viewer in its pane every field is
    /// live: the toolbar's filename search, the sidebar's filter, the
    /// inspector's note and number fields.
    private var textBeingEdited: NSText? {
        guard let host = viewerHostView, let text = window?.firstResponder as? NSText, text.isEditable
        else { return nil }
        if !paneViewerIsUp, !text.isDescendant(of: host) { return nil }
        return text
    }

    /// For a viewer in its pane: the window's keys to the focused pane's
    /// viewer host, from whoever has them. Called by the viewer when it opens
    /// or is clicked (`ViewerView.focusViewer`), through `LibraryWindowModels`.
    private func claimPaneKeyboard() {
        guard paneViewerIsUp, let window, let host = workspaceContainer?.activeViewerHostView,
              window.firstResponder !== host else { return }
        window.makeFirstResponder(host)
    }

    /// The grid under the focused pane's viewer, or something in it — or
    /// anything in a pane that is not the focused one: covered or beside the
    /// point, so the keys it holds are nobody's.
    private func isCoveredGrid(_ responder: NSResponder?) -> Bool {
        guard let container = workspaceContainer else { return false }
        if container.isInInactivePane(responder) { return true }
        guard let view = responder as? NSView, let grid = container.activeGridCollectionView
        else { return false }
        return view.isDescendant(of: grid)
    }

    private func consumeViewerEscape(_ event: NSEvent) -> Bool {
        let escapeKeyCode: UInt16 = 53
        guard event.keyCode == escapeKeyCode, event.window === window, viewerHasTheWindow,
              event.modifierFlags.isDisjoint(with: [.command, .control, .option])
        else { return false }
        if let text = textBeingEdited {
            // An input method's composition takes this `Esc` alone.
            if (text as? NSTextView)?.hasMarkedText() == true { return false }
            // The field's own: it cancels or commits. The next press is ours.
            textEscapeTimestamp = event.timestamp
            endTextEditing(text)
            return false
        }
        // A held key takes down one layer, not all of them.
        if event.isARepeat { return true }
        return performViewerEscape()
    }

    /// For fields that have no exit command of their own: after the field has
    /// had its say, the viewer takes the keys back.
    private func endTextEditing(_ text: NSText) {
        Task { @MainActor [weak self, weak text] in
            // Long enough for SwiftUI to apply what its exit command changed,
            // before ending the edit writes the field's text back.
            try? await Task.sleep(for: .milliseconds(50))
            guard let self, self.viewerHasTheWindow, let window = self.window else { return }
            if let text, window.firstResponder === text, let view = self.viewerHostView {
                window.makeFirstResponder(view)
            }
            self.reclaimViewerKeyboardIfUnclaimed()
        }
    }

    private func performViewerEscape() -> Bool {
        guard let escape = workspace?.activeTab.viewerKeyboard.escape else { return false }
        escape()
        return true
    }

    /// Hands the keys to the viewer when nothing in it holds them: they are
    /// with the window itself, with a view behind the overlay, or with the
    /// overlay's hosting view and SwiftUI's focus possibly elsewhere.
    ///
    /// A viewer in its pane is more modest: the sidebar, the toolbar and the
    /// inspector beside it are live, and a click there keeps the keys there.
    /// Only nobody holding them, its own host, or the grid it covers counts
    /// as unclaimed.
    private func reclaimViewerKeyboardIfUnclaimed() {
        guard viewerHasTheWindow, let window, let view = viewerHostView else { return }
        let responder = window.firstResponder
        if paneViewerIsUp {
            guard responder == nil || responder === window || responder === view || isCoveredGrid(responder)
            else { return }
        } else if responder !== view, let held = responder as? NSView, held.isDescendant(of: view) {
            return
        }
        if responder !== view { window.makeFirstResponder(view) }
        workspace?.activeTab.viewerKeyboard.reclaimFocus?()
    }

    /// `Esc` or ⌘. arriving as an action: whatever the monitor above did not
    /// take.
    override func cancelOperation(_ sender: Any?) {
        guard viewerHasTheWindow else {
            nextResponder?.tryToPerform(#selector(NSResponder.cancelOperation(_:)), with: sender)
            return
        }
        if textBeingEdited != nil { return }
        if let handled = textEscapeTimestamp, NSApp.currentEvent?.timestamp == handled { return }
        _ = performViewerEscape()
    }

    // MARK: - Window chrome

    /// The old `WindowChrome`, in controller hands: the picture owns the whole
    /// window while the viewer is up — toolbar gone, titlebar transparent,
    /// title hidden — and everything is put back on close. The traffic lights
    /// fade with `pointerIdle`, like the rest of the viewer's chrome; the old
    /// type's measured comments about AppKit's titlebar behaviour travel with
    /// these ported methods because they are load-bearing notes, not decoration.
    private func applyViewerChrome(hides: Bool, window: NSWindow) {
        guard hides || overlayChromeHasApplied else { return }
        overlayChromeHasApplied = hides
        // Hide the library window's top-corner chrome buttons while Focus Mode
        // owns the window, and restore both them and the traffic lights on exit.
        windowChrome?.isHiddenForOverlay = hides
        if !hides, let titlebar = window.standardWindowButton(.closeButton)?.superview {
            titlebar.superview?.isHidden = false
            titlebar.alphaValue = 1
        }
    }

    /// Fades the traffic lights rather than hiding them: `isHidden` makes the
    /// titlebar re-lay-out, which twitches the toolbar beside them. Applied to
    /// the titlebar *view*, not to the three buttons — inside an
    /// `NSTitlebarContainerView`, the buttons still report `alphaValue == 1`
    /// and `isHidden == false` while AppKit has hidden the container out from
    /// under them, so per-button fading animated something nobody could see.
    /// Putting that container back is safe precisely because of what else is
    /// switched off: transparent titlebar, hidden title, hidden toolbar — the
    /// only thing left in it to draw is the three buttons.
    private func updateWindowButtons(shows: Bool) {
        guard overlayChromeHasApplied,
              let window,
              let titlebar = window.standardWindowButton(.closeButton)?.superview
        else { return }
        titlebar.superview?.isHidden = false
        NSAnimationContext.runAnimationGroup { context in
            context.duration = shows ? 0.12 : 0.35
            titlebar.animator().alphaValue = shows ? 1 : 0
        }
    }

    /// Traffic lights follow the pointer only while Focus Mode owns the
    /// window; over the grid, or beside a viewer in its pane, the titlebar is
    /// ordinary chrome. Both properties
    /// tracked, so the fade also answers an open/close that lands mid-idle.
    private func trackPointerIdle(workspace: WorkspaceController) {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = workspace.tree.activeTabID
            _ = workspace.activeTab.viewer.pointerIdle
            _ = workspace.activeTab.viewer.isOpen
            _ = workspace.fullWindowViewerTabID
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.trackPointerIdle(workspace: workspace)
                    let viewer = workspace.activeTab.viewer
                    // Focus Mode only: a viewer in its pane leaves the
                    // titlebar alone, lights and all.
                    if viewer.isOpen, workspace.isFocusModeActive {
                        self.updateWindowButtons(shows: !viewer.pointerIdle)
                    }
                }
            }
        }
    }
}

/// Positions the columns at their ideal widths — 240 sidebar, 300 inspector —
/// once, the way NavigationSplitView's `ideal` values applied, and carries the
/// AppKit→model half of the inspector's collapsed binding.
@MainActor
final class LibrarySplitController: NSSplitViewController {
    private weak var inspectorItem: NSSplitViewItem?
    private weak var workspace: WorkspaceController?
    /// The pane roots the scroller fix re-asserts on, set once at install.
    private var scrollerFixRoots: [NSView] = []
    /// The post-install re-assertion timer. Retained so it lives its few
    /// passes out; `trackOverlayScrollers` owns its lifetime.
    private var scrollerFixTimer: Timer?
    /// Re-places the window's compact top-corner chrome after every layout.
    var onLayout: (() -> Void)?

    /// Records the roots and runs the first re-assert — then a handful more,
    /// once a second apart. At install time SwiftUI has not laid the panes
    /// out yet, so the first pass and often the next change nothing; the
    /// harness measured nothing to change at t=0 and every hosted scroll view
    /// changed within the first seconds after. Two consecutive clean passes
    /// stop it early, the last one ends it for good either way, and every
    /// pass is a no-op when nothing matches. After that the steady state is
    /// covered by the layout hook in `viewDidLayout` and the inspector's
    /// content swaps in `trackInspectorContentSwap`.
    func trackOverlayScrollers(roots: [NSView]) {
        scrollerFixRoots = roots
        assertOverlayScrollers()
        var passes = 0
        var cleanStreak = 0
        let timer = Timer(timeInterval: 1.0, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, self.scrollerFixTimer?.isValid == true else { return }
                passes += 1
                let changed = self.scrollerFixRoots.reduce(0) { $0 + $1.assertOverlayScrollers() }
                if changed == 0 { cleanStreak += 1 } else { cleanStreak = 0 }
                if cleanStreak >= 2 || passes >= 6 {
                    self.scrollerFixTimer?.invalidate()
                    self.scrollerFixTimer = nil
                }
            }
        }
        scrollerFixTimer = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    func stopOverlayScrollerTimer() {
        scrollerFixTimer?.invalidate()
        scrollerFixTimer = nil
        NotificationCenter.default.removeObserver(self)
    }

    func assertOverlayScrollers() {
        for root in scrollerFixRoots { root.assertOverlayScrollers() }
    }

    /// The window never refits to its panes: the user owns the window's
    /// size, full stop. Measured 2026-10-14 with a window-resize harness
    /// (every `setFrame`/`setContentSize` call-stacked): the resize comes
    /// from `-[NSWindow _changeWindowFrameFromConstraintsIfNecessary]` —
    /// the layout engine re-solves on every invalidation (a sidebar or
    /// inspector toggle, a divider move) and drives the window to the
    /// split's fitting size, so a 1100 pt window shrank by each hidden
    /// pane's width and never grew back. Neither `minSize` nor
    /// `contentMinSize` holds against it. The documented escape (the
    /// `NSSplitViewController` header's sentence about constraints and
    /// window grow/shrink) is the split view's edge constraints: the
    /// controller installs them at 749 — already below required, and
    /// still refitting at 749 — so they go to
    /// `dragThatCannotResizeWindow` (490), AppKit's own name for "below
    /// `windowSizeStayPut`", while remaining the only constraints on those
    /// edges: the split view fills the window at whatever size the user
    /// owns, and the content pane (non-collapsible, flexible) absorbs every
    /// toggle. Not `defaultLow`: that ties with every item's default
    /// `holdingPriority` (250, per the `NSSplitViewItem` header), and the
    /// tie went to the hold — measured 2026-10-15, the content pane stayed
    /// at its launch width while the user's resize left the rest of the
    /// window blank. 490 beats every hold and hug and still never resizes
    /// the window: measured through sidebar and inspector toggles.
    func holdWindowFrame() {
        for constraint in view.constraints
        where constraint.firstItem === splitView || constraint.secondItem === splitView {
            constraint.priority = .dragThatCannotResizeWindow
        }
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        onLayout?()
        // The scroller fix on every real layout of the split: a resize, a
        // divider move, a collapse — and SwiftUI's first layout pass, which
        // is where the hosted scroll views first exist to change. Cheap when
        // nothing matches (`assertOverlayScrollers` guards each view), and it
        // is the only hook that runs after SwiftUI's post-install layout.
        // One turn later, coalesced, never inside the pass: a style change
        // re-tiles the scroll view, and re-tiling SwiftUI-hosted content from
        // within a layout pass is the re-entrancy the 2026-10-15 crash was
        // (see `assertOverlayScrollers`).
        guard !scrollerFixQueued else { return }
        scrollerFixQueued = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.scrollerFixQueued = false
            self.assertOverlayScrollers()
        }
    }

    private var scrollerFixQueued = false

    /// The launch defaults, once — not a layout policy re-asserted against
    /// every resize. Called from the install, not from `viewDidLayout`: the
    /// split's first layouts run while the install is still wiring it up
    /// (measured 2026-10-15: two passes, both before the inspector item was
    /// known here, and none after), so a placement gated on install state
    /// in a layout hook never ran, and the panes sat at their minimums.
    /// One turn later, not synchronously: a `setPosition` inside the
    /// install's own turn — before the split's first real layout — was
    /// lost in the harness, and the same calls on the next turn hold.
    /// Rightmost first, so the sidebar's placement cannot crowd it. The
    /// window is at least 880pt content wide, so 300pt of inspector always
    /// leaves the content pane above its working minimum.
    private static let splitAutosaveName = NSSplitView.AutosaveName("Mirume Library Split")

    /// Persists user-dragged sidebar and inspector divider positions across
    /// launches, falling back to the launch defaults (240 / 300) only when no
    /// saved positions exist yet.
    func configureDividerAutosave(inspector: NSSplitViewItem) {
        let key = "NSSplitView Subview Frames \(Self.splitAutosaveName)"
        let hasSaved = UserDefaults.standard.array(forKey: key) != nil
        splitView.autosaveName = Self.splitAutosaveName
        guard !hasSaved else { return }
        placeInitialDividers(inspector: inspector)
    }

    func placeInitialDividers(inspector: NSSplitViewItem) {
        DispatchQueue.main.async { [weak self, weak inspector] in
            guard let self, let inspector else { return }
            if !inspector.isCollapsed {
                self.splitView.setPosition(self.view.bounds.width - 300, ofDividerAt: 1)
            }
            self.splitView.setPosition(240, ofDividerAt: 0)
        }
    }

    /// `LibraryProjectModel.showsInspector` ← a user collapse or expansion of the
    /// item, observed on the split view's own resize stream. Width drags fire
    /// the same notification and are filtered out by the equality guard, so
    /// the model only hears about the state that changed.
    ///
    /// The old rule travels with it, for Focus Mode only: a collapse while
    /// its overlay covers the split view is refused — the SwiftUI binding
    /// `return`ed on the write; here the item is re-expanded. It is the edge
    /// where a window resize arrives mid-overlay. Beside a viewer in its
    /// pane the column is the viewer's panel, and the user opens and closes
    /// it as over the grid.
    func observeInspectorCollapses(workspace: WorkspaceController, item: NSSplitViewItem) {
        inspectorItem = item
        self.workspace = workspace
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleSplitResize),
            name: NSSplitView.didResizeSubviewsNotification,
            object: splitView
        )
    }

    @objc private func handleSplitResize() {
        guard let item = inspectorItem, let model = workspace?.project else { return }
        let shown = !item.isCollapsed
        guard item.isCollapsed != !model.showsInspector else { return }
        if focusModeIsUp, !shown {
            item.isCollapsed = false
            return
        }
        model.showsInspector = shown
    }

    private var focusModeIsUp: Bool { workspace?.isFocusModeActive ?? false }
}

/// Library `NSWindow` subclass that handles core tab/split key equivalents
/// directly before SwiftUI's menu bar, preventing stale `.commands` menu state
/// (such as `New Tab` staying disabled on launch before a menu is opened) or
/// system `Close` shortcuts from closing the whole window on `⌘W`.
@MainActor
private final class LibraryWindow: NSWindow {
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard event.type == .keyDown,
              attachedSheet == nil,
              NSApp.modalWindow == nil,
              let controller = windowController as? LibraryWindowController,
              let workspace = controller.workspace,
              let chars = event.charactersIgnoringModifiers?.lowercased()
        else {
            return super.performKeyEquivalent(with: event)
        }
        let mods = event.modifierFlags.intersection(.deviceIndependentFlagsMask)

        if mods == .command {
            switch chars {
            case "w":
                workspace.closeTab(workspace.activeTab.id)
                return true
            case "t":
                workspace.openNewTab()
                return true
            case "\\":
                workspace.splitActiveTab(direction: .right)
                return true
            case "1", "2", "3", "4", "5", "6", "7", "8", "9":
                if let number = Int(chars) {
                    workspace.selectTab(atShortcutNumber: number)
                    return true
                }
            default:
                break
            }
        } else if mods == [.command, .shift] {
            switch chars {
            case "t":
                if !workspace.closedTabsHistory.isEmpty {
                    workspace.reopenClosedTab()
                }
                return true
            case "\\":
                workspace.splitActiveTab(direction: .bottom)
                return true
            default:
                break
            }
        }

        return super.performKeyEquivalent(with: event)
    }
}
import CoreGraphics
import Foundation
import MirumeCore
import MirumeCoordinator
import MirumeDB
import MirumeDevelop
import Observation

/// One window's tabs and split panes (docs/TABS-AND-SPLITS-PLAN.md).
///
/// Owns the window's `LibraryProjectModel` (one set of project observations
/// per window), the pure `WorkspaceTree` arrangement and a
/// `WorkspaceTabModel` per tab. Every change to the tree runs through here so
/// each tab's lifecycle tier (`TabLifecycleState`) follows at once: the
/// focused pane's selected tab is `activeVisible`, the other panes' selected
/// tabs are `inactiveVisible`, everything else is `hidden`.
///
/// The project's single-slot hooks are fanned out to the tabs here, so the
/// project never needs to know how many tabs it has.
@MainActor
@Observable
final class WorkspaceController {
    /// What reopening a closed tab needs: where it was, and what it showed.
    struct ClosedTab {
        var config: InitialViewConfig
        var leafID: LeafID
        var index: Int
    }

    /// Hidden tabs' grid contents held in memory, in items, before the least
    /// recently seen are dropped (`WorkspaceTabModel.evictContentsForLRU`).
    static let hiddenGridContentsBudget = 50_000
    /// ⇧⌘T reaches this far back.
    static let closedTabsHistoryLimit = 10

    let project: LibraryProjectModel
    private(set) var tree: WorkspaceTree
    private(set) var tabs: [TabID: WorkspaceTabModel]
    /// Most recently closed last.
    private(set) var closedTabsHistory: [ClosedTab] = []
    /// The tab whose viewer is lifted out of its pane into Full-Window Focus
    /// Mode (⇧F): over the whole window, toolbar and sidebars hidden. Nil
    /// while every viewer lives in its pane (D2). Only ever the active tab
    /// with its viewer open — `settleFocusMode` clears it the moment that
    /// stops being true: the viewer closed, the tab closed or lost focus, or
    /// the project changed.
    private(set) var focusedOverlayTabID: TabID?
    /// Full-view panes linked to a grid pane (the chain button, ⌥⌘L): the
    /// viewer's tab → the grid's tab. A click in the grid opens the photo in
    /// the linked full view. At most one full view per grid, so a click
    /// always has one destination; `settleLinks` drops a link the moment its
    /// two panes stop being a visible grid and a visible full view side by
    /// side. Not saved with the layout.
    private(set) var viewerLinks: [TabID: TabID] = [:]
    /// The grid pane focused last, which a new link goes to when the window
    /// has more than one.
    @ObservationIgnored private var lastFocusedGridTabID: TabID?
    /// The focused pane's selected tab. Kept in step with `tree` by
    /// `syncLifecycles`; after `teardown` it is the last one, torn down.
    private(set) var activeTab: WorkspaceTabModel

    /// The last tab of the last pane closed: the window goes. Set by the window.
    @ObservationIgnored var onCloseWindow: (() -> Void)?
    /// Something `savedWorkspaceLayout()` records changed: the tree (a tab
    /// opened, closed, selected, reordered, moved or split, a pane focused, a
    /// divider moved) or any tab's scope, filter, sort, selection, place,
    /// viewer or thumbnail size — hidden tabs included. At most once per turn
    /// of the run loop; the window debounces the saves it asks for.
    @ObservationIgnored var onLayoutChanged: (() -> Void)?

    private struct LeaseConfig {
        var title: @MainActor () -> String
        var windowOrder: @MainActor () -> Int
        var bringToFront: @MainActor () -> Void
    }
    @ObservationIgnored private var leaseConfig: LeaseConfig?
    /// Closed tabs' editors still writing their last recipe, for quit.
    @ObservationIgnored private var closingSaves: [UUID: Task<AssetID?, Never>] = [:]
    @ObservationIgnored private var isWindowMiniaturized = false
    @ObservationIgnored private var isTornDown = false

    init(project: LibraryProjectModel) {
        self.project = project
        let first = WorkspaceTabModel(project: project)
        self.tree = WorkspaceTree(initialTabID: first.id)
        self.tabs = [first.id: first]
        self.activeTab = first
        wireProjectHooks()
        wire(first)
        trackLayout()
    }

    // MARK: - Reading

    /// Tabs in tree order: pane by pane, each pane's strip left to right.
    var orderedTabs: [WorkspaceTabModel] { tree.allTabIDs.compactMap { tabs[$0] } }

    func tab(_ id: TabID) -> WorkspaceTabModel? { tabs[id] }

    /// Every tab's strip presentation at once: a folder's title depends on
    /// what the other tabs are called.
    func tabTitlePresentations(labels: TabTitleFormatter.Labels = .init()) -> [TabID: TabTitlePresentation] {
        TabTitleFormatter.format(tabs: orderedTabs.map { $0.titleInput() }, labels: labels)
    }

    // MARK: - Lifecycle

    /// Starts the window: `layout`'s tabs and panes when there is one (a
    /// relaunch's own layout, or the project's), otherwise the project's view
    /// state (and `initialView` over it) on the first tab; then the project's
    /// observations, then the visible tabs' items. Once, after the project
    /// session has loaded.
    func start(
        resumeInterruptedScans: Bool = false,
        initialView: InitialViewConfig? = nil,
        layout: SavedWorkspaceLayout? = nil
    ) {
        guard !isTornDown else { return }
        if let layout {
            // Window chrome was applied as the window was built.
            rebuild(from: layout)
        } else {
            activeTab.applyProjectViewState()
            if let initialView {
                activeTab.apply(initialView)
                applyWindowChrome(from: initialView)
            }
        }
        // Before the tab goes visible: `start` resets the folder-tree filter
        // the active tab then sets.
        project.start(resumeInterruptedScans: resumeInterruptedScans)
        syncLifecycles()
    }

    /// The window-level parts of a starting view: the inspector's state and
    /// face (D3), and the first tab's thumbnail size (D4). Safe to call while
    /// the window is being built, before `start`.
    func applyWindowChrome(from view: InitialViewConfig) {
        if let shows = view.inspectorVisible { project.showsInspector = shows }
        if let mode = view.inspectorMode.flatMap(InspectorMode.init(rawValue:)) { project.inspectorMode = mode }
        if let width = view.gridCellWidth { activeTab.gridCellWidth = width }
    }

    /// Another project replaced this window's: every tab goes, the closed-tab
    /// history with them (it names the old project's folders), and the new
    /// project's saved tabs and panes take their place — one tab on its view
    /// state when it has no layout, or on `initialView` when one is given.
    /// Called from the project's `onProjectDidSwitch`; the old project's
    /// layout was handed over in `onProjectWillSwitch`, and written when the
    /// session let go of it.
    func resetForNewProject(initialView: InitialViewConfig? = nil) {
        guard !isTornDown else { return }
        closedTabsHistory.removeAll()
        focusedOverlayTabID = nil
        viewerLinks.removeAll()
        if initialView == nil, let layout = projectLayout() {
            rebuild(from: layout)
        } else {
            for tab in Array(tabs.values) { retire(tab) }
            let first = makeTab(config: nil)
            first.applyProjectViewState()
            if let initialView { first.apply(initialView) }
            tree = WorkspaceTree(initialTabID: first.id)
            activeTab = first
        }
        syncLifecycles()
    }

    // MARK: - Saved layout

    /// Every tab and pane as `session.json` and the project document record
    /// them.
    func savedWorkspaceLayout() -> SavedWorkspaceLayout {
        var states: [TabID: SavedTabState] = [:]
        for id in tree.allTabIDs {
            if let tab = tabs[id] { states[id] = tab.savedTabState() }
        }
        return SavedWorkspaceLayout(tree: tree, tabs: states)
    }

    /// Replaces every tab and pane with `layout`'s, under identifiers of this
    /// window's own. The caller resolves it against the membership first
    /// (`SavedWorkspaceLayout.resolved(membership:)`, as `layout(from:)` does).
    func restore(layout: SavedWorkspaceLayout) {
        guard !isTornDown else { return }
        rebuild(from: layout)
        syncLifecycles()
    }

    /// The project's own saved layout, resolved against its membership; nil
    /// when it has none that decodes.
    func projectLayout() -> SavedWorkspaceLayout? {
        Self.layout(from: project.project.workspaceLayoutData, membership: project.project.membership)
    }

    /// A stored layout made safe to show: decoded (nil if it does not),
    /// repaired, and with viewers on files that left the project closed.
    static func layout(from data: Data?, membership: Set<FileID>) -> SavedWorkspaceLayout? {
        guard let data, let layout = SavedWorkspaceLayout.decode(from: data) else { return nil }
        return layout.resolved(membership: membership)
    }

    /// The tabs and tree replaced, without settling lifecycles: `start`
    /// settles them after the project's observations begin.
    private func rebuild(from layout: SavedWorkspaceLayout) {
        // Fresh identifiers: a tab id is an app-wide key, and another window
        // may have restored the same layout.
        let fresh = layout.withFreshIdentifiers()
        viewerLinks.removeAll()
        for tab in Array(tabs.values) { retire(tab) }
        focusedOverlayTabID = nil
        for id in fresh.tree.allTabIDs {
            let config = fresh.tabs[id].map { InitialViewConfig($0) }
                ?? InitialViewConfig(sidebarSelection: [], filter: .none, sort: activeTab.sort)
            makeTab(config: config, id: id)
        }
        tree = fresh.tree
        if let active = tabs[tree.activeTabID] { activeTab = active }
    }

    /// Follows everything `savedWorkspaceLayout()` reads. Re-armed a turn
    /// later, so the new arming reads the new tree and the new tabs (an
    /// observation fires on willSet).
    private func trackLayout() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = tree
            _ = tabs
            for tab in tabs.values { tab.observePersistentState() }
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in
                guard let self, !self.isTornDown else { return }
                self.trackLayout()
                self.onLayoutChanged?()
            }
        }
    }

    /// Every editor's pending recipe written; the tasks finish once each has
    /// landed. Quit waits on them.
    func flushAllSaves() -> [Task<AssetID?, Never>] {
        let editors = orderedTabs.map(\.develop)
        return editors.map { develop in Task { await develop.finishSaving() } } + Array(closingSaves.values)
    }

    /// The window closes: every tab, then the project's observations. The
    /// tasks finish once each editor's last write has landed.
    func teardown() -> [Task<AssetID?, Never>] {
        guard !isTornDown else { return Array(closingSaves.values) }
        isTornDown = true
        var saves = orderedTabs.map { $0.teardown() }
        saves.append(contentsOf: closingSaves.values)
        project.teardown()
        onCloseWindow = nil
        onLayoutChanged = nil
        leaseConfig = nil
        return saves
    }

    // MARK: - Edit leases

    /// Registers every tab's editor with the app's lease registry, and every
    /// tab opened later. The participant reports this window's id and its
    /// tab's, so a lease held by another pane here is taken over silently
    /// (`DevelopModel.syncEditLease`) while another window's is asked for.
    /// `bringToFront` also selects the holding tab.
    func configureEditLeases(
        title: @escaping @MainActor () -> String,
        windowOrder: @escaping @MainActor () -> Int,
        bringToFront: @escaping @MainActor () -> Void
    ) {
        leaseConfig = LeaseConfig(title: title, windowOrder: windowOrder, bringToFront: bringToFront)
        for tab in orderedTabs { registerLease(for: tab) }
    }

    /// The window went to or came back from the Dock: no tab decodes while
    /// nobody can see it.
    func setWindowMiniaturized(_ miniaturized: Bool) {
        guard isWindowMiniaturized != miniaturized else { return }
        isWindowMiniaturized = miniaturized
        for tab in orderedTabs { tab.develop.setWindowMiniaturized(miniaturized) }
    }

    // MARK: - Opening

    /// ⌘T / `+`: a new grid tab matching the current tab's scope, filter, sort
    /// and thumbnail size (always in grid view, even when opened from Full View).
    @discardableResult
    func openNewTab(in leafID: LeafID? = nil, after anchor: TabID? = nil, activate: Bool = true) -> WorkspaceTabModel? {
        let source = leafID.flatMap { tree.leaf(id: $0).flatMap { tabs[$0.activeTabID] } } ?? activeTab
        let config = InitialViewConfig(
            sidebarSelection: source.sidebarSelection,
            filter: source.filter,
            sort: source.sort,
            viewer: nil,
            gridCellWidth: source.gridCellWidth
        )
        return openTab(config: config, in: leafID, after: anchor ?? anchorInPane(leafID), activate: activate)
    }

    /// A tab starting at `config`, in `leafID` (the focused pane when nil)
    /// right after `anchor` (at the end without one).
    @discardableResult
    func openTab(
        config: InitialViewConfig, in leafID: LeafID? = nil, after anchor: TabID? = nil, activate: Bool = true
    ) -> WorkspaceTabModel? {
        guard !isTornDown else { return nil }
        let tab = makeTab(config: config)
        guard tree.openTab(tab.id, in: leafID, after: anchor, activate: activate) else {
            discard(tab)
            return nil
        }
        syncLifecycles()
        return tab
    }

    /// A tab starting at `config`, at a position in `leafID`'s strip (clamped;
    /// nil appends): a tab or an image dropped on a tab strip (§4.4, D8).
    @discardableResult
    func openTab(
        config: InitialViewConfig, in leafID: LeafID, atIndex index: Int?, activate: Bool = true
    ) -> WorkspaceTabModel? {
        guard !isTornDown else { return nil }
        let tab = makeTab(config: config)
        guard tree.openTab(tab.id, in: leafID, atIndex: index, activate: activate) else {
            discard(tab)
            return nil
        }
        syncLifecycles()
        return tab
    }

    /// Duplicate Tab: the same scope, filter, sort, selection, place and open
    /// viewer, beside the original.
    @discardableResult
    func duplicateTab(_ id: TabID, in leafID: LeafID? = nil, activate: Bool = true) -> WorkspaceTabModel? {
        guard let source = tabs[id] else { return nil }
        let pane = leafID ?? tree.leaf(containing: id)?.id
        let anchor = pane == tree.leaf(containing: id)?.id ? id : nil
        return openTab(config: source.snapshotConfig(), in: pane, after: anchor, activate: activate)
    }

    // MARK: - Closing

    /// Closes a tab, remembering it for ⇧⌘T unless `remember` is false (a tab
    /// dragged into another window lives on there). The window's last tab asks
    /// the window to close instead (`onCloseWindow`), which tears everything down.
    func closeTab(_ id: TabID, remember: Bool = true) {
        guard !isTornDown, let tab = tabs[id], let pane = tree.leaf(containing: id) else { return }
        let index = pane.tabIDs.firstIndex(of: id) ?? pane.tabIDs.count
        let config = tab.snapshotConfig()
        switch tree.closeTab(id) {
        case .notFound:
            return
        case .closeWindow:
            onCloseWindow?()
        case .updated:
            if remember { self.remember(ClosedTab(config: config, leafID: pane.id, index: index)) }
            retire(tab)
            syncLifecycles()
        }
    }

    /// Closes every other tab in `id`'s pane.
    func closeOtherTabs(keeping id: TabID) {
        guard !isTornDown, let pane = tree.leaf(containing: id) else { return }
        let configs = closingConfigs(in: pane, ids: pane.tabIDs.filter { $0 != id })
        let removed = tree.closeOtherTabs(in: pane.id, keeping: id)
        finishClosing(removed, configs: configs)
    }

    /// Closes the tabs after `id` in its pane's strip.
    func closeTabsToRight(of id: TabID) {
        guard !isTornDown, let pane = tree.leaf(containing: id),
              let position = pane.tabIDs.firstIndex(of: id) else { return }
        let configs = closingConfigs(in: pane, ids: Array(pane.tabIDs.dropFirst(position + 1)))
        let removed = tree.closeTabsToRight(of: id, in: pane.id)
        finishClosing(removed, configs: configs)
    }

    /// ⇧⌘T: the most recently closed tab, back in its pane and place if that
    /// pane is still there, in the focused pane otherwise.
    @discardableResult
    func reopenClosedTab() -> WorkspaceTabModel? {
        guard !isTornDown, let closed = closedTabsHistory.popLast() else { return nil }
        let tab = makeTab(config: closed.config)
        let pane = tree.contains(leafID: closed.leafID) ? closed.leafID : tree.activeLeafID
        let index = tree.contains(leafID: closed.leafID) ? closed.index : nil
        guard tree.openTab(tab.id, in: pane, atIndex: index, activate: true) else {
            discard(tab)
            return nil
        }
        syncLifecycles()
        return tab
    }

    // MARK: - Selection and focus

    func activateTab(_ id: TabID) {
        guard tree.activateTab(id) else { return }
        syncLifecycles()
    }

    func activateLeaf(_ leafID: LeafID) {
        guard tree.activateLeaf(leafID) else { return }
        syncLifecycles()
    }

    func selectNextTab(in leafID: LeafID? = nil) {
        guard tree.selectNextTab(in: leafID) != nil else { return }
        syncLifecycles()
    }

    func selectPreviousTab(in leafID: LeafID? = nil) {
        guard tree.selectPreviousTab(in: leafID) != nil else { return }
        syncLifecycles()
    }

    /// ⌘1–⌘9 in the focused pane (or `leafID`'s).
    func selectTab(atShortcutNumber number: Int, in leafID: LeafID? = nil) {
        guard tree.selectTab(atShortcutNumber: number, in: leafID) != nil else { return }
        syncLifecycles()
    }

    // MARK: - Moving and splitting

    func reorderTab(_ id: TabID, within leafID: LeafID, toIndex index: Int) {
        guard tree.reorderTab(id, within: leafID, toIndex: index) else { return }
        syncLifecycles()
    }

    func moveTab(_ id: TabID, to leafID: LeafID, atIndex index: Int? = nil, activate: Bool = true) {
        guard tree.moveTab(id, to: leafID, atIndex: index, activate: activate) else { return }
        syncLifecycles()
    }

    /// Splits `targetLeafID`, putting an existing tab alone in the new pane
    /// (`movingFromSource`), and focuses it. Returns the new pane.
    @discardableResult
    func split(
        targetLeafID: LeafID,
        direction: SplitDirection,
        with id: TabID,
        movingFromSource: Bool = true,
        ratio: Double = 0.5
    ) -> LeafID? {
        guard tabs[id] != nil,
              let leaf = tree.split(
                targetLeafID: targetLeafID, direction: direction, with: id,
                movingFromSource: movingFromSource, ratio: ratio
              )
        else { return nil }
        syncLifecycles()
        return leaf
    }

    /// ⌘\ and friends (D5): a new pane beside the focused one, on the active
    /// tab's scope, filter, sort and place — the grid, not its open viewer.
    @discardableResult
    func splitActiveTab(direction: SplitDirection) -> WorkspaceTabModel? {
        var config = activeTab.snapshotConfig()
        config.viewer = nil
        return openInSplit(config: config, targetLeafID: tree.activeLeafID, direction: direction)
    }

    /// A new tab at `config` in a new pane beside `targetLeafID` (the focused
    /// pane when nil): "Open in Split", and a drop on a pane's edge.
    @discardableResult
    func openInSplit(
        config: InitialViewConfig, targetLeafID: LeafID? = nil, direction: SplitDirection
    ) -> WorkspaceTabModel? {
        guard !isTornDown else { return nil }
        let tab = makeTab(config: config)
        guard tree.split(
            targetLeafID: targetLeafID ?? tree.activeLeafID, direction: direction,
            with: tab.id, movingFromSource: false
        ) != nil else {
            discard(tab)
            return nil
        }
        syncLifecycles()
        return tab
    }

    /// A divider moved. No lifecycle changes: the same panes stay visible.
    func setRatio(_ ratio: Double, forSplit splitID: UUID) {
        tree.setRatio(ratio, forSplit: splitID)
    }

    /// ⌥⌘-arrows: focus the pane visually next to the focused one. False at
    /// the window's edge.
    @discardableResult
    func focusAdjacentLeaf(_ direction: NavigationDirection, in bounds: CGRect, isFlipped: Bool = true) -> Bool {
        guard let next = tree.adjacentLeaf(
            from: tree.activeLeafID, direction: direction, in: bounds, isFlipped: isFlipped
        ) else { return false }
        activateLeaf(next)
        return true
    }

    // MARK: - Full-Window Focus Mode

    /// The tab whose viewer currently owns the whole window in the clean,
    /// minimalistic full-window view (no grid toolbar, no sidebar, no tab bar):
    /// - Always when the window has a single pane (`tree.leafCount == 1`) and
    ///   the active tab's viewer is open (revised D2).
    /// - In a split layout (`tree.leafCount > 1`), only while the user
    ///   explicitly expanded a pane into Full-Window Focus Mode (`⇧F`).
    var fullWindowViewerTabID: TabID? {
        if let id = focusedOverlayTabID, id == activeTab.id, tabs[id]?.viewer.isOpen == true {
            return id
        }
        if tree.leafCount == 1, activeTab.viewer.isOpen {
            return activeTab.id
        }
        return nil
    }

    /// Whether a viewer currently covers the whole window rather than its pane.
    var isFocusModeActive: Bool { fullWindowViewerTabID != nil }

    /// Whether the user can toggle Full-Window Focus Mode (`⇧F`): only meaningful
    /// while split (`tree.leafCount > 1`), since a single pane's viewer already
    /// uses the full window.
    var canToggleFocusMode: Bool { tree.leafCount > 1 && activeTab.viewer.isOpen }

    /// ⇧F and the corner buttons: in a split layout, lift the active tab's
    /// viewer over the whole window, or return it to its pane.
    func toggleFocusMode() {
        guard canToggleFocusMode else { return }
        if focusedOverlayTabID != nil {
            exitFocusMode()
        } else {
            enterFocusMode()
        }
    }

    /// Lifts `tabID`'s viewer (the active tab's when nil) over the window while
    /// split. A tab that is not the active one is selected first: the overlay
    /// only ever shows the active tab.
    func enterFocusMode(for tabID: TabID? = nil) {
        guard !isTornDown, tree.leafCount > 1 else { return }
        let id = tabID ?? activeTab.id
        guard let tab = tabs[id], tab.viewer.isOpen else { return }
        if id != activeTab.id { activateTab(id) }
        guard activeTab.id == id else { return }
        if focusedOverlayTabID != id { focusedOverlayTabID = id }
    }

    /// Back into the split pane, the photo still open there.
    func exitFocusMode() {
        if focusedOverlayTabID != nil { focusedOverlayTabID = nil }
    }

    /// Drops explicit Focus Mode once it describes nothing: its tab is gone, is
    /// no longer the active one, has closed its viewer, or the window collapsed
    /// back to a single pane (where full-window view is already automatic).
    func settleFocusMode() {
        guard let id = focusedOverlayTabID else { return }
        if id != activeTab.id || tabs[id]?.viewer.isOpen != true || tree.leafCount <= 1 {
            focusedOverlayTabID = nil
        }
    }

    // MARK: - Linked full view

    /// The grid tab `viewerTabID`'s full view follows, if it is linked.
    func linkedGrid(forViewer viewerTabID: TabID) -> TabID? { viewerLinks[viewerTabID] }

    /// The full-view tab following `gridTabID`, if one is linked to it.
    func linkedViewer(forGrid gridTabID: TabID) -> TabID? {
        viewerLinks.first { $0.value == gridTabID }?.key
    }

    /// Whether `id` is either end of a link: its tab pill wears the chain.
    func isLinked(_ id: TabID) -> Bool {
        viewerLinks[id] != nil || viewerLinks.values.contains(id)
    }

    /// The grid tabs `viewerTabID`'s full view could link to: the selected
    /// tab of every other pane that shows its grid, in tree order.
    func linkableGrids(forViewer viewerTabID: TabID) -> [TabID] {
        guard let viewer = tabs[viewerTabID], viewer.viewer.isOpen,
              let viewerLeaf = tree.leaf(containing: viewerTabID),
              viewerLeaf.activeTabID == viewerTabID
        else { return [] }
        let visible = tree.visibleTabIDs
        return tree.allTabIDs.filter { id in
            guard id != viewerTabID, visible.contains(id), let tab = tabs[id], !tab.viewer.isOpen,
                  tree.leaf(containing: id)?.id != viewerLeaf.id
            else { return false }
            return true
        }
    }

    /// Whether `viewerTabID`'s full view shows the chain button: it is
    /// linked, or there is a grid pane to link it to.
    func canLink(viewer viewerTabID: TabID) -> Bool {
        viewerLinks[viewerTabID] != nil || !linkableGrids(forViewer: viewerTabID).isEmpty
    }

    /// The chain button and ⌥⌘L: links `viewerTabID`'s full view (the
    /// focused pane's when nil) to the grid focused last, or unlinks it.
    func toggleLink(viewer viewerTabID: TabID? = nil) {
        let id = viewerTabID ?? linkCommandTarget
        guard let id else { return }
        if viewerLinks[id] != nil {
            unlink(viewer: id)
            return
        }
        let grids = linkableGrids(forViewer: id)
        let grid = grids.first { $0 == lastFocusedGridTabID } ?? grids.first
        guard let grid else { return }
        link(viewer: id, toGrid: grid)
    }

    /// Which full view ⌥⌘L acts on: the focused pane's if it is a full view
    /// that can link; otherwise, from a focused grid, the full view linked
    /// to it, or the only one that could be.
    var linkCommandTarget: TabID? {
        guard !isTornDown, tree.leafCount > 1 else { return nil }
        let active = activeTab.id
        if activeTab.viewer.isOpen {
            return canLink(viewer: active) ? active : nil
        }
        if let linked = linkedViewer(forGrid: active) { return linked }
        let candidates = tree.visibleTabIDs.filter { id in
            id != active && tabs[id]?.viewer.isOpen == true
                && linkableGrids(forViewer: id).contains(active)
        }
        return candidates.count == 1 ? candidates.first : nil
    }

    /// Links `viewerTabID`'s full view to `gridTabID`'s grid. A full view
    /// already linked to that grid lets go first: one per grid. The photo on
    /// screen becomes the grid's selection when the grid has it; otherwise
    /// the full view shows what the grid has selected.
    func link(viewer viewerTabID: TabID, toGrid gridTabID: TabID) {
        guard !isTornDown, let viewerTab = tabs[viewerTabID], let gridTab = tabs[gridTabID],
              linkableGrids(forViewer: viewerTabID).contains(gridTabID)
        else { return }
        if let previous = linkedViewer(forGrid: gridTabID), previous != viewerTabID {
            unlink(viewer: previous)
        }
        if viewerLinks[viewerTabID] != nil { unlink(viewer: viewerTabID) }
        viewerLinks[viewerTabID] = gridTabID
        lastFocusedGridTabID = gridTabID
        viewerTab.viewer.link(to: gridTab)
        if let current = viewerTab.viewer.currentID, gridTab.contents.index(of: current) != nil {
            gridTab.scrollToItem(current)
        } else if let first = gridTab.inspectedItem?.id {
            viewerTab.viewer.showLinked(first)
        }
    }

    /// Ends `viewerTabID`'s link. Its full view keeps the photo on screen;
    /// when its own tab's list does not have it, the tab takes the grid's
    /// scope, so the filmstrip that comes back walks what was being browsed.
    func unlink(viewer viewerTabID: TabID) {
        guard let gridTabID = viewerLinks.removeValue(forKey: viewerTabID) else { return }
        guard let viewerTab = tabs[viewerTabID] else { return }
        viewerTab.viewer.unlink()
        if viewerTab.viewer.isOpen, let current = viewerTab.viewer.currentID,
           viewerTab.contents.index(of: current) == nil,
           let gridTab = tabs[gridTabID] {
            viewerTab.adoptScope(of: gridTab, showing: current)
        }
    }

    /// Drops every link whose panes are no longer a visible grid beside a
    /// visible full view: a pane closed or switched to another tab, the full
    /// view closed (`Esc`), the grid opened a viewer of its own, a tab moved
    /// into the other's pane or out of the window.
    private func settleLinks() {
        guard !viewerLinks.isEmpty else { return }
        let visible = tree.visibleTabIDs
        for (viewerID, gridID) in viewerLinks {
            let valid = tabs[viewerID]?.viewer.isOpen == true
                && tabs[gridID]?.viewer.isOpen == false
                && visible.contains(viewerID) && visible.contains(gridID)
                && tree.leaf(containing: viewerID)?.id != tree.leaf(containing: gridID)?.id
            guard !valid else { continue }
            // A full view still in the window keeps its photo and gets its
            // filmstrip back; one closed or leaving only lets go.
            if tree.allTabIDs.contains(viewerID), tabs[viewerID]?.viewer.isOpen == true {
                unlink(viewer: viewerID)
            } else {
                viewerLinks[viewerID] = nil
                tabs[viewerID]?.viewer.unlink()
            }
        }
    }

    /// A grid's selection changed: its linked full view shows the item just
    /// added to it (a click, ⌘-click, arrow key), or the first one selected
    /// when that is not one item. A selection that still holds what is on
    /// screen leaves it there.
    private func gridSelectionChanged(_ gridTabID: TabID, from old: Set<AssetID>, to new: Set<AssetID>) {
        guard let viewerID = linkedViewer(forGrid: gridTabID), let viewer = tabs[viewerID]?.viewer,
              let grid = tabs[gridTabID], !new.isEmpty
        else { return }
        let added = new.subtracting(old)
        let target: AssetID?
        if added.count == 1 {
            target = added.first
        } else if let current = viewer.currentID, new.contains(current) {
            target = nil
        } else {
            target = grid.inspectedItem?.id
        }
        if let target { viewer.showLinked(target) }
    }

    /// A double-click, Return or Space in a linked grid: the photo goes to
    /// the linked full view instead of opening over the grid. False when the
    /// grid is not linked.
    func openInLinkedViewer(fromGrid gridTabID: TabID, item id: AssetID) -> Bool {
        guard let viewerID = linkedViewer(forGrid: gridTabID), let viewer = tabs[viewerID]?.viewer else {
            return false
        }
        viewer.showLinked(id)
        return true
    }

    /// Arrows inside a linked full view: the grid's selection follows, and
    /// the grid scrolls to it without taking the keys.
    private func linkedViewerNavigated(_ viewerTabID: TabID, to id: AssetID) {
        guard let gridID = viewerLinks[viewerTabID], let grid = tabs[gridID] else { return }
        grid.scrollToItem(id)
    }

    // MARK: - Tabs coming and going

    @discardableResult
    private func makeTab(config: InitialViewConfig?, id: TabID = TabID()) -> WorkspaceTabModel {
        let tab = WorkspaceTabModel(project: project, id: id)
        if let config { tab.apply(config) }
        if isWindowMiniaturized { tab.develop.setWindowMiniaturized(true) }
        tabs[tab.id] = tab
        registerLease(for: tab)
        wire(tab)
        return tab
    }

    // MARK: - Panes side by side

    /// The hooks by which one tab's activity reaches the others: the focused
    /// pane's live edit for panes showing the same version, and one clip
    /// playing at a time.
    private func wire(_ tab: WorkspaceTabModel) {
        let id = tab.id
        tab.develop.onLiveRecipePreview = { [weak self] assetID, recipe, settled in
            self?.broadcastLivePreview(from: id, assetID: assetID, recipe: recipe, settled: settled)
        }
        tab.viewer.onPlaybackStarted = { [weak self] in
            self?.playbackStarted(in: id)
        }
        tab.viewer.onOpenStateChanged = { [weak self] in
            guard let self, !self.isTornDown else { return }
            if self.tabs[id]?.viewer.isOpen == false, self.activeTab.id == id { self.lastFocusedGridTabID = id }
            self.settleLinks()
        }
        tab.viewer.onLinkedNavigation = { [weak self] item in
            self?.linkedViewerNavigated(id, to: item)
        }
        tab.onSelectionChanged = { [weak self] old, new in
            self?.gridSelectionChanged(id, from: old, to: new)
        }
    }

    /// The focused pane's edit, live, to every other visible pane showing the
    /// same version (a Fit view beside a 100% crop of the same frame). The
    /// panes render it; only the editing pane saves.
    private func broadcastLivePreview(from source: TabID, assetID: AssetID, recipe: EditRecipe, settled: Bool) {
        guard !isTornDown else { return }
        for tab in orderedTabs where tab.id != source && tab.lifecycle == .inactiveVisible {
            tab.develop.applyExternalLivePreview(assetID: assetID, recipe: recipe, settled: settled)
        }
    }

    /// One clip plays at a time in a window: a clip started in one pane
    /// pauses any other pane's (§3.5).
    private func playbackStarted(in source: TabID) {
        guard !isTornDown else { return }
        for tab in orderedTabs where tab.id != source && tab.viewer.playback.isPlaying {
            tab.viewer.playback.pause()
        }
    }

    /// A tab made for a tree change that did not happen.
    private func discard(_ tab: WorkspaceTabModel) {
        tabs[tab.id] = nil
        track(tab.teardown())
    }

    /// A closed tab: out of the map, torn down, its last write tracked.
    private func retire(_ tab: WorkspaceTabModel) {
        // Before it leaves the map: a full view linked to it adopts its scope.
        settleLinks()
        tabs[tab.id] = nil
        if focusedOverlayTabID == tab.id { focusedOverlayTabID = nil }
        tab.onSelectionChanged = nil
        track(tab.teardown())
    }

    private func track(_ save: Task<AssetID?, Never>) {
        let key = UUID()
        closingSaves[key] = save
        Task { [weak self] in
            _ = await save.value
            self?.closingSaves[key] = nil
        }
    }

    private func closingConfigs(in pane: TabGroup, ids: [TabID]) -> [TabID: ClosedTab] {
        var configs: [TabID: ClosedTab] = [:]
        for id in ids {
            guard let tab = tabs[id] else { continue }
            let index = pane.tabIDs.firstIndex(of: id) ?? pane.tabIDs.count
            configs[id] = ClosedTab(config: tab.snapshotConfig(), leafID: pane.id, index: index)
        }
        return configs
    }

    private func finishClosing(_ removed: [TabID], configs: [TabID: ClosedTab]) {
        guard !removed.isEmpty else { return }
        for id in removed {
            if let closed = configs[id] { remember(closed) }
            if let tab = tabs[id] { retire(tab) }
        }
        syncLifecycles()
    }

    private func remember(_ closed: ClosedTab) {
        closedTabsHistory.append(closed)
        if closedTabsHistory.count > Self.closedTabsHistoryLimit {
            closedTabsHistory.removeFirst(closedTabsHistory.count - Self.closedTabsHistoryLimit)
        }
    }

    /// A new tab goes after the selected one of the pane it opens in.
    private func anchorInPane(_ leafID: LeafID?) -> TabID? {
        tree.leaf(id: leafID ?? tree.activeLeafID)?.activeTabID
    }

    private func registerLease(for tab: WorkspaceTabModel) {
        guard let lease = leaseConfig else { return }
        let id = tab.id
        tab.develop.registerLeaseParticipant(
            title: lease.title,
            windowOrder: lease.windowOrder,
            bringToFront: { [weak self] in
                self?.activateTab(id)
                lease.bringToFront()
            }
        )
    }

    // MARK: - Lifecycle tiers

    /// Puts every tab in the tier the tree says. Demotions first, so the tab
    /// that loses focus releases its lease before the one gaining it asks.
    private func syncLifecycles() {
        guard !isTornDown else { return }
        let activeID = tree.activeTabID
        let visible = tree.visibleTabIDs
        if let active = tabs[activeID], active !== activeTab { activeTab = active }
        for tab in orderedTabs where tab.id != activeID {
            tab.setLifecycle(visible.contains(tab.id) ? .inactiveVisible : .hidden)
        }
        tabs[activeID]?.setLifecycle(.activeVisible)
        if let active = tabs[activeID], !active.viewer.isOpen { lastFocusedGridTabID = activeID }
        // Another tab selected: Focus Mode belonged to the one left.
        settleFocusMode()
        settleLinks()
        enforceHiddenBudget()
    }

    /// Hidden tabs hold their grid contents until together they pass
    /// `hiddenGridContentsBudget`; then the least recently seen let go.
    private func enforceHiddenBudget() {
        let hidden = tabs.values.filter { $0.lifecycle == .hidden && !$0.isEvicted }
        var held = hidden.reduce(0) { $0 + $1.heldItemCount }
        guard held > Self.hiddenGridContentsBudget else { return }
        for tab in hidden.sorted(by: { $0.lastVisibleAt < $1.lastVisibleAt }) {
            guard held > Self.hiddenGridContentsBudget else { break }
            held -= tab.heldItemCount
            tab.evictContentsForLRU()
        }
    }

    // MARK: - The project's hooks, fanned out

    private func wireProjectHooks() {
        project.onProjectWillSwitch = { [weak self] in
            guard let self else { return }
            // The outgoing project's layout, as it stands — viewers still
            // open — handed over before anything changes; the session writes
            // it when it lets go of the project.
            let session = self.project.project
            if session.mayWriteWorkspaceLayout, let data = try? self.savedWorkspaceLayout().encoded() {
                session.saveWorkspaceLayout(data)
            }
            for tab in self.orderedTabs where tab.viewer.isOpen { tab.viewer.close() }
        }
        project.onProjectDidSwitch = { [weak self] in self?.resetForNewProject() }
        project.onPruneScopes = { [weak self] in
            self?.orderedTabs.forEach { $0.pruneScope() }
        }
        project.onDropImmichRows = { [weak self] in
            self?.orderedTabs.forEach { $0.dropImmichRowsIfHidden() }
        }
        project.onSourcesOrMembershipChanged = { [weak self] in
            self?.orderedTabs.forEach { $0.reobserve() }
        }
        project.onEditedAssetsChanged = { [weak self] in
            self?.orderedTabs.forEach { $0.updateGridEdits() }
        }
        project.onImmichLinksChanged = { [weak self] in
            self?.orderedTabs.forEach { $0.refreshOpenAlbumMembership() }
        }
        project.onCardsChanged = { [weak self] in
            self?.orderedTabs.forEach { $0.cardsChanged() }
        }
        project.onCardEjecting = { [weak self] card in
            self?.orderedTabs.forEach { $0.cardWillEject(card) }
        }
        project.onImportSessionChanged = { [weak self] in
            self?.orderedTabs.forEach { $0.importSessionChanged() }
        }
        project.onRevealImportSession = { [weak self] in
            self?.activeTab.select([.importSession])
        }
        project.onAssetsLeft = { [weak self] files, copies in
            self?.orderedTabs.forEach { $0.dropFromSelection(files: files, copies: copies) }
        }
        project.onLogInterpretationsChanged = { [weak self] in
            self?.orderedTabs.forEach { $0.discardVideoTiles() }
        }
        project.onCountsInvalidated = { [weak self] in
            self?.activeTab.refreshCounts()
        }
        project.activeEditOwnerID = { [weak self] in self?.activeTab.develop.ownerID }
        project.ratingWriteFailed = { [weak self] ids, rating in
            self?.orderedTabs.forEach { $0.viewer.ratingWriteDidFail(ids, rating: rating) }
        }
        // Undo, redo, paste and sync write once, through the focused editor;
        // every other tab shows the result on a picture it has up.
        project.applyRecipes = { [weak self] recipes in
            guard let self else { return }
            let active = self.activeTab
            active.develop.applyStored(recipes)
            for tab in self.orderedTabs where tab !== active { tab.develop.showStored(recipes) }
        }
    }
}

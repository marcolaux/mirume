import AppKit
import Foundation
// `observeItems` hands back GRDB's `AsyncValueObservation`; iterating it needs
// the module that defines the iterator.
import GRDB
import MirumeCore
import MirumeCoordinator
import MirumeDB
import MirumeDevelop
import MirumeIngest
import MirumeImmich
import Observation

/// How much of a tab is alive (docs/TABS-AND-SPLITS-PLAN.md §5.1).
enum TabLifecycleState: Equatable, Sendable {
    /// The selected tab of the focused pane: live observation, counts, edit
    /// lease, develop canvas.
    case activeVisible
    /// The selected tab of another visible split pane: live observation
    /// (slower while scanning), no edit lease.
    case inactiveVisible
    /// Not on screen: no observation, no prefetch, no lease; its decoded
    /// source goes after a grace period, its grid contents under the hidden
    /// budget (`WorkspaceController.hiddenGridContentsBudget`).
    case hidden
}

/// One tab: a scope, a filter and a sort over the window's project, the items
/// they resolve to, and the grid, viewer and editor looking at them.
///
/// The sidebar sets scope, the toolbar sets filter, and they are separate state
/// because they compose differently — a filter survives every scope change,
/// which is exactly why the chip row above the grid has to keep showing it.
/// Everything the project holds once for all tabs (sources, albums, scans,
/// undo, banners) is on `project`; see `LibraryProjectModel`.
@MainActor
@Observable
final class WorkspaceTabModel {
    let id: TabID
    /// The window's project, shared by every tab of the window. Strong: the
    /// project outlives its tabs, and does not hold them.
    let project: LibraryProjectModel

    // MARK: - Owned per-tab models

    let viewer: ViewerModel
    let develop: DevelopModel
    let viewport = ViewportModel()
    let layerState = LayerEditState()
    let viewerKeyboard = ViewerKeyboard()
    /// Bumped by `Edit ▸ Find…` (⌘F) so this tab's `GridHeaderBar` focuses its
    /// inline search field or opens its search popover.
    private(set) var filenameSearchRequestID = 0

    func requestFilenameSearch() {
        guard !viewer.isOpen else { return }
        filenameSearchRequestID &+= 1
    }

    /// Thumbnail size for this tab's grid (D4): initialized from the last-used
    /// size, kept per tab so a narrow split pane can show smaller tiles beside
    /// a wide one, and written back as the new default whenever it changes.
    var gridCellWidth: Double {
        didSet {
            // Assigning inside `didSet` does not re-enter it.
            let clamped = Self.clampedCellWidth(gridCellWidth)
            if clamped != gridCellWidth { gridCellWidth = clamped }
            guard gridCellWidth != oldValue else { return }
            UserDefaults.standard.set(gridCellWidth, forKey: Self.gridCellWidthKey)
        }
    }

    static let gridCellWidthKey = "gridCellWidth"
    static let gridCellWidthRange: ClosedRange<Double> = 96...360

    static func clampedCellWidth(_ width: Double) -> Double {
        min(max(width, gridCellWidthRange.lowerBound), gridCellWidthRange.upperBound)
    }

    // MARK: - Lifecycle

    private(set) var lifecycle: TabLifecycleState = .hidden
    /// When this tab was last on screen, for the hidden-contents LRU.
    @ObservationIgnored private(set) var lastVisibleAt: ContinuousClock.Instant = .now
    /// True while `contents` was evicted under the hidden budget and has not
    /// been fetched again.
    private(set) var isEvicted = false
    @ObservationIgnored private var hiddenGrace: Task<Void, Never>?
    @ObservationIgnored private var isTornDown = false
    /// How long a hidden tab keeps its decoded RAW and warmed clips: flipping
    /// back within it costs no new demosaic over the NAS.
    static let hiddenGracePeriod: Duration = .seconds(5)

    // MARK: - Grid state

    /// What the grid shows: items, pairs, day sections and the lookups
    /// between them, built off the main actor by `GridContents.build`.
    private(set) var contents = GridContents.empty
    var items: [Asset] { contents.items }
    /// Bumped whenever `contents` is replaced. The grid compares this
    /// instead of the arrays: a SwiftUI pass re-evaluates the representable on
    /// every scan tick and every slider pixel, and comparing ten thousand
    /// structs each time was the most expensive thing in that pass.
    private(set) var itemsVersion = 0
    /// True until the first observation lands. Distinguishes "still reading the
    /// database" from "there is genuinely nothing here" — the empty state is a
    /// drop target and must not flash up in front of an existing library.
    private(set) var isLoading = true

    var selection: Set<AssetID> = [] {
        didSet {
            guard selection != oldValue else { return }
            persistViewState()
            refreshTrashability()
            onSelectionChanged?(oldValue, selection)
        }
    }
    /// The grid's selection changed, with what it was. A full-view pane
    /// linked to this grid follows it (`WorkspaceController`).
    @ObservationIgnored var onSelectionChanged: ((_ old: Set<AssetID>, _ new: Set<AssetID>) -> Void)?
    /// The first visible item, reported by the grid as it scrolls. Saved with
    /// the view state so reopening lands where the user left off.
    private(set) var scrollAnchor: AssetID?
    /// Where the grid should scroll to next. Set when the viewer closes, so the
    /// grid returns to the item the user ended on rather than the one they
    /// opened — arrowing 200 frames forward and pressing Esc must not dump them
    /// back at the original scroll position.
    private(set) var scrollTarget: AssetID?
    private(set) var scrollPlacement: LibraryProjectModel.ScrollPlacement = .centered
    /// How many distinct assets the account owns among the selection — the
    /// gate and the count for `Move to Bin`. A mirror read, so it lands
    /// asynchronously: the menu item is absent until it says more than zero.
    private(set) var selectionOwnAssetCount = 0
    @ObservationIgnored private var trashabilityTask: Task<Void, Never>?
    /// The note popover's subject, while it is open over this tab's grid.
    var notingID: AssetID?
    /// The viewer this tab was opened to show, until its items arrive.
    private(set) var pendingViewer: InitialViewConfig.Viewer?

    /// What the inspector describes: the selected item, or the one the grid
    /// last put the caret on. Nil when nothing is selected.
    ///
    /// The *first in grid order*, not an arbitrary member of the set, so a
    /// multi-selection describes its top item rather than whichever one the
    /// hash order happened to yield.
    var inspectedItem: Asset? {
        // From the selection's side, through the index: a scan of the whole
        // list per SwiftUI pass was a cost paid on every click.
        let first = selection.lazy.compactMap { self.contents.index(of: $0) }.min()
        return first.map { items[$0] }
    }

    /// Total bytes across the selection, for the inspector's multi-item
    /// summary. Worth knowing before a copy to a card or an archive.
    var selectionSize: Int64 {
        selection.reduce(into: Int64(0)) { total, id in
            total += contents.item(id)?.size ?? 0
        }
    }

    /// Selected items in grid order, for the multi-selection inspector summary
    /// and its stacked thumbnail preview.
    var selectedAssets: [Asset] {
        contents.assets(in: selection)
    }

    // MARK: - Scope and filter

    private(set) var sidebarSelection: Set<SidebarRow> = [.allMedia]
    private(set) var scope = GridScope.all
    /// Per Immich album in the selection: how many of the server's members
    /// exist as scanned files on this Mac. Recomputed whenever membership is
    /// — including after a scan or a sync links files — because an album that
    /// looks short has to say so: "12 of 55 on this Mac" is an answer, and a
    /// silently short grid is the bug report this answers.
    private(set) var albumLinkCounts: [String: Int] = [:]
    /// Per Immich album in the selection, when its members on this Mac are
    /// fewer than the server's: *why* — which media-root folders hold the
    /// unlinked members, and whether a scanned root covers them.
    private(set) var albumHints: [String: LibraryProjectModel.AlbumUnscannedHint] = [:]
    /// Per album, why *that* could not be answered — a failed read of the
    /// mirror's paths. Stated in the pill in place of a reason rather than
    /// swallowed.
    private(set) var albumHintFailures: [String: String] = [:]
    /// Per album, why the "add these folders" click failed, stated in the pill
    /// with its button kept. Cleared when the click is re-tried.
    private(set) var albumFolderAddFailures: [String: String] = [:]
    /// True from selecting an Immich album or the Immich Bin until its members
    /// are known. The scope holds no members for that long, and an empty grid
    /// then is "not yet", not "nothing matches".
    private(set) var isResolvingAlbumMembership = false
    private(set) var filter = GridFilter.none
    private(set) var sort = GridSort.captureDate(ascending: true)

    /// Every query in this tab is restricted to the project's membership.
    ///
    /// Not a facet and never a filter the user can clear: it is the universe
    /// the window is showing. Before a project opens it is the empty scope, not
    /// nil: nil would mean the whole library.
    ///
    /// The one exception is a card, which is outside every project: it is
    /// browsed before anything of it joins one. The import session is a card
    /// in all but the slot.
    var query: GridQuery {
        var scoped = scope
        if selectedCard == nil, !isOnImportSession { scoped.projectMembership = session.membershipScope }
        return GridQuery(scope: scoped, filter: filter, sort: sort)
    }

    /// The query the sidebar's badges count against while a card is on
    /// screen: the project's, as if nothing were selected, so All Media and
    /// the folders keep their numbers.
    private var projectQuery: GridQuery {
        var scoped = Self.scope(for: [.allMedia], cardRoots: [:])
        scoped.projectMembership = session.membershipScope
        return GridQuery(scope: scoped, filter: filter, sort: sort)
    }

    /// Day headers belong to the date sort and nowhere else.
    var groupsByDay: Bool {
        if case .captureDate = sort { return true }
        return false
    }

    var isFiltered: Bool { filter != .none }

    /// The chip row has something to say: a filter, or a scope narrower than
    /// All Media — the same test as its Clear link. With neither, the window
    /// controller collapses the row's accessory (the user, 2026-11-06).
    var showsChipRow: Bool { isFiltered || !scope.isEverything }

    // MARK: - Counts

    /// Nil until the first count lands; `ScopeCounts` has no public initialiser
    /// and inventing zeroes would make every badge flash 0 on launch.
    private(set) var counts: ScopeCounts?
    /// Mirume's bin, counted within the project, for its row.
    private(set) var localBinCount = 0
    /// Per-tag counts against the current query, with the tags filter
    /// neutralized — the facet rule, so a chosen tag never reads as zero of
    /// its own making.
    private(set) var tagCounts: [LibraryTag: Int] = [:]

    // MARK: - Edits on the tiles

    /// What this tab's grid draws as edited: tile → recipe hash. A pair's tile
    /// is its JPEG, edited when its RAW is. Built from this tab's contents.
    private(set) var editedTiles: [AssetID: String] = [:]

    // MARK: - The date axis

    /// The day bands and the visible fraction, for `DateTimelineScroller`.
    /// Held on the model rather than view state: `visible` moves on every
    /// scroll frame, and `@Observable` tracks per property, so only the small
    /// view that reads these redraws.
    private(set) var timelineDays: [TimelineDay] = []
    private(set) var timelineVisible: ClosedRange<Double> = 0...1

    // MARK: - Tasks

    @ObservationIgnored private var observation: Task<Void, Never>?
    @ObservationIgnored private var countsTask: Task<Void, Never>?
    /// The newest fetch not yet on screen. Only ever the latest: a fetch that
    /// was overtaken while waiting is not worth building.
    @ObservationIgnored private var pending: [Asset]?
    @ObservationIgnored private var build: Task<Void, Never>?
    @ObservationIgnored private var lastInstalled: ContinuousClock.Instant?
    /// Whether the observed query sorts by date, as of when it was started.
    @ObservationIgnored private var observedGroupsByDay = false
    /// Whether the running observation has delivered its first batch. Later
    /// batches are data changes (a scan, a rating), which invalidate the
    /// project's counts cache; the first one answers a query change.
    @ObservationIgnored private var observationDelivered = false
    @ObservationIgnored private var albumMembershipTask: Task<Void, Never>?
    @ObservationIgnored private var albumHintTask: Task<Void, Never>?
    @ObservationIgnored private var albumFolderAddTasks: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private var albumLane: Task<Void, Never>?
    /// True while a count is being fetched; another request meanwhile sets
    /// `countsAreStale` and runs once this one is back.
    @ObservationIgnored private var isCounting = false
    @ObservationIgnored private var countsAreStale = false
    /// True while `applyProjectViewState` / `apply(_:)` are setting things, so
    /// the setters they drive do not write the state straight back.
    @ObservationIgnored private var isRestoringViewState = false

    /// Pass A can discover thousands of files a second. Applying a snapshot per
    /// batch would spend the whole frame budget in layout, so applies are
    /// coalesced — the first one still lands immediately, which is what keeps
    /// a reopen instant.
    private static let coalescingWindow: Duration = .milliseconds(100)
    /// An inactive split pane's coalescing while a scan runs, so the focused
    /// pane gets the main thread first.
    private static let inactiveScanCoalescingWindow: Duration = .milliseconds(250)
    /// Counts are a grouped pass over the whole project and nothing about a
    /// badge is urgent, so they run on a slower clock than the grid.
    private static let countsWindow: Duration = .milliseconds(500)
    private static let maxRememberedSelection = 64
    /// Files per album read-ahead ingest.
    private static let albumLaneChunk = 100

    // MARK: - Where you were

    /// Where the user was in each place they have been in this tab, keyed by
    /// the sidebar selection — exactly what "a place" means here. In memory,
    /// for the life of the tab.
    struct Place: Equatable {
        var scrollAnchor: AssetID?
        var selection: Set<AssetID>
    }

    private(set) var places: [Set<SidebarRow>: Place] = [:]
    /// Least recently left first, so a deep folder tree cannot grow this
    /// without bound.
    @ObservationIgnored private var placeOrder: [Set<SidebarRow>] = []
    private static let rememberedPlaces = 40

    // MARK: - Init

    init(project: LibraryProjectModel, id: TabID = TabID()) {
        self.id = id
        self.project = project
        let stored = UserDefaults.standard.object(forKey: Self.gridCellWidthKey) as? Double ?? 180
        self.gridCellWidth = Self.clampedCellWidth(stored)
        let viewer = ViewerModel(
            project: project,
            tabID: id,
            provider: project.provider,
            logCorrections: project.logCorrections
        )
        self.viewer = viewer
        self.develop = DevelopModel(project: project, viewer: viewer, tabID: id)
        // Both hold this tab weakly: the tab owns them.
        viewer.bind(to: self)
        develop.bind(to: self)
        develop.onClearLayerDrawing = { [weak layerState] in
            layerState?.isDrawing = false
        }
    }

    private var session: ProjectSession { project.project }

    // MARK: - Forwarders to the project

    var provider: ThumbnailProvider { project.provider }
    var database: LibraryDatabase { project.database }
    var sources: [LibrarySource] { project.sources }
    var allTags: [LibraryTag] { project.allTags }
    var notedIDs: Set<AssetID> { project.notedIDs }
    var editedAssets: [AssetID: String] { project.editedAssets }
    var localAlbums: [LibraryAlbum] { project.localAlbums }
    var immichAlbums: [ImmichAlbumRecord] { project.immichAlbums }
    var mountedCards: [CameraCard] { project.mountedCards }
    var cardRoots: [VolumeID: RootID] { project.cardRoots }
    var ratingOverrides: [AssetID: Rating] { project.ratingOverrides }
    var showsImmich: Bool { project.showsImmich }
    var scan: LibraryProjectModel.ScanActivity? { project.scan }
    var failureMessage: String? { project.failureMessage }
    var showsInspector: Bool {
        get { project.showsInspector }
        set { project.showsInspector = newValue }
    }
    var isEditingText: Bool {
        get { project.isEditingText }
        set { project.isEditingText = newValue }
    }
    func isOffline(_ source: LibrarySource) -> Bool { project.isOffline(source) }
    func editedSide(of pair: AssetPair) -> ViewerModel.PairSide? { project.editedSide(of: pair) }
    func setRating(_ rating: Rating, for id: AssetID) { project.setRating(rating, for: id) }
    func notePrefetch(_ ids: [AssetID]) { project.notePrefetch(ids) }

    // MARK: - Lifecycle

    /// Moves this tab between the three tiers. Driven by `WorkspaceController`
    /// whenever the tree changes.
    func setLifecycle(_ state: TabLifecycleState) {
        guard !isTornDown, state != lifecycle else { return }
        let previous = lifecycle
        lifecycle = state
        switch state {
        case .activeVisible:
            hiddenGrace?.cancel()
            hiddenGrace = nil
            lastVisibleAt = .now
            if previous == .hidden || observation == nil {
                if isEvicted {
                    // Back where it was: the anchor at the top once the
                    // re-fetched items land.
                    scrollTarget = scrollAnchor
                    scrollPlacement = .top
                }
                observeItems()
            }
            refreshCounts()
            project.setFolderTreeFilter(filter)
            persistViewState()
            if previous == .hidden { viewer.resumeForVisibleTab() }
            develop.tabBecameActiveVisible()
        case .inactiveVisible:
            hiddenGrace?.cancel()
            hiddenGrace = nil
            lastVisibleAt = .now
            if previous == .hidden || observation == nil {
                if isEvicted {
                    scrollTarget = scrollAnchor
                    scrollPlacement = .top
                }
                observeItems()
            }
            if previous == .hidden { viewer.resumeForVisibleTab() }
            develop.releaseLeaseForInactiveTab()
        case .hidden:
            lastVisibleAt = .now
            stopObserving()
            countsTask?.cancel()
            countsTask = nil
            project.provider.cancelAllPrefetch(for: id)
            viewer.suspendForHiddenTab()
            develop.releaseLeaseForInactiveTab()
            hiddenGrace?.cancel()
            hiddenGrace = Task { [weak self] in
                try? await Task.sleep(for: Self.hiddenGracePeriod)
                guard !Task.isCancelled, let self, self.lifecycle == .hidden, !self.isTornDown else { return }
                self.develop.dropSourceForHiddenTab()
                self.viewer.trimWarmedForHiddenTab()
            }
        }
    }

    /// Items held in memory, for the hidden-contents budget.
    var heldItemCount: Int { contents.items.count }

    /// Drops this hidden tab's grid contents under the budget. Everything that
    /// says where the user was stays — rows, filter, sort, selection, scroll
    /// anchor, the viewer's frame — and the next activation fetches the items
    /// again and scrolls back to the anchor.
    func evictContentsForLRU() {
        guard lifecycle == .hidden, !isEvicted else { return }
        stopObserving()
        isEvicted = true
        isLoading = true
        contents = .empty
        itemsVersion &+= 1
        if !editedTiles.isEmpty { editedTiles = [:] }
        project.provider.setGridEdits([:], for: id)
    }

    private func stopObserving() {
        observation?.cancel()
        observation = nil
        build?.cancel()
        build = nil
        pending = nil
    }

    /// Cancels everything this tab runs and tears its viewer and editor down.
    /// The returned task finishes once the editor's last recipe write has
    /// landed, for quit to wait on.
    func teardown() -> Task<AssetID?, Never> {
        isTornDown = true
        hiddenGrace?.cancel(); hiddenGrace = nil
        stopObserving()
        countsTask?.cancel(); countsTask = nil
        albumMembershipTask?.cancel(); albumMembershipTask = nil
        albumHintTask?.cancel(); albumHintTask = nil
        for (_, task) in albumFolderAddTasks { task.cancel() }
        albumFolderAddTasks.removeAll()
        albumLane?.cancel(); albumLane = nil
        trashabilityTask?.cancel(); trashabilityTask = nil
        let saved = develop.teardown()
        viewer.teardown()
        project.provider.clearOwner(id)
        return saved
    }

    // MARK: - Project view state

    /// Where the project says the user was looking: sort, filter, sidebar
    /// selection, grid selection and scroll position. Applied before the
    /// first observation so the grid paints the right thing once, not the
    /// default and then the answer. The window's first tab only.
    func applyProjectViewState() {
        let state = session.viewState
        isRestoringViewState = true
        defer { isRestoringViewState = false }

        pendingViewer = nil
        places.removeAll()
        placeOrder.removeAll()
        sort = state.sort
        filter = state.filter
        var rows: Set<SidebarRow> = []
        for id in state.selectedRoots { rows.insert(.root(id)) }
        for folder in state.selectedFolders { rows.insert(.folder(folder)) }
        for camera in state.selectedCameraModels { rows.insert(.camera(camera)) }
        if state.includesUnknownCamera { rows.insert(.unknownCamera) }
        if state.filter.missing == .only { rows.insert(.missing) }
        if rows.isEmpty { rows = [.allMedia] }
        sidebarSelection = rows
        scope = scope(for: rows)
        selection = Set(state.selection)
        scrollAnchor = state.scrollAnchor
        // The anchor first: a remembered selection is what the user had
        // *picked*; the anchor is where they were *looking*.
        scrollTarget = state.scrollAnchor ?? state.selection.first
        // The anchor is the item that was at the top of the viewport, so it
        // goes back to the top.
        scrollPlacement = state.scrollAnchor != nil ? .top : .centered
        markContentsStaleIfHidden()
    }

    /// A new tab's (or window's) starting point; see `InitialViewConfig`.
    func apply(_ view: InitialViewConfig) {
        isRestoringViewState = true
        defer { isRestoringViewState = false }

        var rows = Self.normalized(view.sidebarSelection)
        // A tab restored onto an import session that has since been cleared
        // starts on All Media, as one on an ejected card does.
        if rows.contains(.importSession), !project.importSession.isActive { rows = [.allMedia] }
        sort = view.sort
        filter = view.filter
        if rows.contains(.missing) { filter.missing = .only }
        sidebarSelection = rows
        scope = scope(for: rows)
        // Albums and the Immich bin are not part of a scope built from rows.
        resolveAlbumMembership(for: rows)
        // As a click on the card's row would.
        if let card = selectedCard, let mounted = project.mountedCards.first(where: { $0.id == card }) {
            project.services.cards.readCard(mounted)
        }
        if view.viewer == nil {
            selection = view.selection
            scrollAnchor = view.scrollAnchor
            scrollTarget = view.scrollAnchor ?? view.selection.first
            scrollPlacement = view.scrollAnchor != nil ? .top : .centered
        } else {
            // The saved selection and place belong to another view. And no
            // scroll target: the grid takes the keys when it follows one,
            // which would take them from the viewer.
            selection = []
            scrollAnchor = nil
            scrollTarget = nil
        }
        if let width = view.gridCellWidth { gridCellWidth = Self.clampedCellWidth(width) }
        pendingViewer = view.viewer
        markContentsStaleIfHidden()
    }

    /// The current arrangement, in the document's terms.
    private var currentViewState: ProjectViewState {
        // A selection is a bookmark, not a bulk edit: ⌘A over ten thousand
        // items is not worth four hundred kilobytes of JSON.
        let remembered = selection.count <= Self.maxRememberedSelection
            ? contents.assets(in: selection).map(\.id)
            : []
        return ProjectViewState(
            sort: sort,
            filter: filter,
            selectedRoots: scope.roots,
            selectedFolders: scope.folders,
            selectedCameraModels: scope.cameraModels,
            includesUnknownCamera: scope.includesUnknownCamera,
            selectedCollection: nil,
            scrollAnchor: scrollAnchor,
            selection: Array(remembered)
        )
    }

    /// Continuous save of the arrangement — the focused tab's only, since the
    /// document keeps one view state. Cheap: the session coalesces the write.
    private func persistViewState() {
        guard !isRestoringViewState, lifecycle == .activeVisible, !isEvicted else { return }
        session.saveViewState(currentViewState)
    }

    // MARK: - Snapshots

    /// The item leading the grid's viewport, for `session.json`.
    var sessionScrollAnchor: AssetID? { scrollAnchor }

    /// The selection in grid order, for `session.json`. Ids the list no longer
    /// holds are left out, as the project's own view state leaves them out.
    var sessionSelection: [AssetID] {
        guard selection.count <= Self.maxRememberedSelection else { return [] }
        if isEvicted { return Array(selection) }
        return contents.assets(in: selection).map(\.id)
    }

    /// The viewer this tab is still waiting to open — a restored or "Open in
    /// New Tab" viewer whose item has not landed — so a quit in that moment
    /// remembers the viewer rather than the empty grid under it.
    var sessionPendingViewer: InitialViewConfig.Viewer? { pendingViewer }

    /// This tab as a window's saved layout records it (`session.json` and
    /// the project's `workspace_layout`). Sets go out in a fixed order, so an
    /// unchanged tab encodes to unchanged bytes.
    func savedTabState() -> SavedTabState {
        var viewerID: AssetID?
        var restriction: Set<AssetID>?
        if viewer.isOpen, let current = viewer.currentID {
            viewerID = current
            restriction = viewer.sessionRestriction
        } else if let pending = pendingViewer {
            viewerID = pending.primaryID
            restriction = pending.restriction.count > 1 ? pending.restriction : nil
        }
        // An evicted tab's selection has no grid order to come out in.
        let selected = isEvicted ? sessionSelection.sorted(by: Self.stableOrder) : sessionSelection
        return SavedTabState(
            sidebarSelection: sidebarSelection.map(SidebarSnapshotRow.init),
            filter: filter,
            sort: sort,
            scrollAnchor: scrollAnchor,
            selection: selected,
            viewerAssetID: viewerID,
            viewerRestriction: restriction.map { $0.sorted(by: Self.stableOrder) },
            gridCellWidth: gridCellWidth
        )
    }

    private static func stableOrder(_ lhs: AssetID, _ rhs: AssetID) -> Bool {
        lhs.description < rhs.description
    }

    /// Reads everything `savedTabState()` records, so an observation of the
    /// window's layout (`WorkspaceController.onLayoutChanged`) follows every
    /// tab's — hidden ones included.
    func observePersistentState() {
        _ = sidebarSelection
        _ = filter
        _ = sort
        _ = selection
        _ = scrollAnchor
        _ = gridCellWidth
        _ = pendingViewer?.primaryID
        _ = viewer.isOpen
        _ = viewer.currentID
        _ = viewer.sessionRestriction
    }

    /// Everything needed to open this tab again: Duplicate Tab, ⇧⌘T, Move Tab
    /// to New Window and session restore.
    func snapshotConfig() -> InitialViewConfig {
        let openViewer: InitialViewConfig.Viewer?
        if viewer.isOpen, let current = viewer.currentID {
            openViewer = InitialViewConfig.Viewer(primaryID: current, restriction: viewer.sessionRestriction ?? [])
        } else {
            openViewer = pendingViewer
        }
        return InitialViewConfig(
            sidebarSelection: sidebarSelection,
            filter: filter,
            sort: sort,
            viewer: openViewer,
            selection: Set(sessionSelection),
            scrollAnchor: scrollAnchor,
            gridCellWidth: gridCellWidth
        )
    }

    /// What the tab strip says about this tab, with names resolved and the
    /// scopes in a stable order (the formatter names the tab after the first).
    func titleInput() -> TabTitleInput {
        var descriptors: [(order: Int, key: String, scope: TabScopeDescriptor)] = []
        let sourcesByID = Dictionary(project.sources.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        for row in sidebarSelection {
            switch row {
            case .allMedia:
                continue
            case .root(let id):
                let name = sourcesByID[id]?.displayName ?? ""
                descriptors.append((0, name, .root(name: name)))
            case .folder(let folder):
                let rootName = sourcesByID[folder.rootID]?.displayName
                descriptors.append((1, (rootName ?? "") + "/" + folder.relativePath,
                                    .folder(relativePath: folder.relativePath, rootName: rootName)))
            case .album(let albumID):
                let name = project.localAlbum(albumID)?.name ?? ""
                descriptors.append((2, name, .album(name: name)))
            case .smartAlbum(let smartID):
                let name = project.smartAlbum(smartID)?.name ?? ""
                descriptors.append((2, name, .album(name: name)))
            case .immichAlbum(let albumID):
                let name = project.immichAlbum(albumID)?.name ?? ""
                descriptors.append((3, name, .immichAlbum(name: name)))
            case .camera(let model):
                descriptors.append((4, model, .camera(model)))
            case .unknownCamera:
                descriptors.append((5, "", .unknownCamera))
            case .card(let volume):
                let name = project.mountedCards.first { $0.id == volume }?.name ?? ""
                descriptors.append((6, name, .card(name: name)))
            case .importSession:
                let name = AddMode.importSession.title
                descriptors.append((6, name, .importSession(name: name)))
            case .localBin:
                descriptors.append((7, "", .localBin))
            case .immichBin:
                descriptors.append((8, "", .immichBin))
            case .missing:
                descriptors.append((9, "", .missing))
            }
        }
        descriptors.sort { lhs, rhs in
            if lhs.order != rhs.order { return lhs.order < rhs.order }
            return lhs.key.localizedStandardCompare(rhs.key) == .orderedAscending
        }

        var summary = TabFilterSummary()
        switch filter.rating {
        case .any: break
        case .atLeast(let stars): summary.ratingStars = stars
        case .rejected: summary.isRejected = true
        case .unrated: summary.isUnrated = true
        }
        summary.hasOtherFilters = filter.kinds != GridFilter.none.kinds
            || !(filter.filenameSearch ?? "").isEmpty
            || filter.tags != nil
            || (filter.missing != GridFilter.none.missing && !sidebarSelection.contains(.missing))

        var viewerDescriptor: TabViewerDescriptor?
        if viewer.isOpen, let item = viewer.current {
            viewerDescriptor = TabViewerDescriptor(
                filename: item.filename,
                mediaKind: item.kind,
                isEdited: project.editedAssets[item.id] != nil
                    || pair(for: item.id).map { project.editedAssets[$0.raw.id] != nil } == true
            )
        }
        return TabTitleInput(id: id, scopes: descriptors.map(\.scope), filter: summary, viewer: viewerDescriptor)
    }

    // MARK: - Another tab or window

    /// A sidebar row in a window of its own: that row alone, unfiltered, in
    /// this tab's sort order.
    func openInNewWindow(row: SidebarRow) {
        project.onOpenWindow?(InitialViewConfig(sidebarSelection: [row], filter: .none, sort: sort))
    }

    /// An item in a new window's viewer, over this tab's scope, filter and
    /// sort, so the arrows there walk what they walk here.
    ///
    /// - Parameter selection: what the item was picked from. Two or more that
    ///   include it confine the new viewer to them; otherwise it is `id` alone.
    func openInNewWindow(item id: AssetID, within selection: Set<AssetID> = []) {
        project.onOpenWindow?(viewerConfig(item: id, within: selection))
    }

    /// The config a new tab, split or window takes to open `id` in its viewer
    /// over this tab's scope, filter and sort.
    func viewerConfig(item id: AssetID, within selection: Set<AssetID> = []) -> InitialViewConfig {
        InitialViewConfig(
            sidebarSelection: sidebarSelection,
            filter: filter,
            sort: sort,
            viewer: InitialViewConfig.Viewer(
                primaryID: id,
                restriction: selection.count > 1 && selection.contains(id) ? selection : []
            )
        )
    }

    /// Called as items land. An album's members resolve after the first,
    /// empty fetch, so the wait lasts until they have; an item that is not in
    /// the settled list is gone, and the tab stays on the grid.
    private func openPendingViewer() {
        guard let pending = pendingViewer else { return }
        guard contents.index(of: pending.primaryID) != nil else {
            if !isResolvingAlbumMembership { pendingViewer = nil }
            return
        }
        pendingViewer = nil
        selection = pending.restriction.isEmpty
            ? [pending.primaryID]
            : pending.restriction.filter { contents.index(of: $0) != nil }
        // One the user opened while this was waiting stays.
        guard !viewer.isOpen else { return }
        viewer.open(pending.primaryID, within: pending.restriction)
    }

    /// The grid reports which item leads the viewport as the user scrolls.
    func noteScrollAnchor(_ id: AssetID?) {
        guard id != scrollAnchor else { return }
        scrollAnchor = id
        persistViewState()
    }

    // MARK: - Observing the items

    /// Restarts the observation against a changed query or membership — a
    /// project change, a scan's end, a source added or removed. A hidden tab
    /// only notes that its contents are stale.
    func reobserve() {
        guard !isTornDown else { return }
        if lifecycle == .hidden {
            markContentsStaleIfHidden()
            return
        }
        observeItems()
        refreshCounts()
    }

    private func observeItems() {
        stopObserving()
        // A batch the old query left waiting must not land on the new one, and
        // the new query's first batch has to install immediately.
        lastInstalled = nil
        observationDelivered = false
        observedGroupsByDay = groupsByDay
        let query = query
        observation = Task { [weak self, library = project.database] in
            do {
                // Live: the grid re-sorts itself as Pass B streams capture dates
                // in, with nobody having to invalidate anything by hand.
                for try await batch in library.observeItems(query) {
                    guard let self else { return }
                    if self.observationDelivered {
                        // Not the answer to a query change: the data moved.
                        self.project.noteGridDataChanged()
                    }
                    self.observationDelivered = true
                    self.apply(batch)
                    self.scheduleCountsRefresh()
                }
            } catch {
                guard let self, !Task.isCancelled else { return }
                self.project.reportNotice(error.localizedDescription)
            }
        }
    }

    /// A hidden tab whose query or membership changed: its contents describe
    /// another question, so they go now and are fetched again on activation.
    private func markContentsStaleIfHidden() {
        guard lifecycle == .hidden, !isTornDown else { return }
        stopObserving()
        if !contents.items.isEmpty || !isEvicted {
            isEvicted = true
            isLoading = true
            contents = .empty
            itemsVersion &+= 1
        }
    }

    /// Hands a fetch to the builder. At most one build runs at a time, and
    /// fetches that arrive during it collapse into the newest.
    private func apply(_ batch: [Asset]) {
        pending = batch
        guard build == nil else { return }
        build = Task { [weak self] in await self?.drainPending() }
    }

    private var coalescingWindow: Duration {
        if lifecycle == .inactiveVisible, let scan = project.scan, !scan.isFinished {
            return Self.inactiveScanCoalescingWindow
        }
        return Self.coalescingWindow
    }

    private func drainPending() async {
        while !Task.isCancelled {
            if let last = lastInstalled {
                let window = coalescingWindow
                let elapsed = ContinuousClock.now - last
                if elapsed < window {
                    try? await Task.sleep(for: window - elapsed)
                }
            }
            guard !Task.isCancelled, let batch = pending else { break }
            pending = nil
            let built = await GridContents.build(batch, groupsByDay: observedGroupsByDay, previous: contents)
            // Cancelled while building means the query changed underneath.
            guard !Task.isCancelled else { return }
            install(built)
            lastInstalled = .now
        }
        // Only when not cancelled: a cancelled build has already been
        // replaced, and clearing the slot would orphan its successor.
        if !Task.isCancelled { build = nil }
    }

    private func install(_ built: GridContents) {
        isLoading = false
        isEvicted = false
        contents = built
        // A selection is of what the grid shows. Photos a filter, a rating or
        // a scan took out of it must not stay selected unseen.
        if !selection.isEmpty {
            let shown = selection.filter { built.index(of: $0) != nil }
            if shown.count != selection.count { selection = shown }
        }
        itemsVersion &+= 1
        updateGridEdits()
        project.settleRatingOverrides(with: built)
        openPendingViewer()
    }

    // MARK: - RAW + JPEG pairing

    var pairs: [AssetID: AssetPair] { contents.pairs }
    var pairedIDs: Set<AssetID> { contents.pairedIDs }

    func pair(for id: AssetID?) -> AssetPair? {
        guard let id else { return nil }
        return contents.pairs[id]
    }

    // MARK: - Scope

    /// The rows as the sidebar holds them: what composes with what.
    static func normalized(_ rows: Set<SidebarRow>) -> Set<SidebarRow> {
        // Any real constraint wins over All Media, and an empty selection is
        // All Media rather than nothing.
        var normalized = rows.filter(\.isScopeConstraint)
        if normalized.isEmpty { normalized = [.allMedia] }
        // A card is a place of its own, outside the project, so it composes
        // with nothing else. Mirume's bin is a place of its own too.
        if normalized.contains(.localBin) { normalized = [.localBin] }
        for case .card(let id) in normalized { return [.card(id)] }
        if normalized.contains(.importSession) { return [.importSession] }
        return normalized
    }

    func select(_ rows: Set<SidebarRow>) {
        let normalized = Self.normalized(rows)
        // Clicking a card reads it again: cheap on a local card, and it
        // covers a mount the probe missed.
        for case .card(let id) in normalized {
            if let card = project.mountedCards.first(where: { $0.id == id }) { project.services.cards.readCard(card) }
        }
        guard normalized != sidebarSelection else { return }

        // The user has gone elsewhere; the viewer still waiting is not wanted.
        pendingViewer = nil
        rememberPlace()
        sidebarSelection = normalized
        scope = scope(for: normalized)
        resolveAlbumMembership(for: normalized)
        // Where you were last time you stood here — or nothing, the first time.
        let remembered = places[normalized]
        selection = remembered?.selection ?? []
        scrollAnchor = remembered?.scrollAnchor
        scrollTarget = remembered?.scrollAnchor
        // The one sidebar row that moves the filter rather than the scope.
        if normalized.contains(.missing) {
            filter.missing = .only
        } else if filter.missing == .only {
            filter.missing = .included
        }
        queryChanged()
    }

    /// The scope for `rows` with this project's cards and the import
    /// session's files as they are now.
    private func scope(for rows: Set<SidebarRow>) -> GridScope {
        Self.scope(for: rows, cardRoots: project.cardRoots, sessionFiles: project.importSession.contents.files)
    }

    static func scope(
        for rows: Set<SidebarRow>, cardRoots: [VolumeID: RootID], sessionFiles: Set<FileID> = []
    ) -> GridScope {
        var scope = GridScope.all
        for row in rows {
            switch row {
            case .allMedia: continue
            case .root(let id): scope.roots.insert(id)
            case .folder(let folder): scope.folders.insert(folder)
            case .camera(let model): scope.cameraModels.insert(model)
            case .unknownCamera: scope.includesUnknownCamera = true
            case .missing: continue
            // Resolved separately: membership is a query, and this is not.
            case .album: continue
            case .smartAlbum(let id): scope.smartAlbums.insert(id)
            case .immichAlbum: continue
            // Until its read has registered the card, a root that cannot
            // exist: an empty grid, never the whole library.
            case .card(let id): scope.roots.insert(cardRoots[id] ?? RootID(UUID()))
            case .localBin: scope.localBin = true
            case .immichBin: continue
            // Exactly the files dropped: a folder's, or the one file picked
            // from a folder that holds more. Empty shows nothing.
            case .importSession: scope.collectionMembers = sessionFiles
            }
        }
        // A card is browsed from its own row only (the user, 2026-11-05). A
        // session may hold files dropped from one, and shows them.
        scope.excludesCardVolumes = scope.roots.isEmpty && scope.folders.isEmpty && !rows.contains(.importSession)
        return scope
    }

    private func rememberPlace() {
        places[sidebarSelection] = Place(scrollAnchor: scrollAnchor, selection: selection)
        placeOrder.removeAll { $0 == sidebarSelection }
        placeOrder.append(sidebarSelection)
        while placeOrder.count > Self.rememberedPlaces {
            places[placeOrder.removeFirst()] = nil
        }
    }

    /// A scope pointing at a root that no longer exists would silently show
    /// nothing with no way to tell why. Called for every tab, hidden ones
    /// included, whenever the project's sources change.
    func pruneScope() {
        let live = Set(project.sources.map(\.id))
        let stale = sidebarSelection.contains { row in
            switch row {
            case .root(let id): return !live.contains(id)
            case .folder(let folder): return !live.contains(folder.rootID)
            default: return false
            }
        }
        guard stale else { return }
        select(sidebarSelection.filter { row in
            switch row {
            case .root(let id): return live.contains(id)
            case .folder(let folder): return live.contains(folder.rootID)
            default: return true
            }
        })
    }

    /// The Immich sections went away (account removed, or the project lost
    /// its last Immich folder) while one of their rows is selected here.
    func dropImmichRowsIfHidden() {
        guard !project.showsImmich else { return }
        let immichRows = sidebarSelection.filter { row in
            switch row {
            case .immichAlbum, .immichBin: true
            default: false
            }
        }
        guard !immichRows.isEmpty else { return }
        select(sidebarSelection.subtracting(immichRows))
    }

    // MARK: - Filter and sort

    func setFilter(_ filter: GridFilter) {
        guard filter != self.filter else { return }
        pendingViewer = nil
        self.filter = filter
        // Tree counts are filter-aware and follow the focused tab.
        if lifecycle == .activeVisible { project.setFolderTreeFilter(filter) }
        queryChanged()
    }

    func setSort(_ sort: GridSort) {
        guard sort != self.sort else { return }
        self.sort = sort
        queryChanged()
    }

    func clearFilter() { setFilter(.none) }

    private func queryChanged() {
        if lifecycle == .hidden {
            markContentsStaleIfHidden()
        } else {
            observeItems()
        }
        refreshCounts()
        persistViewState()
    }

    // MARK: - Counts

    private func scheduleCountsRefresh() {
        guard lifecycle == .activeVisible, countsTask == nil else { return }
        countsTask = Task { [weak self] in
            try? await Task.sleep(for: Self.countsWindow)
            guard let self, !Task.isCancelled else { return }
            self.countsTask = nil
            self.refreshCounts()
        }
    }

    /// Re-reads the sidebar's badges for this tab's query. Only the focused
    /// tab counts; a count is a pass over the whole project. Answers come from
    /// the project's cache when another tab (or this one, earlier) asked the
    /// same question since the data last changed.
    func refreshCounts() {
        guard lifecycle == .activeVisible, !isTornDown else { return }
        guard !isCounting else {
            countsAreStale = true
            return
        }
        let query = query
        // A card is outside the project. Its own number is the grid's total;
        // every badge in the sidebar still counts the project. So is the bin.
        let cardQuery: GridQuery? = selectedCard == nil && !isOnImportSession
            && !sidebarSelection.contains(.localBin) ? nil : query
        let badgeQuery = cardQuery == nil ? query : projectQuery
        let membership = session.membershipScope
        let wantsTagCounts = !project.allTags.isEmpty
        let key = LibraryProjectModel.CountsKey(
            generation: session.generation,
            badgeQuery: badgeQuery,
            totalQuery: cardQuery,
            tagQuery: wantsTagCounts ? query : nil,
            dataVersion: project.countsDataVersion
        )
        if let cached = project.cachedCounts(for: key) {
            countsAreStale = false
            applyCounts(cached)
            return
        }
        isCounting = true
        countsAreStale = false
        let (scope, filter) = (scope, filter)
        Task { [weak self, library = project.database] in
            var fresh = try? await library.counts(for: badgeQuery)
            let binned = try? await library.binCount(in: membership)
            if let cardQuery, fresh != nil {
                if let total = try? await library.itemIDs(cardQuery).count { fresh?.total = total }
            }
            let freshTags = wantsTagCounts ? try? await library.tagCounts(matching: query) : nil
            guard let self else { return }
            self.isCounting = false
            let entry = LibraryProjectModel.CachedCounts(counts: fresh, localBinCount: binned, tagCounts: freshTags)
            if fresh != nil { self.project.storeCounts(entry, for: key) }
            // Shown unless the user has since changed what is being counted.
            if self.scope == scope, self.filter == filter { self.applyCounts(entry) }
            else if let binned { self.localBinCount = binned }
            if self.countsAreStale { self.refreshCounts() }
        }
    }

    private func applyCounts(_ entry: LibraryProjectModel.CachedCounts) {
        if let fresh = entry.counts { counts = fresh }
        if let binned = entry.localBinCount { localBinCount = binned }
        if let tags = entry.tagCounts { tagCounts = tags }
    }

    /// The badge for a source row: `counts(for:).byRoot`, so the row agrees
    /// with the grid when a filter is on.
    func fileCount(for source: LibrarySource) -> Int {
        counts?.byRoot[source.id] ?? (isFiltered ? 0 : source.fileCount)
    }

    // MARK: - Immich albums

    /// Turns the selected Immich albums into the files they contain, then re-runs
    /// the query. The grid is empty for the duration rather than unscoped.
    /// Local albums need none of this: the query reads their members itself.
    private func resolveAlbumMembership(for rows: Set<SidebarRow>) {
        albumMembershipTask?.cancel()
        albumMembershipTask = nil
        isResolvingAlbumMembership = false
        albumHintTask?.cancel()
        albumHintTask = nil
        // Whatever album was being read ahead is no longer the one on screen.
        albumLane?.cancel()
        albumLane = nil
        let albumIDs = rows.compactMap { row -> String? in
            if case .immichAlbum(let id) = row { return id }
            return nil
        }
        let localIDs = rows.compactMap { row -> AlbumID? in
            if case .album(let id) = row { return id }
            return nil
        }
        let smartIDs = rows.compactMap { row -> SmartAlbumID? in
            if case .smartAlbum(let id) = row { return id }
            return nil
        }
        let immich = project.services.immich
        let wantsBin = rows.contains(.immichBin)
        scope.immichBin = wantsBin ? immich.binScope : nil
        scope.albums = Set(localIDs)
        scope.smartAlbums = Set(smartIDs)
        guard !albumIDs.isEmpty || wantsBin else {
            // Import sessions carry their own `collectionMembers` from `scope(for:)`.
            if !rows.contains(.importSession) {
                scope.collectionMembers = nil
            }
            albumLinkCounts = [:]
            albumHints = [:]
            return
        }
        scope.collectionMembers = []
        isResolvingAlbumMembership = true
        albumMembershipTask = Task { [weak self] in
            guard let self else { return }
            var members: Set<FileID> = []
            var linked: [String: Int] = [:]
            for id in albumIDs {
                let ids = await immich.fileIDs(inAlbum: id)
                linked[id] = ids.count
                members.formUnion(ids)
            }
            if wantsBin, let bin = self.scope.immichBin {
                members.formUnion(await immich.fileIDs(inBin: bin))
            }
            guard !Task.isCancelled, self.sidebarSelection == rows else { return }
            if Trace.isEnabled {
                for id in albumIDs {
                    let mirror = ((try? await self.project.database.immichLinkedCount(inAlbum: id)) ?? (linked: -1, total: -1))
                    let server = self.project.immichAlbum(id)?.assetCount ?? -1
                    Trace.note("album \(id.prefix(8)) rows \(mirror.total) linked \(mirror.linked) server \(server) → scope \(members.count)")
                }
            }
            self.scope.collectionMembers = members
            self.isResolvingAlbumMembership = false
            self.albumLinkCounts = linked
            self.queryChanged()
            // The grid's answer first; the why is a read behind it.
            self.albumHintTask = Task { [weak self] in
                await self?.resolveAlbumHints(albumIDs, linked: linked)
            }
        }
        if !albumIDs.isEmpty {
            readAhead(albumIDs, rows: rows)
        }
    }

    /// - Parameter onlyIfChanged: for the read-ahead, which calls this per
    ///   batch; a batch that linked nothing new must not re-run the query.
    private func applyAlbumMembership(
        _ albumIDs: [String],
        rows: Set<SidebarRow>,
        wantsBin: Bool = false,
        onlyIfChanged: Bool = false
    ) async {
        let immich = project.services.immich
        var members: Set<FileID> = []
        var linked: [String: Int] = [:]
        for id in albumIDs {
            let ids = await immich.fileIDs(inAlbum: id)
            linked[id] = ids.count
            members.formUnion(ids)
        }
        if wantsBin, let bin = scope.immichBin {
            members.formUnion(await immich.fileIDs(inBin: bin))
        }
        guard !Task.isCancelled, sidebarSelection == rows else { return }
        if Trace.isEnabled {
            for id in albumIDs {
                let mirror = ((try? await project.database.immichLinkedCount(inAlbum: id)) ?? (linked: -1, total: -1))
                let server = project.immichAlbum(id)?.assetCount ?? -1
                Trace.note("album \(id.prefix(8)) refresh rows \(mirror.total) linked \(mirror.linked) server \(server) → scope \(members.count)")
            }
        }
        if !albumIDs.isEmpty { albumLinkCounts = linked }
        if onlyIfChanged, members == scope.collectionMembers { return }
        scope.collectionMembers = members
        queryChanged()
        albumHintTask = Task { [weak self] in
            await self?.resolveAlbumHints(albumIDs, linked: linked)
        }
    }

    /// Resolves *why* each album of a just-resolved selection is short, when
    /// it is short at all.
    private func resolveAlbumHints(_ albumIDs: [String], linked: [String: Int]) async {
        var hints: [String: LibraryProjectModel.AlbumUnscannedHint] = [:]
        var failures: [String: String] = [:]
        for id in albumIDs {
            guard let total = project.immichAlbum(id)?.assetCount,
                  (linked[id] ?? 0) < total
            else { continue }
            do {
                guard let (folders, count) = try await project.services.immich.unscannedFolders(inAlbum: id) else { continue }
                hints[id] = LibraryProjectModel.AlbumUnscannedHint(
                    folders: folders,
                    unlinkedCount: count,
                    coveredByScannedRoots: await project.foldersCovered(folders)
                )
            } catch {
                failures[id] = String(localized: "The reason could not be read: \(error.localizedDescription)")
            }
        }
        let wanted = Set(sidebarSelection.compactMap { row -> String? in
            if case .immichAlbum(let id) = row { return id }
            return nil
        })
        guard !Task.isCancelled, wanted == Set(albumIDs) else { return }
        albumHints = hints
        albumHintFailures = failures
    }

    /// The scope chip's one action, scoped to the album: the folders its
    /// missing members live in, relayed the way the settings pane's "Add to
    /// Mirume" relays. A failure lands in `albumFolderAddFailures`.
    func requestAlbumFoldersAdded(_ id: String) {
        albumFolderAddFailures.removeValue(forKey: id)
        albumFolderAddTasks[id]?.cancel()
        albumFolderAddTasks[id] = Task { [weak self] in
            guard let self else { return }
            do {
                try await self.project.services.immich.addAlbumFoldersToLibrary(id)
                self.albumFolderAddFailures.removeValue(forKey: id)
            } catch {
                guard !Task.isCancelled else { return }
                self.albumFolderAddFailures[id] =
                    String(localized: "The folders could not be added: \(error.localizedDescription)")
            }
        }
    }

    /// The open album's members are a derived set — album ∩ files scanned —
    /// and a scan or a sync can change it without the sidebar moving. Called
    /// for every tab when the project hears links changed.
    func refreshOpenAlbumMembership() {
        let rows = sidebarSelection
        let albumIDs = rows.compactMap { row -> String? in
            if case .immichAlbum(let id) = row { return id }
            return nil
        }
        let wantsBin = rows.contains(.immichBin)
        guard !albumIDs.isEmpty || wantsBin else { return }
        Task { [weak self] in
            await self?.applyAlbumMembership(albumIDs, rows: rows, wantsBin: wantsBin, onlyIfChanged: true)
        }
    }

    /// Reads the selected albums' files now, ahead of the folder walk that
    /// would reach them eventually. Only files under a folder already in this
    /// project: an album must not be a back door for adding sources.
    private func readAhead(_ albumIDs: [String], rows: Set<SidebarRow>) {
        let generation = session.generation
        albumLane = Task { [weak self] in
            guard let self else { return }
            let immich = self.project.services.immich
            var paths: [String] = []
            for id in albumIDs {
                paths += await immich.unlinkedLocalPaths(inAlbum: id)
            }
            guard !paths.isEmpty, !Task.isCancelled else { return }

            var sources = self.project.sources
            if sources.isEmpty {
                let all = (try? await self.project.database.sources()) ?? []
                sources = all.filter { self.session.rootIDs.contains($0.id) && !$0.isCard }
                guard !Task.isCancelled else { return }
            }
            // Deepest folder first.
            let roots = sources
                .map { (path: $0.url.lexicalPath, url: $0.url) }
                .sorted { $0.path.count > $1.path.count }
            var order: [URL] = []
            var byRoot: [URL: [String]] = [:]
            for path in paths {
                guard let root = roots.first(where: { path.hasPrefix($0.path.hasSuffix("/") ? $0.path : $0.path + "/") })
                else { continue }
                let prefix = root.path.hasSuffix("/") ? root.path.count : root.path.count + 1
                if byRoot[root.url] == nil { order.append(root.url) }
                byRoot[root.url, default: []].append(String(path.dropFirst(prefix)))
            }

            let coordinator = self.project.services.coordinator
            for root in order {
                let names = byRoot[root] ?? []
                for start in stride(from: 0, to: names.count, by: Self.albumLaneChunk) {
                    guard !Task.isCancelled else { return }
                    let chunk = Set(names[start..<min(start + Self.albumLaneChunk, names.count)])
                    for await event in await coordinator.ingest(selection: chunk, in: root, urgent: true) {
                        guard case .ingested(let ids) = event else { continue }
                        guard self.session.generation == generation else { return }
                        await self.session.addFiles(ids)
                        await immich.link(ids)
                        await self.applyAlbumMembership(albumIDs, rows: rows, onlyIfChanged: true)
                    }
                }
            }
        }
    }

    // MARK: - Album commands on the selection

    /// What the grid's album context menu is built from. A value, not a live
    /// read: the AppKit menu is built once per opening and takes a snapshot.
    var gridAlbumCommands: GridAlbumCommands {
        let inBin = sidebarSelection.contains(.immichBin)
        return GridAlbumCommands(
            hasAccount: project.showsImmich,
            writable: project.immichAlbums
                .filter { project.canManageAlbum($0) }
                .map { GridAlbumCommands.Album(id: $0.id, name: $0.name) },
            scoped: scopedImmichAlbum.map { GridAlbumCommands.Album(id: $0.id, name: $0.name) },
            localAlbums: project.localAlbums.map { GridAlbumCommands.LocalAlbum(id: $0.id, name: $0.name) },
            scopedLocal: scopedLocalAlbum.map { GridAlbumCommands.LocalAlbum(id: $0.id, name: $0.name) },
            // In the bin's own scope the offer turns around into Restore.
            canMoveToBin: !inBin && project.immichTrashEnabled && selectionOwnAssetCount > 0,
            inBinScope: inBin && !selection.isEmpty
        )
    }

    /// The Immich album whose scope is on screen — only when exactly one is
    /// selected, so the menu can offer a direct remove instead of a submenu.
    var scopedImmichAlbum: ImmichAlbumRecord? {
        let ids = sidebarSelection.compactMap { row -> String? in
            if case .immichAlbum(let id) = row { return id }
            return nil
        }
        return ids.count == 1 ? project.immichAlbum(ids[0]) : nil
    }

    /// The local album whose scope is on screen, when exactly one is selected.
    var scopedLocalAlbum: LibraryAlbum? {
        let ids = sidebarSelection.compactMap { row -> AlbumID? in
            if case .album(let id) = row { return id }
            return nil
        }
        return ids.count == 1 ? project.localAlbum(ids[0]) : nil
    }

    func addSelection(toAlbumID id: String) { project.add(selection, toAlbumID: id) }
    func removeSelection(fromAlbumID id: String) { project.remove(selection, fromAlbumID: id) }
    func addSelection(toLocalAlbumID id: AlbumID) { project.add(selection, toLocalAlbumID: id) }
    func removeSelection(fromLocalAlbumID id: AlbumID) { project.remove(selection, fromLocalAlbumID: id) }

    // MARK: - The bins, on the selection

    var isInLocalBin: Bool { sidebarSelection.contains(.localBin) }

    /// Re-reads which of the selection the account owns, whenever the
    /// selection changes. Asked for only while the server's trash is on.
    private func refreshTrashability() {
        trashabilityTask?.cancel()
        let immich = project.services.immich
        guard immich.trashEnabled,
              let account = immich.account,
              !selection.isEmpty
        else {
            selectionOwnAssetCount = 0
            return
        }
        let selection = self.selection
        let library = project.database
        trashabilityTask = Task { [weak self] in
            let fileIDs = Array(Set(selection.map(\.fileID)))
            let byFile = (try? await library.immichOwnAssetIDs(
                for: fileIDs, accountID: account.id, userID: account.userID)) ?? [:]
            guard !Task.isCancelled else { return }
            self?.selectionOwnAssetCount = Set(byFile.values).count
        }
    }

    func requestMoveSelectionToBin() {
        project.requestMoveToBin(ids: Array(selection), ownCount: selectionOwnAssetCount)
    }

    func restoreSelectionFromBin() { project.restoreFromBin(selection) }

    /// Delete or Backspace, in the grid on the selection and in the viewer on
    /// the frame, in this tab's scope.
    func requestDelete(_ ids: Set<AssetID>) {
        project.requestDelete(ids, contents: contents, sidebarSelection: sidebarSelection)
    }

    func putBackSelection() { project.putBackFromBin(selection, contents: contents) }

    /// Move to Trash from the bin, for these or with nil the whole bin.
    func requestMoveToTrash(_ ids: Set<AssetID>?) { project.requestTrash(ids, contents: contents) }

    /// Called for every tab when assets left the library or the bin
    /// elsewhere: a selection is of what is still there.
    func dropFromSelection(files: Set<FileID>, copies: Set<VirtualCopyID>) {
        guard !selection.isEmpty else { return }
        let kept = selection.filter { id in
            !files.contains(id.fileID) && !(id.copyID.map(copies.contains) ?? false)
        }
        if kept.count != selection.count { selection = kept }
    }

    // MARK: - Other commands on the selection

    func requestRemoveSelection() { project.requestRemove(ids: selection) }
    func revealSelectionInFinder() { project.revealInFinder(selection, contents: contents) }
    func requestCopyFiles(for ids: Set<AssetID>) { project.requestCopyFiles(for: ids, contents: contents) }
    func copy(_ field: LibraryProjectModel.CopyField, for ids: Set<AssetID>) {
        project.copy(field, for: ids, contents: contents)
    }

    /// A number key in the grid: one rating on everything selected.
    func setRating(_ rating: Rating, forSelection ids: Set<AssetID>) {
        project.setRating(rating, for: ids, contents: contents)
    }

    /// Sets or clears a color label on everything selected.
    func setColorLabel(_ label: ColorLabel?, forSelection ids: Set<AssetID>) {
        project.setColorLabel(label, for: ids, contents: contents)
    }

    /// The grid's form: copies the selection, then selects the copies.
    func createVirtualCopiesOfSelection() {
        let ids = selection
        Task { [weak self] in
            guard let self else { return }
            let made = await self.project.makeVirtualCopies(of: ids, contents: self.contents)
            guard !made.isEmpty else { return }
            self.scrollToItem(made.first)
            self.selection = Set(made)
        }
    }

    // MARK: - Viewer and scrolling

    /// After a linked full view lets go: this tab takes the grid's scope,
    /// filter and sort, so the frame on screen is in its own list and the
    /// filmstrip that comes back walks what the user was browsing.
    func adoptScope(of other: WorkspaceTabModel, showing id: AssetID) {
        rememberPlace()
        let rows = other.sidebarSelection
        sidebarSelection = rows
        scope = scope(for: rows)
        resolveAlbumMembership(for: rows)
        filter = other.filter
        sort = other.sort
        selection = [id]
        scrollAnchor = nil
        scrollTarget = nil
        queryChanged()
    }

    func scrollToItem(_ id: AssetID?) {
        guard let id else { return }
        selection = [id]
        scrollTarget = id
        scrollPlacement = .centered
    }

    func consumeScrollTarget() {
        scrollTarget = nil
    }

    func updateTimeline(days: [TimelineDay], visible: ClosedRange<Double>) {
        if days != timelineDays { timelineDays = days }
        if visible != timelineVisible { timelineVisible = visible }
    }

    // MARK: - Cards

    /// The card the grid is showing, when it is one.
    var selectedCard: VolumeID? {
        for case .card(let id) in sidebarSelection { return id }
        return nil
    }

    /// The card on screen, once its read has registered it.
    var activeCard: (rootID: RootID, card: CameraCard)? {
        guard let id = selectedCard, let rootID = project.cardRoots[id],
              let card = project.mountedCards.first(where: { $0.id == id })
        else { return nil }
        return (rootID, card)
    }

    /// The files of the card or import session on screen that are already
    /// safe in the library.
    var importedFiles: Set<FileID> {
        if isOnImportSession { return project.importSession.contents.imported }
        return selectedCard.flatMap { project.importedByCard[$0] } ?? []
    }

    /// The grid is the import session's.
    var isOnImportSession: Bool { sidebarSelection.contains(.importSession) }

    /// The pane is an importer: a card read into the library, or an import
    /// session with something in it.
    var showsImportControls: Bool {
        activeCard != nil || (isOnImportSession && project.importSession.isActive)
    }

    var showsCardImportBar: Bool { project.cardImport != nil || showsImportControls }

    /// The selection, or with none, everything the grid shows.
    var cardImportCandidates: Set<FileID> {
        selection.isEmpty ? Set(items.map(\.fileID)) : Set(selection.map(\.fileID))
    }

    var cardImportCount: Int { cardImportCandidates.subtracting(importedFiles).count }

    func startCardImport() {
        if isOnImportSession {
            project.startSessionImport(files: cardImportCandidates) { [weak self] in
                guard let self, self.isOnImportSession else { return }
                self.selection = []
            }
            return
        }
        guard let active = activeCard else { return }
        project.startCardImport(rootID: active.rootID, card: active.card, files: cardImportCandidates) { [weak self] in
            // What was selected has been dealt with. Only if still looking at it.
            guard let self, self.activeCard?.rootID == active.rootID else { return }
            self.selection = []
        }
    }

    /// The card service changed: a card left, is being ejected, or its read
    /// registered its root. Called for every tab.
    func cardsChanged() {
        leaveRemovedCards()
        guard let card = selectedCard else { return }
        if project.ejectingCards.contains(card), viewer.isOpen { viewer.close() }
        let updatedScope = scope(for: sidebarSelection)
        if updatedScope != scope {
            scope = updatedScope
            queryChanged()
        }
    }

    /// The import session changed: its files grew, an import dimmed some, or
    /// it was cleared — which takes its row with it, back to All Media, as an
    /// ejected card does. Called for every tab.
    func importSessionChanged() {
        guard isOnImportSession else { return }
        guard project.importSession.isActive else {
            if viewer.isOpen { viewer.close() }
            select([])
            return
        }
        let updatedScope = scope(for: sidebarSelection)
        if updatedScope != scope {
            scope = updatedScope
            queryChanged()
        }
    }

    /// A card that is no longer in the slot takes its row with it, and the
    /// grid goes back to All Media rather than showing files nobody can open.
    private func leaveRemovedCards() {
        let live = Set(project.mountedCards.map(\.id))
        guard let card = selectedCard, !live.contains(card) else { return }
        if viewer.isOpen { viewer.close() }
        select([])
    }

    /// A card is about to be ejected: a clip playing from it holds it open.
    func cardWillEject(_ id: VolumeID) {
        if selectedCard == id, viewer.isOpen { viewer.close() }
    }

    // MARK: - Edits on the tiles

    /// Maps edits onto this tab's tiles and hands them to the thumbnail
    /// provider, which drops whatever tiles changed look.
    func updateGridEdits() {
        let editedAssets = project.editedAssets
        var edits: [AssetID: GridEdit] = [:]
        if !editedAssets.isEmpty {
            for (tile, pair) in contents.pairs {
                if let hash = editedAssets[pair.raw.id] {
                    edits[tile] = GridEdit(hash: hash, recipeID: pair.raw.id, source: pair.raw)
                } else if let hash = editedAssets[tile] {
                    edits[tile] = GridEdit(hash: hash, recipeID: tile, source: pair.jpeg)
                }
            }
            for (id, hash) in editedAssets where edits[id] == nil && contents.pairs[id] == nil {
                guard let item = contents.item(id) else { continue }
                edits[id] = GridEdit(hash: hash, recipeID: id, source: item)
            }
        }
        project.provider.setGridEdits(edits, for: id)
        let tiles = edits.mapValues(\.hash)
        if tiles != editedTiles { editedTiles = tiles }
    }

    /// The log interpretation of clips changed underneath the decoded tiles.
    func discardVideoTiles() {
        let videos = items.filter { $0.kind == .video }.map(\.id)
        guard !videos.isEmpty else { return }
        project.provider.discardMemory(for: videos)
    }
}

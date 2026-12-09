import AppKit
import Foundation
// `tagChanges`/`noteChanges` hand back GRDB's `AsyncValueObservation`.
import GRDB
import MirumeCore
import MirumeCoordinator
import MirumeDB
import MirumeDevelop
import MirumeIngest
import MirumeImmich
import Observation

/// Transitional: the pre-tabs name, kept so the nested types
/// (`LibraryModel.RemovalTarget`, `LibraryModel.pasteboardText`, …) still
/// resolve while the shell moves to `LibraryProjectModel` +
/// `WorkspaceTabModel`. Remove once nothing names it.
typealias LibraryModel = LibraryProjectModel

/// What one window holds once for all of its tabs: the open project, its
/// sources, albums, tags, notes and edits, the scan feeding it, the undo
/// history, and the window's dialogs and banners.
///
/// What a tab shows — scope, filter, sort, items, selection, scroll, viewer
/// and editor — is `WorkspaceTabModel`'s; `WorkspaceController` owns the tabs
/// and the split tree. Every mutation here that acts on assets takes them
/// explicitly (`ids:`), so a command from any tab or pane acts on that tab's
/// selection and never on a shared one. Where a command needs to know what
/// the ids stand for in the grid — a RAW+JPEG pair, the grid order — it is
/// handed the calling tab's `GridContents`.
@MainActor
@Observable
final class LibraryProjectModel {
    let services: AppServices
    let windowID: WindowID
    let project: ProjectSession

    private(set) var scan: ScanActivity?
    private(set) var failure: String?

    /// Set while a removal is waiting to be confirmed; see the `Removing`
    /// extension at the bottom of this file.
    var pendingRemoval: RemovalTarget?
    /// Delete's confirmation, while it waits: what goes to which bin.
    var pendingBin: BinRequest?
    /// Move to Trash's confirmation, from the bin, while it waits.
    var pendingTrash: TrashRequest?
    /// Set while a "Move to Bin" is waiting to be confirmed: the selection
    /// snapped when asked, and the account's own photos among it — the count
    /// the dialog names and the only ones the command can move.
    var pendingBinMove: (ids: [AssetID], count: Int)?

    /// The inspector column, open or collapsed — window-level: clicking
    /// between split panes must never open or close the column and resize
    /// both panes (docs/TABS-AND-SPLITS-PLAN.md §3.2).
    ///
    /// One piece of state because it is one panel in the user's head: opening
    /// it over the grid, pressing Return into the viewer and finding it closed
    /// again would read as the app losing the setting.
    var showsInspector: Bool = UserDefaults.standard.bool(forKey: LibraryProjectModel.inspectorKey) {
        didSet {
            guard showsInspector != oldValue else { return }
            UserDefaults.standard.set(showsInspector, forKey: LibraryProjectModel.inspectorKey)
        }
    }

    private static let inspectorKey = "showsMetadataInspector"

    func toggleInspector() { showsInspector.toggle() }

    /// Info or Edit, for the whole window (D3). Remembered: someone editing a
    /// shoot edits the next frame too, and finding the panel back on Info
    /// every time is friction. Each tab's `DevelopModel` reads and writes it.
    var inspectorMode: InspectorMode = InspectorMode(
        rawValue: UserDefaults.standard.string(forKey: AppSettings.Key.inspectorMode) ?? ""
    ) ?? .info {
        didSet {
            guard inspectorMode != oldValue else { return }
            UserDefaults.standard.set(inspectorMode.rawValue, forKey: AppSettings.Key.inspectorMode)
        }
    }

    /// What ⌘Z can take back — removals and edits in one history, most
    /// recent last — and what ⇧⌘Z can put back.
    private(set) var undoStack: [UndoEntry] = []
    private(set) var redoStack: [UndoEntry] = []
    /// Puts recipes back into the library and onto the screen: the tabs'
    /// develop models, which own the live recipes. Set by
    /// `WorkspaceController`.
    @ObservationIgnored var applyRecipes: (([AssetID: EditRecipe?]) -> Void)?
    /// Each version's edit steps this session, for the Edit panel's History:
    /// recorded where an edit's undo entry is made, and following ⌘Z and ⇧⌘Z
    /// by the recipe they put back, so list and menu agree.
    private(set) var editHistory = EditHistoryBook()

    // MARK: - Hooks for the workspace

    /// Before a project switch replaces this window's project.
    @ObservationIgnored var onProjectWillSwitch: (() -> Void)?
    /// After a project switch: the workspace replaces its tabs.
    @ObservationIgnored var onProjectDidSwitch: (() -> Void)?
    /// The sources changed: every tab drops rows pointing at roots that went.
    @ObservationIgnored var onPruneScopes: (() -> Void)?
    /// The Immich sections went away: every tab drops their rows.
    @ObservationIgnored var onDropImmichRows: (() -> Void)?
    /// Sources or membership changed under the running observations: every
    /// visible tab re-observes, hidden ones mark themselves stale.
    @ObservationIgnored var onSourcesOrMembershipChanged: (() -> Void)?
    /// Opens another window on this project. Set by the window's controller,
    /// which keeps the models clear of `WindowManager`.
    @ObservationIgnored var onOpenWindow: ((InitialViewConfig) -> Void)?
    /// The library's edited versions changed: tabs re-map their tiles.
    @ObservationIgnored var onEditedAssetsChanged: (() -> Void)?
    /// Immich links moved: tabs on an album re-resolve its members.
    @ObservationIgnored var onImmichLinksChanged: (() -> Void)?
    /// The card service changed (a card came, went or registered its root).
    @ObservationIgnored var onCardsChanged: (() -> Void)?
    /// A card is about to be ejected: tabs showing it close their viewers.
    @ObservationIgnored var onCardEjecting: ((VolumeID) -> Void)?
    /// The import session's list or files changed: tabs on it re-scope, and
    /// leave it once it is cleared.
    @ObservationIgnored var onImportSessionChanged: (() -> Void)?
    /// Turns the focused tab to the import session, after an add to it.
    @ObservationIgnored var onRevealImportSession: (() -> Void)?
    /// Files or copies left the library or the bin: tabs drop them from their
    /// selections.
    @ObservationIgnored var onAssetsLeft: ((Set<FileID>, Set<VirtualCopyID>) -> Void)?
    /// A scan concluded log interpretations: tabs drop their decoded clip tiles.
    @ObservationIgnored var onLogInterpretationsChanged: (() -> Void)?
    /// The counts cache was invalidated by a write here: the focused tab
    /// re-counts.
    @ObservationIgnored var onCountsInvalidated: (() -> Void)?
    /// The edit owner undo and redo act as — the focused tab's editor — so a
    /// recipe leased by another window or pane is not overwritten.
    @ObservationIgnored var activeEditOwnerID: (() -> EditOwnerID?)?
    /// Told which rating did not reach the library, so the viewers can take
    /// their own stars back. Set by `WorkspaceController`, which fans it out.
    @ObservationIgnored var ratingWriteFailed: (([AssetID], Rating) -> Void)?

    /// Surfaces a non-modal notice in this window's bottom banner.
    func reportNotice(_ message: String) {
        failure = message
    }

    // MARK: - Sidebar data

    private(set) var sources: [LibrarySource] = []
    /// Established from the filesystem, never stored: a copy of mount state is
    /// wrong the instant the NAS is unplugged.
    private(set) var mountedVolumes: Set<VolumeID> = []
    /// Camera cards mounted right now, live (shared across windows via `CardService`).
    var mountedCards: [CameraCard] { services.cards.mountedCards }
    /// Each card's root in the library, once a read has registered it.
    var cardRoots: [VolumeID: RootID] { services.cards.cardRoots }
    /// Cards being read or fingerprinted right now, for the row's spinner.
    var readingCards: Set<VolumeID> { services.cards.readingCards }
    var ejectingCards: Set<VolumeID> { services.cards.ejectingCards }
    /// Per card, the files not yet imported, for the row's badge.
    var newFileCounts: [VolumeID: Int] { services.cards.newFileCounts }
    /// Per card, the files already safe elsewhere, for the grid to dim.
    var importedByCard: [VolumeID: Set<FileID>] { services.cards.importedByCard }
    /// The import session, shared across windows (`ImportSessionService`).
    var importSession: ImportSessionService { services.importSession }
    /// Card roots already taken out of the project this session.
    @ObservationIgnored private var droppedCardRoots: Set<RootID> = []
    @ObservationIgnored private var seenCardLogRefreshVersion = 0
    @ObservationIgnored private var allLibrarySources: [LibrarySource] = []
    @ObservationIgnored private var observedMembershipScope = MembershipScope.empty
    @ObservationIgnored private var isTornDown = false

    /// The running import, or how the last one ended until it is dismissed.
    private(set) var cardImport: CardImportActivity?
    @ObservationIgnored private var stopCardImport: (@Sendable () -> Void)?
    var importDestination: URL? = UserDefaults.standard.string(forKey: LibraryProjectModel.importDestinationKey)
        .map { URL(filePath: $0, directoryHint: .isDirectory) } {
        didSet { saveImportSettings() }
    }
    var importPreset = ImportPreset(
        folders: UserDefaults.standard.string(forKey: LibraryProjectModel.importFoldersKey)
            .flatMap(ImportPreset.Folders.init(rawValue:)) ?? .day,
        names: UserDefaults.standard.string(forKey: LibraryProjectModel.importNamesKey)
            .flatMap(ImportPreset.Names.init(rawValue:)) ?? .original,
        folderPattern: UserDefaults.standard.string(forKey: LibraryProjectModel.importFolderPatternKey)
            ?? ImportPreset.defaultFolderPattern
    ) {
        didSet { saveImportSettings() }
    }
    private(set) var scanningRoots: Set<RootID> = []
    /// The most recent reconciliation, for the scan bar to report on.
    private(set) var lastReconciliation: ReconciliationReport?
    private(set) var folderTrees: [RootID: FolderNode] = [:]
    /// The filter the folder trees' counts are read under: the focused tab's,
    /// so the sidebar and the grid agree about the same folder.
    @ObservationIgnored private(set) var folderTreeFilter = GridFilter.none
    /// The library's own albums — the Albums section. Every one of them:
    /// albums are library-wide, and the grid intersects with the project's
    /// membership.
    private(set) var localAlbums: [LibraryAlbum] = []
    private(set) var albumGroups: [AlbumGroup] = []
    private(set) var smartAlbums: [SmartAlbum] = []
    private(set) var smartAlbumCounts: [SmartAlbumID: Int] = [:]
    var showsCaptureOneImport = false
    /// The open disclosures of the Sources tree, a source's own being the
    /// scope with an empty path. One level opens per click. Library-wide
    /// fact, so it lives in app defaults and outlives the window (see
    /// `restoreSidebarState`).
    private(set) var expandedFolders: Set<FolderScope> = [] {
        didSet { persistSidebarState() }
    }
    /// Source groups the user closed, by the group folder's path.
    private(set) var collapsedSourceGroups: Set<String> = [] {
        didSet { persistSidebarState() }
    }
    /// What the sidebar's search field filters by, case- and diacritic-
    /// insensitive. Empty means no filtering. Per window, not per tab (D6):
    /// it filters the navigation tree, never the grid.
    var sidebarSearch = "" {
        didSet {
            if !sidebarSearch.isEmpty { loadFolderTreesForSearch() }
        }
    }
    /// True while the search field is non-empty — the sidebar renders every
    /// disclosure open in that state.
    var isSearching: Bool { !sidebarSearch.isEmpty }

    // MARK: - Counts cache

    /// What a sidebar count answered: the question it was asked, against
    /// which project and which state of the data.
    struct CountsKey: Hashable {
        var generation: Int
        var badgeQuery: GridQuery
        /// The grid's own total, asked separately for a card or the bin.
        var totalQuery: GridQuery?
        var tagQuery: GridQuery?
        var dataVersion: Int
    }

    struct CachedCounts {
        var counts: ScopeCounts?
        var localBinCount: Int?
        var tagCounts: [LibraryTag: Int]?
    }

    /// Bumped whenever the data under the counts changed: a scan batch, a
    /// rating, a bin or removal, a source or membership change. Keys carry
    /// it, so a stale answer is never served.
    @ObservationIgnored private(set) var countsDataVersion = 0
    @ObservationIgnored private var countsCache: [CountsKey: CachedCounts] = [:]
    @ObservationIgnored private var countsCacheOrder: [CountsKey] = []
    private static let countsCacheLimit = 16

    /// A cached answer for this exact question, or nil. Two tabs with the same
    /// scope and filter share it: switching between them costs no database work.
    func cachedCounts(for key: CountsKey) -> CachedCounts? {
        countsCache[key]
    }

    func storeCounts(_ counts: CachedCounts, for key: CountsKey) {
        guard key.dataVersion == countsDataVersion, key.generation == project.generation else { return }
        if countsCache.updateValue(counts, forKey: key) == nil { countsCacheOrder.append(key) }
        while countsCacheOrder.count > Self.countsCacheLimit {
            countsCache[countsCacheOrder.removeFirst()] = nil
        }
    }

    /// A tab's observation delivered a later batch: the data moved. The tab
    /// schedules its own re-count.
    func noteGridDataChanged() {
        countsDataVersion &+= 1
        countsCache.removeAll()
        countsCacheOrder.removeAll()
    }

    /// A write here changed what the counts say: drop the cache and have the
    /// focused tab count again.
    private func invalidateCounts() {
        noteGridDataChanged()
        scheduleSmartAlbumCountRefresh()
        onCountsInvalidated?()
    }

    // MARK: - Tasks

    @ObservationIgnored private var sourceObservation: Task<Void, Never>?
    @ObservationIgnored private var localAlbumObservation: Task<Void, Never>?
    @ObservationIgnored private var albumGroupObservation: Task<Void, Never>?
    @ObservationIgnored private var smartAlbumObservation: Task<Void, Never>?
    @ObservationIgnored private var smartAlbumCountTask: Task<Void, Never>?
    @ObservationIgnored private var tagObservation: Task<Void, Never>?
    @ObservationIgnored private var noteObservation: Task<Void, Never>?
    @ObservationIgnored private var editObservation: Task<Void, Never>?
    @ObservationIgnored private var scanTask: Task<Void, Never>?

    struct ScanActivity {
        var progress: ScanCoordinator.Progress
        var isFinished: Bool
        /// Named, not counted. A structurally broken scan produces an empty grid
        /// and no other symptom, so the reason has to be on screen and has to
        /// stay there — this is the one thing the status bar does not
        /// auto-dismiss.
        var failures: [ScanCoordinator.Failure] = []
    }

    init(services: AppServices, project: ProjectSession, windowID: WindowID = WindowID()) {
        self.services = services
        self.project = project
        self.windowID = windowID
        self.seenCardLogRefreshVersion = services.cards.logRefreshVersion
        restoreSidebarState()
    }

    var provider: ThumbnailProvider { services.thumbnails }
    var database: LibraryDatabase { services.library }
    var metadataReader: MetadataReader { services.metadataReader }
    var logCorrections: LogCorrectionService { services.logCorrections }
    var editLeases: EditLeaseRegistry { services.editLeases }
    var publishing: ImmichPublishService? { services.publishing }
    /// For export, which records its folders inside sources here so no scan
    /// reads the exports back in.
    var scanCoordinator: ScanCoordinator { services.coordinator }

    // MARK: - Lifecycle

    /// Starts the window's single set of project observations. The tabs start
    /// their own item observations (`WorkspaceController.start`).
    func start(resumeInterruptedScans shouldResume: Bool = false) {
        observedMembershipScope = project.membershipScope
        folderTreeFilter = GridFilter.none
        observeSources()
        observeSharedProject()
        observeLocalAlbums()
        observeAlbumGroupsAndSmartAlbums()
        observeTags()
        observeNotes()
        observeEdits()
        observeCardService()
        observeImportSession()
        observeImmichAccount()
        observeImmichLinks()
        // After the observations, never before: the grid paints from local
        // rows first and the scan fills in behind it. Only once at launch,
        // never when opening secondary windows.
        if shouldResume { resumeInterruptedScans() }
    }

    /// Cancels the window's project observations and background tasks when it
    /// closes. Tabs tear themselves down (`WorkspaceController.teardown`).
    func teardown() {
        isTornDown = true
        sourceObservation?.cancel(); sourceObservation = nil
        localAlbumObservation?.cancel(); localAlbumObservation = nil
        albumGroupObservation?.cancel(); albumGroupObservation = nil
        smartAlbumObservation?.cancel(); smartAlbumObservation = nil
        smartAlbumCountTask?.cancel(); smartAlbumCountTask = nil
        tagObservation?.cancel(); tagObservation = nil
        noteObservation?.cancel(); noteObservation = nil
        editObservation?.cancel(); editObservation = nil
        scanTask?.cancel(); scanTask = nil
        duplicateTask?.cancel(); duplicateTask = nil
        ratingWrite?.cancel(); ratingWrite = nil
        stopCardImport?()
        stopCardImport = nil
        onProjectWillSwitch = nil
        onProjectDidSwitch = nil
        onPruneScopes = nil
        onDropImmichRows = nil
        onSourcesOrMembershipChanged = nil
        onOpenWindow = nil
        onEditedAssetsChanged = nil
        onImmichLinksChanged = nil
        onCardsChanged = nil
        onCardEjecting = nil
        onImportSessionChanged = nil
        onRevealImportSession = nil
        onAssetsLeft = nil
        onLogInterpretationsChanged = nil
        onCountsInvalidated = nil
        activeEditOwnerID = nil
        ratingWriteFailed = nil
        applyRecipes = nil
    }

    /// Re-aims the window at a changed project or membership: the sources
    /// observation here, and every tab's item observation.
    ///
    /// Needed when the project itself changes: opening another one is a new
    /// scope, and an observation is bound to the query it was started with. A
    /// scan adding files is not such a change.
    func reobserve() {
        observedMembershipScope = project.membershipScope
        observeSources()
        invalidateCounts()
        onSourcesOrMembershipChanged?()
    }

    private func observeSources() {
        sourceObservation?.cancel()
        sourceObservation = Task { [weak self, library = services.library] in
            do {
                for try await rows in library.observeSources() {
                    guard let self else { return }
                    self.allLibrarySources = rows
                    self.applySourcesFilter()
                }
            } catch {
                guard let self, !Task.isCancelled else { return }
                self.failure = error.localizedDescription
            }
        }
    }

    private func applySourcesFilter() {
        let mine = allLibrarySources.filter { project.rootIDs.contains($0.id) }
        sources = mine.filter { !$0.isCard }
        dropCardRootsFromProject(mine.filter(\.isCard))
        reopenExpandedSources()
        refreshMountedVolumes()
        onPruneScopes?()
    }

    /// Watches `project.rootIDs` and `project.membershipScope` so when another
    /// window sharing this `SharedProject` adds/removes a folder or binds the
    /// project's first membership scope, this window's sidebar and tabs update
    /// live without needing a local project switch.
    private func observeSharedProject() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = project.rootIDs
            _ = project.membershipScope
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                self.observeSharedProject()
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.applySourcesFilter()
                    if self.project.membershipScope != self.observedMembershipScope {
                        self.observedMembershipScope = self.project.membershipScope
                        self.invalidateCounts()
                        self.onSourcesOrMembershipChanged?()
                    }
                }
            }
        }
    }

    /// Albums and tags are library-wide facts, observed once and never
    /// project-filtered: an album or a tag belongs to the library, and the
    /// grid does the intersecting.
    private func observeLocalAlbums() {
        localAlbumObservation?.cancel()
        localAlbumObservation = Task { [weak self, library = services.library] in
            do {
                for try await rows in library.observeAlbums() {
                    guard let self else { return }
                    self.localAlbums = rows
                }
            } catch {
                guard let self, !Task.isCancelled else { return }
                self.failure = error.localizedDescription
            }
        }
    }

    private func observeAlbumGroupsAndSmartAlbums() {
        albumGroupObservation?.cancel()
        albumGroupObservation = Task { [weak self, library = services.library] in
            do {
                for try await rows in library.observeAlbumGroups() {
                    guard let self else { return }
                    self.albumGroups = rows
                }
            } catch {
                guard let self, !Task.isCancelled else { return }
                self.failure = error.localizedDescription
            }
        }
        smartAlbumObservation?.cancel()
        smartAlbumObservation = Task { [weak self, library = services.library] in
            do {
                for try await rows in library.observeSmartAlbums() {
                    guard let self else { return }
                    self.smartAlbums = rows
                    self.scheduleSmartAlbumCountRefresh()
                }
            } catch {
                guard let self, !Task.isCancelled else { return }
                self.failure = error.localizedDescription
            }
        }
    }

    var currentMembershipScope: MembershipScope? { project.membershipScope }

    func scheduleSmartAlbumCountRefresh() {
        smartAlbumCountTask?.cancel()
        guard !smartAlbums.isEmpty else {
            smartAlbumCounts = [:]
            return
        }
        let membership = project.membershipScope
        smartAlbumCountTask = Task { [weak self, library = services.library] in
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { return }
            if let counts = try? await library.smartAlbumCounts(in: membership) {
                guard !Task.isCancelled, let self else { return }
                self.smartAlbumCounts = counts
            }
        }
    }

    private func observeTags() {
        tagObservation?.cancel()
        tagObservation = Task { [weak self, library = services.library] in
            do {
                for try await rows in library.observeAllTags() {
                    guard let self else { return }
                    self.allTags = rows
                }
            } catch {
                guard let self, !Task.isCancelled else { return }
                self.failure = error.localizedDescription
            }
        }
    }

    // MARK: - Immich albums

    var immichAlbums: [ImmichAlbumRecord] { services.immich.albums }
    var hasImmichAccount: Bool { services.immich.hasAccount }

    /// The account is configured and this project holds at least one of
    /// Immich's folders. A client project with none of them looks local even
    /// while an account exists; Settings ▸ Add to Mirume is how a
    /// project opts in (docs/PROJECTS-AND-ACCOUNT-PLAN.md, D5). Gates the
    /// sidebar's Immich sections and the grid's Immich commands; the
    /// settings pane and the Activity window stay on the account.
    var showsImmich: Bool {
        hasImmichAccount && !project.rootIDs.isDisjoint(with: services.immich.sourceRootIDs)
    }

    /// Roots that are Immich's folders. They reflect the account; the sidebar
    /// offers no removal on them — taking an Immich folder out of the library
    /// is Immich-settings territory (PLAN.md, "Immich's folders are Immich's").
    var immichSourceRootIDs: Set<RootID> { services.immich.sourceRootIDs }

    /// The server's trash feature: the one setting `Move to Bin` hangs on.
    /// False until a sync proves it true — with trash disabled, the delete
    /// is permanent, so the command stays absent.
    var immichTrashEnabled: Bool { services.immich.trashEnabled }

    /// The bin's count, for the row: the account's own trashed assets the
    /// mirror knows, linked or not.
    var binCount: Int { services.immich.binCount.total }

    func immichAlbum(_ id: String) -> ImmichAlbumRecord? { services.immich.album(id) }

    // MARK: - The account going away

    /// Reacts to the Immich sections going away while one of their rows is
    /// selected: the account removed in Settings, which has no model of its
    /// own to call (docs/PROJECTS-AND-ACCOUNT-PLAN.md, 5c), or this project
    /// losing its last Immich folder (D5). The sections follow `showsImmich`
    /// by themselves; a live selection of their rows does not, and falls
    /// back in every tab (`WorkspaceTabModel.dropImmichRowsIfHidden`) — not in
    /// `pruneScope`, which runs when sources change and knows nothing of the
    /// account. A project switch needs nothing:
    /// `applyProjectViewState` replaces the selection and never produces
    /// these rows.
    private func observeImmichAccount() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = services.immich.account?.id
            _ = services.immich.sourceRootIDs
            _ = project.rootIDs
        } onChange: { [weak self] in
            // WILLSET: re-arm now, read the new value in a Task.
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                self.observeImmichAccount()
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.onDropImmichRows?()
                }
            }
        }
    }

    private func observeImmichLinks() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = services.immich.linksVersion
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                self.observeImmichLinks()
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.onImmichLinksChanged?()
                }
            }
        }
    }

    /// Immich's media-root folders the account's removal left in this
    /// project, still sources: what the banner offers to remove (D4).
    var orphanedImmichMediaSources: [LibrarySource] {
        let orphaned = services.immich.orphanedMediaRoots
        guard !orphaned.isEmpty else { return [] }
        return sources.filter { orphaned.contains($0.id) }
    }

    /// Remove from Library…: the ordinary, undoable source removal, one
    /// folder per confirmation — `pendingRemoval` holds one. With several
    /// media folders the banner stays for the rest and is clicked again;
    /// each lands in Edit ▸ Undo on its own.
    func removeOrphanedImmichMediaSource() {
        guard let source = orphanedImmichMediaSources.first else {
            services.immich.clearOrphanedMediaRoots()
            return
        }
        services.immich.forgetOrphanedMediaRoot(source.id)
        requestRemove(source)
    }

    /// Keep: the folders stay as ordinary folders, and the offer is not made
    /// again.
    func keepOrphanedImmichMediaSources() {
        services.immich.clearOrphanedMediaRoots()
    }

    /// Names Immich has for the faces at these boxes in a file; empty when
    /// Immich is off, the file is not in it or the server cannot be reached.
    func immichFaceNames(forFile fileID: FileID, boxes: [CGRect]) async -> [Int: String] {
        await services.immich.faceNames(forFile: fileID, boxes: boxes)
    }

    /// Why an Immich album is short of its server's members, when the reason
    /// is knowable: which media-root folders hold the unlinked members
    /// (`upload/<userID>`, or `library/<label>` with the storage template),
    /// each marked whether it is the account's own, and whether a scanned root
    /// already reaches them. The scope chip states this: an unscanned folder
    /// is one sentence and one fix — the same relay "Add to Mirume"
    /// performs, offered where the empty grid is; a scanned folder that
    /// matched nothing is the other sentence, and no button, because the scan
    /// was the fix and it did not work.
    struct AlbumUnscannedHint: Equatable {
        let folders: [ImmichService.UnscannedFolder]
        let unlinkedCount: Int
        let coveredByScannedRoots: Bool
    }

    /// Whether a scanned root reaches every folder — against the *library's*
    /// roots, not the project's Sources rows: linking is library-wide, and
    /// "scanned" must not depend on which project is open. The folder's path
    /// is built from the media root's local side, never from a scanned root:
    /// a path built *from* a base satisfies its own prefix check, and the
    /// first version of this answered "scanned" for every folder the moment
    /// the library had any source at all. A root inside a folder counts as
    /// not reached (`ScannedRootCoverage`), so the sentence stays "never
    /// scanned" and the relay still fixes exactly the missing members.
    func foldersCovered(_ folders: [ImmichService.UnscannedFolder]) async -> Bool {
        let sources = (try? await services.library.sources()) ?? []
        let rootPaths = sources.map { ImmichService.trimmedPath($0.url.path(percentEncoded: false)) }
        guard let localPrefix = services.immich.mediaRoot?.localPrefix else { return false }
        return folders.allSatisfy { folder in
            let folderPath = ImmichService.trimmedPath(localPrefix) + "/" + folder.name
            return ScannedRootCoverage.state(of: folderPath, in: rootPaths) == .covered
        }
    }

    // MARK: - Immich album commands

    /// The answer to the last album command, for the banner under the grid.
    var albumBanner: ImmichAlbumService.Banner? { services.albums.banner }

    /// The answer to the last bin command, in the same slot.
    var trashBanner: ImmichAlbumService.Banner? { services.trash.banner }

    func dismissTrashBanner() { services.trash.dismissBanner() }

    /// Owner or editor: the roles the server lets change an album. UI gating
    /// only — the server is the authority, and it answers the rest.
    func canManageAlbum(_ album: ImmichAlbumRecord) -> Bool {
        album.role == "owner" || album.role == "editor"
    }

    /// Deleting an album is the owner's alone.
    func canDeleteAlbum(_ album: ImmichAlbumRecord) -> Bool { album.role == "owner" }

    func add(_ ids: Set<AssetID>, toAlbumID id: String) {
        guard !ids.isEmpty, let album = immichAlbum(id) else { return }
        Task { await services.albums.add(Array(ids), toAlbum: album) }
    }

    func remove(_ ids: Set<AssetID>, fromAlbumID id: String) {
        guard !ids.isEmpty, let album = immichAlbum(id) else { return }
        Task { await services.albums.remove(Array(ids), fromAlbum: album) }
    }

    /// - Parameter selection: empty when the sidebar's + creates the album.
    func newAlbum(name: String, containing selection: Set<AssetID> = []) {
        Task { await services.albums.createAlbum(name: name, containing: Array(selection)) }
    }

    func renameAlbum(_ album: ImmichAlbumRecord, to name: String) {
        Task { await services.albums.renameAlbum(album, to: name) }
    }

    func deleteAlbum(_ album: ImmichAlbumRecord) {
        Task { await services.albums.deleteAlbum(album) }
    }

    func dismissAlbumBanner() { services.albums.dismissBanner() }

    /// What the failure banner shows: this window's own failure first, then
    /// the project session's (a project that would not open).
    var failureMessage: String? { failure ?? project.failure }

    /// The failure banner's Close. Clears both sources, so a project failure
    /// does not surface again the moment the window's own is closed.
    func clearFailure() {
        failure = nil
        project.clearFailure()
    }

    // MARK: - Local album commands

    /// The library's own albums' answer to the last command, in the same
    /// banner slot — one place in the user's head, whatever kind of album
    /// answered.
    var localAlbumBanner: LocalAlbumService.Banner? { services.localAlbums.banner }

    func dismissLocalAlbumBanner() { services.localAlbums.dismissBanner() }

    func localAlbum(_ id: AlbumID) -> LibraryAlbum? {
        localAlbums.first { $0.id == id }
    }

    func add(_ ids: Set<AssetID>, toLocalAlbumID id: AlbumID) {
        guard !ids.isEmpty, let album = localAlbum(id) else { return }
        Task { await services.localAlbums.add(Array(ids), toAlbum: album) }
    }

    func remove(_ ids: Set<AssetID>, fromLocalAlbumID id: AlbumID) {
        guard !ids.isEmpty, let album = localAlbum(id) else { return }
        Task { await services.localAlbums.remove(Array(ids), fromAlbum: album) }
    }

    /// - Parameter selection: empty when the sidebar's + creates the album.
    func newLocalAlbum(name: String, parentID: AlbumGroupID? = nil, containing selection: Set<AssetID> = []) {
        Task { await services.localAlbums.createAlbum(name: name, parentID: parentID, containing: Array(selection)) }
    }

    func renameLocalAlbum(_ album: LibraryAlbum, to name: String) {
        Task { await services.localAlbums.renameAlbum(album, to: name) }
    }

    func deleteLocalAlbum(_ album: LibraryAlbum) {
        Task { await services.localAlbums.deleteAlbum(album) }
    }

    func smartAlbum(_ id: SmartAlbumID) -> SmartAlbum? {
        smartAlbums.first { $0.id == id }
    }

    func createSmartAlbum(name: String, predicate: SmartAlbumPredicate, parentID: AlbumGroupID? = nil) {
        Task { await services.localAlbums.createSmartAlbum(name: name, predicate: predicate, parentID: parentID) }
    }

    func updateSmartAlbum(_ id: SmartAlbumID, name: String, predicate: SmartAlbumPredicate, parentID: AlbumGroupID? = nil) {
        Task {
            await services.localAlbums.updateSmartAlbum(id, name: name, predicate: predicate, parentID: parentID)
            invalidateCounts()
        }
    }

    func deleteSmartAlbum(_ album: SmartAlbum) {
        Task { await services.localAlbums.deleteSmartAlbum(album) }
    }

    func createAlbumGroup(name: String, parentID: AlbumGroupID? = nil) {
        Task { await services.localAlbums.createAlbumGroup(name: name, parentID: parentID) }
    }

    func renameAlbumGroup(_ group: AlbumGroup, to name: String) {
        Task { await services.localAlbums.renameAlbumGroup(group, to: name) }
    }

    func deleteAlbumGroup(_ group: AlbumGroup) {
        Task { await services.localAlbums.deleteAlbumGroup(group) }
    }

    // MARK: - The bin

    /// "Move to Bin" on these, of which the account owns `ownCount` — the
    /// calling tab's read (`WorkspaceTabModel.selectionOwnAssetCount`).
    /// Snapped now, like a removal: the grid keeps updating behind the
    /// dialog, and the count it names must be the set it acts on.
    func requestMoveToBin(ids: [AssetID], ownCount: Int) {
        guard ownCount > 0, !ids.isEmpty else { return }
        pendingBinMove = (ids, ownCount)
    }

    func cancelMoveToBin() {
        pendingBinMove = nil
    }

    func confirmMoveToBin() {
        guard let request = pendingBinMove else { return }
        pendingBinMove = nil
        Task { [services] in
            await services.trash.moveToBin(request.ids)
            self.invalidateCounts()
        }
    }

    /// The inverse, in the bin's own scope. No confirmation: restoring hides
    /// nothing and deletes nothing.
    func restoreFromBin(_ ids: Set<AssetID>) {
        guard !ids.isEmpty else { return }
        Task { [services] in
            await services.trash.restore(Array(ids))
            self.invalidateCounts()
        }
    }

    // MARK: - Delete: the two bins

    // Delete never deletes (PLAN.md, "The bins"; the user, 2026-11-08). A
    // file the account owns in Immich goes to Immich's bin, a soft-delete on
    // the server. Anything else goes to Mirume's bin, which is a row in
    // the library: the file stays where it is. Only Move to Trash, from that
    // bin, moves an original — to the macOS Trash, never further, and never on
    // a card or in Immich's media folder.

    /// What a confirmed Delete sends where. `count` is what was selected, as
    /// the dialog names it: a RAW+JPEG pair is one photo.
    struct BinRequest {
        var count: Int
        var local: Set<FileID>
        var immich: [AssetID]
        var copies: [VirtualCopyID]
        /// On a card, or in Immich's media folder and not the account's.
        var refused: Int
    }

    /// A Delete, for ⌘Z: the bin rows go, the copies come back out of the bin,
    /// and the Immich bin is asked to restore.
    struct BinMove {
        let local: Set<FileID>
        let immich: [AssetID]
        let copies: Set<VirtualCopyID>
    }

    struct TrashRequest {
        var files: [BinnedFile]
        var copies: [VirtualCopyID] = []
    }

    /// A Move to Trash, for ⌘Z: where each file went, and the rows forgotten.
    struct TrashMove {
        let moves: [TrashedFile]
        let records: RemovedRecords
    }

    /// Delete or Backspace, in the grid on the selection and in the viewer on
    /// the frame. In Mirume's bin it offers the Trash instead. A card, the
    /// import session and the Immich bin take nothing.
    ///
    /// - Parameters:
    ///   - contents: the calling tab's grid, which says what is a pair.
    ///   - sidebarSelection: the calling tab's scope rows.
    func requestDelete(_ ids: Set<AssetID>, contents: GridContents, sidebarSelection: Set<SidebarRow>) {
        guard !ids.isEmpty else { return }
        if sidebarSelection.contains(.localBin) {
            requestTrash(ids, contents: contents)
            return
        }
        // The import session is a card in all but the slot: nothing of it is
        // the library's to bin until an import has copied it.
        let onCard = sidebarSelection.contains { row in
            if case .card = row { return true }
            return row == .importSession
        }
        guard !onCard, !sidebarSelection.contains(.immichBin) else {
            NSSound.beep()
            return
        }
        var files = Set<FileID>()
        for id in ids where !id.isVirtualCopy {
            files.insert(id.fileID)
            if let pair = contents.pairs[id] {
                files.insert(pair.jpeg.fileID)
                files.insert(pair.raw.fileID)
            }
        }
        // A copy goes on its own, unless its original goes with it.
        let copies = ids.filter { $0.isVirtualCopy && !files.contains($0.fileID) }.compactMap(\.copyID)
        let count = ids.count
        Task { [services] in
            let placements = (try? await services.library.binPlacements(files)) ?? [:]
            var own: [FileID: String] = [:]
            if services.immich.trashEnabled, let account = services.immich.account {
                own = (try? await services.library.immichOwnAssetIDs(
                    for: Array(files), accountID: account.id, userID: account.userID)) ?? [:]
            }
            var request = BinRequest(count: count, local: [], immich: [], copies: copies, refused: 0)
            for file in files {
                switch placements[file] {
                case .local?:
                    if own[file] != nil { request.immich.append(AssetID(file)) } else { request.local.insert(file) }
                case .immichMediaRoot?:
                    if own[file] != nil { request.immich.append(AssetID(file)) } else { request.refused += 1 }
                case .card?, nil:
                    request.refused += 1
                }
            }
            guard !request.local.isEmpty || !request.immich.isEmpty || !request.copies.isEmpty else {
                self.failure = String(localized: "Nothing was moved to a bin: these photos are on a card, or in Immich and not yours.")
                return
            }
            self.pendingBin = request
        }
    }

    func cancelBin() { pendingBin = nil }

    /// Handed the request the dialog showed: SwiftUI can clear `pendingBin`
    /// before it runs the button's action.
    func confirmBin(_ request: BinRequest) {
        pendingBin = nil
        Task { [services] in
            do {
                try await services.library.moveToBin(request.local)
                let copyIDs = Set(request.copies)
                try await services.library.moveVirtualCopiesToBin(copyIDs)
                if !request.immich.isEmpty { await services.trash.moveToBin(request.immich) }
                let gone = request.local.union(request.immich.map(\.fileID))
                self.onAssetsLeft?(gone, copyIDs)
                self.push(.bin(BinMove(local: request.local, immich: request.immich, copies: copyIDs)))
                self.invalidateCounts()
            } catch {
                self.failure = error.localizedDescription
            }
        }
    }

    /// The bin's inverse, from its own scope. No confirmation: putting a
    /// photo or virtual copy back hides nothing and deletes nothing.
    /// The calling tab's selection leaves the bin's scope, so its next fetch
    /// drops it from the selection.
    func putBackFromBin(_ ids: Set<AssetID>, contents: GridContents) {
        let files = Self.files(of: ids, pairs: contents.pairs)
        let copies = Set(ids.compactMap(\.copyID))
        guard !files.isEmpty || !copies.isEmpty else { return }
        Task { [services] in
            do {
                try await services.library.restoreFromBin(files)
                try await services.library.restoreVirtualCopiesFromBin(copies)
                self.invalidateCounts()
            } catch {
                self.failure = error.localizedDescription
            }
        }
    }

    /// Move to Trash (originals) and remove binned virtual copies, for the
    /// selection or with nil for the whole bin (Empty Bin…). Within the
    /// project, like the bin's row.
    func requestTrash(_ ids: Set<AssetID>?, contents: GridContents) {
        let onlyFiles = ids.map { Self.files(of: $0, pairs: contents.pairs) }
        let onlyCopies = ids.map { Set($0.compactMap(\.copyID)) }
        if let onlyFiles, let onlyCopies, onlyFiles.isEmpty && onlyCopies.isEmpty { return }
        let membership = project.membershipScope
        Task { [services] in
            do {
                // Never a card, never Immich's media folder: neither can be in
                // this bin, and this is where that is made certain.
                let files: [BinnedFile]
                if let onlyFiles, onlyFiles.isEmpty {
                    files = []
                } else {
                    files = try await services.library.binnedFiles(in: membership, only: onlyFiles)
                        .filter { $0.placement == .local }
                }
                let copies: [VirtualCopyID]
                if let onlyCopies, onlyCopies.isEmpty {
                    copies = []
                } else {
                    copies = try await services.library.binnedVirtualCopies(in: membership, only: onlyCopies)
                }
                guard !files.isEmpty || !copies.isEmpty else { return }
                self.pendingTrash = TrashRequest(files: files, copies: copies)
            } catch {
                self.failure = error.localizedDescription
            }
        }
    }

    func cancelTrash() { pendingTrash = nil }

    func confirmTrash(_ request: TrashRequest) {
        pendingTrash = nil
        Task { [services] in
            var outcome: BinTrash.Outcome?
            if !request.files.isEmpty {
                // Asked for now, not at Delete: what is a card or Immich's folder
                // is a fact about today's disks. Without the answer nothing goes.
                let protected: [String]
                do {
                    protected = try await services.library.immichMediaRootPaths()
                        + services.library.cardMountPoints()
                } catch {
                    self.failure = error.localizedDescription
                    return
                }
                outcome = await Self.moveToTrash(request.files, protectedFolders: protected)
            }
            let forget = outcome?.forget ?? []
            let moves = outcome?.moves ?? []
            var records = RemovedRecords()
            var problem: String?
            do {
                let removedCopies = try await services.library.removeVirtualCopies(request.copies)
                records = try await services.library.removeFiles(forget)
                    .appending(removedCopies)
                self.onAssetsLeft?(Set(forget), Set(request.copies))
            } catch {
                // The files are in the Trash and their rows are still here.
                // ⌘Z has to work all the same: it is the only way back.
                problem = error.localizedDescription
            }
            if !moves.isEmpty || !records.isEmpty {
                self.push(.trash(TrashMove(moves: moves, records: records)))
            }
            self.invalidateCounts()
            if let outcome, outcome.refused > 0 {
                problem = String(localized: "\(outcome.refused) files stayed in the Bin: they are on a card, in Immich's folder, or on a different disk from the one they were binned on. Nothing was deleted.")
            } else if let outcome, outcome.failed > 0, problem == nil {
                problem = String(localized: "\(outcome.failed) files stayed in the Bin: their disk is not connected, or it has no Trash. Nothing was deleted.")
            }
            if let problem { self.failure = problem }
        }
    }

    /// Originals, with both halves of a pair, for bin commands.
    private static func files(of ids: Set<AssetID>, pairs: [AssetID: AssetPair]) -> Set<FileID> {
        var files = Set<FileID>()
        for id in ids where !id.isVirtualCopy {
            files.insert(id.fileID)
            if let pair = pairs[id] {
                files.insert(pair.jpeg.fileID)
                files.insert(pair.raw.fileID)
            }
        }
        return files
    }

    /// The rules and the checks are `BinTrash`'s. This only takes them off the
    /// main actor: every one is a disk round trip, and the disk may be a NAS.
    @concurrent
    private nonisolated static func moveToTrash(
        _ files: [BinnedFile], protectedFolders: [String]
    ) async -> BinTrash.Outcome {
        BinTrash.moveToTrash(
            files, protectedFolders: protectedFolders,
            cardVolumes: Set(CameraCard.mounted().map(\.id))
        )
    }

    /// ⌘Z after Move to Trash. Returns what is still in the Trash.
    @concurrent
    private nonisolated static func putBack(_ moves: [TrashedFile]) async -> [TrashedFile] {
        BinTrash.putBack(moves)
    }

    // MARK: - Resuming an interrupted scan

    /// Folders a scan was part-way through when the app last stopped.
    ///
    /// Recorded when a scan starts and cleared when it ends, so what survives a
    /// quit is exactly the set nobody finished walking. A scan that is
    /// interrupted otherwise leaves no trace at all: the folder is in the
    /// project, the grid shows the part that landed, and the rest of the shoot
    /// is simply absent with nothing on screen saying why — recoverable only
    /// by someone who guesses that re-dropping the folder is the fix.
    ///
    /// Deliberately *not* driven off `LibrarySource.lastScannedAt`, which is
    /// also nil for a scan that was partial on purpose: dropping three clips
    /// out of a card registers the whole folder as a root and walks only those
    /// names, and reading that as unfinished would pull the entire card into
    /// the project on the next launch — the exact over-inclusion materialized
    /// membership exists to prevent.
    private static let inFlightScansKey = "scansInFlight"

    private static var rememberedInFlight: [URL] {
        (UserDefaults.standard.stringArray(forKey: inFlightScansKey) ?? []).map { URL(filePath: $0) }
    }

    private static func rememberInFlight(_ urls: [URL]) {
        let paths = urls.map { $0.path(percentEncoded: false) }
        var stored = UserDefaults.standard.stringArray(forKey: inFlightScansKey) ?? []
        stored.append(contentsOf: paths.filter { !stored.contains($0) })
        UserDefaults.standard.set(stored, forKey: inFlightScansKey)
    }

    private static func forgetInFlight(_ urls: [URL]) {
        let paths = Set(urls.map { $0.path(percentEncoded: false) })
        let stored = (UserDefaults.standard.stringArray(forKey: inFlightScansKey) ?? [])
            .filter { !paths.contains($0) }
        UserDefaults.standard.set(stored, forKey: inFlightScansKey)
    }

    /// Picks up where the last run stopped. Once, at launch, and only for
    /// folders that are still there — a source on an unplugged volume is
    /// offline, not unfinished, and re-walking it would find nothing anyway.
    private func resumeInterruptedScans() {
        let remembered = (UserDefaults.standard.stringArray(forKey: Self.inFlightScansKey) ?? [])
            .map { URL(filePath: $0) }
        guard !remembered.isEmpty else { return }
        Task { [weak self] in
            let reachable = await Self.reachableFolders(remembered)
            guard let self else { return }
            Self.forgetInFlight(remembered.filter { !reachable.contains($0) })
            guard !reachable.isEmpty, self.scan == nil else { return }
            self.ingest(reachable)
        }
    }

    /// `fileExists` on a sleeping share can block for seconds, so it is asked
    /// off the main actor even though there are only a handful of paths.
    @concurrent
    private nonisolated static func reachableFolders(_ urls: [URL]) async -> [URL] {
        urls.filter { FileManager.default.fileExists(atPath: $0.path(percentEncoded: false)) }
    }

    // MARK: - Duplicates

    /// The same media stored more than once.
    enum DuplicateScan {
        case scanning(hashed: Int, total: Int)
        case ready([DuplicateGroup])
        case failed(String)
    }

    private(set) var duplicates: DuplicateScan?
    private var duplicateTask: Task<Void, Never>?

    func findDuplicates() {
        guard duplicateTask == nil else { return }
        duplicates = .scanning(hashed: 0, total: 0)
        duplicateTask = Task { [weak self, coordinator = services.coordinator] in
            do {
                let groups = try await coordinator.findDuplicates { hashed, total in
                    Task { @MainActor in
                        guard case .scanning = self?.duplicates else { return }
                        self?.duplicates = .scanning(hashed: hashed, total: total)
                    }
                }
                guard let self, !Task.isCancelled else { return }
                self.duplicates = .ready(groups)
            } catch {
                guard let self, !Task.isCancelled else { return }
                self.duplicates = .failed(error.localizedDescription)
            }
            self?.duplicateTask = nil
        }
    }

    func dismissDuplicates() {
        duplicateTask?.cancel()
        duplicateTask = nil
        duplicates = nil
    }

    /// Takes the copies the user did not keep out of the library.
    ///
    /// Rows, never files. The report is a report — every file it named is
    /// still on disk afterwards, and `Show in Finder` is how somebody deletes
    /// one if that is what they want. Undoable like every other removal.
    func removeDuplicates(_ ids: [FileID]) {
        dismissDuplicates()
        guard !ids.isEmpty else { return }
        perform(.files(ids.map { AssetID($0) }))
    }

    /// Removals that can be taken back: a removed root's rows stay resident
    /// until it is, so three is plenty and a bound on the memory.
    private static let undoDepth = 3
    /// Edits and ratings: a recipe is a few kilobytes, and ⌘Z walks the same
    /// steps the History list shows (2026-11-29), so as many as it keeps.
    private static let editUndoDepth = 100

    // MARK: - Tags

    /// Every tag the library knows: the filter menu's rows and the editor's
    /// suggestions. Library-wide like albums — the grid does the
    /// intersecting.
    private(set) var allTags: [LibraryTag] = []

    /// A file's tags, for the inspector. A copy shows its file's: tags belong
    /// to the file, like album membership.
    func tags(for id: AssetID) async -> [FileTag] {
        (try? await services.library.tags(for: id.fileID)) ?? []
    }

    /// A file's tags, as they change — the inspector's editor, mirroring
    /// `noteChanges`. A copy watches its file's.
    func tagChanges(for id: AssetID) -> AsyncValueObservation<[FileTag]> {
        services.library.observeTags(for: id.fileID)
    }

    /// Sets a file's tag set to exactly these names, then hands the file to
    /// the sidecar writer — which writes nothing unless the user turned tag
    /// sidecars on, and never inside Immich's own folders.
    func setTags(_ names: [String], for id: AssetID) async throws {
        try await services.library.setTags(names, for: id.fileID)
        services.tagSidecars.schedule(for: id.fileID)
        invalidateCounts()
    }

    /// Tag counts across a multi-item selection, for the Finder-style summary
    /// inspector. Deduplicates by `fileID` so virtual copies count once.
    func tagSummary(for ids: [AssetID]) async -> [TagSummary] {
        (try? await services.library.tagSummary(for: ids.map(\.fileID))) ?? []
    }

    /// Live tag counts across a multi-item selection, updating as tags change.
    func tagSummaryChanges(for ids: [AssetID]) -> AsyncValueObservation<[TagSummary]> {
        services.library.observeTagSummary(for: ids.map(\.fileID))
    }

    /// Adds one or more tags to every item in a selection without disturbing
    /// each file's other tags, then schedules sidecar write-back for modified files.
    func addTags(_ names: [String], to ids: [AssetID]) async throws {
        let affected = try await services.library.addTags(names, to: ids.map(\.fileID))
        for fileID in affected {
            services.tagSidecars.schedule(for: fileID)
        }
        if !affected.isEmpty { invalidateCounts() }
    }

    /// Removes one tag from every item in a selection, then schedules sidecar
    /// write-back for modified files.
    func removeTag(_ name: String, from ids: [AssetID]) async throws {
        let affected = try await services.library.removeTag(name, from: ids.map(\.fileID))
        for fileID in affected {
            services.tagSidecars.schedule(for: fileID)
        }
        if !affected.isEmpty { invalidateCounts() }
    }

    // MARK: - Prefetch

    /// The grid is about to show these. While a scan is reading headers, the
    /// rows on screen are the ones whose dates have to be right first.
    func notePrefetch(_ ids: [AssetID]) {
        guard scan != nil, !ids.isEmpty else { return }
        Task { [coordinator = services.coordinator] in
            await coordinator.prioritizeMetadata(for: ids.filter { !$0.isVirtualCopy }.map(\.fileID))
        }
    }

    func isOffline(_ source: LibrarySource) -> Bool {
        source.isOffline(mountedVolumes: mountedVolumes)
    }

    // MARK: - Folder trees

    func setSourceGroup(_ path: String, expanded: Bool) {
        if expanded {
            collapsedSourceGroups.remove(path)
        } else {
            collapsedSourceGroups.insert(path)
        }
    }

    func isExpanded(_ folder: FolderScope) -> Bool {
        expandedFolders.contains(folder)
    }

    func setExpanded(_ folder: FolderScope, _ expanded: Bool) {
        // Opening a source is also the signal to read its tree: one query,
        // per source, on demand. A library of a hundred sources costs what
        // is opened — search is the only thing that reads them all.
        if expanded, folder.relativePath.isEmpty, folderTrees[folder.rootID] == nil {
            loadFolderTree(folder.rootID)
        }
        if expanded {
            expandedFolders.insert(folder)
        } else {
            expandedFolders.remove(folder)
        }
    }

    /// While the sidebar's search field is filtering, every source's tree
    /// has to be in memory — a folder that matches may be inside a source
    /// the user never opened. One query per not-yet-loaded source, off the
    /// main actor; typing more changes the filter, not the loading.
    private func loadFolderTreesForSearch() {
        for source in sources where folderTrees[source.id] == nil {
            loadFolderTree(source.id)
        }
    }

    private func loadFolderTree(_ id: RootID) {
        let filter = folderTreeFilter
        Task { [weak self, library = services.library] in
            guard let tree = try? await library.folderTree(forRoot: id, filter: filter) else { return }
            guard let self, self.folderTreeFilter == filter else { return }
            self.folderTrees[id] = tree
        }
    }

    /// The focused tab's filter, which the trees' counts follow. Tree counts
    /// are filter-aware, so they are re-read or the sidebar and the grid will
    /// disagree about the same folder. Every loaded tree, not only the
    /// expanded ones: the Folders face shows all of them.
    func setFolderTreeFilter(_ filter: GridFilter) {
        guard filter != folderTreeFilter else { return }
        folderTreeFilter = filter
        for id in folderTrees.keys { loadFolderTree(id) }
    }

    // MARK: - Sidebar state that outlives the window

    private static let expandedFoldersKey = "sidebarExpandedFolders"
    private static let collapsedSourceGroupsKey = "sidebarCollapsedSourceGroups"

    /// Library-wide facts, not project state: which disclosures were open
    /// says nothing about the project, and reopening the sidebar on the same
    /// folders is the whole point of remembering them.
    private func persistSidebarState() {
        UserDefaults.standard.set(
            expandedFolders.map(Self.storageString).sorted(),
            forKey: Self.expandedFoldersKey)
        UserDefaults.standard.set(
            collapsedSourceGroups.sorted(), forKey: Self.collapsedSourceGroupsKey)
    }

    /// Reopened from app defaults at init and project switch. Trees re-read
    /// as the sources appear, so a restored expansion does not open onto
    /// nothing — see `reopenExpandedSources`.
    private func restoreSidebarState() {
        collapsedSourceGroups = Set(
            UserDefaults.standard.stringArray(forKey: Self.collapsedSourceGroupsKey) ?? [])
        expandedFolders = Set(
            (UserDefaults.standard.stringArray(forKey: Self.expandedFoldersKey) ?? [])
                .compactMap(Self.scope(fromStorageString:)))
    }

    /// Called whenever the source list changes — first observation at
    /// launch, a project switch, a source added or dropped: what was open
    /// re-reads its tree, and expansions whose root died are dropped, which
    /// is what keeps the remembered set from growing with every folder that
    /// ever came and went.
    private func reopenExpandedSources() {
        let live = Set(sources.map(\.id))
        if !expandedFolders.allSatisfy({ live.contains($0.rootID) }) {
            expandedFolders = expandedFolders.filter { live.contains($0.rootID) }
        }
        for source in sources where sourceWasExpanded(source.id) {
            if folderTrees[source.id] == nil { loadFolderTree(source.id) }
        }
    }

    func sourceWasExpanded(_ id: RootID) -> Bool {
        expandedFolders.contains(FolderScope(rootID: id, relativePath: ""))
    }

    /// `uuid|path` — the root's UUID, then the relative path, which may
    /// itself be empty for a source's own row.
    private static func storageString(_ scope: FolderScope) -> String {
        "\(scope.rootID.rawValue.uuidString)|\(scope.relativePath)"
    }

    private static func scope(fromStorageString text: String) -> FolderScope? {
        guard let separator = text.firstIndex(of: "|"),
              let uuid = UUID(uuidString: String(text[..<separator]))
        else { return nil }
        return FolderScope(
            rootID: RootID(uuid), relativePath: String(text[text.index(after: separator)...]))
    }

    // MARK: - Mount state & cards

    private func observeCardService() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = services.cards.mountVersion
            _ = services.cards.mountedCards
            _ = services.cards.cardRoots
            _ = services.cards.ejectingCards
            _ = services.cards.logRefreshVersion
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                self.observeCardService()
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.handleCardServiceChange()
                }
            }
        }
        refreshMountedVolumes()
        onCardsChanged?()
    }

    private func observeImportSession() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = services.importSession.version
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                // Re-armed now, acted on once the write has landed: the
                // change fires before the new value is there to read.
                self.observeImportSession()
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.onImportSessionChanged?()
                }
            }
        }
    }

    /// Mount state here; what a tab shows of a card is the tab's
    /// (`WorkspaceTabModel.cardsChanged`).
    private func handleCardServiceChange() {
        refreshMountedVolumes()
        onCardsChanged?()
        if services.cards.logRefreshVersion != seenCardLogRefreshVersion {
            seenCardLogRefreshVersion = services.cards.logRefreshVersion
            refreshLogInterpretations()
        }
    }

    /// Which of *our* volumes are mounted right now. One `mountedVolumeURLs`
    /// call rather than a stat per source, and the answer is derived, never
    /// stored.
    private func refreshMountedVolumes() {
        let mountPoints = Set(
            (FileManager.default.mountedVolumeURLs(includingResourceValuesForKeys: nil, options: [])
                ?? []).map { $0.lexicalPath }
        )
        // A card is there only if that very card is. Its mount point proves
        // nothing: another card with the same name mounts at the same path.
        let liveCards = Set(mountedCards.map(\.id))
        mountedVolumes = Set(
            sources
                .filter { source in
                    source.volume.isCard
                        ? liveCards.contains(source.volume.id)
                        : mountPoints.contains(source.volume.mountPoint.lexicalPath)
                }
                .map(\.volume.id)
        )
    }

    // MARK: - Cards

    func isReading(_ card: VolumeID) -> Bool { services.cards.isReading(card) }

    /// Files on the card not yet safe in the library. Nil until it has been read.
    func newFileCount(_ card: VolumeID) -> Int? { services.cards.newFileCount(card) }

    /// The import running on this card (in any window), if one is. Ejecting waits for it.
    func isImporting(_ card: VolumeID) -> Bool {
        services.cards.isImporting(card) || (cardImport?.isRunning == true && cardImport?.cardID == card)
    }

    /// Ejects a card the way Finder's eject button does. Never forced: a card
    /// another app has open stays, and says so.
    func ejectCard(_ id: VolumeID) {
        // A clip playing from the card holds it open.
        onCardEjecting?(id)
        services.cards.ejectCard(id) { [weak self] message in
            self?.failure = message
        }
    }

    /// Cards opened before 2026-11-08 became sources of the project they were
    /// opened in, and showed as offline once ejected. They leave the project,
    /// once a session; the library keeps their files, ratings and edits.
    private func dropCardRootsFromProject(_ cards: [LibrarySource]) {
        let leaving = cards.map(\.id).filter { droppedCardRoots.insert($0).inserted }
        guard !leaving.isEmpty else { return }
        Task { [services] in
            for id in leaving { await self.project.removeRoot(id, library: services.library) }
            self.reobserve()
        }
    }

    // MARK: - Importing

    /// What the Import bar shows while a run is going, and how the last one ended.
    struct CardImportActivity {
        /// The card being copied from, which cannot be ejected meanwhile. Nil
        /// for the import session.
        var cardID: VolumeID?
        var progress = CardImporter.Progress()
        var isRunning = true
        var summary: CardImporter.Summary?
        var refusal: CardImporter.Refusal?
    }

    private var cardImporter: CardImporter {
        CardImporter(library: services.library, appDataFolders: [services.location.directory])
    }

    /// Ejects the card once a clean import from it is done, as Lightroom and
    /// Capture One offer. A run with problems never ejects: the card may be
    /// needed again.
    var ejectsAfterImport = UserDefaults.standard.bool(forKey: LibraryProjectModel.importEjectsKey) {
        didSet { saveImportSettings() }
    }

    func chooseImportDestination() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = String(localized: "Choose")
        panel.message = String(localized: "Choose where the imported photos are copied to.")
        panel.directoryURL = importDestination
        guard panel.runModal() == .OK, let url = panel.url else { return }
        importDestination = url
    }

    /// Imports `files` from the card a tab is showing.
    ///
    /// - Parameter onFinished: told once the run is over, so the tab can
    ///   clear the selection it imported if it is still on that card.
    func startCardImport(
        rootID: RootID, card: CameraCard, files: Set<FileID>,
        onFinished: (@MainActor () -> Void)? = nil
    ) {
        guard cardImport?.isRunning != true else { return }
        if importDestination == nil { chooseImportDestination() }
        guard let destination = importDestination else { return }

        var request = CardImporter.Request(
            rootID: rootID,
            cardVolumeID: card.id,
            cardURL: card.url,
            files: files,
            destination: destination,
            preset: importPreset
        )
        // Copies landing in the import session's folders would join it.
        request.sessionFolders = importSession.folderPaths
        runImport(request, cardID: card.id, onFinished: onFinished)
    }

    /// Imports `files` from the import session: the same copy, verify and
    /// carry-over as a card's, from every folder the session holds.
    func startSessionImport(files: Set<FileID>, onFinished: (@MainActor () -> Void)? = nil) {
        guard cardImport?.isRunning != true, !importSession.parts.isEmpty else { return }
        if importDestination == nil { chooseImportDestination() }
        guard let destination = importDestination else { return }
        let request = CardImporter.Request(
            session: importSession.parts, files: files, destination: destination, preset: importPreset)
        runImport(request, cardID: nil, onFinished: onFinished)
    }

    private func runImport(
        _ request: CardImporter.Request, cardID: VolumeID?, onFinished: (@MainActor () -> Void)?
    ) {
        let generation = project.generation
        cardImport = CardImportActivity(cardID: cardID)
        if let cardID { services.cards.beginImport(cardID: cardID) } else { importSession.beginImport() }
        let run = cardImporter.run(request)
        stopCardImport = run.stop
        // Here rather than at the end: the question should come while someone
        // is looking, not hours later, and not to an empty room.
        Task { await AppNotifications.shared.requestPermission() }
        Task { [services] in
            var importEnded = false
            let finishImport = {
                guard !importEnded else { return }
                importEnded = true
                if let cardID { services.cards.endImport(cardID: cardID) } else { services.importSession.endImport() }
            }
            defer { finishImport() }
            for await event in run.events {
                // The copies are safe either way. A project opened since just
                // does not take them in.
                let sameProject = self.project.generation == generation
                switch event {
                case .rootReady(let id, let url):
                    guard sameProject else { continue }
                    await self.project.addRoot(id, url: url, displayName: url.lastPathComponent)
                    self.observeSources()
                case .progress(let progress):
                    self.cardImport?.progress = progress
                case .ingested(let ids):
                    guard sameProject else { continue }
                    await self.project.addFiles(ids)
                    services.immich.linkScannedFiles()
                case .refused(let refusal):
                    self.cardImport?.refusal = refusal
                case .finished(let summary):
                    self.cardImport?.summary = summary
                    if let root = summary.rootURL {
                        // Only what a scan had not read yet. The rest of the
                        // metadata came across with the rating.
                        if !summary.needsMetadata.isEmpty {
                            self.ingestSelection(summary.needsMetadata, in: root)
                        }
                        if summary.framesCopied > 0 { services.immich.requestLibraryScan(containing: root) }
                    }
                }
            }
            self.cardImport?.isRunning = false
            self.stopCardImport = nil
            // What was selected has been dealt with, and the button should go
            // back to offering the rest — the tab's call.
            onFinished?()
            if let cardID {
                await services.cards.refreshCard(cardID)
            } else {
                await services.importSession.refresh()
            }
            finishImport()
            if let cardID, self.ejectsAfterImport, self.cardImport?.isClean == true { self.ejectCard(cardID) }
            await self.announceCardImportResult()
        }
    }

    /// A clean run says so in a system notification and leaves no bar behind.
    /// A problem also keeps the bar, until it is closed, because it has to be
    /// read and may need acting on.
    ///
    /// No notification for a run the user stopped, or one refused on the spot:
    /// they are looking at it, and the bar is already telling them.
    private func announceCardImportResult() async {
        guard let activity = cardImport, activity.refusal == nil,
              let summary = activity.summary, !summary.wasCancelled
        else { return }
        let delivered = await AppNotifications.shared.post(
            title: activity.isClean
                ? String(localized: "Import finished")
                : String(localized: "Import finished with problems"),
            body: activity.message
        )
        guard activity.isClean else { return }
        // With notifications off, the bar is the only place this can be said.
        // It reads as confirmation here, so it does not wait to be closed.
        if !delivered { try? await Task.sleep(for: .seconds(10)) }
        dismissCardImportResult()
    }

    func cancelCardImport() {
        stopCardImport?()
    }

    func dismissCardImportResult() {
        guard cardImport?.isRunning != true else { return }
        cardImport = nil
    }

    private func saveImportSettings() {
        let defaults = UserDefaults.standard
        defaults.set(importDestination?.path(percentEncoded: false), forKey: Self.importDestinationKey)
        defaults.set(importPreset.folders.rawValue, forKey: Self.importFoldersKey)
        defaults.set(importPreset.names.rawValue, forKey: Self.importNamesKey)
        defaults.set(importPreset.folderPattern, forKey: Self.importFolderPatternKey)
        defaults.set(ejectsAfterImport, forKey: Self.importEjectsKey)
    }

    private static let importDestinationKey = "cardImportDestination"
    private static let importFoldersKey = "cardImportFolders"
    private static let importNamesKey = "cardImportNames"
    private static let importFolderPatternKey = "cardImportFolderPattern"
    private static let importEjectsKey = "cardImportEjectsAfter"

    // MARK: - Viewer

    /// Where a scroll target should sit once it is reached.
    enum ScrollPlacement {
        /// The frame the viewer handed back: centred, because it is the subject.
        case centered
        /// A restored anchor: at the top, because that is where it was.
        case top
    }

    /// Written straight to the library, before any project exists — quitting
    /// without saving loses nothing, which is what makes the whole
    /// empty-canvas-first flow safe.
    func setRating(_ rating: Rating, for id: AssetID) {
        // Said later and about this one frame, so it outranks a grid key still
        // on its way: the fetch may never carry the value that key asked for.
        if ratingOverrides[id] != nil { ratingOverrides[id] = nil }
        writeRating(rating, for: [id])
    }

    /// Sets or clears a color label on the selection while keeping each item's
    /// existing star/reject rating intact.
    func setColorLabel(_ colorLabel: ColorLabel?, for ids: Set<AssetID>, contents: GridContents) {
        let assets = contents.assets(in: ids)
        var changing: [(AssetID, Rating, Rating)] = []
        for asset in assets {
            let current = ratingOverrides[asset.id] ?? asset.rating
            var updated = current
            updated.colorLabel = colorLabel
            if updated != current {
                changing.append((asset.id, current, updated))
            }
        }
        guard !changing.isEmpty else { return }
        var before: [AssetID: Rating] = [:]
        var overrides = ratingOverrides
        for (id, prev, next) in changing {
            before[id] = prev
            overrides[id] = next
        }
        ratingOverrides = overrides
        // Group writes by resulting Rating so mixed stars keep their own stars.
        let grouped = Dictionary(grouping: changing, by: { $0.2 })
        if grouped.count == 1, let only = grouped.keys.first {
            push(.ratings(RatingChange(before: before, after: only)))
        }
        for (nextRating, entries) in grouped {
            writeRating(nextRating, for: entries.map(\.0))
        }
    }

    /// Sets or clears a color label on one item (e.g. from the inspector).
    func setColorLabel(_ colorLabel: ColorLabel?, for id: AssetID, current: Rating) {
        var updated = current
        updated.colorLabel = colorLabel
        guard updated != current else { return }
        ratingOverrides[id] = updated
        writeRating(updated, for: [id])
    }

    /// A number key in the grid: one rating on everything selected in the
    /// calling tab, whose `contents` holds those items.
    ///
    /// Items already at that rating are left alone, so pressing the key again
    /// writes nothing and stays quiet, the way the viewer's pill does.
    func setRating(_ rating: Rating, for ids: Set<AssetID>, contents: GridContents) {
        let assets = contents.assets(in: ids)
        var changing: [(AssetID, Rating, Rating)] = []
        for asset in assets {
            let current = ratingOverrides[asset.id] ?? asset.rating
            var next = rating
            if next.label == nil { next.label = current.label }
            if next != current {
                changing.append((asset.id, current, next))
            }
        }
        guard !changing.isEmpty else { return }
        // One key reaches the whole selection, ⌘A included, so it has to be
        // one ⌘Z to take back.
        var before: [AssetID: Rating] = [:]
        var overrides = ratingOverrides
        for (id, prev, next) in changing {
            before[id] = prev
            overrides[id] = next
        }
        ratingOverrides = overrides
        // Once for the key press, however many tiles it reached. No sound for
        // taking a rating away, as in the viewer.
        let soundOn = UserDefaults.standard.object(forKey: AppSettings.Key.soundEffects) as? Bool ?? true
        if soundOn, rating.isRejected || rating.stars != nil { RatingChime.shared.play(for: rating) }
        let grouped = Dictionary(grouping: changing, by: { $0.2 })
        if grouped.count == 1, let only = grouped.keys.first {
            push(.ratings(RatingChange(before: before, after: only)))
        }
        for (nextRating, entries) in grouped {
            writeRating(nextRating, for: entries.map(\.0))
        }
    }

    /// Ratings the grid has been told about and the library has not yet
    /// answered with.
    ///
    /// A tile has to answer the key at once, and the answer through the
    /// library takes one whole grid fetch, which is seconds in a large library.
    private(set) var ratingOverrides: [AssetID: Rating] = [:]

    /// Writes run one at a time, in the order they were asked for. Two quick
    /// keys otherwise race to the database, and the first could land last.
    private var ratingWrite: Task<Void, Never>?

    private func writeRating(_ rating: Rating, for ids: [AssetID]) {
        Trace.note("rating stars=\(rating.stars.map(String.init) ?? "none") rejected=\(rating.isRejected) on \(ids.count) item(s)")
        let previous = ratingWrite
        ratingWrite = Task { [weak self, library = services.library] in
            await previous?.value
            do {
                try await library.setRating(rating, for: ids)
                self?.invalidateCounts()
                if let sidecars = self?.services.ratingSidecars {
                    for id in ids where !id.isVirtualCopy {
                        sidecars.schedule(for: id.fileID)
                    }
                }
            } catch {
                guard let self else { return }
                // Nothing was written, so the tiles go back to the truth, and
                // the failure says why they did.
                for id in ids where self.ratingOverrides[id] == rating { self.ratingOverrides[id] = nil }
                self.failure = error.localizedDescription
                self.ratingWriteFailed?(ids, rating)
            }
        }
    }

    /// Drops the overrides the library has caught up with, as a tab's fetch
    /// lands. Equality rather than "any fetch at all", because a fetch started
    /// before the write still carries the old rating. Only items this fetch
    /// holds are settled: another tab may still be showing the rest.
    func settleRatingOverrides(with contents: GridContents) {
        guard !ratingOverrides.isEmpty else { return }
        let waiting = ratingOverrides.filter { id, rating in
            guard let item = contents.item(id) else { return true }
            return item.rating != rating
        }
        if waiting.count != ratingOverrides.count { ratingOverrides = waiting }
    }

    // MARK: - Virtual copies

    /// Makes a virtual copy of each of these items.
    ///
    /// Nothing is written beside the media: a copy is a row in the library
    /// pointing at its file (invariant 1). A RAW+JPEG pair is copied as its
    /// RAW, the file the full view renders and the one any edit will want —
    /// the JPEG half is only the grid's fast stand-in.
    ///
    /// - Returns: the copies made, in the order of `ids` as the grid shows them.
    @discardableResult
    func makeVirtualCopies(of ids: Set<AssetID>, contents: GridContents) async -> [AssetID] {
        let sources = contents.assets(in: ids).map { asset in
            contents.pairs[asset.id]?.raw.id ?? asset.id
        }
        var made: [AssetID] = []
        do {
            for source in sources {
                if let copy = try await services.library.createVirtualCopy(of: source) {
                    made.append(copy.assetID)
                }
            }
        } catch {
            failure = error.localizedDescription
        }
        if !made.isEmpty { invalidateCounts() }
        return made
    }

    // MARK: - Copying

    /// What a copy command puts on the pasteboard.
    ///
    /// Deliberately not "copy the item": the inspector's `Copy` button already
    /// means the whole metadata panel as text, which is the right answer for a
    /// shot log and the wrong one for someone who wants a path to paste into a
    /// terminal. Two named commands rather than one that guesses.
    enum CopyField {
        case filename
        case path
    }

    /// One line per item, in grid order.
    ///
    /// Grid order rather than the selection's own: a selection is a `Set` and
    /// has none, and a list of forty filenames pasted into a message has to
    /// come out in the order the user is looking at rather than in hash order.
    static func pasteboardText(_ field: CopyField, for assets: [Asset]) -> String {
        assets.map { asset in
            switch field {
            case .filename: return asset.filename
            // Unescaped: this is going into a shell, a Finder "Go to Folder"
            // box or a message, none of which want percent encoding.
            case .path: return asset.url.path(percentEncoded: false)
            }
        }
        .joined(separator: "\n")
    }

    // MARK: - Copying the files themselves

    /// What "copy" puts on the pasteboard when it means the media and not text.
    enum CopyPayload: Hashable {
        /// The picture, as pixels. Pastes into Mail or Photoshop as an image.
        case image
        /// The file's location. Pastes into the Finder as a copy of the file.
        case file
        /// A RAW and the JPEG shot beside it, both locations.
        case bothFiles
    }

    /// A copy waiting on the user to say which of the three they meant.
    ///
    /// Only ever raised for stills, and only when there is a real choice. A
    /// clip has one answer and asking would be a dialog with one useful button.
    struct CopyQuestion: Identifiable, Hashable {
        let id = UUID()
        var assets: [Asset]
        /// True when every still in the set has a RAW behind it, which is the
        /// only case where "both files" means anything.
        var offersBothFiles: Bool
    }

    var pendingCopy: CopyQuestion?
    /// The asking tab's pairs, for answering `pendingCopy`.
    @ObservationIgnored private var pendingCopyPairs: [AssetID: AssetPair] = [:]

    /// `⌘C`, or the context menu: copy these files.
    ///
    /// Clips copy immediately. Stills raise the question, because "copy" over a
    /// photograph is genuinely ambiguous — the pixels to paste into a message,
    /// or the file to paste into a folder — and guessing wrong is a paste of
    /// the wrong kind into somebody else's inbox.
    func requestCopyFiles(for ids: Set<AssetID>, contents: GridContents) {
        let assets = contents.assets(in: ids)
        guard !assets.isEmpty else { return }
        guard assets.contains(where: { $0.kind != .video }) else {
            copyFiles(.file, for: assets, pairs: contents.pairs)
            return
        }
        pendingCopyPairs = contents.pairs.filter { pair in assets.contains { $0.id == pair.key } }
        pendingCopy = CopyQuestion(
            assets: assets,
            offersBothFiles: assets.contains { contents.pairs[$0.id] != nil }
        )
    }

    /// Answers the question, and clears it.
    func completeCopy(_ payload: CopyPayload) {
        guard let pending = pendingCopy else { return }
        pendingCopy = nil
        let pairs = pendingCopyPairs
        pendingCopyPairs = [:]
        copyFiles(payload, for: pending.assets, pairs: pairs)
    }

    func cancelCopy() {
        pendingCopy = nil
        pendingCopyPairs = [:]
    }

    /// Writes the pasteboard.
    ///
    /// **Nothing here moves, renames or duplicates a file.** `.file` and
    /// `.bothFiles` publish the original's *location*; whoever pastes does the
    /// copying, and we never open the file for writing (invariant 1). `.image`
    /// reads bytes and decodes them, which is also a read.
    ///
    /// Worth knowing rather than hiding: a file URL on the pasteboard can be
    /// pasted into the Finder with ⌘⌥V, which *moves*. That is the user
    /// relocating their own original through a location we published, is
    /// standard Mac behaviour for any app that supports copying a file, and is
    /// not something this app can or should prevent.
    private func copyFiles(_ payload: CopyPayload, for assets: [Asset], pairs: [AssetID: AssetPair]) {
        let urls: [URL]
        switch payload {
        case .image:
            copyImages(for: assets, pairs: pairs)
            return
        case .file:
            // The representative, which for a pair is the JPEG — the same thing
            // the grid tile stands for, so "copy" copies what you clicked.
            urls = assets.map(\.url)
        case .bothFiles:
            urls = assets.flatMap { asset in
                guard let pair = pairs[asset.id] else { return [asset.url] }
                return [pair.jpeg.url, pair.raw.url]
            }
        }
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.writeObjects(Self.distinct(urls).map { $0 as NSURL })
    }

    /// Pixels, decoded off the main actor.
    ///
    /// A RAW on a NAS is tens of megabytes and a demosaic besides, so this
    /// cannot run on the main thread — a copy that beachballs the window for
    /// four seconds reads as a hang, not as work.
    private func copyImages(for assets: [Asset], pairs: [AssetID: AssetPair]) {
        // For a pair, the JPEG. The user asked for exactly this: "the image
        // itself (jpg should then get used)" — decoding the RAW to hand
        // somebody a picture would be slower and no better.
        let urls = Self.distinct(assets.map { pairs[$0.id]?.jpeg.url ?? $0.url })
        Task {
            let images = await Self.decode(urls)
            guard !images.isEmpty else { return }
            let pasteboard = NSPasteboard.general
            pasteboard.clearContents()
            pasteboard.writeObjects(images)
        }
    }

    /// Each file once, in order. A virtual copy is its original's file, and
    /// a selection holding both must hand that file over once — not paste it
    /// into Finder twice as "IMG_0001 2.JPG".
    static func distinct(_ urls: [URL]) -> [URL] {
        var seen: Set<URL> = []
        return urls.filter { seen.insert($0).inserted }
    }

    @concurrent
    private nonisolated static func decode(_ urls: [URL]) async -> [NSImage] {
        urls.compactMap { NSImage(contentsOf: $0) }
    }

    func copy(_ field: CopyField, for ids: Set<AssetID>, contents: GridContents) {
        let wanted = contents.assets(in: ids)
        guard !wanted.isEmpty else { return }
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.setString(Self.pasteboardText(field, for: wanted), forType: .string)
    }

    // MARK: - Notes

    /// True while a text field somewhere in the window has the keyboard.
    ///
    /// The viewer's key map is bare letters — 0–5 to rate, `x`/`u`, `j`/`k`/`l`,
    /// `m`, `i`, `z`, space — so typing the word "backlit" into a note would
    /// otherwise rate the frame, mute it and toggle this very panel shut
    /// underneath the caret. Anything that acts on a bare keypress has to
    /// consult this first.
    ///
    /// It lives on the library model rather than the viewer's because the
    /// inspector is mounted twice — once beside the grid, once over the
    /// viewer — and it is the same panel and the same editor in both. A flag on
    /// either screen's own model would be the wrong one half the time.
    var isEditingText = false

    /// The note on one file, or nil. A local query; the inspector reads it
    /// while it is loading everything else.
    func note(for id: AssetID) async -> FileNote? {
        try? await services.library.note(for: id)
    }

    /// Files that have a note, for the grid's badge.
    ///
    /// One set for the whole library rather than a flag on `Asset`: notes are
    /// written far more often than the grid re-queries, so hanging this off the
    /// item snapshot would mean a badge that only appeared after a re-sort —
    /// which is exactly the staleness the inspector just stopped having.
    private(set) var notedIDs: Set<AssetID> = []

    // MARK: - Edits

    /// Every edited version and its recipe hash, from the library.
    private(set) var editedAssets: [AssetID: String] = [:]

    /// The half of a pair whose edit its tile draws: the RAW's, else the
    /// JPEG's, else nil for an unedited pair. The viewer opens on it and the
    /// grid's Edit panel edits it, so all three agree on which edit is "the"
    /// edit. The same order as `WorkspaceTabModel.updateGridEdits`.
    func editedSide(of pair: AssetPair) -> ViewerModel.PairSide? {
        if editedAssets[pair.raw.id] != nil { return .raw }
        if editedAssets[pair.jpeg.id] != nil { return .jpeg }
        return nil
    }

    private func observeEdits() {
        editObservation?.cancel()
        editObservation = Task { [weak self, library = services.library] in
            do {
                for try await edited in library.observeEditedAssets() {
                    guard let self else { return }
                    self.editedAssets = edited
                    self.onEditedAssetsChanged?()
                }
            } catch {
                // As for notes: the tiles stay right, only unedited-looking.
            }
        }
    }

    private func observeNotes() {
        noteObservation?.cancel()
        noteObservation = Task { [weak self, library = services.library] in
            do {
                for try await ids in library.observeAssetsWithNotes() {
                    guard let self else { return }
                    self.notedIDs = ids
                }
            } catch {
                // A badge nobody can draw is not worth a failure banner over
                // the grid; everything else on the tile is still right.
            }
        }
    }

    /// The note on one file, and every later version of it.
    ///
    /// The inspector's editor and the viewer's `t` popover write the same row,
    /// so whichever is not being typed into has to hear about it. Handed
    /// straight through rather than mirrored into model state: exactly one view
    /// shows a note at a time, and a published property here would be a cache
    /// with no second reader.
    func noteChanges(for id: AssetID) -> AsyncValueObservation<FileNote?> {
        services.library.observeNote(for: id)
    }

    /// Written straight to the library, like a rating and for the same reason:
    /// a note is the one thing here that cannot be recomputed from the file, so
    /// it must not depend on the user having saved a project.
    ///
    /// Fire and forget deliberately — the editor autosaves as the user types
    /// and must never block a keystroke on a disk write.
    func setNote(_ body: String?, for id: AssetID) {
        Task { [library = services.library] in
            try? await library.setNote(body, for: id)
        }
    }

    // MARK: - Ingest

    /// File ▸ Add in Place… / Add to Import Session…, the toolbar's + and the
    /// empty grid: the Open panel, with the two ways to add as a switch in it.
    func chooseMedia(_ mode: AddMode) {
        guard let chosen = AddMediaPanel.run(mode: mode) else { return }
        add(chosen.urls, mode: chosen.mode)
    }

    /// Adds photos and folders, files and folders alike.
    ///
    /// - `.inPlace`: they join the library where they are, as a source of
    ///   this project — nothing is copied.
    /// - `.importSession`: they join the import session, browsed like a card
    ///   until an import copies them into the library. The tab named, or the
    ///   focused one, turns to the session so the drop is seen landing.
    func add(_ urls: [URL], mode: AddMode, revealIn tab: WorkspaceTabModel? = nil) {
        let files = urls.filter(\.isFileURL)
        guard !files.isEmpty else { return }
        switch mode {
        case .inPlace:
            ingest(files)
        case .importSession:
            Task { [weak self] in
                guard let self else { return }
                let outcome = await self.importSession.add(files)
                if outcome.added == 0, outcome.alreadyIn > 0 {
                    self.reportNotice(String(localized: "Already in the import session."))
                }
                guard self.importSession.isActive else { return }
                if let tab { tab.select([.importSession]) } else { self.onRevealImportSession?() }
            }
        }
    }

    /// Returns immediately; scanning is a cancellable background job.
    /// A scan that read metadata may have stored log detections underneath the
    /// display path — Pass B carries one on `FileMetadata`, and it goes to the
    /// same table the app's own detection writes to.
    ///
    /// Two caches have to hear about it, and neither can notice on its own: the
    /// service's record of which files it found nothing for, and the decoded
    /// tiles, which are keyed by file rather than by interpretation. Videos
    /// only, and once per scan — a re-read of the local store and a decode,
    /// against a scan that just walked the whole volume.
    private func refreshLogInterpretations() {
        onLogInterpretationsChanged?()
        Task { [services] in await services.logCorrections.forgetAbsences() }
    }

    func ingest(_ urls: [URL]) {
        let folders = urls.filter { $0.isFileURL }
        guard !folders.isEmpty else { return }
        // Said before the scan, not after it: a read-only project takes no
        // members, and a scan that counts thousands of files into an empty
        // grid explains nothing.
        guard !project.isReadOnly else {
            failure = String(localized: "This project is open elsewhere and is read only here. Nothing was added.")
            return
        }

        // Harmless when redundant, and the right shape for the day a sandboxed
        // build or a resolved bookmark needs it.
        for url in folders { _ = url.startAccessingSecurityScopedResource() }

        runScan(remembering: folders) { coordinator in await coordinator.ingest(folders) }
    }

    /// Exactly these files of one folder, by path relative to it.
    ///
    /// For another Immich user's photos the account can see. Not remembered
    /// as an interrupted scan: resuming one walks the whole folder, and this
    /// folder is someone else's.
    func ingestSelection(_ names: Set<String>, in folder: URL) {
        guard !names.isEmpty else { return }
        runScan(remembering: []) { coordinator in await coordinator.ingest(selection: names, in: folder) }
    }

    private func runScan(
        remembering folders: [URL],
        events: @escaping @Sendable (ScanCoordinator) async -> AsyncStream<ScanCoordinator.Event>
    ) {
        scan = ScanActivity(progress: .init(), isFinished: false)
        // Before a single byte is read, so a quit at any point after this
        // leaves the folder recorded as unfinished.
        Self.rememberInFlight(folders)
        let previous = scanTask
        // The project this scan is feeding. Opening another one mid-scan
        // cancels the scan, but events already in flight must not land in the
        // project that replaced it.
        let generation = project.generation
        scanTask = Task { [weak self, coordinator = services.coordinator] in
            // Serialised rather than concurrent: two scans of the same volume
            // would share its queue anyway, and one progress bar can only tell
            // one story.
            await previous?.value
            guard !Task.isCancelled, let activity = self?.services.activity else { return }
            let run = activity.begin(onCancel: { [weak self] in self?.cancelScan() })
            // The loop below leaves early when the project changes under it.
            defer { activity.end(run) }

            for await event in await events(coordinator) {
                guard let self else { return }
                guard self.project.generation == generation else { return }
                switch event {
                case .rootRegistered(let id, let url):
                    self.scanningRoots.insert(id)
                    activity.registered(url, in: run)
                    // Before its files reach the grid: an Immich folder shows
                    // only what Immich shows, from its first batch on.
                    await self.services.immich.classifyRoot(id, url: url)
                    // Recorded as the scan starts, not when it ends: a scan the
                    // user cancels still leaves the folder in the project, and
                    // the alternative is a source row that vanishes because
                    // they changed their mind halfway.
                    await self.project.addRoot(
                        id, url: url, displayName: url.lastPathComponent
                    )
                case .rootFinished(let id):
                    self.scanningRoots.remove(id)
                    // A tree read mid-scan holds what had been found by then.
                    if self.folderTrees[id] != nil { self.loadFolderTree(id) }
                case .reconciled(let report):
                    // `lastScannedAt` is stamped by `reconcile` itself, past
                    // both its guards — which is stricter than stamping here
                    // would be. A walk that *ended* is not a walk that reached
                    // everything, and only the strict reading answers "when did
                    // we last see all of this?".
                    self.lastReconciliation = report
                case .progress(let progress):
                    activity.update(progress, in: run)
                    self.scan = ScanActivity(
                        progress: progress,
                        isFinished: false,
                        failures: self.scan?.failures ?? []
                    )
                case .ingested(let ids):
                    // What this scan actually found, which is the only correct
                    // definition of what the project now contains.
                    await self.project.addFiles(ids)
                    self.services.immich.linkScannedFiles()
                case .issue(let issue):
                    activity.record(issue, in: run)
                case .failed(let failure):
                    activity.record(failure, in: run)
                    self.scan?.failures.append(failure)
                case .finished(let progress):
                    activity.end(run, progress: progress)
                    self.scan = ScanActivity(
                        progress: progress,
                        isFinished: true,
                        failures: self.scan?.failures ?? []
                    )
                    // Membership was accumulated batch by batch from
                    // `.ingested`; this only re-aims the observations at the
                    // universe that grew underneath them.
                    self.reobserve()
                    self.services.immich.linkScannedFiles(force: true)
                    if progress.metadataRead > 0 { self.refreshLogInterpretations() }
                }
            }

            // Cancelled scans never see `.finished`.
            activity.end(run)
            guard let self else { return }
            // The walk is over — finished, or cancelled by the user, and either
            // way nobody is waiting for it to be picked up again.
            Self.forgetInFlight(folders)
            self.scanningRoots.removeAll()
            try? await Task.sleep(for: .seconds(3))
            // A finished scan tidies itself away; a failed one does not, because
            // the empty grid it left behind has no other explanation — and
            // neither does one that skipped files, whose count is the way in
            // to the Activity window that says which.
            if let scan = self.scan, scan.isFinished, scan.failures.isEmpty,
               scan.progress.skipped == 0, scan.progress.incomplete == 0 {
                self.scan = nil
            }
        }
    }

    // MARK: - Projects

    /// Takes a folder out of *this project*, leaving the library alone.
    ///
    /// The distinction matters more now than it did an hour ago: the library is
    /// shared across every project, so `Remove from Library` on a source would
    /// take those files out of every other project too. This is the one people
    /// mean almost always.
    func removeSourceFromProject(_ source: LibrarySource) {
        guard !project.isReadOnly else {
            failure = String(localized: "This project is open elsewhere and is read only here. Nothing was removed.")
            return
        }
        Task { [services] in
            await self.project.removeRoot(source.id, library: services.library)
            self.reobserve()
        }
    }

    /// Points a folder the library knows at where it is now.
    ///
    /// For a share that moved — mounted over SMB at `/Volumes/share` once and
    /// over NFS under the home folder now. Without this, every file under the
    /// old path stayed in the grid with no way to load it: each thumbnail and
    /// each full view failed in milliseconds, forever, and the only remedy was
    /// removing the folder and losing its ratings, notes and dates with it.
    /// Relinking keeps every file's identity, and so all of that.
    /// Whether `Rescan Folder` applies to this source. Absent, not greyed, on
    /// another Immich user's folder: walking it whole would read files the
    /// account was never shown (their photos come in file by file).
    func canOfferRescan(_ source: LibrarySource) -> Bool {
        !services.immich.foreignSourceRootIDs.contains(source.id)
    }

    /// Whether it can run right now: the volume is there, the folder is not
    /// already being walked, and the project takes new files.
    func canRescan(_ source: LibrarySource) -> Bool {
        !isOffline(source) && !scanningRoots.contains(source.id) && !project.isReadOnly
    }

    /// Walks a source again for files added, changed or removed outside the
    /// app — the manual answer to there being no folder watcher (FSEvents does
    /// not reach SMB, and polling a NAS tree costs a round trip per folder).
    ///
    /// The same scan as adding the folder: the root keeps its identity, files
    /// already known cost a listing entry and nothing more, new ones get Pass B
    /// and thumbnails, and reconciliation marks what is gone as missing.
    func rescanSource(_ source: LibrarySource) {
        guard canOfferRescan(source), canRescan(source) else { return }
        ingest([source.url])
    }

    func relinkSource(_ source: LibrarySource) {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = String(localized: "Relink")
        panel.message = String(localized: "Where is “\(source.displayName)” now?")
        guard panel.runModal() == .OK, let url = panel.url else { return }

        let oldPath = source.url.path(percentEncoded: false)
        Task { [services] in
            guard let traits = await Self.probeVolume(url) else {
                self.failure = String(localized: "That folder’s volume could not be read.")
                return
            }
            do {
                try await services.library.relinkRoot(
                    source.id, to: url.path(percentEncoded: false), on: traits
                )
            } catch RelinkError.locationTaken {
                self.failure = String(localized: "That folder is already in the library as another source.")
                return
            } catch {
                self.failure = error.localizedDescription
                return
            }
            // An Immich mapping into the old place would keep every preview
            // pointing at a path that is not there.
            await services.immich.followMovedFolder(from: oldPath, to: url.path(percentEncoded: false))
            self.reobserve()
            // A rescan at the new place: the same root by location, so every
            // file matches its row, picks up what changed, and the project
            // records the new path.
            self.ingest([url])
        }
    }

    @concurrent
    private nonisolated static func probeVolume(_ url: URL) async -> VolumeTraits? {
        VolumeProbe.traits(for: url)
    }

    /// Opens a project by path: a drop, the Open panel, an entry of the old
    /// recent list. No history row is known here, so a missing file offers
    /// no Locate…; an old-list entry gets the dialog with Remove from List.
    func openProject(_ url: URL) async {
        // Before anything else: a project that is not there must leave the
        // current one exactly as it was — its scan, its undo, its window.
        if let missing = await project.absence(of: url) {
            if project.legacyRecents.contains(url) {
                pendingMissingProject = MissingProject(failure: missing, entry: nil, legacyURL: url)
            } else {
                project.report(missing)
            }
            return
        }
        await switchProject(to: url)
    }

    /// Opens a remembered project: Open Recent and the sidebar switcher.
    /// A failure can then offer Locate… for that row. A failed open leaves
    /// the row in place: it is removed or relocated on the user's say-so,
    /// never on its own.
    func openProject(_ entry: ProjectHistoryEntry) async {
        let url = URL(filePath: entry.path)
        if let missing = await project.absence(of: url) {
            pendingMissingProject = MissingProject(failure: missing, entry: entry, legacyURL: nil)
            return
        }
        await switchProject(to: url)
        // Opening is how the id is read, so a different project at the path
        // is open before it is known. It stays open (the user chose that
        // path) and is recorded as itself; the row is never rebound to it.
        guard let document = project.document else { return }
        if ProjectLocate.match(found: document.projectID, expected: entry.id) != .same {
            project.report(.anotherProjectAtPath(entry))
        }
    }

    private func switchProject(to url: URL) async {
        // A scan feeding the old project must not go on feeding the new one.
        cancelScan()
        onProjectWillSwitch?()
        let generation = project.generation
        await project.open(url)
        // `open` refused — the file went between the caller's check and its
        // own — and the current project is still installed: nothing to reset.
        // A failed open (document nil) does reset, so the window is not left
        // showing a project that is no longer open.
        guard project.generation != generation || project.document == nil else { return }
        switchedProject()
    }

    // MARK: - Missing projects

    /// A remembered project whose file is not there, and the list it is in.
    struct MissingProject: Equatable {
        var failure: ProjectOpenFailure
        /// The history row; nil for an entry of the old recent list, which
        /// has no id to check a located file against and so no Locate….
        var entry: ProjectHistoryEntry?
        var legacyURL: URL?
    }

    /// The missing-project dialog's subject, while it is up.
    private(set) var pendingMissingProject: MissingProject?

    func cancelMissingProject() {
        pendingMissingProject = nil
    }

    /// Remove from List: the row only. Nothing on disk.
    func removeMissingProjectFromList(_ missing: MissingProject) {
        pendingMissingProject = nil
        if let entry = missing.entry {
            Task { await project.forget(entry) }
        } else if let url = missing.legacyURL {
            project.forgetLegacy(url)
        }
    }

    /// The history row the failure banner's Locate… acts on, if any: a
    /// project missing at launch (looked up by path, since launch knows only
    /// `lastProjectPath`), or a row whose path now holds another project.
    var failureLocateEntry: ProjectHistoryEntry? {
        guard failure == nil, let reason = project.openFailure else { return nil }
        switch reason {
        case let .notFound(url), let .volumeUnmounted(url, _):
            let path = url.path(percentEncoded: false)
            return project.history.first { $0.path == path }
        case let .anotherProjectAtPath(entry), let .locatedAnotherProject(entry):
            return project.history.first { $0.id == entry.id }
        case .unreadable:
            return nil
        }
    }

    /// Locate…: the user points at the file, and it is opened. Only a file
    /// carrying the row's own id moves the row; anything else opens as
    /// itself and the row stays where it was.
    func locateProject(for entry: ProjectHistoryEntry) {
        pendingMissingProject = nil
        // Next turn of the run loop: from a dialog button, the dialog is
        // still on its way out when the action runs.
        Task { @MainActor [weak self] in
            guard let self else { return }
            let panel = NSOpenPanel()
            panel.allowedContentTypes = [.mirumeProject]
            panel.allowsMultipleSelection = false
            panel.message = String(localized: "Where is “\(entry.displayName)” now?")
            guard panel.runModal() == .OK, let url = panel.url else { return }
            await self.openLocated(url, for: entry)
        }
    }

    private func openLocated(_ url: URL, for entry: ProjectHistoryEntry) async {
        project.clearFailure()
        await switchProject(to: url)
        guard let document = project.document else { return }
        switch ProjectLocate.match(found: document.projectID, expected: entry.id) {
        case .same:
            // `open` has already recorded it under this id at this path;
            // this says so explicitly, and is what a failed record leaves.
            await project.relocate(entry, to: url)
        case .different, .unverifiable:
            project.report(.locatedAnotherProject(entry))
        }
    }

    func newProject(at url: URL) async {
        cancelScan()
        onProjectWillSwitch?()
        let generation = project.generation
        await project.create(at: url)
        guard project.generation != generation || project.document == nil else { return }
        switchedProject()
    }

    /// A copy and a reopen; the scan, if one is running, is still this
    /// project's and keeps feeding it.
    func saveProject(as url: URL) async {
        await project.saveAs(url)
        reobserve()
    }

    private func switchedProject() {
        undoStack.removeAll()
        redoStack.removeAll()
        editHistory.removeAll()
        // The open disclosures are library facts, not project facts: they
        // come back from app defaults, and their trees re-read as the new
        // project's sources appear (see `reopenExpandedSources`).
        restoreSidebarState()
        folderTrees.removeAll()
        // The folder search belongs to the project's tree.
        sidebarSearch = ""
        observedMembershipScope = project.membershipScope
        observeSources()
        noteGridDataChanged()
        // The workspace replaces its tabs with the new project's.
        onProjectDidSwitch?()
    }

    func dismissScanBanner() {
        scan = nil
    }

    func cancelScan() {
        Self.forgetInFlight(Self.rememberedInFlight)
        scanTask?.cancel()
        scanTask = nil
        scan = nil
        scanningRoots.removeAll()
    }
}

// MARK: - Removing

/// Taking things out of the library.
///
/// "Remove" here can only ever mean our own records — the app never deletes,
/// moves or renames a file (invariant 1), and the copy says so at every step:
/// `Remove from Library`, never `Delete`. The folder stays where it is and
/// dropping it back in re-adds it.
///
/// What a removal really costs is the work the library did *about* those files:
/// ratings, capture dates read in Pass B, per-clip log decisions. That is not
/// recoverable by re-adding the folder, which is why this asks first.
extension LibraryProjectModel {

    /// What a pending removal would take. Held on the model rather than in a
    /// view so the confirmation survives the grid re-rendering underneath it.
    enum RemovalTarget: Equatable, Identifiable {
        case files([AssetID])
        case source(RootID, name: String)

        var id: String {
            switch self {
            case let .files(ids): return "files-\(ids.count)-\(ids.first?.description ?? "")"
            case let .source(root, _): return "source-\(root.rawValue.uuidString)"
            }
        }

        var count: Int {
            switch self {
            case let .files(ids): return ids.count
            case .source: return 1
            }
        }
    }

    /// The one thing a viewer *can* offer for "do something to this file":
    /// hand it to Finder and get out of the way.
    func revealInFinder(_ ids: Set<AssetID>, contents: GridContents) {
        let urls = Self.distinct(contents.assets(in: ids).map(\.url))
        guard !urls.isEmpty else { return }
        NSWorkspace.shared.activateFileViewerSelecting(urls)
    }

    func requestRemove(ids: Set<AssetID>) {
        guard !ids.isEmpty else { return }
        // Snapshotted now: the grid keeps updating behind the dialog, and a
        // removal that re-read the selection on confirm could act on a
        // different set than the one the user was shown a count for.
        pendingRemoval = .files(Array(ids))
    }

    func requestRemove(_ source: LibrarySource) {
        pendingRemoval = .source(source.id, name: source.displayName)
    }

    func cancelRemoval() {
        pendingRemoval = nil
    }

    func confirmRemoval() {
        guard let target = pendingRemoval else { return }
        pendingRemoval = nil
        perform(target)
    }

    /// One removal, and everything needed to put it back.
    struct UndoableRemoval: Identifiable {
        let id = UUID()
        let records: RemovedRecords
        let target: RemovalTarget

        /// What the menu item says, so the user knows which removal ⌘Z is
        /// about to take back — "Undo Remove" alone is not an answer when two
        /// removals happened a second apart.
        var actionName: String {
            switch target {
            case let .source(_, name): return String(localized: "Remove “\(name)”")
            case let .files(ids) where ids.count == 1: return String(localized: "Remove Item")
            case let .files(ids): return String(localized: "Remove \(ids.count) Items")
            }
        }
    }

    /// An edit to one or more versions: every recipe before and after, so
    /// undo and redo are exact for a slider drag, a reset or a paste onto
    /// fifty photos alike. Nil means unedited.
    struct EditChange {
        let name: String
        let before: [AssetID: EditRecipe?]
        let after: [AssetID: EditRecipe?]
        /// The History row's second line: the section a named control
        /// belongs to ("Exposure" for "Contrast +12").
        var detail: String? = nil
    }

    /// A rating key in the grid, for ⌘Z: what each tile had, and what it got.
    struct RatingChange {
        let before: [AssetID: Rating]
        let after: Rating
    }

    enum UndoEntry {
        case removal(UndoableRemoval)
        case edit(EditChange)
        case ratings(RatingChange)
        case bin(BinMove)
        case trash(TrashMove)

        var actionName: String {
            switch self {
            case .removal(let removal): removal.actionName
            case .edit(let change): change.name
            case .ratings: String(localized: "Rating")
            case .bin: String(localized: "Move to Bin")
            case .trash: String(localized: "Move to Trash")
            }
        }
    }

    var canUndo: Bool { !undoStack.isEmpty }
    var canRedo: Bool { !redoStack.isEmpty }
    var undoActionName: String? { undoStack.last?.actionName }
    var redoActionName: String? { redoStack.last?.actionName }

    /// Records an edit the develop model has already applied. A click in the
    /// History list is undoable but no step of its own (`recordsHistory`).
    func registerEdit(_ change: EditChange, recordsHistory: Bool = true) {
        if recordsHistory {
            editHistory.record(name: change.name, detail: change.detail, before: change.before,
                               after: change.after, startName: Self.historyStartName)
        }
        push(.edit(change))
    }

    /// A click in the History list: the cursor goes there. The recipe is the
    /// develop model's to put on screen.
    func moveEditHistory(_ asset: AssetID, to index: Int) {
        editHistory.move(asset, to: index)
    }

    /// The first entry of a version's history: what it looked like before
    /// this session changed it.
    private static func historyStartName(_ recipe: EditRecipe?) -> String {
        (recipe ?? EditRecipe()).isIdentity
            ? String(localized: "Original", comment: "History: the unedited picture")
            : String(localized: "Session Start", comment: "History: the edit as it was before this session")
    }

    /// Undo and redo of a rating key: each tile to the rating named for it,
    /// shown at once and written in as few writes as there are ratings.
    private func applyRatings(_ ratings: [AssetID: Rating]) {
        var groups: [(rating: Rating, ids: [AssetID])] = []
        var overrides = ratingOverrides
        for (id, rating) in ratings {
            overrides[id] = rating
            if let index = groups.firstIndex(where: { $0.rating == rating }) {
                groups[index].ids.append(id)
            } else {
                groups.append((rating, [id]))
            }
        }
        ratingOverrides = overrides
        for group in groups { writeRating(group.rating, for: group.ids) }
    }

    private func push(_ entry: UndoEntry) {
        undoStack.append(entry)
        // Each kind has its own allowance. Three slider drags must not push
        // out the Move to Trash before them: its entry is the way back.
        func isEdit(_ entry: UndoEntry) -> Bool {
            switch entry {
            case .edit, .ratings: true
            case .removal, .bin, .trash: false
            }
        }
        let kind = isEdit(entry)
        if undoStack.count(where: { isEdit($0) == kind }) > (kind ? Self.editUndoDepth : Self.undoDepth),
           let oldest = undoStack.firstIndex(where: { isEdit($0) == kind }) {
            undoStack.remove(at: oldest)
        }
        // A new action forks history: what was undone is gone.
        redoStack.removeAll()
    }

    /// Takes back the most recent removal or edit. A removal puts back rows,
    /// ratings, dates and log decisions together; the database decides what
    /// is still restorable, see `LibraryDatabase.restore(_:)`.
    func undo() {
        guard let entry = undoStack.popLast() else { return }
        switch entry {
        case .edit(let change):
            if let ownerID = activeEditOwnerID?() {
                let locked = services.editLeases.lockedAssets(in: Array(change.before.keys), excluding: ownerID)
                if let holder = locked.values.first {
                    undoStack.append(entry)
                    NSSound.beep()
                    failure = String(localized: "Can’t undo — this photo is currently being edited in “\(holder.ownerTitle)”.")
                    return
                }
            }
            applyRecipes?(change.before)
            editHistory.follow(change.before, preferring: .back)
            redoStack.append(entry)
        case .ratings(let change):
            applyRatings(change.before)
            redoStack.append(entry)
        case .removal(let removal):
            // Removals are not redone: removing again is one keypress, and a
            // redo that deletes is the wrong kind of surprise.
            Task { [services] in
                do {
                    try await services.library.restore(removal.records)
                    self.invalidateCounts()
                } catch {
                    // Back on the stack: a restore that failed is still
                    // undoable, and silently dropping it would lose the only
                    // copy of those rows that exists anywhere.
                    self.undoStack.append(entry)
                    self.failure = error.localizedDescription
                }
            }
        case .bin(let move):
            Task { [services] in
                do {
                    try await services.library.restoreFromBin(move.local)
                    try await services.library.restoreVirtualCopiesFromBin(move.copies)
                    if !move.immich.isEmpty { await services.trash.restore(move.immich) }
                    self.invalidateCounts()
                } catch {
                    self.undoStack.append(entry)
                    self.failure = error.localizedDescription
                }
            }
        case .trash(let move):
            Task { [services] in
                let failed = await Self.putBack(move.moves)
                do {
                    // The rows come back in the bin, where the files were.
                    try await services.library.restore(move.records)
                    self.invalidateCounts()
                } catch {
                    // Back on the stack, as a removal is: these are the only
                    // copy of the rows. The files already put back are left
                    // out, or a second try would count them as in the way.
                    self.undoStack.append(.trash(TrashMove(moves: failed, records: move.records)))
                    self.failure = error.localizedDescription
                    return
                }
                if !failed.isEmpty {
                    self.failure = String(localized: "\(failed.count) files could not be put back from the Trash. They are still there.")
                }
            }
        }
    }

    func redo() {
        guard let entry = redoStack.popLast() else { return }
        switch entry {
        case .edit(let change):
            if let ownerID = activeEditOwnerID?() {
                let locked = services.editLeases.lockedAssets(in: Array(change.after.keys), excluding: ownerID)
                if let holder = locked.values.first {
                    redoStack.append(entry)
                    NSSound.beep()
                    failure = String(localized: "Can’t redo — this photo is currently being edited in “\(holder.ownerTitle)”.")
                    return
                }
            }
            applyRecipes?(change.after)
            editHistory.follow(change.after, preferring: .forward)
        case .ratings(let change): applyRatings(change.before.mapValues { _ in change.after })
        case .removal, .bin, .trash: return
        }
        undoStack.append(entry)
    }

    private func perform(_ target: RemovalTarget) {
        Task { [services] in
            do {
                let records: RemovedRecords
                switch target {
                case let .files(ids):
                    // A virtual copy goes on its own; an original takes its
                    // file — and with it every copy of that file — out of the
                    // library. Copies first, so one undo entry restores the
                    // files before the copies that hang off them.
                    let files = ids.filter { !$0.isVirtualCopy }.map(\.fileID)
                    let leaving = Set(files)
                    let copies = ids.compactMap { id in
                        leaving.contains(id.fileID) ? nil : id.copyID
                    }
                    let removedCopies = try await services.library.removeVirtualCopies(copies)
                    records = try await services.library.removeFiles(files)
                        .appending(removedCopies)
                case let .source(root, _):
                    records = try await services.library.removeRoot(root)
                    // The row is gone, and so is every disclosure under it —
                    // the trim is what keeps the remembered set from growing
                    // with every folder that ever came and went.
                    self.expandedFolders = self.expandedFolders.filter { $0.rootID != root }
                    self.folderTrees[root] = nil
                }

                // Thumbnails are deliberately *not* discarded here. They are
                // keyed by file id, the ids come back unchanged on undo, and
                // the cache is self-evicting by design — so keeping them makes
                // an undo repaint instantly instead of re-rendering a card's
                // worth of tiles over a NAS. The LRU reclaims them if the
                // removal is never taken back.
                //
                // The grid and sidebar need no telling at all: both are live
                // observations of the tables that just changed.
                self.onAssetsLeft?(Set(records.fileIDs), Set(records.copyIDs))
                self.push(.removal(UndoableRemoval(records: records, target: target)))
                self.invalidateCounts()
            } catch {
                self.failure = error.localizedDescription
            }
        }
    }
}

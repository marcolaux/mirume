import AppKit
import MirumeCore
import MirumeDB
import MirumeDevelop

/// Diagnostic trace for the grid's scroll anchoring, off unless asked for.
///
/// Four rounds of this bug have been chased with harnesses that mirror this
/// logic rather than run it, and each time the harness held position while the
/// user did not. This records what the real controller actually does, in the
/// real window, so the next round starts from data instead of a hypothesis.
///
/// Enable:  defaults write wtf.laux.Mirume MirumeLogScrollAnchor -bool YES
/// Disable: defaults delete wtf.laux.Mirume MirumeLogScrollAnchor
/// Writes to ~/Library/Logs/Mirume-anchor.log
///
/// **Capital I.** `defaults` domains are case-sensitive and the bundle id is
/// `wtf.laux.Mirume`; a lowercase domain writes somewhere nothing reads,
/// so the command succeeds, the app runs, and the log is simply never created.
/// An empty trace then reads as "no events happened" rather than "the trace was
/// never on", which is the most expensive way for a diagnostic to fail.
///
/// **Set it before launching.** This is a `static let`, sampled once on first
/// use, so flipping the key under a running app changes nothing.
enum AnchorLog {
    nonisolated static let isEnabled =
        UserDefaults.standard.bool(forKey: "MirumeLogScrollAnchor")

    private static let url = BuildFlavor.logFile("anchor")

    static func note(_ message: @autoclosure () -> String) {
        guard isEnabled else { return }
        let line = String(format: "%.3f  %@\n", Date().timeIntervalSince1970, message())
        guard let data = line.data(using: .utf8) else { return }
        if let handle = try? FileHandle(forWritingTo: url) {
            defer { try? handle.close() }
            _ = try? handle.seekToEnd()
            try? handle.write(contentsOf: data)
        } else {
            try? data.write(to: url)
        }
    }
}

/// The grid controller's view: a plain holder for the scroll view. A size
/// change asks for a layout pass, where the controller decides whether the
/// scroll view follows (see `AssetGridController.setCovered`).
private final class GridContainerView: NSView {
    override func setFrameSize(_ newSize: NSSize) {
        // On 2026-10-13 the anchor log showed the grid sized to transient
        // widths (371, then 71, then the real one) on every live-resize tick,
        // a full column refit each, and later builds did not reproduce it.
        // If it returns, this records who does it: only with the anchor log
        // on, only mid-resize (launch sizes the grid narrow legitimately), a
        // few times per launch.
        if AnchorLog.isEnabled, inLiveResize, newSize.width < 500, Self.narrowCaptures < 6 {
            Self.narrowCaptures += 1
            AnchorLog.note("narrow setFrameSize \(Int(newSize.width))x\(Int(newSize.height)) from \(Int(frame.width)):\n"
                + Thread.callStackSymbols.prefix(48).joined(separator: "\n"))
        }
        super.setFrameSize(newSize)
        needsLayout = true
    }
    private static var narrowCaptures = 0
}

/// Where each tab's grid stood, for the controller made when the tab is
/// selected again: switching tabs takes one grid down and builds another.
@MainActor
final class GridPlaceStore {
    struct Entry {
        /// What the tab showed then. A place recorded in one scope means
        /// nothing in another.
        var rows: Set<SidebarRow>
        var anchor: AssetGridController.PlaceAnchor
    }

    private var entries: [TabID: Entry] = [:]

    func anchor(for tab: TabID, showing rows: Set<SidebarRow>) -> AssetGridController.PlaceAnchor? {
        guard let entry = entries[tab], entry.rows == rows else { return nil }
        return entry.anchor
    }

    func record(_ anchor: AssetGridController.PlaceAnchor, for tab: TabID, showing rows: Set<SidebarRow>) {
        entries[tab] = Entry(rows: rows, anchor: anchor)
    }
}

@MainActor
final class AssetGridController: NSViewController, NSUserInterfaceValidations {
    private let provider: ThumbnailProvider
    /// The tab this grid belongs to: what it asks the thumbnail provider for
    /// is asked, and withdrawn, under the tab's name.
    private let ownerID: TabID
    private let scrollView = NSScrollView()
    private let collectionView = ContextMenuCollectionView()

    /// What the grid shows, built off the main actor by the model. The
    /// collection view's data source answers straight out of it.
    private var contents = GridContents.empty
    private let layout = UniformGridLayout()
    /// The model's version of `contents`. Compared instead of the arrays.
    private var itemsVersion = -1
    private var cellWidth: Double = 180
    /// Index paths handed to `prefetchItemsAt`, resolved to ids *then*. A
    /// cancel arriving after a reload names paths that now hold other
    /// items, and resolving it live withdrew the wrong tokens — leaving the
    /// read the cancel was for running.
    private var prefetched: [IndexPath: AssetID] = [:]
    /// The selection the model says should be showing. Applied to the
    /// collection view rather than only read from it: returning to a scope
    /// restores a selection, and until now nothing carried one *in*.
    private var wantedSelection: Set<AssetID> = []
    /// Only when the grid is actually sorted by date. Day headers over a
    /// filename sort would be a list of one-item groups in no useful order.
    private var groupsByDay: Bool { contents.groupsByDay }
    /// Representatives that stand for a RAW+JPEG pair, so the cell can badge
    /// them as one thing. A set rather than the pairs themselves: the cell only
    /// needs to know *that* it is a pair.
    private var pairedIDs: Set<AssetID> { contents.pairedIDs }
    /// Files with a note, for the cell's second pill. Observed in the model and
    /// handed down whole rather than folded into `Asset`: a note is written far
    /// more often than the grid re-queries, and a badge that waited for a
    /// re-sort would be the staleness the inspector just stopped having.
    private var notedIDs: Set<AssetID> = []
    private var importedFiles: Set<FileID> = []
    private var editedTiles: [AssetID: String] = [:]
    private var ratingOverrides: [AssetID: Rating] = [:]
    var onSelectionChange: (Set<AssetID>) -> Void = { _ in }
    /// Double-click, or Return with a selection.
    var onOpen: (AssetID) -> Void = { _ in }
    /// Context menu ▸ Open in New Window: the item, and the selection it is
    /// part of.
    var onOpenInNewWindow: (AssetID, Set<AssetID>) -> Void = { _, _ in }
    /// Context menu ▸ Open in New Tab, and a middle click on a tile: the same
    /// two things.
    var onOpenInNewTab: (AssetID, Set<AssetID>) -> Void = { _, _ in }
    /// The place, as it changes, for `GridPlaceStore`.
    var onPlaceChange: (PlaceAnchor) -> Void = { _ in }
    /// The height of the tab strip and chip row lying over the top of the
    /// grid, below the toolbar. The safe area knows nothing of them.
    private var overlaidTopHeight: CGFloat = 0
    /// A place remembered from this tab's last grid, waiting for this one to
    /// have items and a size.
    private var seededAnchor: PlaceAnchor?
    /// Context menu ▸ Remove from Library…: the selection leaves the library,
    /// never the disk; the model presents the confirmation. Delete is not
    /// this — it goes to a bin (`binCommands`).
    var onRemove: () -> Void = {}
    var onRevealInFinder: () -> Void = {}
    /// A virtual copy of each selected item.
    var onCreateVirtualCopy: () -> Void = {}
    /// The Immich menu's state as a snapshot; see `GridAlbumCommands`.
    var albumCommands = GridAlbumCommands()
    /// Context menu ▸ Add to Album. The argument is the server's album id.
    var onAddToAlbum: (String) -> Void = { _ in }
    /// Context menu ▸ Remove from Album — the submenu's rows, and the direct
    /// item when the scope on screen is one writable album.
    var onRemoveFromAlbum: (String) -> Void = { _ in }
    /// Context menu ▸ New Album…: the host asks for the name and creates the
    /// album with the selection in it.
    var onNewAlbum: () -> Void = {}
    /// Context menu ▸ Add to Album — the library's own albums, which own the
    /// unqualified titles. The argument is the album's own id.
    var onAddToLocalAlbum: (AlbumID) -> Void = { _ in }
    /// Context menu ▸ Remove from Album — the local submenu's rows, and the
    /// direct item when the scope on screen is one local album.
    var onRemoveFromLocalAlbum: (AlbumID) -> Void = { _ in }
    /// Context menu ▸ New Album… for the library's own albums.
    var onNewLocalAlbum: () -> Void = {}
    /// Context menu ▸ Move to Bin…: the model presents the confirmation, then
    /// the command sends the soft-delete — the one delete this app performs
    /// on the server (PLAN.md, the bin's UI).
    var onMoveToBin: () -> Void = {}
    /// Context menu ▸ Restore from Bin — offered only in the bin's own scope,
    /// where it is the inverse that is the useful command.
    var onRestoreFromBin: () -> Void = {}
    /// Delete, and the context menu's bin items.
    var binCommands = GridBinCommands()
    /// The item leading the viewport, reported as the user scrolls and used
    /// as the project's saved scroll position.
    var onAnchorChange: (AssetID?) -> Void = { _ in }
    /// The items the collection view is about to show, for anything that
    /// wants to put them first — Pass B during a scan.
    var onPrefetch: ([AssetID]) -> Void = { _ in }
    /// `I`, the metadata inspector. Handled here rather than as a menu key
    /// equivalent, because a bare letter as a global shortcut would be typed
    /// into the filename search field instead of reaching it.
    var onToggleInspector: () -> Void = {}
    /// `E`: the inspector's Edit face, and back (`EditFaceKey`).
    var onToggleEdit: () -> Void = {}
    /// `T`, a note on this one frame.
    var onWriteNote: (AssetID) -> Void = { _ in }
    var onRate: (Rating, Set<AssetID>) -> Void = { _, _ in }
    var onSetColorLabel: (ColorLabel?, Set<AssetID>) -> Void = { _, _ in }
    /// `⌘C`, or the context menu: copy the media itself. The model decides
    /// whether that needs a question first.
    var onCopyMedia: (Set<AssetID>) -> Void = { _ in }
    /// The date axis's two inputs: the day bands, and how much of the grid is
    /// on screen. Both as fractions of the document height — see `TimelineDay`.
    var onTimeline: ([TimelineDay], ClosedRange<Double>) -> Void = { _, _ in }
    /// True while a text field somewhere has the keyboard — the note popover
    /// over the grid, or the inspector's editor beside it. Every bare-letter
    /// binding here has to stand down while it is set.
    private(set) var isEditingText = false
    private var pendingScrollTarget: AssetID?
    private var pendingScrollPlacement: LibraryProjectModel.ScrollPlacement = .centered
    private var boundsObserver: (any NSObjectProtocol)?
    private var liveTilesObserver: (any NSObjectProtocol)?
    /// The size the current layout was computed for.
    private var laidOutWidth: CGFloat = 0
    private var laidOutHeight: CGFloat = 0
    /// Where the user last was. Recorded as they scroll, never derived from
    /// the middle of a geometry change.
    private var placeAnchor: PlaceAnchor? {
        didSet {
            // Not while a remembered place is still waiting to be applied.
            if seededAnchor == nil, let placeAnchor { onPlaceChange(placeAnchor) }
        }
    }
    /// True only while this controller's own code is moving the viewport —
    /// synchronously, around the change and its restore. Bounds changes
    /// posted inside it are ours, not the user's.
    private var isAdjustingGeometry = false
    /// The viewport's geometry as of the last change this controller made or
    /// noticed. A bounds change that arrives with different geometry is
    /// AppKit clamping the origin to a size that moved, not the user
    /// scrolling — see `recordPlace`.
    private var settledGeometry: ViewportGeometry?
    private var timelineRefreshTask: Task<Void, Never>?
    /// Recomputed when the layout or the items change, never per scroll frame:
    /// it is a walk over the sections and the answer only moves when they do.
    private var timelineDays: [TimelineDay] = []
    /// The day bands are re-measured once a geometry change has stopped
    /// moving — not per pass of an animated toggle.
    private static let timelineRefreshDelay: Duration = .milliseconds(100)
    /// The insets currently on the scroll view. Compared before assigning, so
    /// `applyContentInsets` can be called from anywhere and does nothing unless
    /// something actually moved.
    private var appliedInsets = NSEdgeInsets()
    /// True while the viewer covers the grid. The scroll view then keeps the
    /// size it had, so a window resize under the viewer lays nothing out —
    /// no column refit, no cells, no prefetch of thumbnails nobody can see.
    /// Sampled on a large library, the covered grid's relayout was the
    /// viewer's resize cost (2026-10-13). It catches up in one pass when the
    /// viewer closes, through the same `preservePlace` a resize uses.
    private var isCovered = false
    /// The images a drag that is starting carries, the one pressed on first
    /// among them, and where that one is.
    private var pendingDrag: (ids: [AssetID], primary: AssetID, path: IndexPath)?
    /// The grid's pane is the focused one (`WorkspaceContainerController`).
    /// Only then does it claim the window's keys on its own — on appearing,
    /// and after a scroll the viewer asked for. The focused pane changing
    /// hands the keys over from the container, not from here.
    var isActivePane = true

    init(provider: ThumbnailProvider, ownerID: TabID, place: PlaceAnchor? = nil) {
        self.provider = provider
        self.ownerID = ownerID
        self.seededAnchor = place
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    // MARK: - View

    override func loadView() {
        configureLayout()
        collectionView.collectionViewLayout = layout
        collectionView.dataSource = self
        collectionView.isSelectable = true
        collectionView.allowsMultipleSelection = true
        collectionView.allowsEmptySelection = true
        collectionView.backgroundColors = [.clear]
        collectionView.delegate = self
        collectionView.prefetchDataSource = self
        // Images drag to other panes, tab strips and windows of this app
        // (§4.4, D8) and nowhere else: nothing outside it takes them, so a
        // drop there ends refused and opens a window of its own.
        collectionView.setDraggingSourceOperationMask([.copy, .move, .generic], forLocal: true)
        collectionView.setDraggingSourceOperationMask([], forLocal: false)
        collectionView.register(AssetCell.self, forItemWithIdentifier: .asset)
        collectionView.register(
            DateHeaderView.self,
            forSupplementaryViewOfKind: NSCollectionView.elementKindSectionHeader,
            withIdentifier: .dateHeader
        )
        // `NSCollectionView` has no `doubleAction` — that is `NSTableView`. A
        // gesture recognizer is the supported route, and it composes with the
        // collection view's own click handling rather than replacing it.
        let doubleClick = NSClickGestureRecognizer(target: self, action: #selector(openDoubleClickedItem))
        doubleClick.numberOfClicksRequired = 2
        doubleClick.delaysPrimaryMouseButtonEvents = false
        collectionView.addGestureRecognizer(doubleClick)

        // Right-click acts on what is under the cursor, the way every Mac list
        // does: on an unselected item it selects that item first, so the count
        // in the menu title is never a surprise.
        // Return and Space both open. Handled on the collection view rather
        // than in the controller's `keyDown`, because `NSCollectionView` runs
        // events through `interpretKeyEvents` first: Return becomes
        // `insertNewline:` and Space becomes a page-scroll, and neither arrives
        // as a key code anyone downstream gets to look at.
        collectionView.onKeyDown = { [weak self] event in
            guard let self else { return false }
            // Nothing bare is ours while a note is being written. The popover
            // takes first responder, so in practice these do not arrive at all
            // — but "in practice" is not the same as "cannot", and the cost of
            // being wrong is a keystroke meant for a note toggling the panel
            // shut underneath the caret.
            guard !self.isEditingText else { return false }

            let bare = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
                .isDisjoint(with: [.command, .control, .option])
            let letter = event.charactersIgnoringModifiers?.lowercased()

            // `I` toggles the inspector, with no selection required: opening it
            // over an empty selection is how you find out it exists.
            if bare, letter == "i" {
                self.onToggleInspector()
                return true
            }
            // `F` full screen and `E` the Edit face, as in the viewer. Neither
            // needs a selection: E over nothing opens the panel's "Select a
            // photo to edit". A field editor with the keyboard keeps them.
            if bare, letter == "f" || letter == "e" {
                guard !(NSApp.keyWindow?.firstResponder is NSTextView) else { return false }
                if letter == "f" {
                    guard let window = self.view.window else { return false }
                    window.toggleFullScreen(nil)
                } else {
                    self.onToggleEdit()
                }
                return true
            }
            // `T` writes a note on the selected frame, the same key as in the
            // viewer. Deliberately single-item: a note is about one photograph,
            // and a key that quietly wrote the same sentence onto forty of them
            // would be a bad thing to discover later. A multi-selection falls
            // through unhandled and beeps, which at least says so.
            if bare, letter == "t" {
                guard self.collectionView.selectionIndexPaths.count == 1,
                      let path = self.collectionView.selectionIndexPaths.first,
                      let id = self.contents.id(at: path)
                else { return false }
                self.onWriteNote(id)
                return true
            }
            // `\` is before / after, as in the viewer: the selected edited
            // tiles show the photo as shot until it is pressed again. Nothing
            // is written.
            if bare, letter == "\\" {
                let ids = self.collectionView.selectionIndexPaths.compactMap { self.contents.id(at: $0) }
                return self.provider.toggleOriginal(ids, for: self.ownerID)
            }
            // `0`–`5` rate, the same keys as in the viewer, on everything
            // selected. Unlike `T`, a whole selection is the point: this is how
            // a burst gets its stars in one go. `0` is unrated, not a stored
            // zero, as in the viewer. Nothing selected falls through and beeps.
            if bare, let letter, let stars = Int(letter), (0...5).contains(stars) {
                let ids = Set(self.collectionView.selectionIndexPaths.compactMap { self.contents.id(at: $0) })
                guard !ids.isEmpty else { return false }
                self.onRate(stars == 0 ? Rating() : Rating(stars: stars), ids)
                return true
            }
            // `X` rejects and `U` unrates, as in the viewer, so a burst can be
            // culled from the grid in one go — the same one-undo, one-chime
            // path as the number keys.
            if bare, letter == "x" || letter == "u" {
                let ids = Set(self.collectionView.selectionIndexPaths.compactMap { self.contents.id(at: $0) })
                guard !ids.isEmpty else { return false }
                self.onRate(letter == "x" ? Rating(stars: nil, isRejected: true) : Rating(), ids)
                return true
            }
            guard event.keyCode == 36 || event.keyCode == 49 else { return false }
            // The *first* selected item in grid order, so opening a
            // multi-selection starts at its top rather than wherever the
            // selection happened to begin.
            guard let path = collectionView.selectionIndexPaths.min(),
                  let id = self.contents.id(at: path)
            else { return false }
            self.onOpen(id)
            return true
        }

        collectionView.onSelectionChanged = { [weak self] in self?.publishSelection() }
        // The ⇧-click anchor is kept as an item, not a position: a scan
        // streaming in or a re-sort moves every index path under it.
        collectionView.itemID = { [weak self] path in self?.contents.id(at: path) }
        collectionView.indexPathOfItem = { [weak self] id in self?.contents.indexPath(for: id) }

        // A middle click on a tile opens it in a tab, confined to the
        // selection when it is part of one.
        collectionView.onMiddleClick = { [weak self] path in
            guard let self, let id = self.contents.id(at: path) else { return }
            let selection = Set(self.collectionView.selectionIndexPaths.compactMap { self.contents.id(at: $0) })
            self.onOpenInNewTab(id, selection.contains(id) ? selection : [])
        }

        collectionView.onContextMenu = { [weak self] path in
            guard let self else { return nil }
            if let path, !collectionView.selectionIndexPaths.contains(path) {
                collectionView.selectionIndexPaths = [path]
                self.publishSelection()
            }
            return self.contextMenu(clicked: path)
        }

        scrollView.documentView = collectionView
        // Turned off again below whenever the date axis is up; see `update`.
        scrollView.hasVerticalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.drawsBackground = false
        // The content insets come from the safe area (`applyContentInsets`),
        // never from AppKit's own auto-adjust.
        scrollView.automaticallyAdjustsContentInsets = false
        scrollView.contentView.postsBoundsChangedNotifications = true
        boundsObserver = NotificationCenter.default.addObserver(
            forName: NSView.boundsDidChangeNotification,
            object: scrollView.contentView,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.recordPlace()
                self?.reportTimeline()
            }
        }

        liveTilesObserver = NotificationCenter.default.addObserver(
            forName: .liveTilesChanged, object: provider, queue: .main
        ) { [weak self] note in
            guard let ids = note.userInfo?["ids"] as? Set<AssetID> else { return }
            let targetOwner = note.userInfo?["ownerID"] as? TabID
            MainActor.assumeIsolated {
                guard let self else { return }
                if let targetOwner, targetOwner != self.ownerID { return }
                self.reconfigureCells(withIDs: ids)
            }
        }

        // A holder rather than the scroll view itself, so the scroll view's
        // size can stay put while the viewer covers the grid; `viewWillLayout`
        // sizes it to the holder otherwise. The scroll view's autoresizing
        // mask must stay empty: a mask would resize it with the holder and
        // undo the freeze.
        let container = GridContainerView()
        container.addSubview(scrollView)
        view = container
    }

    /// The viewer opened over the grid, or closed. Opening freezes the grid's
    /// geometry where it is; closing lets the next layout pass bring it up to
    /// date in one step.
    func setCovered(_ covered: Bool) {
        guard covered != isCovered else { return }
        isCovered = covered
        if !covered { view.needsLayout = true }
    }

    /// Coalesced to a few times a second: a flick scroll posts bounds changes
    /// per frame, and the anchor is a bookmark, not a live readout.
    /// Reported the moment the anchor moves, with no debounce of our own.
    ///
    /// There used to be a 300ms one, and two paths to flush it early. Both
    /// were unsound, and the first is worth stating precisely because the
    /// obvious version of it is wrong. `viewWillDisappear` *does* run at
    /// application termination — but measured, the order is:
    ///
    ///     applicationWillTerminate
    ///     willTerminateNotification      <- LaunchState calls services.shutdown()
    ///     viewWillDisappear
    ///     viewDidDisappear
    ///
    /// So a flush from there reports into a model whose persistence layer has
    /// already shut down and released the lock: the write it schedules cannot
    /// land, and the process exits. Not "it never fires" — it fires exactly one
    /// notification too late, every time.
    ///
    /// The other path, `didEndLiveScrollNotification`, is posted for phased
    /// scrolling and scroller drags; a classic mouse wheel produces
    /// `scrollWheel` events with no phase and may never produce one at all.
    ///
    /// Between them the old design had no working quit path whatsoever, and
    /// the whole thing rested on a timer a quit could outrun — a scroll
    /// position lost for no reason the user could ever predict.
    ///
    /// Debouncing here was redundant anyway. `noteScrollAnchor` returns early
    /// unless the id actually changed, which is a few times a second even in a
    /// fast flick rather than once per frame, and `ProjectSession.saveViewState`
    /// coalesces the durable write on its own clock. The expensive tail was
    /// already covered twice; this was a third layer whose only real effect was
    /// to open a window in which quitting lost your place.
    ///
    /// Never reports an unknown.
    ///
    /// A nil `placeAnchor` means "we do not know where we are", which is not
    /// the same as "there is no place" — and the difference is destructive,
    /// because the nil is written and a written nil makes the next launch fall
    /// through to the selection. Saying nothing leaves the last known-good
    /// position in the project, which is the honest answer to not knowing.
    private func report() {
        guard let id = placeAnchor?.id else {
            AnchorLog.note("report skipped — no anchor to report")
            return
        }
        onAnchorChange(id)
    }

    // MARK: - Insets and resizing

    /// Room for the chrome that floats over the grid.
    ///
    /// On the *scroll view*, not on the layout's sections. Both leave the top
    /// row clear of the chip row at rest, and only one of them lets the grid
    /// scroll underneath it: a section inset pushes the items down inside the
    /// document, so what sits behind the bar is empty background and the bar
    /// has nothing to be translucent over. A content inset moves where the
    /// document *rests* and leaves it free to travel under the bar, which is
    /// the whole effect.
    /// Idempotent, and safe to call from anywhere: it compares before it
    /// assigns. The bands' heights arrive as this scroll view's safe area —
    /// through SwiftUI's hosting view and the holder, and `viewWillLayout` is
    /// the hook that notices a change (AppKit lays out a view whose safe area
    /// moved; there is no dedicated change callback in AppKit) — so the guard
    /// costs nothing when the answer has not moved.
    private func applyContentInsets() {
        // The titlebar hides under the viewer; the grid catches up on close.
        guard !isCovered else { return }
        // The chip band, the banner and the scan bar are the content pane's
        // AppKit accessories now (step 3 of the shell plan), and their
        // heights are the pane's *real* safe area: measured in the 3b
        // harness, the scroll view reads toolbar 66 + chip band at the top
        // and banner + scan at the bottom, live — bottom 68 → 83 when the
        // banner's detail line arrived, → 34 when the banner collapsed
        // through the accessory's animated `isHidden` — and it reaches right
        // through the hand-sized holder, the same construction this
        // controller's. So the insets come from the safe area directly: no
        // `titlebarOverlap` measurement, and no `additionalSafeAreaInsets`
        // lever — the scroll-edge pocket reads the same safe area, the way
        // the lever used to fake for a chip row that was only a measured
        // overlay height.
        // Bars (`LeafTabBarView`, `GridHeaderBar`, `ScopeChipRow`) start at
        // `y = 0` inside the pane rather than below a 52 pt global toolbar, so
        // `overlaidTopHeight` already covers the top window band. Falling back
        // to `safeAreaInsets.top` via `max` protects the first layout pass
        // before the SwiftUI bars report their height.
        let insets = NSEdgeInsets(
            top: max(overlaidTopHeight, scrollView.safeAreaInsets.top), left: 0,
            bottom: scrollView.safeAreaInsets.bottom, right: 0)
        guard !Self.sameInsets(insets, appliedInsets) else { return }
        let topMoved = abs(insets.top - appliedInsets.top) >= 0.5
        appliedInsets = insets
        // Only the bottom: the scan bar or the banner came or went. Nothing
        // above it moved, so nothing should — restoring the anchor's fraction
        // of a shorter band slid a mid-screen picture up by half the bar.
        guard topMoved else {
            adjustWithoutReflow { scrollView.contentInsets = insets }
            return
        }
        // A changed top inset moves where the document *rests* without moving
        // a single item, so the picture under the pointer slides by the
        // difference. Anchoring across it is the same problem as a resize.
        preservePlace {
            scrollView.contentInsets = insets
            // `scrollerInsets` is deliberately left alone. It does not replace
            // the placement `contentInsets` gives the scroller, it *adds* to
            // it — measured in a harness, with a 92pt content inset the track
            // starts 92pt down untouched, 144pt down with a 52pt scroller
            // inset, and 184pt down when both are set to 92. Setting them to
            // the same value put the track a whole header below where it
            // belonged: under the toolbar, under the chip row, under the count.
            //
            // The instinct it replaces — "the scroller needs the same treatment
            // or its ends hide behind the bars" — had the right worry and the
            // wrong remedy. `contentInsets` already clears both ends for it.
        }
    }

    /// The tab strip or chip row came, went or changed height.
    func setOverlaidTopHeight(_ height: CGFloat) {
        guard abs(height - overlaidTopHeight) >= 0.5 else { return }
        overlaidTopHeight = height
        // Before the view is in place the next layout pass applies it.
        if isViewLoaded { applyContentInsets() }
    }

    /// Puts a remembered place back, once there is something to put it on.
    private func applySeededPlace() {
        guard let anchor = seededAnchor, !isCovered, view.bounds.width > 1, !contents.items.isEmpty
        else { return }
        seededAnchor = nil
        placeAnchor = anchor
        preservePlace()
    }

    private static func sameInsets(_ a: NSEdgeInsets, _ b: NSEdgeInsets) -> Bool {
        abs(a.top - b.top) < 0.5 && abs(a.bottom - b.bottom) < 0.5
            && abs(a.left - b.left) < 0.5 && abs(a.right - b.right) < 0.5
    }

    /// The keys are the grid's from launch. The library window becomes key
    /// while it still shows the launch view, so AppKit's own pick of a first
    /// responder is long over when the split view swaps in, and without this
    /// the arrows, Space and the rating keys did nothing until a click. Only
    /// when nobody holds the keys: a field the user is already typing in
    /// keeps them.
    override func viewDidAppear() {
        super.viewDidAppear()
        // A split pane that is not the focused one shows its grid without
        // taking the keys from the pane that has them (or from its own
        // grid's sibling going away).
        guard isActivePane, let window = view.window,
              window.firstResponder == nil || window.firstResponder === window
                // A tab switch: the keys are still with the grid going away.
                || window.firstResponder is ContextMenuCollectionView
        else { return }
        window.makeFirstResponder(collectionView)
    }

    override func viewWillLayout() {
        super.viewWillLayout()
        guard !isCovered else { return }
        if scrollView.frame != view.bounds { scrollView.frame = view.bounds }
        // The safe area changes without any layout of the grid's own when an
        // accessory's height moves (the banner growing, the animated
        // `isHidden` collapse) — nothing else re-runs this pass. This is the
        // hook that notices, and no-ops when nothing moved.
        applyContentInsets()
        defer { applySeededPlace() }
        let width = view.bounds.width
        let height = view.bounds.height
        guard abs(width - laidOutWidth) > 0.5 else {
            // A height-only resize moves no item: the top stays put and the
            // bottom shows more or less. The anchor, though, is a fraction of
            // the visible height, and left as it was the next width change
            // put the picture back at a fraction of a band that no longer
            // exists — a jump by the whole height change so far.
            if abs(height - laidOutHeight) > 0.5 {
                laidOutHeight = height
                adjustWithoutReflow { scrollView.tile() }
            }
            return
        }
        laidOutWidth = width
        laidOutHeight = height
        // Width is the one that rearranges the grid: the layout fits as many
        // columns as it can, so every item lands somewhere new.
        preservePlace {
            layout.invalidateLayout()
            placeBeforeCellLayout()
        }
    }

    /// Puts the viewport back on its anchor inside the pass that changed the
    /// geometry — before the collection view lays out a single cell.
    ///
    /// A restore a turn later put the grid in the right place, but the pass in
    /// between laid the cells out at the *old* origin against the *new*
    /// columns. Deep in a large library that origin is thousands of items from
    /// the ones on screen, so every visible cell was recycled to a far-away
    /// item — uncached, grey — and back again, on every resize tick. Traced
    /// 2026-10-13: 1,081 cells configured in a five-second resize, 1,018 of
    /// them cache misses. And an inset change drew one uncorrected frame per
    /// animation step before its restore landed.
    ///
    /// Nothing here needs the cells: the layout is arithmetic over the clip
    /// width, so tiling the scroll view and preparing the layout by hand gives
    /// the new frames. That is also why there is no turn-later restore any
    /// more: it existed for the compositional layout, which only knew its
    /// frames after its own pass, and `UniformGridLayout` knows them now.
    private func placeBeforeCellLayout() {
        guard let anchor = placeAnchor else { return }
        // The clip view takes the scroll view's new width here, rather than in
        // the scroll view's own layout below — `prepare` reads it.
        scrollView.tile()
        layout.prepare()
        collectionView.setFrameSize(layout.collectionViewContentSize)
        restore(anchor, layingOut: false)
    }

    // MARK: - Keeping your place

    /// Where the viewport was, as an item and how far down the viewport it sat.
    ///
    /// An item and an offset, never a saved `contentOffset`. `items` re-sorts
    /// under the grid as Pass B streams capture dates in, so an offset is a
    /// distance into a list that has since moved; the identity survives that
    /// and the number does not. The viewer tracks its position by `AssetID` for
    /// the same reason.
    ///
    /// The offset is the half that was missing. Pinning the anchor to `.top`
    /// put it flush against the top edge wherever it had been, which is its
    /// own way of losing your place: measured in a harness, the top row of a
    /// viewport jumped 90pt on a resize, and an item the user had in the
    /// middle of the screen — the selected one, usually — was dragged 294pt up
    /// to the edge. Keeping how far down the viewport it sat is what makes the
    /// restore invisible rather than merely close.
    ///
    /// Kept as a *fraction* of the visible area — below the toolbar and chip
    /// row, above the scan bar — and of the item's midpoint, not its top edge.
    /// So the frame in the middle of the screen is still in the middle after
    /// the sidebar, the inspector or the slider changes how many fit, and a
    /// change in the visible height moves it proportionally rather than by a
    /// fixed number of points.
    enum PlaceAnchor {
        /// Resting at the very top: stays at the top, whatever reflows. Carries
        /// the first visible item only so there is something to report.
        case top(firstVisible: AssetID?)
        /// This item's midpoint at this fraction of the visible height.
        case item(AssetID, fraction: CGFloat)
        /// This item's top edge flush with the top of the visible area — a
        /// saved project position, which was recorded that way.
        case itemAtTop(AssetID)
        /// Resting at the very end: stays at the end, whatever reflows — the
        /// newest frames of an ascending library stay on screen when the
        /// window narrows, rather than being pushed off its bottom. Carries
        /// the last visible item only so there is something to report.
        case bottom(lastVisible: AssetID?)

        var id: AssetID? {
            switch self {
            case .top(let first): first
            case .bottom(let last): last
            case .item(let id, _), .itemAtTop(let id): id
            }
        }
    }

    /// The part of the document the user can actually see, in document
    /// coordinates.
    private var visibleBand: (top: CGFloat, height: CGFloat) {
        let clip = scrollView.contentView.bounds
        let insets = scrollView.contentInsets
        return (clip.minY + insets.top, max(1, clip.height - insets.top - insets.bottom))
    }

    /// The clip origin that puts `midY` at `fraction` of a visible band of
    /// `height` below `insetTop`. Pure, so the arithmetic can be checked on
    /// its own.
    static func origin(placingMidY midY: CGFloat, at fraction: CGFloat, visibleHeight height: CGFloat, insetTop: CGFloat) -> CGFloat {
        midY - fraction * height - insetTop
    }

    /// Runs `change`, and puts the viewport back on whatever the user was
    /// looking at before it — synchronously, in the same pass.
    ///
    /// For anything that moves items or moves where the document rests: a
    /// resize, the sidebar or inspector opening, the thumbnail-size slider, the
    /// chip row appearing, the titlebar changing height when the viewer closes.
    ///
    /// It does not capture. The anchor is recorded continuously while the
    /// *user* scrolls, so by the time any of this runs it already describes
    /// where they were, and every layout pass is restore-only.
    ///
    /// That distinction is the whole fix, and the two toggles fail differently.
    /// Measured in a harness reproducing this hosting arrangement:
    ///
    /// - **Hiding or showing the sidebar is a single layout pass** with the
    ///   width already changed. Capturing there read `documentVisibleRect` from
    ///   the *new* bounds against layout attributes that were still the *old*
    ///   ones, so the offset was computed across two geometries that never
    ///   coexisted, and the restore moved the grid to a place the user had
    ///   never been. One pass, one wrong answer — no drift loop needed.
    /// - **The inspector animates**: 7 to 17 passes in the AppKit shell, the
    ///   width moving one way only (the anchor log, 2026-10-15/16). Capturing
    ///   on any of those intermediate widths is capturing from a layout that
    ///   is about to be thrown away.
    ///
    /// Each pass restores in full before the cells are laid out, so the grid
    /// tracks an animation exactly and no pass is drawn at a wrong origin.
    /// The cost is constant per pass — tile, prepare (per section, cached by
    /// the collection view), one origin — about 2 ms at 300,000 items.
    private func preservePlace(_ change: () -> Void = {}) {
        AnchorLog.note(
            "preservePlace width=\(Int(view.bounds.width)) insetTop=\(Int(appliedInsets.top))"
            + " origin=\(originY) anchor=\(describe(placeAnchor))"
        )
        let outer = isAdjustingGeometry
        isAdjustingGeometry = true
        change()
        placeBeforeCellLayout()
        settledGeometry = currentGeometry
        isAdjustingGeometry = outer
        scheduleTimelineRefresh()
    }

    /// Runs a geometry change that moves no item — the bottom inset, a
    /// height-only resize — and re-reads the anchor afterwards rather than
    /// restoring it: the user is looking at exactly what they were, and the
    /// anchor has to describe it in the new band.
    private func adjustWithoutReflow(_ change: () -> Void) {
        let outer = isAdjustingGeometry
        isAdjustingGeometry = true
        change()
        if placeAnchor != nil { placeAnchor = captureAnchor() }
        settledGeometry = currentGeometry
        isAdjustingGeometry = outer
        scheduleTimelineRefresh()
    }

    /// The viewport's shape: what the clip, the document and the insets
    /// measure. A user scroll changes none of it.
    private struct ViewportGeometry: Equatable {
        var clip: NSSize
        var document: NSSize
        var insetTop: CGFloat
        var insetBottom: CGFloat
    }

    private var currentGeometry: ViewportGeometry {
        ViewportGeometry(
            clip: scrollView.contentView.bounds.size,
            document: collectionView.frame.size,
            insetTop: scrollView.contentInsets.top,
            insetBottom: scrollView.contentInsets.bottom
        )
    }

    /// Re-measures the day bands once the geometry has stopped moving. The
    /// columns have moved, so every band has too; measuring per pass of an
    /// animated toggle would be work thrown away 16 times.
    private func scheduleTimelineRefresh() {
        timelineRefreshTask?.cancel()
        timelineRefreshTask = Task { [weak self] in
            try? await Task.sleep(for: Self.timelineRefreshDelay)
            guard let self, !Task.isCancelled else { return }
            self.timelineRefreshTask = nil
            AnchorLog.note("settled width=\(Int(self.view.bounds.width)) origin=\(self.originY)")
            self.reportTimeline(recomputingDays: true)
        }
    }

    /// Where the user is, recorded as they scroll.
    ///
    /// Two things post bounds changes that are not the user. Our own moves —
    /// a restore, a scroll request — run inside `isAdjustingGeometry`, which
    /// is synchronous: the notification is delivered before the flag clears.
    /// And AppKit clamps the origin when a size moves under it — a pane
    /// toggle, the document growing — which this tells apart structurally:
    /// such a change arrives with the viewport's geometry different from the
    /// last one seen, and a scroll never changes the geometry.
    ///
    /// This replaced a 100 ms window after every geometry change in which all
    /// bounds changes were ignored. The window was a guess at how long an
    /// animation's passes keep coming, and it threw away real scrolls: a
    /// wheel turn just after the scan bar appeared was undone at the window's
    /// end, when the grid snapped back to the anchor from before it.
    private func recordPlace() {
        // Nothing the viewport does before a remembered place is back is the
        // user's.
        guard seededAnchor == nil else { return }
        guard !isAdjustingGeometry else {
            AnchorLog.note("recordPlace blocked (adjusting) origin=\(originY)")
            return
        }
        let geometry = currentGeometry
        if let settled = settledGeometry, settled != geometry {
            settledGeometry = geometry
            AnchorLog.note("recordPlace skipped (geometry moved) origin=\(originY)")
            return
        }
        settledGeometry = geometry
        placeAnchor = captureAnchor()
        AnchorLog.note("recordPlace origin=\(originY) -> \(describe(placeAnchor))")
        // Inside the guard, and off the same anchor. Both halves matter, and
        // both were wrong: the report ran on bounds changes *we* caused, so a
        // restore or a relayout would persist wherever the grid was passing
        // through — overwriting, 300ms later, the anchor that had just been
        // correctly restored, and seeding the next launch with it. And it
        // derived its own answer from an unfiltered `min()` while the restore
        // used the filtered one, so what was saved was reliably the row above
        // what was looked at. Reading `placeAnchor` makes the thing persisted
        // and the thing restored the same value by construction.
        report()
    }

    // MARK: - Date axis

    /// Where each day sits in the document, as fractions.
    ///
    /// From the layout's own item frames rather than from item counts: the
    /// last row of a day is usually ragged, so counting items puts every later
    /// day out by up to a row, and over a fortnight that is visibly wrong. The
    /// layout answers those frames by arithmetic, so this is one step per day
    /// whatever the size of the library.
    private func recomputeTimelineDays() {
        guard groupsByDay else {
            timelineDays = []
            return
        }
        let height = collectionView.frame.height
        guard height > 1 else { return }
        collectionView.layoutSubtreeIfNeeded()
        let geometry = layout.geometry
        var days: [TimelineDay] = []
        for (index, info) in contents.sections.enumerated() {
            // `.undated` has no date to put on an axis, and `.all` only exists
            // when there is no grouping at all.
            guard case .day(let date) = info.section,
                  geometry.sectionCounts.indices.contains(index),
                  let extent = geometry.itemExtent(ofSection: index)
            else { continue }
            days.append(TimelineDay(day: date, start: extent.minY / height, end: extent.maxY / height))
        }
        timelineDays = days
    }

    /// The part of the document the user can actually see.
    ///
    /// Inset on both ends, not the raw `documentVisibleRect`: the top of that
    /// rect is underneath the toolbar and the chip row, and a thumb that marks
    /// content hidden behind chrome is marking something nobody is looking at.
    /// The same `+ contentInsets.top` the anchor arithmetic uses, for the same
    /// reason and so the two can never disagree.
    private func timelineVisible() -> ClosedRange<Double> {
        let height = collectionView.frame.height
        guard height > 1 else { return 0...1 }
        let rect = scrollView.documentVisibleRect
        let insets = scrollView.contentInsets
        let lower = min(max((rect.minY + insets.top) / height, 0), 1)
        let upper = min(max((rect.maxY - insets.bottom) / height, 0), 1)
        return lower...max(lower, upper)
    }

    private func reportTimeline(recomputingDays: Bool = false) {
        if recomputingDays { recomputeTimelineDays() }
        onTimeline(timelineDays, timelineVisible())
    }

    /// "Put this fraction at the top."
    ///
    /// Deliberately *not* wrapped in `isAdjustingGeometry`. That flag means
    /// "the viewport is moving because we moved it, ignore it" — and a scrub is
    /// the opposite: it is the user moving the viewport, and the bounds change
    /// it posts has to record a new anchor like any other scroll. Backwards,
    /// the grid would restore to wherever they were before the scrub and the
    /// timeline would read as not working.
    func scrub(to fraction: Double) {
        let height = collectionView.frame.height
        guard height > 1 else { return }
        let insets = scrollView.contentInsets
        let clip = scrollView.contentView
        let lowest = -insets.top
        let highest = max(lowest, height + insets.bottom - clip.bounds.height)
        let wanted = fraction * height - insets.top
        clip.setBoundsOrigin(NSPoint(x: clip.bounds.origin.x, y: min(max(wanted, lowest), highest)))
        scrollView.reflectScrolledClipView(clip)
    }

    private var originY: String {
        String(format: "%.1f", scrollView.contentView.bounds.origin.y)
    }

    private func describe(_ anchor: PlaceAnchor?) -> String {
        guard let anchor else { return "nil" }
        let index = anchor.id.flatMap { contents.indexPath(for: $0) }.map { "\($0.section).\($0.item)" } ?? "?"
        switch anchor {
        case .top: return "top (first \(index))"
        case .bottom: return "bottom (last \(index))"
        case .item(_, let fraction): return String(format: "item %@ @ %.2f", index, fraction)
        case .itemAtTop: return "item \(index) at top"
        }
    }

    /// What the user would say they were looking at.
    ///
    /// At the very top, the top: a grid nobody has scrolled stays unscrolled.
    /// Otherwise a selected frame on screen, when there is one — "where we
    /// were" is the picture they picked — and the one nearest the middle if
    /// several are. Otherwise the frame in the middle of the screen, which is
    /// what the eye is on; the topmost row used to be the anchor, and a
    /// reflow then kept the top row and slid the middle of the screen away.
    private func captureAnchor() -> PlaceAnchor? {
        let band = visibleBand
        // Only items actually inside the band: rows sliding under the toolbar
        // are visible to the collection view and not to the user.
        let rect = NSRect(x: 0, y: band.top, width: collectionView.bounds.width, height: band.height)
        let visible = layout.layoutAttributesForElements(in: rect)
            .filter { $0.representedElementCategory == .item }
            .compactMap { attributes -> (id: AssetID, frame: NSRect)? in
                guard let path = attributes.indexPath, let id = contents.id(at: path) else { return nil }
                return (id, attributes.frame)
            }
            .filter { $0.frame.maxY > band.top && $0.frame.minY < band.top + band.height }

        let insets = scrollView.contentInsets
        let clip = scrollView.contentView.bounds
        let lowest = -insets.top
        if clip.minY <= lowest + 1 {
            let first = visible.min { ($0.frame.minY, $0.frame.minX) < ($1.frame.minY, $1.frame.minX) }
            return .top(firstVisible: first?.id)
        }
        let highest = max(lowest, collectionView.frame.height + insets.bottom - clip.height)
        if clip.minY >= highest - 1 {
            let last = visible.max { ($0.frame.maxY, $0.frame.minX) < ($1.frame.maxY, $1.frame.minX) }
            return .bottom(lastVisible: last?.id)
        }

        let center = NSPoint(x: rect.midX, y: band.top + band.height / 2)
        func distance(_ frame: NSRect) -> CGFloat {
            hypot(frame.midX - center.x, frame.midY - center.y)
        }
        let selected = visible.filter { wantedSelection.contains($0.id) }
        guard let chosen = (selected.isEmpty ? visible : selected).min(by: { distance($0.frame) < distance($1.frame) })
        else { return nil }
        return .item(chosen.id, fraction: (chosen.frame.midY - band.top) / band.height)
    }

    /// Sets the offset directly rather than calling `scrollToItems`, which
    /// only knows the four `NSCollectionView.ScrollPosition` alignments and
    /// cannot express "where it already was". It honours the content insets
    /// correctly — that part was checked, not assumed — it simply has no way
    /// to put an item back 294pt down the viewport.
    private func restore(_ anchor: PlaceAnchor, layingOut: Bool = true) {
        // Deferring by a runloop turn is not on its own enough. The layout
        // invalidated by a resize is recomputed lazily, so the frames are
        // still the pre-resize ones when this runs and the offset is computed
        // against a grid that no longer exists — which is why the anchoring
        // passed in a harness that laid out synchronously and moved nothing in
        // the app. Force the pass, then read. (`placeBeforeCellLayout` has
        // prepared the layout by hand and must not lay the cells out.)
        if layingOut { collectionView.layoutSubtreeIfNeeded() }
        let insets = scrollView.contentInsets
        let clip = scrollView.contentView
        // At rest the origin sits at `-inset.top`, not at zero; the bottom
        // stop is the document's end plus whatever the scan bar reserved.
        let lowest = -insets.top
        let highest = max(lowest, collectionView.frame.height + insets.bottom - clip.bounds.height)
        let wanted: CGFloat
        switch anchor {
        case .top:
            wanted = lowest
        case .bottom:
            wanted = highest
        case .item(let id, let fraction):
            guard let frame = frame(of: id) else { return }
            wanted = Self.origin(
                placingMidY: frame.midY, at: fraction, visibleHeight: visibleBand.height, insetTop: insets.top
            )
        case .itemAtTop(let id):
            guard let frame = frame(of: id) else { return }
            wanted = frame.minY - insets.top
        }
        let outer = isAdjustingGeometry
        isAdjustingGeometry = true
        clip.setBoundsOrigin(NSPoint(x: clip.bounds.origin.x, y: min(max(wanted, lowest), highest)))
        scrollView.reflectScrolledClipView(clip)
        settledGeometry = currentGeometry
        isAdjustingGeometry = outer
    }

    private func frame(of id: AssetID) -> NSRect? {
        contents.indexPath(for: id).flatMap { collectionView.layoutAttributesForItem(at: $0)?.frame }
    }

    // MARK: - Data

    /// Scrolls the grid so this item is visible, then forgets the request.
    ///
    /// The viewer sets it on close, so returning from a long arrow run lands on
    /// the frame the user ended on rather than the one they opened.
    func scroll(to id: AssetID?, placement: LibraryProjectModel.ScrollPlacement = .centered) {
        guard let id else { return }
        // An explicit request outranks a remembered place.
        seededAnchor = nil
        pendingScrollTarget = id
        pendingScrollPlacement = placement
        applyPendingScroll()
    }

    private func applyPendingScroll() {
        guard let id = pendingScrollTarget, let path = contents.indexPath(for: id) else { return }
        pendingScrollTarget = nil
        AnchorLog.note("scroll(to:) explicit target — anchor discarded")
        switch pendingScrollPlacement {
        case .centered:
            collectionView.scrollToItems(at: [path], scrollPosition: .centeredVertically)
        case .top:
            // The anchor arithmetic, reused: the item's top edge at the top of
            // the *visible* area — below the toolbar and the chip row, where
            // `scrollToItems` knows nothing about either.
            restore(.itemAtTop(id))
        }
        // The scroll *is* the new place, so record it here rather than waiting
        // for the bounds change it posts to do it.
        //
        // That wait was the bug. The viewer's close sets a scroll target and
        // changes the titlebar's height in the same pass, and the geometry
        // change's guard dropped this scroll's bounds change — once a 100 ms
        // window, now the changed-geometry check. The anchor stayed nil, the
        // report wrote a nil, and the next launch fell through to the
        // selection. Six reports of "I end up somewhere else", and only after a
        // viewer round trip, which is why five rounds of scroll-and-quit never
        // reproduced it.
        //
        // Captured rather than synthesised: what belongs in the anchor is
        // whatever ends up at the top of the viewport, and only the layout can
        // say what that is after a centred scroll.
        collectionView.layoutSubtreeIfNeeded()
        placeAnchor = captureAnchor()
        AnchorLog.note("post-scroll anchor \(describe(placeAnchor))")
        report()
        // The selection is not set here. Whoever asked for the scroll has
        // already said what should be selected — the viewer selects the frame
        // you ended on, a scope restore brings back the selection you left —
        // and setting it here as well would collapse a restored multi-
        // selection down to the one item being scrolled to.
        // The viewer's focusable view is gone; nothing else claims the keys.
        // Without this the grid's arrows are dead until the next click. Not
        // from a pane beside the focused one: a scroll there is no reason to
        // take the keys from the pane the user is in.
        if isActivePane { view.window?.makeFirstResponder(collectionView) }
    }

    @objc private func openDoubleClickedItem(_ gesture: NSClickGestureRecognizer) {
        let point = gesture.location(in: collectionView)
        guard let path = collectionView.indexPathForItem(at: point),
              let id = contents.id(at: path)
        else { return }
        collectionView.selectionIndexPaths = [path]
        publishSelection()
        onOpen(id)
    }

    /// A tile's VoiceOver press: the double-click's open, by identity, since
    /// the tile knows which asset it shows but not where it sits.
    private func openItem(_ id: AssetID) {
        guard let path = contents.indexPath(for: id) else { return }
        collectionView.selectionIndexPaths = [path]
        publishSelection()
        onOpen(id)
    }

    // Delete arrives as an *action*, not as a key code we get to inspect:
    // `NSCollectionView` runs the event through `interpretKeyEvents`, which
    // turns it into `deleteBackward:` and sends it up the responder chain. A
    // `keyDown` override never sees it, which is exactly how the first attempt
    // at this managed to do nothing at all.
    //
    // All three move the selection to a bin, where it can be put back.
    override func deleteBackward(_ sender: Any?) { requestRemoval() }
    /// Fn-Delete (forward delete).
    override func deleteForward(_ sender: Any?) { requestRemoval() }
    /// The Edit menu's Delete item.
    @objc func delete(_ sender: Any?) { requestRemoval() }

    private func requestRemoval() {
        // Delete arrives as an action rather than a key code, so it reaches
        // here even though the note popover holds first responder. A backspace
        // meant for a typo must not bin 40 items.
        guard !isEditingText, !collectionView.selectionIndexPaths.isEmpty else { return }
        // To a bin, never off the disk: see `LibraryProjectModel.requestDelete`.
        binCommands.delete()
    }

    /// The album the open context menu's direct remove refers to. Context
    /// menus are built once per opening, so it cannot go stale under one.
    private var scopedAlbumID: String?
    /// The same slot for a local album's direct remove.
    private var scopedLocalAlbumID: AlbumID?

    /// - Parameter clicked: the item under the pointer, already part of the
    ///   selection; nil for a click between items.
    private func contextMenu(clicked: IndexPath?) -> NSMenu? {
        let count = collectionView.selectionIndexPaths.count
        guard count > 0 else { return nil }
        let menu = NSMenu()
        // The clicked item, else the first selected, as Return opens. Held by
        // identity: a scan can move index paths while the menu is up.
        if let path = clicked ?? collectionView.selectionIndexPaths.min(), let id = contents.id(at: path) {
            let openTab = menu.addItem(
                withTitle: String(localized: "Open in New Tab"),
                action: #selector(openInNewTab(_:)), keyEquivalent: "")
            openTab.target = self
            openTab.representedObject = id
            let splitRight = menu.addItem(
                withTitle: String(localized: "Open in Split Right"),
                action: #selector(openInSplitRight(_:)), keyEquivalent: "")
            splitRight.target = self
            splitRight.representedObject = id
            let splitDown = menu.addItem(
                withTitle: String(localized: "Open in Split Down"),
                action: #selector(openInSplitDown(_:)), keyEquivalent: "")
            splitDown.target = self
            splitDown.representedObject = id
            let open = menu.addItem(
                withTitle: String(localized: "Open in New Window"),
                action: #selector(openInNewWindow(_:)), keyEquivalent: "")
            open.target = self
            open.representedObject = id
            menu.addItem(.separator())
        }
        menu.addItem(withTitle: String(localized: "Show in Finder"), action: #selector(revealSelection), keyEquivalent: "")
            .target = self
        // Answered here rather than by a callback into the model: the
        // controller already holds the assets, so this needs no new closure
        // threaded through `AssetGridView` and its host — files two other
        // sessions are in. No key equivalents: the Edit menu owns those, and a
        // duplicate on a contextual item is matched only while the menu is
        // already open, which teaches a shortcut that then appears not to work.
        menu.addItem(
            withTitle: count == 1
                ? String(localized: "Copy Filename")
                : String(localized: "Copy \(count) Filenames"),
            action: #selector(copySelectedFilenames), keyEquivalent: ""
        ).target = self
        menu.addItem(
            withTitle: count == 1
                ? String(localized: "Copy Path")
                : String(localized: "Copy \(count) Paths"),
            action: #selector(copySelectedPaths), keyEquivalent: ""
        ).target = self
        menu.addItem(
            withTitle: count == 1
                ? String(localized: "Copy Media…")
                : String(localized: "Copy \(count) Media…"),
            action: #selector(copySelectedMedia), keyEquivalent: ""
        ).target = self
        menu.addItem(.separator())
        menu.addItem(
            withTitle: count == 1
                ? String(localized: "Create Virtual Copy")
                : String(localized: "Create \(count) Virtual Copies"),
            action: #selector(createVirtualCopy), keyEquivalent: ""
        ).target = self
        addAlbumItems(to: menu, count: count)
        menu.addItem(.separator())
        // Delete's own item, so the key can be found. In Mirume's bin it
        // turns around: Put Back, and Move to Trash (or Remove from Bin when
        // only virtual copies are selected). A card and the Immich bin take no
        // Delete at all.
        if binCommands.inLocalBin {
            let hasOriginals = collectionView.selectionIndexPaths.contains(where: {
                contents.id(at: $0)?.isVirtualCopy == false
            })
            menu.addItem(withTitle: String(localized: "Put Back"), action: #selector(putBack), keyEquivalent: "")
                .target = self
            let trashTitle: String
            if hasOriginals {
                trashTitle = count == 1
                    ? String(localized: "Move to Trash…")
                    : String(localized: "Move \(count) to Trash…")
            } else {
                trashTitle = count == 1
                    ? String(localized: "Remove from Bin…")
                    : String(localized: "Remove \(count) from Bin…")
            }
            let trash = menu.addItem(
                withTitle: trashTitle,
                action: #selector(moveToTrash), keyEquivalent: "\u{8}")
            trash.keyEquivalentModifierMask = []
            trash.target = self
        } else if binCommands.canDelete {
            let bin = menu.addItem(
                withTitle: count == 1
                    ? String(localized: "Move to Bin…")
                    : String(localized: "Move \(count) to Bin…"),
                action: #selector(deleteToBin), keyEquivalent: "\u{8}")
            bin.keyEquivalentModifierMask = []
            bin.target = self
        }
        // Counted, and worded as removal from the library rather than deletion:
        // the files are untouched and the menu has to be the thing that says so
        // (PLAN.md, invariant 1).
        let title = count == 1
            ? String(localized: "Remove from Library…")
            : String(localized: "Remove \(count) Items from Library…")
        menu.addItem(withTitle: title, action: #selector(removeSelection), keyEquivalent: "")
            .target = self
        return menu
    }

    /// The album groups: the library's own first, then the server's. "Remove",
    /// never "Delete": the photos stay wherever they were, and the menu is the
    /// place that has to say so.
    ///
    /// Whether the *selection* is mirrored is not guessed at here — the writer
    /// reports it per photo, and the banner under the grid says what actually
    /// happened.
    private func addAlbumItems(to menu: NSMenu, count: Int) {
        addColorLabelItems(to: menu)
        addLocalAlbumItems(to: menu, count: count)
        addImmichAlbumItems(to: menu, count: count)
    }

    private func addColorLabelItems(to menu: NSMenu) {
        let root = menu.addItem(withTitle: String(localized: "Color Label"), action: nil, keyEquivalent: "")
        let submenu = NSMenu()
        let clear = submenu.addItem(withTitle: String(localized: "None"), action: #selector(applyColorLabel(_:)), keyEquivalent: "")
        clear.target = self
        clear.representedObject = nil
        submenu.addItem(.separator())
        for label in ColorLabel.allCases {
            let item = submenu.addItem(withTitle: label.localizedName, action: #selector(applyColorLabel(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = label.rawValue
            if let dot = NSImage(systemSymbolName: "circle.fill", accessibilityDescription: label.localizedName) {
                let config = NSImage.SymbolConfiguration(paletteColors: [label.nsColor])
                item.image = dot.withSymbolConfiguration(config)
            }
        }
        root.submenu = submenu
    }

    @objc private func applyColorLabel(_ sender: NSMenuItem) {
        let label = (sender.representedObject as? String).flatMap(ColorLabel.init(rawValue:))
        let ids = Set(collectionView.selectionIndexPaths.compactMap { contents.id(at: $0) })
        guard !ids.isEmpty else { return }
        onSetColorLabel(label, ids)
    }

    /// The library's own albums: the unqualified "Add to Album" and "New
    /// Album…" — they are the app's, so they are the ones that need no
    /// qualifier, and they are always offered: no account, no permission
    /// model, only the database's refusal of a bad name.
    private func addLocalAlbumItems(to menu: NSMenu, count: Int) {
        menu.addItem(.separator())

        let add = menu.addItem(withTitle: String(localized: "Add to Album"), action: nil, keyEquivalent: "")
        let addSubmenu = NSMenu()
        for album in albumCommands.localAlbums {
            let item = addSubmenu.addItem(
                withTitle: album.name, action: #selector(addToLocalAlbum(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = album.id
        }
        if !albumCommands.localAlbums.isEmpty { addSubmenu.addItem(.separator()) }
        let create = addSubmenu.addItem(
            withTitle: String(localized: "New Album…"), action: #selector(newLocalAlbum), keyEquivalent: "")
        create.target = self
        add.submenu = addSubmenu

        if let scoped = albumCommands.scopedLocal {
            let title = count == 1
                ? String(localized: "Remove from “\(scoped.name)”")
                : String(localized: "Remove \(count) from “\(scoped.name)”")
            let item = menu.addItem(
                withTitle: title, action: #selector(removeFromScopedLocalAlbum), keyEquivalent: "")
            item.target = self
            scopedLocalAlbumID = scoped.id
        } else if !albumCommands.localAlbums.isEmpty {
            let remove = menu.addItem(
                withTitle: String(localized: "Remove from Album"), action: nil, keyEquivalent: "")
            let removeSubmenu = NSMenu()
            for album in albumCommands.localAlbums {
                let item = removeSubmenu.addItem(
                    withTitle: album.name, action: #selector(removeFromLocalAlbum(_:)), keyEquivalent: "")
                item.target = self
                item.representedObject = album.id
            }
            remove.submenu = removeSubmenu
        }
    }

    /// The Immich group, beside the local one and qualified as the overlay it
    /// is: "Add to Immich Album", "Remove from Immich Album".
    private func addImmichAlbumItems(to menu: NSMenu, count: Int) {
        guard albumCommands.hasAccount else { return }
        menu.addItem(.separator())

        let add = menu.addItem(withTitle: String(localized: "Add to Immich Album"), action: nil, keyEquivalent: "")
        let addSubmenu = NSMenu()
        for album in albumCommands.writable {
            let item = addSubmenu.addItem(
                withTitle: album.name, action: #selector(addToAlbum(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = album.id
        }
        if !albumCommands.writable.isEmpty { addSubmenu.addItem(.separator()) }
        let create = addSubmenu.addItem(
            withTitle: String(localized: "New Album…"), action: #selector(newAlbum), keyEquivalent: "")
        create.target = self
        add.submenu = addSubmenu

        // The bin, beside the album commands (PLAN.md, the bin's UI). In its
        // own scope the offer turns around into Restore — the inverse is the
        // command worth offering there — and everywhere else it is Move to
        // Bin. A soft-delete, so the wording never says Delete; the
        // confirmation is where the count and the server's retention get said.
        // Absent, not greyed, when nothing selected can move: the same rule
        // as a viewer's album row.
        if albumCommands.inBinScope {
            let restoreTitle = count == 1
                ? String(localized: "Restore from Immich Bin")
                : String(localized: "Restore \(count) from Immich Bin")
            menu.addItem(withTitle: restoreTitle, action: #selector(restoreFromBin), keyEquivalent: "")
                .target = self
        } else if albumCommands.canMoveToBin, !deleteCoversImmichBin {
            let binTitle = count == 1
                ? String(localized: "Move to Immich Bin…")
                : String(localized: "Move \(count) to Immich Bin…")
            menu.addItem(withTitle: binTitle, action: #selector(moveToBin), keyEquivalent: "")
                .target = self
        }

        // A scoped album the account may not change is not offered: the
        // server would refuse it, and the menu is where that should show.
        guard let scoped = albumCommands.scoped
            .flatMap({ scoped in albumCommands.writable.first { $0.id == scoped.id } })
        else {
            guard !albumCommands.writable.isEmpty else { return }
            let remove = menu.addItem(
                withTitle: String(localized: "Remove from Immich Album"), action: nil, keyEquivalent: "")
            let removeSubmenu = NSMenu()
            for album in albumCommands.writable {
                let item = removeSubmenu.addItem(
                    withTitle: album.name, action: #selector(removeFromAlbum(_:)), keyEquivalent: "")
                item.target = self
                item.representedObject = album.id
            }
            remove.submenu = removeSubmenu
            return
        }
        let title = count == 1
            ? String(localized: "Remove from “\(scoped.name)”")
            : String(localized: "Remove \(count) from “\(scoped.name)”")
        let item = menu.addItem(
            withTitle: title, action: #selector(removeFromScopedAlbum), keyEquivalent: "")
        item.target = self
        scopedAlbumID = scoped.id
    }

    /// The Delete group's "Move to Bin…" is on the menu and would send the
    /// whole selection to the Immich bin: one item for one destination. It
    /// stays rather than the Immich one because it carries the Delete key and
    /// ⌘Z, and its confirmation names the Immich bin.
    private var deleteCoversImmichBin: Bool {
        !binCommands.inLocalBin && binCommands.canDelete && binCommands.deleteIsImmichBin()
    }

    @objc private func addToAlbum(_ sender: NSMenuItem) {
        if let id = sender.representedObject as? String { onAddToAlbum(id) }
    }
    @objc private func removeFromAlbum(_ sender: NSMenuItem) {
        if let id = sender.representedObject as? String { onRemoveFromAlbum(id) }
    }
    @objc private func removeFromScopedAlbum() {
        if let id = scopedAlbumID { onRemoveFromAlbum(id) }
    }
    @objc private func newAlbum() { onNewAlbum() }
    @objc private func addToLocalAlbum(_ sender: NSMenuItem) {
        if let id = sender.representedObject as? AlbumID { onAddToLocalAlbum(id) }
    }
    @objc private func removeFromLocalAlbum(_ sender: NSMenuItem) {
        if let id = sender.representedObject as? AlbumID { onRemoveFromLocalAlbum(id) }
    }
    @objc private func removeFromScopedLocalAlbum() {
        if let id = scopedLocalAlbumID { onRemoveFromLocalAlbum(id) }
    }
    @objc private func newLocalAlbum() { onNewLocalAlbum() }
    @objc private func moveToBin() { onMoveToBin() }
    @objc private func restoreFromBin() { onRestoreFromBin() }

    @objc private func removeSelection() { onRemove() }
    @objc private func deleteToBin() { binCommands.delete() }
    @objc private func putBack() { binCommands.putBack() }
    @objc private func moveToTrash() { binCommands.moveToTrash() }
    @objc private func createVirtualCopy() { onCreateVirtualCopy() }

    @objc private func openInNewTab(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? AssetID else { return }
        let selection = Set(collectionView.selectionIndexPaths.compactMap { contents.id(at: $0) })
        onOpenInNewTab(id, selection)
    }

    @objc private func openInSplitRight(_ sender: NSMenuItem) {
        openInSplit(sender, direction: .right)
    }

    @objc private func openInSplitDown(_ sender: NSMenuItem) {
        openInSplit(sender, direction: .bottom)
    }

    /// The same two things as "Open in New Tab", in a new pane beside this
    /// grid's own. The workspace is the window's; `ownerID` names the tab.
    private func openInSplit(_ sender: NSMenuItem, direction: SplitDirection) {
        guard let id = sender.representedObject as? AssetID,
              let workspace = (view.window?.windowController as? LibraryWindowController)?.workspace,
              let tab = workspace.tab(ownerID)
        else { return }
        let selection = Set(collectionView.selectionIndexPaths.compactMap { contents.id(at: $0) })
        workspace.openInSplit(
            config: tab.viewerConfig(item: id, within: selection),
            targetLeafID: workspace.tree.leaf(containing: tab.id)?.id,
            direction: direction
        )
    }

    @objc private func openInNewWindow(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? AssetID else { return }
        let selection = Set(collectionView.selectionIndexPaths.compactMap { contents.id(at: $0) })
        onOpenInNewWindow(id, selection)
    }

    @objc private func revealSelection() { onRevealInFinder() }

    /// `⌘C`.
    ///
    /// A responder-chain action, deliberately not a menu key equivalent on a
    /// command of ours: a key equivalent is matched before the responder chain
    /// runs, so claiming ⌘C would take it from every text field in the window —
    /// the note editor and the filename search among them, where it has to go
    /// on meaning "copy this text". As an action it reaches whoever is first
    /// responder, which is this grid when the grid has focus and an
    /// `NSTextView` when one does, and the stock Edit ▸ Copy item enables and
    /// disables itself accordingly.
    @objc func copy(_ sender: Any?) { copySelectedMedia() }

    @objc private func copySelectedMedia() {
        guard !isEditingText else { return }
        let ids = Set(collectionView.selectionIndexPaths.compactMap {
            contents.id(at: $0)
        })
        guard !ids.isEmpty else { return }
        onCopyMedia(ids)
    }

    /// Only answer ⌘C when there is something to copy, so the menu item greys
    /// out rather than looking live over an empty selection.
    func validateUserInterfaceItem(_ item: any NSValidatedUserInterfaceItem) -> Bool {
        if item.action == #selector(copy(_:)) {
            return !isEditingText && !collectionView.selectionIndexPaths.isEmpty
        }
        return true
    }

    @objc private func copySelectedFilenames() { copySelection(.filename) }
    @objc private func copySelectedPaths() { copySelection(.path) }

    /// In grid order, which is what `selectionIndexPaths` sorted gives us and
    /// what a pasted list has to come out in.
    private func copySelection(_ field: LibraryProjectModel.CopyField) {
        let assets = collectionView.selectionIndexPaths.sorted()
            .compactMap { contents.id(at: $0) }
            .compactMap { contents.item($0) }
        guard !assets.isEmpty else { return }
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.setString(
            LibraryProjectModel.pasteboardText(field, for: assets), forType: .string
        )
    }

    func update(
        contents: GridContents,
        version: Int,
        cellWidth: Double,
        selection: Set<AssetID>,
        isEditingText: Bool,
        notedIDs: Set<AssetID>,
        importedFiles: Set<FileID>,
        editedTiles: [AssetID: String],
        ratingOverrides: [AssetID: Rating],
        showsTimeline: Bool
    ) {
        // The user asked for the axis "where the scrollbar is" — replacing it,
        // not standing beside it. Two vertical controls doing the same job is
        // the thing they were complaining about the absence of.
        if scrollView.hasVerticalScroller == showsTimeline {
            scrollView.hasVerticalScroller = !showsTimeline
        }
        // Before the early return below: a selection can change without the
        // items changing at all, which is most of the time.
        wantedSelection = selection
        self.isEditingText = isEditingText
        applySelection()
        // Before the early return: a note is written without the items
        // changing at all, which is the whole point of the badge being live.
        // Only the tiles that gained or lost one are touched.
        if notedIDs != self.notedIDs {
            let changed = notedIDs.symmetricDifference(self.notedIDs)
            self.notedIDs = notedIDs
            reconfigureCells(withIDs: changed)
        }
        // Every tile on screen, not a computed few: the set is keyed by file
        // and a card's worth at most, and it changes when an import ends.
        if importedFiles != self.importedFiles {
            self.importedFiles = importedFiles
            for path in collectionView.indexPathsForVisibleItems() {
                guard let id = contents.id(at: path), let item = contents.item(id),
                      let cell = collectionView.item(at: path) as? AssetCell
                else { continue }
                configure(cell, with: item)
            }
        }
        // The same for edits: the provider has already dropped the decoded
        // tiles whose look changed, so redrawing them fetches the new one.
        if editedTiles != self.editedTiles {
            let changed = Set(editedTiles.keys).union(self.editedTiles.keys)
                .filter { editedTiles[$0] != self.editedTiles[$0] }
            self.editedTiles = editedTiles
            reconfigureCells(withIDs: changed)
        }
        // A number key: the tiles answer now, ahead of the fetch that will
        // confirm it. Only the ones whose answer changed are touched.
        if ratingOverrides != self.ratingOverrides {
            let changed = Set(ratingOverrides.keys).union(self.ratingOverrides.keys)
                .filter { ratingOverrides[$0] != self.ratingOverrides[$0] }
            self.ratingOverrides = ratingOverrides
            reconfigureCells(withIDs: changed)
        }
        var layoutChanged = false
        if abs(cellWidth - self.cellWidth) > 0.5 {
            self.cellWidth = cellWidth
            layoutChanged = true
        }
        // Cheap and comparing-first; `viewWillLayout` is the hook that fires
        // when the accessories' heights move without a SwiftUI pass.
        applyContentInsets()
        // The thumbnail-size slider moves every item in the grid, exactly as a
        // resize does. Without this, sizing the tiles up threw you somewhere
        // else in the shoot — the same bug, reached by a different control.
        if layoutChanged {
            preservePlace {
                configureLayout()
                layout.invalidateLayout()
            }
        }

        // Called on every SwiftUI pass — each scan tick, each slider pixel —
        // so the cheap comparison has to come first.
        guard version != itemsVersion else { return }
        // `isSameLayout` compares against the model's previous contents, which
        // are only what is on screen if this grid showed that version. A grid
        // that was just created, or missed a version, has to reload.
        let isSameLayout = contents.isSameLayout && version == itemsVersion &+ 1
        itemsVersion = version

        let previous = self.contents
        guard !isSameLayout else {
            self.contents = contents
            // Same identities in the same places: nothing moves, so there is
            // nothing to reload — only the visible tiles whose data changed.
            // Pass B filling in a clip's duration, a reconciliation flagging a
            // file missing, a RAW landing beside a JPEG.
            reconfigureVisibleCells(changedFrom: previous)
            reconfigureVisibleHeaders()
            applySelection()
            return
        }
        // Read before the contents change: the anchor names the item on screen
        // now, and only the outgoing contents can say which that is. The
        // recorded anchor first — it is the user's place, kept exact through
        // every geometry change, where a fresh capture after a clamped
        // restore would read a slightly different one and drift.
        let anchor = seededAnchor ?? placeAnchor ?? captureAnchor()
        self.contents = contents
        reloadItems(keeping: anchor)
        applySeededPlace()
        // New sections, new bands. After the reload, so the layout has the rows
        // it is being asked about.
        reportTimeline(recomputingDays: true)
    }

    /// Puts the model's selection onto the collection view.
    ///
    /// Assigning `selectionIndexPaths` does not call the delegate, so this
    /// cannot loop back through `publishSelection` — and it is compared first,
    /// so an unchanged selection touches nothing.
    private func applySelection() {
        let wanted = Set(wantedSelection.compactMap { contents.indexPath(for: $0) })
        guard wanted != collectionView.selectionIndexPaths else { return }
        collectionView.selectionIndexPaths = wanted
    }

    private func reconfigureVisibleCells(changedFrom previous: GridContents) {
        for path in collectionView.indexPathsForVisibleItems() {
            guard let item = contents.item(at: path),
                  let cell = collectionView.item(at: path) as? AssetCell
            else { continue }
            let id = item.id
            let isPaired = pairedIDs.contains(id)
            let copyGroup = contents.copyGroups[id]
            guard previous.item(id) != item
                    || previous.pairedIDs.contains(id) != isPaired
                    || previous.copyGroups[id] != copyGroup
            else { continue }
            configure(cell, with: item)
        }
    }

    /// Everything a tile draws besides its asset, in one place: four routes
    /// reach a cell, and they must not disagree about any of it.
    private func configure(_ cell: AssetCell, with item: Asset) {
        cell.configure(
            with: item, rating: ratingOverrides[item.id] ?? item.rating,
            pairedRawName: contents.pairs[item.id]?.raw.filename, hasNote: notedIDs.contains(item.id),
            isEdited: editedTiles[item.id] != nil, isImported: importedFiles.contains(item.fileID),
            copyGroup: contents.copyGroups[item.id],
            provider: provider, ownerID: ownerID
        )
    }

    /// Redraws just these tiles, if they happen to be on screen.
    private func reconfigureCells(withIDs ids: Set<AssetID>) {
        guard !ids.isEmpty else { return }
        for path in collectionView.indexPathsForVisibleItems() {
            guard let id = contents.id(at: path), ids.contains(id),
                  let item = contents.item(id),
                  let cell = collectionView.item(at: path) as? AssetCell
            else { continue }
            configure(cell, with: item)
        }
    }

    /// Puts new contents on screen without losing the user's place.
    ///
    /// A plain `reloadData`, not a diff. The diffable snapshot this replaced
    /// was never animated anyway, and building one for a sectioned library
    /// cost time proportional to the square of its size. A reload asks the
    /// data source only about what is on screen, and the layout answers in
    /// arithmetic, so its cost grows with the number of days, not of files.
    ///
    /// Pass B keeps correcting capture dates while the user scrolls, so items
    /// really do get inserted above the viewport. Without the anchor the
    /// content under the pointer slides away every few hundred milliseconds
    /// during a first scan.
    private func reloadItems(keeping anchor: PlaceAnchor?) {
        Trace.note("grid reload: \(contents.items.count) items")
        configureLayout()
        collectionView.reloadData()
        collectionView.layoutSubtreeIfNeeded()
        // A scroll request that arrived before the item existed resolves here
        // rather than being dropped.
        if pendingScrollTarget != nil {
            applyPendingScroll()
        } else if let anchor {
            restore(anchor)
        }
        // The document's height moved; that is not the user scrolling.
        settledGeometry = currentGeometry
        // After the scroll, so a restored selection survives it. A reload
        // also forgets the collection view's own selection, whose index paths
        // no longer mean the same items.
        applySelection()
        reconfigureVisibleHeaders()
    }

    private func configureLayout() {
        layout.targetCellWidth = cellWidth
        layout.captionHeight = AssetCell.captionHeight
        layout.headerHeight = groupsByDay ? DateHeaderView.height : 0
    }

    private func reconfigureVisibleHeaders() {
        guard groupsByDay else { return }
        let kind = NSCollectionView.elementKindSectionHeader
        for path in collectionView.indexPathsForVisibleSupplementaryElements(ofKind: kind) {
            guard let header = collectionView.supplementaryView(
                forElementKind: kind, at: path
            ) as? DateHeaderView
            else { continue }
            configure(header, section: path.section)
        }
    }
}

/// A day header above a run of frames.
///
/// `NSView` rather than anything SwiftUI-hosted: these are recycled with the
/// same aggression as the cells, and an `NSHostingView` per header undoes the
/// reason this grid is AppKit in the first place.
final class DateHeaderView: NSView, NSCollectionViewElement {
    static let height: CGFloat = 34

    var title: String = "" { didSet { label.stringValue = title } }
    var count: Int = 0 {
        didSet {
            countLabel.stringValue = count.formatted()
            countLabel.isHidden = count == 0
        }
    }

    private let label = NSTextField(labelWithString: "")
    private let countLabel = NSTextField(labelWithString: "")

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        // Headers scroll with their day (see `makeLayout`), so nothing ever
        // passes underneath them and the `NSVisualEffectView` that used to
        // back each recycled header — a live blur per section — bought
        // nothing.

        label.font = .preferredFont(forTextStyle: .headline)
        label.translatesAutoresizingMaskIntoConstraints = false
        addSubview(label)

        countLabel.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        countLabel.textColor = .secondaryLabelColor
        countLabel.translatesAutoresizingMaskIntoConstraints = false
        addSubview(countLabel)

        NSLayoutConstraint.activate([
            label.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            label.centerYAnchor.constraint(equalTo: centerYAnchor),

            countLabel.leadingAnchor.constraint(equalTo: label.trailingAnchor, constant: 8),
            countLabel.centerYAnchor.constraint(equalTo: label.firstBaselineAnchor, constant: -4),
            countLabel.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -12),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }
}

// MARK: - Data source

extension AssetGridController: NSCollectionViewDataSource {
    func numberOfSections(in collectionView: NSCollectionView) -> Int {
        contents.sections.count
    }

    func collectionView(_ collectionView: NSCollectionView, numberOfItemsInSection section: Int) -> Int {
        contents.sections.indices.contains(section) ? contents.sections[section].range.count : 0
    }

    func collectionView(
        _ collectionView: NSCollectionView,
        itemForRepresentedObjectAt indexPath: IndexPath
    ) -> NSCollectionViewItem {
        let cell = collectionView.makeItem(withIdentifier: .asset, for: indexPath)
        guard let cell = cell as? AssetCell, let item = contents.item(at: indexPath) else { return cell }
        // Once per cell, not per configure: cells are recycled.
        if cell.onAccessibilityOpen == nil {
            cell.onAccessibilityOpen = { [weak self] id in self?.openItem(id) }
        }
        configure(cell, with: item)
        return cell
    }

    func collectionView(
        _ collectionView: NSCollectionView,
        viewForSupplementaryElementOfKind kind: NSCollectionView.SupplementaryElementKind,
        at indexPath: IndexPath
    ) -> NSView {
        let view = collectionView.makeSupplementaryView(
            ofKind: kind, withIdentifier: .dateHeader, for: indexPath
        )
        // Configured on every path, including the one where the collection
        // view hands back something that is not ours. Returning an
        // unconfigured `DateHeaderView` from a `guard` is how the first day of
        // a library ended up with a blank band above it: that view is still
        // used, it is just never given a title.
        let header = (view as? DateHeaderView) ?? DateHeaderView()
        configure(header, section: indexPath.section)
        return header
    }

    /// Straight from the contents the collection view is showing. The old
    /// diffable source had to keep a copy of the titles, because during an
    /// `apply` it asked for headers against the *previous* snapshot; a reload
    /// has no such window.
    fileprivate func configure(_ header: DateHeaderView, section: Int) {
        guard contents.sections.indices.contains(section) else {
            header.title = ""
            header.count = 0
            return
        }
        let info = contents.sections[section]
        header.title = info.title
        header.count = info.range.count
    }
}

// MARK: - Prefetching

extension AssetGridController: NSCollectionViewPrefetching {
    func collectionView(_ collectionView: NSCollectionView, prefetchItemsAt indexPaths: [IndexPath]) {
        var ids: [AssetID] = []
        for path in indexPaths {
            if let id = contents.id(at: path) {
                prefetched[path] = id
                ids.append(id)
            }
        }
        onPrefetch(ids)
        provider.prefetch(items(at: indexPaths), for: ownerID)
    }

    /// The half that matters. On a 12 MB/s link one abandoned 2 MB read costs
    /// ~170 ms of the machine's whole I/O budget, so a fast scroll has to be
    /// able to take its requests back.
    func collectionView(_ collectionView: NSCollectionView, cancelPrefetchingForItemsAt indexPaths: [IndexPath]) {
        let items = indexPaths.compactMap { path -> Asset? in
            guard let id = prefetched.removeValue(forKey: path) else { return nil }
            return contents.item(id)
        }
        provider.cancelPrefetch(items, for: ownerID)
    }

    /// Through the sections, not by index: with day sections `path.item` is
    /// an offset within its section, and indexing the flat list by it would
    /// prefetch the wrong thumbnails for every section after the first.
    private func items(at indexPaths: [IndexPath]) -> [Asset] {
        indexPaths.compactMap { contents.item(at: $0) }
    }
}

// MARK: - Selection

extension AssetGridController: NSCollectionViewDelegate {
    func collectionView(_ collectionView: NSCollectionView, didSelectItemsAt indexPaths: Set<IndexPath>) {
        publishSelection()
    }

    func collectionView(_ collectionView: NSCollectionView, didDeselectItemsAt indexPaths: Set<IndexPath>) {
        publishSelection()
    }

    private func publishSelection() {
        provider.clearOriginalTiles(for: ownerID)
        let ids = collectionView.selectionIndexPaths.compactMap { contents.id(at: $0) }
        onSelectionChange(Set(ids))
    }

    // MARK: Dragging images (docs/TABS-AND-SPLITS-PLAN.md §4.4, D8)

    // A press on a tile drags it; a press on the background stays the
    // marquee (`ContextMenuCollectionView.mouseDown` keeps those). The drag
    // carries the tile pressed on — or, when that tile is part of a larger
    // selection, the whole selection in grid order — as one pasteboard item.

    func collectionView(_ collectionView: NSCollectionView, canDragItemsAt indexPaths: Set<IndexPath>, with event: NSEvent) -> Bool {
        pendingDrag = nil
        let point = collectionView.convert(event.locationInWindow, from: nil)
        guard let pressed = collectionView.indexPathForItem(at: point) ?? indexPaths.min(),
              let primary = contents.id(at: pressed)
        else { return false }
        let selected = collectionView.selectionIndexPaths
        let paths = selected.contains(pressed) && selected.count > 1 ? selected.sorted() : [pressed]
        let ids = paths.compactMap { contents.id(at: $0) }
        pendingDrag = (ids.isEmpty ? [primary] : ids, primary, pressed)
        return true
    }

    func collectionView(_ collectionView: NSCollectionView, pasteboardWriterForItemAt indexPath: IndexPath) -> (any NSPasteboardWriting)? {
        // One item for the whole drag, on the tile pressed on.
        guard let pending = pendingDrag, indexPath == pending.path else { return nil }
        return WorkspaceDragCoordinator.shared.beginAssetDrag(
            from: collectionView, sourceTabID: ownerID, assetIDs: pending.ids, primaryID: pending.primary
        )
    }

    func collectionView(
        _ collectionView: NSCollectionView, draggingSession session: NSDraggingSession,
        willBeginAt screenPoint: NSPoint, forItemsAt indexPaths: Set<IndexPath>
    ) {
        guard let pending = pendingDrag else { return }
        session.animatesToStartingPositionsOnCancelOrFail = false
        session.draggingFormation = .none
        let thumbnail = provider.cached(pending.primary, for: ownerID)?.image
        let itemFrame = collectionView.layoutAttributesForItem(at: pending.path)?.frame ?? .zero
        let size = WorkspaceDragImages.fittedSize(of: thumbnail, within: itemFrame.size)
        let image = WorkspaceDragImages.asset(
            thumbnail, size: size, count: pending.ids.count,
            appearance: collectionView.effectiveAppearance,
            scale: collectionView.window?.backingScaleFactor ?? 2
        )
        let frame = CGRect(
            x: itemFrame.midX - image.size.width / 2, y: itemFrame.midY - image.size.height / 2,
            width: image.size.width, height: image.size.height
        )
        session.enumerateDraggingItems(
            options: [], for: collectionView, classes: [NSPasteboardItem.self], searchOptions: [:]
        ) { item, _, _ in
            item.setDraggingFrame(frame, contents: image)
        }
    }

    func collectionView(
        _ collectionView: NSCollectionView, draggingSession session: NSDraggingSession,
        endedAt screenPoint: NSPoint, dragOperation operation: NSDragOperation
    ) {
        pendingDrag = nil
        WorkspaceDragCoordinator.shared.assetDragEnded(operation: operation)
    }
}

/// `NSCollectionView` builds no context menu of its own, and there is no
/// delegate callback for one — `menu(for:)` is the only hook, and it is on the
/// view. Hence a subclass rather than anything cleverer.
final class ContextMenuCollectionView: NSCollectionView {
    var onContextMenu: ((IndexPath?) -> NSMenu?)?
    /// A middle click on an item.
    var onMiddleClick: ((IndexPath) -> Void)?
    /// The item the middle button went down on.
    private var middlePress: IndexPath?
    /// Return true to consume the event.
    var onKeyDown: ((NSEvent) -> Bool)?
    /// Called whenever a marquee changes the selection, so the model keeps up
    /// with the drag rather than learning about it on mouse-up.
    var onSelectionChanged: (() -> Void)?
    /// The grid's lookups between positions and items, for the range anchor.
    var itemID: ((IndexPath) -> AssetID?)?
    var indexPathOfItem: ((AssetID) -> IndexPath?)?

    /// Where a ⇧-click's range starts: the last item clicked without ⇧.
    private var rangeAnchor: AssetID?
    /// What a ⌘-click had picked besides the anchor, which a ⇧-click keeps,
    /// as in Finder's lists. The range itself is replaced on each ⇧-click.
    private var rangeBase: Set<AssetID> = []
    /// The selection as it stood when the anchor was last set. Anything that
    /// changes the selection without a click — the model applying one after
    /// the viewer closes, the arrow keys, ⌘A, a restored scope — leaves it
    /// behind, and `rebasedAnchor` re-anchors from there.
    private var anchoredSelection: Set<AssetID> = []

    private var selectedItemIDs: Set<AssetID> {
        Set(selectionIndexPaths.compactMap { itemID?($0) })
    }

    /// Where a ⇧-click's range starts once the selection may have moved on
    /// without a click. Finder's rule: the anchor follows the last singly-
    /// selected item.
    ///
    /// - Unchanged since the anchor was set: the anchor stands, and so does
    ///   what ⌘ had picked beside it.
    /// - One item selected: that item is the anchor.
    /// - Several, still holding the anchor (⇧-arrow grew the range, ⌘A): the
    ///   anchor stands, without the ⌘ picks.
    /// - Several, without it: no anchor, so the range starts at the first
    ///   selected item.
    ///
    /// Pure: nothing here is AppKit's, so it can move to a package and be
    /// tested there.
    static func rebasedAnchor<ID: Hashable>(
        _ anchor: ID?, setAgainst: Set<ID>, current: Set<ID>
    ) -> (anchor: ID?, keepsBase: Bool) {
        if current == setAgainst { return (anchor, true) }
        if current.count == 1 { return (current.first, false) }
        if let anchor, current.contains(anchor) { return (anchor, false) }
        return (nil, false)
    }

    override func keyDown(with event: NSEvent) {
        if onKeyDown?(event) == true { return }
        super.keyDown(with: event)
    }

    /// `NSCollectionView.selectAll` / `deselectAll` mutate `selectionIndexPaths`
    /// without invoking `NSCollectionViewDelegate`, so publish the change here
    /// to keep the model, selection count, and Inspector sidebar in sync.
    override func selectAll(_ sender: Any?) {
        super.selectAll(sender)
        onSelectionChanged?()
    }

    override func deselectAll(_ sender: Any?) {
        super.deselectAll(sender)
        onSelectionChanged?()
    }

    // MARK: - Marquee

    private let marquee: NSView = {
        let view = NSView()
        view.wantsLayer = true
        view.layer?.backgroundColor = NSColor.selectedContentBackgroundColor
            .withAlphaComponent(0.18).cgColor
        view.layer?.borderColor = NSColor.selectedContentBackgroundColor.cgColor
        view.layer?.borderWidth = 1
        view.layer?.cornerRadius = 2
        view.isHidden = true
        return view
    }()

    /// A live marquee, tracked here rather than left to `NSCollectionView`.
    ///
    /// AppKit's own rubber band draws the rectangle while you drag but only
    /// applies the selection when you let go, so a drag across forty frames
    /// showed nothing until the mouse came up — you could not tell what you
    /// were about to select. This tracks the drag and sets the selection on
    /// every step.
    ///
    /// Only when the drag *starts on empty space*. A press on an item is
    /// AppKit's: click-to-select, shift and command ranges, and item dragging
    /// all keep their standard behaviour.
    override func mouseDown(with event: NSEvent) {
        // Any press in the grid takes the keyboard, the background and a
        // marquee included: after typing in the search field and dragging a
        // marquee, the next digit or Delete is meant for what was just
        // selected, not for the field.
        window?.makeFirstResponder(self)
        let start = convert(event.locationInWindow, from: nil)
        if let path = indexPathForItem(at: start) {
            let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
            // ⇧-click selects the range, in grid order across the day
            // sections. `NSCollectionView` reads ⇧ as ⌘, a toggle.
            if flags.contains(.shift), !flags.contains(.command) {
                selectRange(to: path)
                return
            }
            super.mouseDown(with: event)
            let selected = selectedItemIDs
            rangeAnchor = itemID?(path)
            rangeBase = flags.contains(.command)
                ? selected.subtracting([rangeAnchor].compactMap { $0 })
                : []
            anchoredSelection = selected
            return
        }

        let additive = event.modifierFlags.contains(.shift)
            || event.modifierFlags.contains(.command)
        let base = additive ? selectionIndexPaths : []
        var dragged = false

        // Above the cells, and re-added rather than assumed: the collection
        // view reorders its subviews as it recycles. Re-resolve dynamic colours
        // for the current appearance and accent colour on each drag.
        effectiveAppearance.performAsCurrentDrawingAppearance {
            marquee.layer?.backgroundColor = NSColor.selectedContentBackgroundColor
                .withAlphaComponent(0.18).cgColor
            marquee.layer?.borderColor = NSColor.selectedContentBackgroundColor.cgColor
        }
        addSubview(marquee, positioned: .above, relativeTo: nil)

        while let next = window?.nextEvent(matching: [.leftMouseDragged, .leftMouseUp]) {
            if next.type == .leftMouseUp { break }
            let point = convert(next.locationInWindow, from: nil)
            // A few pixels of slop, so a click that trembles is still a click.
            if !dragged, abs(point.x - start.x) < 3, abs(point.y - start.y) < 3 { continue }
            dragged = true

            let rect = NSRect(
                x: min(start.x, point.x), y: min(start.y, point.y),
                width: abs(point.x - start.x), height: abs(point.y - start.y)
            )
            marquee.frame = rect
            marquee.isHidden = false

            let hit = indexPaths(intersecting: rect)
            let wanted = additive ? base.union(hit) : hit
            if wanted != selectionIndexPaths {
                selectionIndexPaths = wanted
                onSelectionChanged?()
            }
            autoscroll(with: next)
        }

        marquee.isHidden = true
        if !dragged {
            // A click on the background clears the selection, the way every
            // Mac list does.
            if !additive, !selectionIndexPaths.isEmpty {
                selectionIndexPaths = []
                onSelectionChanged?()
            }
        }
    }

    /// The anchor through `target`, plus whatever ⌘ had picked. With no anchor
    /// (nothing clicked yet, or it has left the grid) the range starts at the
    /// first selected item, and with nothing selected it is the click alone.
    /// A selection changed since the anchor was set re-anchors first; see
    /// `rebasedAnchor`.
    private func selectRange(to target: IndexPath) {
        let rebased = Self.rebasedAnchor(rangeAnchor, setAgainst: anchoredSelection, current: selectedItemIDs)
        rangeAnchor = rebased.anchor
        if !rebased.keepsBase { rangeBase = [] }
        let anchored = rangeAnchor.flatMap { indexPathOfItem?($0) }
        let anchorPath = anchored ?? selectionIndexPaths.min() ?? target
        if anchored == nil {
            rangeAnchor = itemID?(anchorPath)
            rangeBase = []
        }
        let (low, high) = anchorPath <= target ? (anchorPath, target) : (target, anchorPath)
        var range = Set<IndexPath>()
        for section in low.section...high.section {
            let count = numberOfItems(inSection: section)
            guard count > 0 else { continue }
            let first = section == low.section ? low.item : 0
            let last = section == high.section ? high.item : count - 1
            guard first <= last else { continue }
            for item in first...last { range.insert(IndexPath(item: item, section: section)) }
        }
        let kept = Set(rangeBase.compactMap { indexPathOfItem?($0) })
        let wanted = range.union(kept)
        anchoredSelection = Set(wanted.compactMap { itemID?($0) })
        guard wanted != selectionIndexPaths else { return }
        selectionIndexPaths = wanted
        onSelectionChanged?()
    }

    private func indexPaths(intersecting rect: NSRect) -> Set<IndexPath> {
        guard let layout = collectionViewLayout else { return [] }
        return Set(
            layout.layoutAttributesForElements(in: rect)
                .filter { $0.representedElementCategory == .item && $0.frame.intersects(rect) }
                .compactMap(\.indexPath)
        )
    }

    override func otherMouseDown(with event: NSEvent) {
        guard event.buttonNumber == 2 else {
            super.otherMouseDown(with: event)
            return
        }
        middlePress = indexPathForItem(at: convert(event.locationInWindow, from: nil))
    }

    /// On release over the item the press was on.
    override func otherMouseUp(with event: NSEvent) {
        guard event.buttonNumber == 2 else {
            super.otherMouseUp(with: event)
            return
        }
        defer { middlePress = nil }
        guard let path = indexPathForItem(at: convert(event.locationInWindow, from: nil)),
              path == middlePress
        else { return }
        onMiddleClick?(path)
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        let point = convert(event.locationInWindow, from: nil)
        return onContextMenu?(indexPathForItem(at: point))
    }
}

extension NSUserInterfaceItemIdentifier {
    static let asset = NSUserInterfaceItemIdentifier("AssetCell")
    static let dateHeader = NSUserInterfaceItemIdentifier("DateHeaderView")
}

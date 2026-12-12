import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI
import UniformTypeIdentifiers

struct LibraryDetailView: View {
    /// The tab whose grid this is. The view is made per tab (`.id(tab.id)`).
    let tab: WorkspaceTabModel
    /// For "Open in New Tab".
    let workspace: WorkspaceController
    let places: GridPlaceStore
    /// The height of the tab strip and chip row lying over the top.
    var topBarsHeight: CGFloat = 0
    /// This grid's pane is the focused one: only then may it take the
    /// window's keys on its own (a split pane beside it must not).
    var isActivePane = true

    private var model: LibraryProjectModel { tab.project }
    private var viewer: ViewerModel { tab.viewer }
    private var develop: DevelopModel { tab.develop }
    // The chip row, the scan line and the result banner are the content split
    // item's AppKit accessories now (`LibraryWindowController`, step 3 of the
    // shell plan): their heights are the pane's real safe area, which the
    // grid's scroll view reads itself — there is nothing here to measure, and
    // no inset arguments for the grid.
    @State private var scrubber = GridScrubber()

    /// Only under the date sort, and absent rather than empty otherwise: an
    /// axis over a filename order would be a lie, which is the same reason the
    /// day headers are not there either. `groupsByDay` is that one decision,
    /// so the two can never disagree.
    private var showsTimeline: Bool { tab.groupsByDay && !tab.items.isEmpty }

    var body: some View {
        ZStack(alignment: .top) {
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                // Takes its width from the grid rather than floating over it:
                // an axis sitting on top of the first column of thumbnails
                // would cover the pictures this app exists to show. On the
                // left since 2026-12-01 (the user): the grid's own scroller
                // keeps the right edge.
                .padding(.leading, showsTimeline ? DateTimelineScroller.width : 0)
                // The grid fills the pane on every edge and insets itself from
                // the safe area, where the toolbar's and the accessories'
                // heights arrive: a translucent toolbar (or chip band) over
                // nothing is indistinguishable from an opaque one, and the
                // safe area is what the scroll-edge pocket measures too.
                .ignoresSafeArea()

            if showsTimeline {
                HStack(spacing: 0) {
                    // The pane's top bars start at `y = 0`, so ignore the
                    // window's top safe area and rest directly below them.
                    TimelineColumn(tab: tab, scrubber: scrubber)
                        .frame(width: DateTimelineScroller.width)
                    Spacer(minLength: 0)
                }
                .padding(.top, topBarsHeight)
                .ignoresSafeArea(edges: .top)
            }

            // The same card the viewer puts over the picture, over the grid
            // instead. Bottom-centre in both, so the thing that appears when
            // you press `t` is in the place you already learned it to be.
            if let notingID = tab.notingID {
                // Behind the card and over everything else, so a click anywhere
                // else commits the note and puts it away — the popover writes
                // on every path out, including this one.
                Color.clear
                    .contentShape(.rect)
                    .onTapGesture { tab.notingID = nil }
                    .ignoresSafeArea()

                VStack {
                    Spacer()
                    NotePopover(model: model, assetID: notingID) { tab.notingID = nil }
                        .padding(.bottom, 32)
                }
                .transition(.opacity)
            }
        }
        .animation(.snappy(duration: 0.15), value: tab.notingID)
        // Copy's "Copy what?" is asked once for the window, not per pane:
        // `WindowSheetsRoot`.
        // Finder's photos and folders land on the window's drop overlay
        // (`FinderDropOverlayView`), which asks which way to add them.
        // The grid's half of the inspector has left for the split view: the
        // library window is AppKit now (docs/APPKIT-SHELL-PLAN.md, step 2), and
        // `LibraryWindowController` hosts this view, inside its pane
        // (`TabContentController`), in the content item of an
        // `NSSplitViewController`, with `InspectorPanel` in an inspector item
        // bound both ways to `LibraryProjectModel.showsInspector`. The toolbar — the
        // filter menus, the size slider, the inspector toggle and the filename
        // search — is the window's own now, built in `LibraryToolbar`.
    }

    /// The grid's "New Album…": asks for the name, creates the album with the
    /// selection in it. No confirmation — creating an album changes nothing
    /// that existed before, and it can be deleted from the sidebar.
    private func newAlbum() {
        let selection = tab.selection
        guard let name = TextAlert.ask(
            title: String(localized: "New Album"),
            message: selection.isEmpty
                ? nil
                : String(localized: "The selected photos are added to it."),
            placeholder: String(localized: "Album name"),
            button: String(localized: "Create")
        ) else { return }
        model.newAlbum(name: name, containing: selection)
    }

    /// The same prompt for a library album. One wording for both kinds: an
    /// album is an album in the user's head, and which storage it lives in is
    /// the qualifier the menu above already carried.
    private func newLocalAlbum() {
        let selection = tab.selection
        guard let name = TextAlert.ask(
            title: String(localized: "New Album"),
            message: selection.isEmpty
                ? nil
                : String(localized: "The selected photos are added to it."),
            placeholder: String(localized: "Album name"),
            button: String(localized: "Create")
        ) else { return }
        model.newLocalAlbum(name: name, containing: selection)
    }

    /// Delete would send the whole selection to the Immich bin: every
    /// selected file is the account's own there, and none is a virtual copy
    /// (Delete removes a copy rather than binning its original). Then the
    /// Immich group's "Move to Immich Bin…" says the same thing twice.
    ///
    /// Read off `selectionOwnAssetCount`, which counts distinct own assets by
    /// each item's primary file — the same files counted here. That count
    /// lands asynchronously after a selection change, so a menu opened in that
    /// instant may judge by the previous selection; the cost is only which of
    /// two equivalent items shows, never what Delete does.
    private static func deleteIsImmichBin(_ tab: WorkspaceTabModel) -> Bool {
        let own = tab.selectionOwnAssetCount
        guard own > 0, tab.project.immichTrashEnabled,
              !tab.selection.contains(where: \.isVirtualCopy)
        else { return false }
        return own >= Set(tab.selection.map(\.fileID)).count
    }

    @ViewBuilder
    private var content: some View {
        if tab.items.isEmpty && !tab.isLoading && model.scan == nil {
            if tab.isOnImportSession {
                // The session's files arrive as its read finds them.
                if model.importSession.isReading { ReadingCardView(isImportSession: true) } else { NothingMatchesView(tab: tab) }
            } else if model.sources.isEmpty {
                EmptyLibraryView(onChoose: model.chooseMedia)
            } else if let card = tab.selectedCard, model.isReading(card) {
                // Not "nothing matches": the card's files arrive as the read
                // finds them, and until the first batch the grid is empty.
                ReadingCardView()
            } else if tab.isResolvingAlbumMembership {
                OpeningAlbumView()
            } else if tab.sidebarSelection == [.localBin] && !tab.isFiltered {
                EmptyBinView()
            } else {
                // The library is not empty; this scope and filter are. Naming
                // which is responsible is the difference between a dead end and
                // a click back to what you were looking at.
                NothingMatchesView(tab: tab)
            }
        } else {
            AssetGridView(
                contents: tab.contents,
                itemsVersion: tab.itemsVersion,
                provider: model.provider,
                ownerID: tab.id,
                selection: Binding(get: { tab.selection }, set: { tab.selection = $0 }),
                cellWidth: tab.gridCellWidth,
                notedIDs: model.notedIDs,
                importedFiles: tab.importedFiles,
                editedTiles: tab.editedTiles,
                ratingOverrides: model.ratingOverrides,
                scrollTarget: tab.scrollTarget,
                scrollPlacement: tab.scrollPlacement,
                showsTimeline: showsTimeline,
                onAnchorChange: tab.noteScrollAnchor,
                onPrefetch: model.notePrefetch,
                onOpen: { id in
                    // A grid linked to a full view beside it opens there.
                    guard !workspace.openInLinkedViewer(fromGrid: tab.id, item: id) else { return }
                    viewer.open(id, within: tab.selection)
                },
                onOpenInNewWindow: { tab.openInNewWindow(item: $0, within: $1) },
                onOpenInNewTab: { workspace.openTab(config: tab.viewerConfig(item: $0, within: $1)) },
                places: places,
                rows: tab.sidebarSelection,
                overlaidTopHeight: topBarsHeight,
                onToggleInspector: model.toggleInspector,
                onToggleEdit: {
                    develop.toggleEditFace(isPanelShown: model.showsInspector) { model.showsInspector = $0 }
                },
                onWriteNote: { tab.notingID = $0 },
                onRate: tab.setRating(_:forSelection:),
                onSetColorLabel: tab.setColorLabel(_:forSelection:),
                onCopyMedia: tab.requestCopyFiles,
                onTimeline: tab.updateTimeline,
                scrubber: scrubber,
                isEditingText: model.isEditingText,
                onRemove: tab.requestRemoveSelection,
                onRevealInFinder: tab.revealSelectionInFinder,
                onCreateVirtualCopy: tab.createVirtualCopiesOfSelection,
                onScrollTargetConsumed: tab.consumeScrollTarget,
                albumCommands: tab.gridAlbumCommands,
                onAddToAlbum: tab.addSelection(toAlbumID:),
                onRemoveFromAlbum: tab.removeSelection(fromAlbumID:),
                onNewAlbum: newAlbum,
                onAddToLocalAlbum: tab.addSelection(toLocalAlbumID:),
                onRemoveFromLocalAlbum: tab.removeSelection(fromLocalAlbumID:),
                onNewLocalAlbum: newLocalAlbum,
                onMoveToBin: tab.requestMoveSelectionToBin,
                onRestoreFromBin: tab.restoreSelectionFromBin,
                isCovered: viewer.isOpen,
                isActivePane: isActivePane,
                binCommands: GridBinCommands(
                    inLocalBin: tab.isInLocalBin,
                    // `requestDelete`'s own guard: a card and the Immich bin
                    // take nothing.
                    canDelete: tab.selectedCard == nil && !tab.isOnImportSession
                        && !tab.sidebarSelection.contains(.immichBin),
                    deleteIsImmichBin: { Self.deleteIsImmichBin(tab) },
                    delete: { tab.requestDelete(tab.selection) },
                    putBack: tab.putBackSelection,
                    moveToTrash: { tab.requestMoveToTrash(tab.selection) }
                )
            )
        }
    }
}

/// Reads the two observable properties the axis needs, and nothing else.
///
/// Its own view so that `visible` changing on every scroll frame invalidates
/// this and not `LibraryDetailView` — whose body builds the grid, and would
/// hand `updateNSViewController` a full pass per frame if it were watching.
private struct TimelineColumn: View {
    let tab: WorkspaceTabModel
    let scrubber: GridScrubber

    var body: some View {
        DateTimelineScroller(
            days: tab.timelineDays,
            visible: tab.timelineVisible,
            onScrub: { scrubber.scrub?($0) }
        )
    }
}

private struct EmptyLibraryView: View {
    let onChoose: (AddMode) -> Void

    var body: some View {
        ContentUnavailableView {
            Label("Drop photos or folders here", systemImage: "photo.on.rectangle.angled")
        } actions: {
            // The same two ways the drop overlay offers, in the same order.
            HStack(spacing: 10) {
                ForEach(AddMode.allCases) { mode in
                    Button {
                        onChoose(mode)
                    } label: {
                        Label(mode.title, systemImage: mode.systemImage)
                    }
                    .help(mode.hint)
                }
            }
            .controlSize(.large)
        }
    }
}

/// An Immich album or the Immich Bin whose members are still being looked up.
private struct OpeningAlbumView: View {
    var body: some View {
        VStack(spacing: 10) {
            ProgressView().controlSize(.small)
            Text("Opening the album…")
                .font(.callout)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// A camera card, or the import session, selected while it is still being
/// read.
private struct ReadingCardView: View {
    var isImportSession = false

    var body: some View {
        VStack(spacing: 10) {
            ProgressView().controlSize(.small)
            (isImportSession ? Text("Reading the import session…") : Text("Reading the card…"))
                .font(.callout)
                .foregroundStyle(.secondary)
            Text("Its photos and clips appear here as they are found.")
                .font(.caption)
                .foregroundStyle(.tertiary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// Mirume's own Bin, alone in the sidebar selection and empty. Not
/// "the selected sources hold no media": the Bin is not a source, and an
/// empty one is the normal state, with nothing to clear.
private struct EmptyBinView: View {
    var body: some View {
        ContentUnavailableView {
            Label("The Bin is empty", systemImage: "trash")
        } description: {
            Text("Photos and clips you delete wait here until you put them back or move them to the Trash.")
        }
    }
}

private struct NothingMatchesView: View {
    let tab: WorkspaceTabModel

    var body: some View {
        if isEmptyImmichBin {
            ContentUnavailableView {
                Label("The Immich Bin is empty", systemImage: "trash")
            } description: {
                Text("Photos and clips you delete on Immich wait here until you restore them or empty the bin.")
            }
        } else {
            ContentUnavailableView {
                Label(title, systemImage: systemImage)
            } description: {
                Text(reason)
            } actions: {
                Button("Show All Media") {
                    tab.setFilter(.none)
                    tab.select([])
                }
            }
        }
    }

    private var isEmptyImmichBin: Bool {
        !tab.isFiltered && tab.sidebarSelection == [.immichBin]
    }

    private var isAlbumScopeOnly: Bool {
        !tab.isFiltered
            && !tab.sidebarSelection.isEmpty
            && tab.sidebarSelection.allSatisfy {
                switch $0 {
                case .album, .immichAlbum: true
                default: false
                }
            }
    }

    private var isCameraScopeOnly: Bool {
        !tab.isFiltered
            && !tab.sidebarSelection.isEmpty
            && tab.sidebarSelection.allSatisfy {
                switch $0 {
                case .camera, .unknownCamera: true
                default: false
                }
            }
    }

    private var title: String {
        if isAlbumScopeOnly {
            return String(localized: "Empty Album")
        }
        if isCameraScopeOnly {
            return String(localized: "No Media")
        }
        return String(localized: "Nothing matches")
    }

    private var systemImage: String {
        if isAlbumScopeOnly { return "rectangle.stack" }
        if isCameraScopeOnly { return "camera" }
        return "line.3.horizontal.decrease.circle"
    }

    private var reason: String {
        let scoped = !tab.scope.isEverything
        if scoped && tab.isFiltered {
            return String(localized: "The selected sources and the active filter have nothing in common.")
        }
        if tab.isFiltered {
            return String(localized: "No media matches the active filter.")
        }
        if isAlbumScopeOnly {
            return tab.sidebarSelection.count == 1
                ? String(localized: "This album is empty.")
                : String(localized: "The selected albums are empty.")
        }
        if isCameraScopeOnly {
            return tab.sidebarSelection.count == 1
                ? String(localized: "No media from this camera.")
                : String(localized: "No media from the selected cameras.")
        }
        return String(localized: "The selected sources hold no media.")
    }
}

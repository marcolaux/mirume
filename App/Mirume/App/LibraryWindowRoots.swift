import AppKit
import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI

// The SwiftUI roots inside the AppKit library window. The panes are today's
// views; what lives here is the window-level wrapper each hosting root needs:
// the shared model injection, the window-scoped sheets and dialogs that used
// to hang off the `WindowGroup` root, and the launch-phase content.

/// Waiting and failed. `.ready` is not a case here — the controller swaps the
/// whole content view controller to the split view the moment the phase says
/// so, and a hosted view of it would only ever be a frame of blank.
struct LibraryLaunchView: View {
    let launch: LaunchState

    var body: some View {
        switch launch.phase {
        case .opening:
            ProgressView()
                .controlSize(.small)
        case .upgrading(let step):
            LibraryUpgradeView(step: step)
        case .failed(let message):
            LibraryUnavailableView(message: message)
        case .ready:
            Color.clear
        }
    }
}

/// The one-time rewrite of the library. Says what is happening and that the
/// photos are not part of it, since a long wait on first launch after an update
/// is exactly when someone wonders.
struct LibraryUpgradeView: View {
    let step: LibraryUpgradePhase

    /// Everything before this step, weighted by what each step measured: equal
    /// steps would sit still through the rebuild.
    private var fraction: Double {
        var done = 0.0
        for phase in LibraryUpgradePhase.allCases {
            if phase == step { break }
            done += phase.weight
        }
        return done
    }

    var body: some View {
        VStack(spacing: 12) {
            Text("Updating your library")
                .font(.headline)
            ProgressView(value: fraction)
                .frame(width: 280)
            Text("This happens once and can take about a minute. Your photos are not touched.")
                .font(.callout)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
        }
        .padding(32)
    }
}

/// The library refused to open. Nothing else in the app can work, so this
/// replaces the window rather than appearing as a dismissible alert.
struct LibraryUnavailableView: View {
    let message: String

    var body: some View {
        ContentUnavailableView {
            Label("The library could not be opened", systemImage: "exclamationmark.triangle")
        } description: {
            Text(message)
        }
        .padding()
    }
}

/// What belongs to the window rather than to a tab or the project, one owner:
/// created with the controller and injected into every hosting root. The
/// viewport, the layer state, the viewer's keyboard and the thumbnail size are
/// each tab's own (`WorkspaceTabModel`).
@MainActor
@Observable
final class LibraryWindowModels {
    let export: ExportModel
    /// Where each tab's grid stood, for the grid to come back to when its tab
    /// is selected again.
    @ObservationIgnored let gridPlaces = GridPlaceStore()
    /// Hands the window's keys to the focused pane's viewer host, for a
    /// viewer in a pane: the grid under the picture still holds them from
    /// before the viewer opened. Set by `LibraryWindowController`, through
    /// `WorkspaceContainerController`, which owns the hosts.
    @ObservationIgnored var claimPaneKeyboard: (() -> Void)?

    init(export: ExportModel) {
        self.export = export
    }
}

/// The shared model injection: the window's models, and the ones of the tab a
/// root is showing. Applied to each root with the tab it renders, so a tab
/// switch hands every view below the incoming tab's models.
struct WindowModelsInjection: ViewModifier {
    let models: LibraryWindowModels
    let tab: WorkspaceTabModel

    func body(content: Content) -> some View {
        content
            .environment(models)
            .environment(tab.viewport)
            .environment(tab.layerState)
            .environment(tab.develop)
    }
}

/// A pane's top bars, as its `WorkspaceLeafViewController` hosts them:
/// 1. The tab strip (D1: hidden while the window has one tab and one pane,
///    unless asked for).
/// 2. The grid's responsive header toolbar (`GridHeaderBar`) — constrained to
///    grid views only, never shown above a viewer pane so split viewers
///    utilize the full vertical height.
/// 3. The selected tab's chip row (§3.4 — describes the grid; absent in viewer).
///
/// They lie over the top of the grid rather than taking height from it, so
/// thumbnails keep scrolling underneath them; their combined height is
/// reported so the grid rests its content below and a pane viewer starts
/// cleanly beneath its tab strip.
struct LeafBarsRoot: View {
    let state: LeafPaneState
    let workspace: WorkspaceController
    let onHeight: (CGFloat) -> Void

    @AppStorage(AppSettings.Key.alwaysShowTabBar) private var alwaysShowTabBar = false

    var body: some View {
        let tab = workspace.tab(state.group.activeTabID)
        let showsStrip = alwaysShowTabBar || state.showsTabStrip
        // Only hide the grid bars when the viewer is mounted *in this pane*.
        // While Full-Window Focus Mode covers the whole window, keeping the
        // underlying grid bars steady prevents the grid from jumping during
        // the 0.15 s open/close fade.
        let isPaneViewerOpen = tab.map { $0.viewer.isOpen && workspace.fullWindowViewerTabID != $0.id } ?? false
        let showsGridToolbar = tab != nil && !isPaneViewerOpen
        let showsChipRow = tab.map { $0.showsChipRow && !isPaneViewerOpen } ?? false
        VStack(spacing: 0) {
            if showsStrip {
                LeafTabBarView(
                    leaf: state.group,
                    workspace: workspace,
                    isActiveLeaf: state.isActive,
                    leadingChromeInset: state.leadingChromeInset,
                    trailingChromeInset: state.trailingChromeInset,
                    allowsWindowDrag: state.isAtWindowTopEdge
                )
            }
            if showsGridToolbar, let tab {
                GridHeaderBar(
                    tab: tab,
                    workspace: workspace,
                    leadingChromeInset: showsStrip ? 0 : state.leadingChromeInset,
                    trailingChromeInset: showsStrip ? 0 : state.trailingChromeInset,
                    allowsWindowDrag: !showsStrip && state.isAtWindowTopEdge
                )
            }
            if showsChipRow, let tab {
                VStack(spacing: 0) {
                    ScopeChipRow(tab: tab)
                    Divider()
                }
                .background(.bar, ignoresSafeAreaEdges: [])
                .transition(.opacity)
            }
            if showsGridToolbar, let tab {
                TeamClaimBar(tab: tab)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { onHeight($0) }
        .animation(.easeInOut(duration: 0.2), value: showsChipRow)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .ignoresSafeArea(edges: .top)
    }
}

/// A pane's foot: the card importer's controls while its selected tab is on
/// a card or the import session (§3.4). A running import's progress and its result are the
/// window's (`CardImportAccessory`), and take the controls' place.
struct LeafCardBarRoot: View {
    let state: LeafPaneState
    let workspace: WorkspaceController
    let onHeight: (CGFloat) -> Void

    var body: some View {
        let tab = workspace.tab(state.group.activeTabID)
        VStack(spacing: 0) {
            if let tab, tab.showsImportControls, workspace.project.cardImport == nil {
                CardImportControls(tab: tab)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { onHeight($0) }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
    }
}

/// A tab's grid, as its `TabContentController` hosts it for the life of the
/// tab — behind its viewer, and across splits and collapses. Injects the
/// tab's own models: a pane beside the focused one shows its own tab, not
/// the active one.
struct TabGridRoot: View {
    let tab: WorkspaceTabModel
    let workspace: WorkspaceController
    let models: LibraryWindowModels
    let pane: TabPaneState

    var body: some View {
        LibraryDetailView(
            tab: tab, workspace: workspace, places: models.gridPlaces,
            topBarsHeight: pane.topBarsHeight, isActivePane: pane.isActivePane
        )
        .environment(workspace)
        .modifier(WindowModelsInjection(models: models, tab: tab))
    }
}

/// A tab's viewer inside its pane (`ViewerPresentation.pane`), mounted by its
/// `TabContentController` over the tab's grid and under the pane's tab strip
/// — unless Focus Mode has lifted it over the whole window, where
/// `ViewerOverlayRoot` shows it. Never both: one clip, one player. Injects the
/// tab's own models, and the workspace for the filmstrip's "Open in New Tab".
struct TabViewerRoot: View {
    let tab: WorkspaceTabModel
    let workspace: WorkspaceController
    let models: LibraryWindowModels
    let pane: TabPaneState

    var body: some View {
        let hasTopBar = pane.topBarsHeight > 0
        ViewerView(
            model: tab.viewer,
            presentation: .pane,
            isActivePane: pane.isActivePane,
            leadingCornerInset: hasTopBar ? 0 : pane.leadingChromeInset,
            trailingCornerInset: hasTopBar ? 0 : pane.trailingChromeInset,
            onNewTab: hasTopBar ? nil : { [weak workspace, tabID = tab.id] duplicate in
                guard let workspace, let leafID = workspace.tree.leaf(containing: tabID)?.id else { return }
                if duplicate {
                    workspace.duplicateTab(tabID, in: leafID)
                } else {
                    workspace.openNewTab(in: leafID)
                }
            },
            onToggleFocusMode: { [weak workspace, id = tab.id] in workspace?.enterFocusMode(for: id) },
            link: linkControl
        )
        .environment(workspace)
        .modifier(WindowModelsInjection(models: models, tab: tab))
    }
}

extension TabViewerRoot {
    /// The chain button's state, or nil when there is no grid pane to link
    /// this full view to.
    fileprivate var linkControl: ViewerLinkControl? {
        let id = tab.id
        guard workspace.canLink(viewer: id) else { return nil }
        let grids = workspace.linkableGrids(forViewer: id)
        let titles = grids.count > 1 ? workspace.tabTitlePresentations(labels: LeafTabBarView.labels) : [:]
        return ViewerLinkControl(
            linkedGridID: workspace.linkedGrid(forViewer: id),
            grids: grids.map { ViewerLinkControl.Grid(id: $0, title: titles[$0]?.title ?? "") },
            toggle: { [weak workspace] in workspace?.toggleLink(viewer: id) },
            linkTo: { [weak workspace] grid in workspace?.link(viewer: id, toGrid: grid) }
        )
    }
}

/// The window's sheets and dialogs, mounted once over every pane by
/// `WorkspaceContainerController` — not per pane, which would put up one
/// dialog per visible split. A sheet presented from a hosted view is a window
/// sheet, and the glass dialog card presents over the window, so they keep
/// their places. The export pill rides here too, bottom-right over the
/// panes, and is the one thing on this root that takes clicks: its frame is
/// reported so the host can let every other click through.
///
/// The sheets read the develop model from the environment, so they sit
/// inside `.environment(develop)` — the focused pane's tab's.
struct WindowSheetsRoot: View {
    let workspace: WorkspaceController
    let models: LibraryWindowModels
    let onPillFrame: (CGRect?) -> Void

    private var model: LibraryProjectModel { workspace.project }
    private var export: ExportModel { models.export }

    var body: some View {
        let tab = workspace.activeTab
        Color.clear
            .allowsHitTesting(false)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .overlay(alignment: .bottomTrailing) {
                if export.batch != nil {
                    ExportProgressPill(model: export)
                        .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { onPillFrame($0) }
                        .onDisappear { onPillFrame(nil) }
                        .padding(16)
                        .motionTransition(.move(edge: .bottom).combined(with: .opacity))
                }
            }
            // Under Reduce Motion the pill fades in place instead of rising.
            .motionAnimation(.snappy(duration: 0.2), reduced: .easeOut(duration: ChromeTiming.quickFade),
                             value: export.batch != nil)
            .modifier(DevelopSheets())
            .sheet(isPresented: Binding(get: { export.isPresenting }, set: { export.isPresenting = $0 })) {
                ExportSheet(model: export)
            }
            .sheet(
                isPresented: Binding(
                    get: { model.duplicates != nil },
                    set: { if !$0 { model.dismissDuplicates() } }
                )
            ) {
                DuplicatesSheet(model: model)
            }
            .sheet(
                isPresented: Binding(
                    get: { model.showsCaptureOneImport },
                    set: { model.showsCaptureOneImport = $0 }
                )
            ) {
                CaptureOneImportSheet(model: model)
            }
            // Copy's three payloads for one word: project state, asked once
            // for the window whichever pane's grid or viewer asked. The stock
            // dialog rather than a sheet of our own, because the user asked
            // for it to be keyboard-controllable and this one already is.
            .confirmationDialog(
                "Copy what?",
                isPresented: Binding(
                    get: { model.pendingCopy != nil },
                    set: { if !$0 { model.cancelCopy() } }
                ),
                presenting: model.pendingCopy
            ) { question in
                Button("Copy Image") { model.completeCopy(.image) }
                    .keyboardShortcut(.defaultAction)
                Button("Copy File") { model.completeCopy(.file) }
                if question.offersBothFiles {
                    Button("Copy Both Files") { model.completeCopy(.bothFiles) }
                }
                Button("Cancel", role: .cancel) { model.cancelCopy() }
            } message: { question in
                Text(question.offersBothFiles
                     ? "The image pastes as a picture. The file pastes into the Finder — RAW and JPEG are separate files."
                     : "The image pastes as a picture. The file pastes into the Finder.")
            }
            .confirmationDialog(
                removalTitle,
                isPresented: Binding(
                    get: { model.pendingRemoval != nil },
                    set: { if !$0 { model.cancelRemoval() } }
                ),
                titleVisibility: .visible
            ) {
                Button("Remove from Library", role: .destructive) { model.confirmRemoval() }
                Button("Cancel", role: .cancel) { model.cancelRemoval() }
            } message: {
                // Both halves matter. The first is the reassurance — this app never
                // touches an original — and the second is the honest cost, which is
                // the only thing a removal actually destroys.
                Text(removalMessage)
            }
            .confirmationDialog(
                binMoveTitle,
                isPresented: Binding(
                    get: { model.pendingBinMove != nil },
                    set: { if !$0 { model.cancelMoveToBin() } }
                ),
                titleVisibility: .visible
            ) {
                // Not styled destructive: the photos can be restored from the
                // bin's scope, and the button's look should not promise worse
                // than that. The wording stays away from Delete for the same
                // reason the menu's does.
                Button("Move to Immich Bin") { model.confirmMoveToBin() }
                Button("Cancel", role: .cancel) { model.cancelMoveToBin() }
            } message: {
                // The count the user is deciding on is in the title; this is the
                // rest of the honest picture — where they go, how they come back,
                // and the only clock in it, which is the server's, not ours.
                Text("They disappear from every other view and stay in the bin until Immich empties it after its retention period. Restore them from the bin in the sidebar. The originals on disk are untouched.")
            }
            // A pane's viewer asks here too; only the full-window viewer
            // covers this root and asks from its own.
            .modifier(BinDialogs(model: model, isActive: workspace.fullWindowViewerTabID == nil))
            // A remembered project whose file is not there. Over the current
            // project, which is still open and untouched: nothing was
            // released to find this out.
            .confirmationDialog(
                model.pendingMissingProject?.failure.title ?? "",
                isPresented: Binding(
                    get: { model.pendingMissingProject != nil },
                    set: { if !$0 { model.cancelMissingProject() } }
                ),
                titleVisibility: .visible
            ) {
                if let entry = model.pendingMissingProject?.entry {
                    Button("Locate…") { model.locateProject(for: entry) }
                        .keyboardShortcut(.defaultAction)
                }
                // The row only, never a file — destructive because it cannot
                // be taken back from here.
                // The subject is captured here, at body time: SwiftUI has
                // been seen to set `isPresented` to false — which clears
                // the subject — before it runs the button's action.
                if let missing = model.pendingMissingProject {
                    Button("Remove from List", role: .destructive) { model.removeMissingProjectFromList(missing) }
                }
                Button("Cancel", role: .cancel) { model.cancelMissingProject() }
            } message: {
                if let detail = model.pendingMissingProject?.failure.detail {
                    Text(detail)
                }
            }
            .environment(workspace)
            .modifier(WindowModelsInjection(models: models, tab: tab))
    }

    /// Only virtual copies: nothing about a file is going, only versions of it.
    private var removesOnlyCopies: Bool {
        guard case let .files(ids) = model.pendingRemoval else { return false }
        return !ids.isEmpty && ids.allSatisfy(\.isVirtualCopy)
    }

    private var removalMessage: String {
        removesOnlyCopies
            ? String(localized: "The originals and their files are untouched. The ratings, notes and settings of these virtual copies are discarded.")
            : String(localized: "The files stay exactly where they are on disk. Ratings, dates and log settings recorded here, and any virtual copies, are discarded.")
    }

    private var removalTitle: String {
        switch model.pendingRemoval {
        case let .source(_, name):
            return String(localized: "Remove “\(name)” from the library?")
        case let .files(ids) where removesOnlyCopies:
            return ids.count == 1
                ? String(localized: "Remove this virtual copy?")
                : String(localized: "Remove \(ids.count) virtual copies?")
        case let .files(ids) where ids.count == 1:
            return String(localized: "Remove this item from the library?")
        case let .files(ids):
            return String(localized: "Remove \(ids.count) items from the library?")
        case nil:
            return ""
        }
    }

    /// The count here is the account's own photos among the selection — the
    /// ones that will actually move, not the raw selection size.
    private var binMoveTitle: String {
        model.pendingBinMove.map { request in
            request.count == 1
                ? String(localized: "Move this photo to the Immich bin?")
                : String(localized: "Move \(request.count) photos to the Immich bin?")
        } ?? ""
    }
}

/// The inspector pane's root, for whichever tab is selected: the grid's
/// selection, or — with the viewer up in the tab's pane — the frame on
/// screen, with the viewer's status strip as the panel's header and a clip's
/// transport at its foot (§3.2). Nothing to describe while Focus Mode covers
/// the window: its overlay mounts its own panel, so this one starts no file
/// reads for a frame nobody can see it next to.
struct InspectorPaneRoot: View {
    let workspace: WorkspaceController
    let models: LibraryWindowModels

    /// What the panel showed as it was hidden. A collapsed column stays
    /// mounted, and handed the live selection it read every newly selected
    /// file's full metadata off the NAS (`MetadataInspectorView.load`) for a
    /// panel nobody could see. Frozen, it reads nothing until it is shown
    /// again — and then reads the selection of that moment — while the
    /// collapse animation still slides out what was on it.
    ///
    /// Kept current *while shown* rather than taken as it hides: taken in
    /// the hide's `onChange`, the first hidden render would still carry the
    /// previous snapshot, and the panel's keyed tasks would restart for it.
    @State private var hidden = Shown()

    var body: some View {
        let tab = workspace.activeTab
        let isShown = workspace.project.showsInspector
        // A tab selected while the panel is hidden shows nothing at all: the
        // snapshot is the other tab's, and its live selection would be read.
        let shown = isShown ? live : (hidden.tabID == tab.id ? hidden : Shown(tabID: tab.id))
        panel(tab: tab, shown: shown)
            .id(tab.id)
            .environment(\.inspectorIsShown, isShown)
            .onAppear { if isShown { hidden = live } }
            .onChange(of: isShown) { _, nowShown in if nowShown { hidden = live } }
            .onChange(of: live) { _, now in if isShown { hidden = now } }
            .modifier(WindowModelsInjection(models: models, tab: tab))
    }

    @ViewBuilder
    private func panel(tab: WorkspaceTabModel, shown: Shown) -> some View {
        if shown.isViewer {
            // The viewer's strip lives here while this column is open — the
            // pane's own steps aside (`ViewerView.outerPanelCarriesChrome`),
            // so the frame's facts are stated once. Leave room at the trailing
            // edge for `WindowChromeController`'s inspector toggle button.
            InspectorPanel(
                model: workspace.project, item: shown.item,
                selectionCount: shown.count,
                topPadding: 1,
                headerTrailingInset: FootHousing.windowChromeButtonWidth,
                // A click in the panel hands the keys back to the viewer, as
                // Focus Mode's panel does — unless it put them in a field.
                onInteraction: {
                    guard !(NSApp.keyWindow?.firstResponder is NSText) else { return }
                    tab.viewerKeyboard.reclaimFocus?()
                },
                header: {
                    StatusStrip(model: tab.viewer, refocus: { tab.viewerKeyboard.reclaimFocus?() }, home: .panel)
                },
                footer: {
                    ViewerPanelTransport(model: tab.viewer, refocus: { tab.viewerKeyboard.reclaimFocus?() })
                }
            )
        } else {
            let selectedItems = shown.count > 1 ? tab.contents.assets(in: shown.selectionIDs) : []
            InspectorPanel(
                model: workspace.project,
                item: shown.item,
                selectedItems: selectedItems,
                selectionCount: shown.count,
                selectionSize: shown.size,
                onSetSelectionColorLabel: { label in
                    tab.setColorLabel(label, forSelection: shown.selectionIDs)
                }
            )
        }
    }

    private struct Shown: Equatable {
        var tabID: TabID?
        var item: Asset?
        var count = 0
        var size: Int64 = 0
        var selectionIDs: Set<AssetID> = []
        var itemsVersion = 0
        /// The tab's viewer is up in its pane: the panel describes its frame
        /// and carries its strip and transport.
        var isViewer = false
    }

    private var live: Shown {
        let tab = workspace.activeTab
        // Full-window viewer has its own panel over this one.
        guard workspace.fullWindowViewerTabID == nil else { return Shown(tabID: tab.id) }
        if tab.viewer.isOpen {
            let item = tab.viewer.current
            return Shown(tabID: tab.id, item: item, count: item == nil ? 0 : 1, isViewer: true)
        }
        let count = tab.selection.count
        return Shown(
            tabID: tab.id,
            item: tab.inspectedItem,
            count: count,
            // The sum walks the selection; one item's panel never shows it.
            size: count > 1 ? tab.selectionSize : 0,
            selectionIDs: count > 1 ? tab.selection : [],
            itemsVersion: count > 1 ? tab.itemsVersion : 0
        )
    }
}

/// Full-Window Focus Mode's root (⇧F), for whichever tab is selected. The pill rides
/// here as well as in the content pane: while the viewer is up it is the
/// topmost root, and an export the user started from the viewer's frame would
/// otherwise show its progress underneath the picture it is exporting.
///
/// Not private: `LibraryWindowController` holds the overlay's hosting
/// controller as `NSHostingController<ViewerOverlayRoot>`.
struct ViewerOverlayRoot: View {
    let workspace: WorkspaceController
    let models: LibraryWindowModels

    var body: some View {
        let tab = workspace.activeTab
        let returnsToSplitPane = workspace.tree.leafCount > 1
        ViewerView(
            model: tab.viewer,
            presentation: .fullWindow,
            onToggleFocusMode: returnsToSplitPane ? { [weak workspace] in workspace?.exitFocusMode() } : nil
        )
            // The filmstrip's "Open in New Tab".
            .environment(workspace)
            // Each tab's viewer is its own view: its focus, chrome and
            // keyboard hooks are set up and taken down with the tab switch.
            .id(tab.id)
            .modifier(ExportProgressOverlay(export: models.export))
            // Delete in the viewer asks here: the grid's pane is underneath.
            .modifier(BinDialogs(model: workspace.project, isActive: workspace.fullWindowViewerTabID != nil))
            .modifier(WindowModelsInjection(models: models, tab: tab))
    }
}

/// Delete's two confirmations. On whichever root is on top — the grid's pane,
/// or the viewer over it — and only there, so one dialog shows, not two.
struct BinDialogs: ViewModifier {
    let model: LibraryProjectModel
    let isActive: Bool

    func body(content: Content) -> some View {
        content
            // Delete. Mirume's bin keeps the files where they are; the
            // Immich bin is the server's soft-delete. Not destructive-styled:
            // everything here comes back with Put Back or ⌘Z.
            .confirmationDialog(
                binTitle,
                isPresented: Binding(
                    get: { isActive && model.pendingBin != nil },
                    set: { if !$0 { model.cancelBin() } }
                ),
                titleVisibility: .visible
            ) {
                if let request = model.pendingBin {
                    Button(Self.goesOnlyToImmichBin(request)
                           ? String(localized: "Move to Immich Bin")
                           : String(localized: "Move to Bin")) { model.confirmBin(request) }
                        .keyboardShortcut(.defaultAction)
                }
                Button("Cancel", role: .cancel) { model.cancelBin() }
            } message: {
                Text(binMessage)
            }
            // Move to Trash (or remove binned virtual copies), from
            // Mirume's bin: the one command that moves an original.
            // Destructive-styled, because it leaves the app.
            .confirmationDialog(
                trashTitle,
                isPresented: Binding(
                    get: { isActive && model.pendingTrash != nil },
                    set: { if !$0 { model.cancelTrash() } }
                ),
                titleVisibility: .visible
            ) {
                if let request = model.pendingTrash {
                    Button(request.files.isEmpty
                           ? String(localized: "Remove")
                           : String(localized: "Move to Trash"),
                           role: .destructive) { model.confirmTrash(request) }
                }
                Button("Cancel", role: .cancel) { model.cancelTrash() }
            } message: {
                Text(trashMessage)
            }
    }

    /// "Items", not "photos": the selection can be clips. Named for the
    /// Immich bin when that is the only place anything goes.
    private var binTitle: String {
        guard let request = model.pendingBin else { return "" }
        let count = request.count
        if Self.goesOnlyToImmichBin(request) {
            return count == 1
                ? String(localized: "Move this item to the Immich Bin?")
                : String(localized: "Move \(count) items to the Immich Bin?")
        }
        return count == 1
            ? String(localized: "Move this item to the Bin?")
            : String(localized: "Move \(count) items to the Bin?")
    }

    /// Nothing for Mirume's bin and no virtual copy: the
    /// whole request is the server's soft-delete.
    private static func goesOnlyToImmichBin(_ request: LibraryProjectModel.BinRequest) -> Bool {
        request.local.isEmpty && request.copies.isEmpty && !request.immich.isEmpty
    }

    /// Where each part goes, in the order a reader needs it.
    private var binMessage: String {
        guard let request = model.pendingBin else { return "" }
        var parts: [String] = []
        if !request.local.isEmpty {
            parts.append(String(localized: "They disappear from every other view. The files stay where they are until you choose Move to Trash in the Bin; Put Back or ⌘Z brings them back."))
        } else if !request.copies.isEmpty {
            parts.append(String(localized: "They disappear from every other view and stay in the Bin until you remove them there; Put Back or ⌘Z brings them back. The originals on disk are untouched."))
        }
        if !request.immich.isEmpty {
            parts.append(String(localized: "\(request.immich.count) go to the Immich bin, which the server empties after its retention period."))
        }
        if request.refused > 0 {
            parts.append(String(localized: "\(request.refused) on a card or not yours in Immich stay where they are."))
        }
        return parts.joined(separator: " ")
    }

    private var trashTitle: String {
        guard let request = model.pendingTrash else { return "" }
        if request.files.isEmpty {
            let count = request.copies.count
            return count == 1
                ? String(localized: "Remove this virtual copy from the Bin?")
                : String(localized: "Remove \(count) virtual copies from the Bin?")
        }
        let count = request.files.count
        return count == 1
            ? String(localized: "Move this file to the Trash?")
            : String(localized: "Move \(count) files to the Trash?")
    }

    private var trashMessage: String {
        guard let request = model.pendingTrash else { return "" }
        if request.files.isEmpty {
            return String(localized: "The virtual copies and their edits are discarded; ⌘Z brings them back. The originals on disk are untouched.")
        }
        return String(localized: "The files go to the macOS Trash, where Finder can put them back; ⌘Z here does too. Nothing is deleted until you empty the Trash. On a disk without a Trash they stay in the Bin.")
    }
}

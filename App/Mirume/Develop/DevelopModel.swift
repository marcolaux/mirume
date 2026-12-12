import AppKit
import CoreImage
import Foundation
import GRDB
import MirumeCoordinator
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeMedia
import Observation

/// The inspector's two faces.
enum InspectorMode: String, CaseIterable, Sendable {
    case info
    case edit

    var title: String {
        switch self {
        case .info: String(localized: "Info")
        case .edit: String(localized: "Edit")
        }
    }

    var systemImage: String {
        switch self {
        case .info: "info.circle"
        // A pencil, not the sliders it had until 2026-11-30: those are
        // Advanced's now, in the Easy | Advanced pill beside this one.
        case .edit: "pencil"
        }
    }
}

/// The Edit face's two modes (docs/EDIT-MODES-PLAN.md): Easy, the tools most
/// photos need in one list, and Advanced, every tool in tabs. Both edit the
/// same recipe.
enum EditMode: String, CaseIterable, Sendable {
    case easy
    case advanced

    var title: String {
        switch self {
        case .easy: String(localized: "Easy")
        case .advanced: String(localized: "Advanced")
        }
    }

    var help: String {
        switch self {
        case .easy: String(localized: "Easy: the essential tools in one list")
        case .advanced: String(localized: "Advanced: every tool, in tabs")
        }
    }

    var systemImage: String {
        switch self {
        case .easy: "wand.and.sparkles"
        case .advanced: "slider.horizontal.3"
        }
    }
}

/// One tab's editing state: which version is being edited, its recipe, the
/// decoded source the live canvas renders from, and undo.
///
/// One per `WorkspaceTabModel`. Only the window's active, visible tab claims
/// an edit lease (`TabLifecycleState.activeVisible`); a lease another tab of
/// the same window holds is taken over without asking, since both are the
/// same person's hands in the same window.
///
/// The target follows the tab. In the viewer it is the frame on screen (a
/// RAW+JPEG pair edits whichever half the viewer renders, the RAW by default);
/// over the grid it is the inspected item. Edits are stored per version in
/// the library (`LibraryDatabase.setRecipe`), never beside the media.
@MainActor
@Observable
final class DevelopModel {
    private let project: LibraryProjectModel
    private let viewer: ViewerModel
    /// The tab this editor belongs to, which owns it — hence weak.
    @ObservationIgnored private(set) weak var tab: WorkspaceTabModel?
    /// Kept apart from the weak reference, for the lease registry.
    let tabID: TabID
    private var database: LibraryDatabase { project.database }
    /// For the LUT and style save panels' destination check
    /// (`ExportDestinationCheck`), which needs the whole library.
    var libraryForExportCheck: LibraryProjectModel { project }

    /// The tab's grid contents, or nothing once the tab is gone.
    var tabContents: GridContents { tab?.contents ?? .empty }
    /// The pair a version belongs to, in the tab's contents.
    func tabPair(for id: AssetID?) -> AssetPair? { tab?.pair(for: id) }
    private var tabSelection: Set<AssetID> { tab?.selection ?? [] }
    /// Hidden tabs are the default: a tab not yet bound is not on screen.
    private var tabLifecycle: TabLifecycleState { tab?.lifecycle ?? .hidden }
    /// Set once a hidden tab's grace period ran out: its picture is dropped
    /// and not read again until the tab is on screen.
    @ObservationIgnored private var sourceDroppedForHiddenTab = false
    /// The version a same-window takeover was last tried for (`syncEditLease`).
    @ObservationIgnored private var autoStealAttempt: AssetID?

    /// Pushed to directly on every change, so a slider tick reaches the GPU
    /// without going through any SwiftUI view.
    @ObservationIgnored let canvas = DevelopCanvasController()
    /// Per-editor crop aspect lock (never shared across windows or panes).
    let cropAspectLock = CropAspectLock()
    /// Stable edit-lease owner identity for this `DevelopModel`.
    let ownerID = EditOwnerID()
    /// Single-writer per-asset lease state for this editor.
    enum EditLeaseState: Equatable {
        /// Not on the Edit face (passive viewing in grid or full-screen viewer).
        case viewing
        /// On the Edit face and holding the exclusive lease for `AssetID`.
        case editing(AssetID)
        /// On the Edit face, but another window holds the lease for `AssetID`.
        case blocked(assetID: AssetID, holder: EditLeaseInfo)
        /// Transitioning during "Edit Here" steal (brief async DB flush).
        case stealing(AssetID)
    }

    private(set) var leaseState: EditLeaseState = .viewing
    /// Called during `relinquishEdit` to clear any active mask brush stroke.
    @ObservationIgnored var onClearLayerDrawing: (() -> Void)?
    @ObservationIgnored private var isTornDown = false
    private var isWindowMiniaturized = false

    private var editLeases: EditLeaseRegistry { project.editLeases }

    var isEditBlocked: Bool {
        // Focus moving between this window's panes hands the lease over on
        // its own; the moment that takes is not a lock to show.
        if autoStealing != nil { return false }
        switch leaseState {
        case .blocked, .stealing: return true
        case .viewing, .editing: return false
        }
    }

    /// The version being taken over from another pane of this window — focus
    /// moved here, so the edit follows without asking (`syncEditLease`).
    /// While set, no conflict is shown: the "Editing in another window"
    /// banner is for other windows only.
    private var autoStealing: AssetID?

    var isStealingEdit: Bool {
        if case .stealing = leaseState { return true }
        return false
    }

    var editConflict: EditLeaseInfo? {
        switch leaseState {
        case .blocked(let assetID, let cached):
            if autoStealing == assetID { return nil }
            return editLeases.holder(of: assetID, excluding: ownerID) ?? cached
        case .stealing(let assetID):
            if autoStealing == assetID { return nil }
            return editLeases.holder(of: assetID, excluding: ownerID)
        case .viewing, .editing:
            return nil
        }
    }

    /// A colleague who has this picture open in Develop on their own Mac
    /// right now (team sync), by name. Advisory: both may edit; different
    /// tools merge, the same tool's later change wins (docs/TEAM-SYNC.md).
    var teamEditor: String? {
        guard let id = target?.id else { return nil }
        return project.services.team.editingElsewhere[id]
    }

    var canEditTarget: Bool {
        guard let id = target?.id, !isTornDown else { return false }
        if isEditFaceShown {
            return leaseState == .editing(id)
        }
        return editLeases.holder(of: id, excluding: ownerID) == nil
    }

    func isAssetLockedByOther(_ id: AssetID) -> Bool {
        editLeases.holder(of: id, excluding: ownerID) != nil
    }

    func registerLeaseParticipant(
        title: @escaping @MainActor () -> String,
        windowOrder: @escaping @MainActor () -> Int,
        bringToFront: @escaping @MainActor () -> Void
    ) {
        editLeases.register(EditLeaseParticipant(
            ownerID: ownerID,
            title: title,
            windowOrder: windowOrder,
            bringToFront: bringToFront,
            relinquish: { [weak self] assetID, newHolder in
                await self?.relinquishEdit(for: assetID, to: newHolder)
            },
            onLeaseBecameAvailable: { [weak self] assetID in
                self?.promoteLease(for: assetID)
            },
            windowID: project.windowID.rawValue,
            tabID: tabID
        ))
        syncEditLease()
    }

    // MARK: - Tab lifecycle

    /// The tab became the window's focused, visible one: it may claim the
    /// lease again and read its picture.
    func tabBecameActiveVisible() {
        sourceDroppedForHiddenTab = false
        autoStealAttempt = nil
        // The library is the truth again for this pane: no other pane's live
        // preview is standing in for it.
        lastExternalPreviewAt = nil
        deferredStoredRecipe = nil
        syncHistogramWant()
        retarget()
    }

    /// The tab is no longer the active one (an unfocused split pane, or
    /// hidden behind another tab): the pending edit is written and the lease
    /// released once every write has landed (`syncEditLease`).
    ///
    /// A visible one (`inactiveVisible`) still renders its picture: an
    /// edited still in its viewer keeps its canvas, passively — no lease, no
    /// histogram, no loupe, no sidecar check — and follows the focused pane's
    /// edit of the same version live (`applyExternalLivePreview`). Over the
    /// grid it holds no decoded source at all (`wantsSource`).
    func releaseLeaseForInactiveTab() {
        if tabLifecycle != .hidden { sourceDroppedForHiddenTab = false }
        liveBroadcastTask?.cancel()
        liveBroadcastTask = nil
        syncHistogramWant()
        if pendingLoupe != nil { pendingLoupe = nil }
        retarget()
    }

    /// Hidden past its grace period: the decoded picture goes — a RAW holds
    /// over a gigabyte (docs/DEVELOP.md) — and is read again on return.
    func dropSourceForHiddenTab() {
        guard tabLifecycle == .hidden else { return }
        sourceDroppedForHiddenTab = true
        retarget()
    }

    func focusEditingWindow() {
        guard let id = target?.id else { return }
        editLeases.focusHolder(of: id)
    }

    func stealEdit() {
        stealEdit(automatic: false)
    }

    /// "Edit Here", or — `automatic` — focus moving to this pane from another
    /// pane of the same window, which takes the lease over without the
    /// conflict banner showing for the moment the handover takes.
    private func stealEdit(automatic: Bool) {
        guard let id = target?.id, isEditFaceShown,
              case .blocked(let blockedID, _) = leaseState, blockedID == id else { return }
        if automatic { autoStealing = id }
        leaseState = .stealing(id)
        let registry = editLeases
        let owner = ownerID
        let db = database
        Task { [weak self] in
            let acquired = await registry.steal(id, for: owner)
            guard let self else {
                if acquired { registry.release(id, by: owner) }
                return
            }
            defer { if self.autoStealing == id { self.autoStealing = nil } }
            guard acquired else {
                self.syncEditLease()
                return
            }
            guard !self.isTornDown, self.isEditFaceShown, self.target?.id == id else {
                registry.release(id, by: owner)
                self.syncEditLease()
                return
            }
            let latest = (try? await db.recipe(for: id)) ?? EditRecipe()
            guard !self.isTornDown, self.isEditFaceShown, self.target?.id == id else {
                registry.release(id, by: owner)
                self.syncEditLease()
                return
            }
            self.recipe = latest
            self.recipeLoaded = true
            self.leaseState = .editing(id)
            self.markRecipeSettled()
            self.syncCanvas()
            self.updateDocumentSize()
            self.show()
        }
    }

    private func relinquishEdit(for assetID: AssetID, to newHolder: EditLeaseInfo) async {
        // End active gestures without losing the user's in-progress drag.
        if gestureStart != nil {
            endGesture(stepControl?.name ?? String(localized: "Adjustment"))
        }
        if cropStart != nil {
            setCrop(cropRect, phase: .ended)
        }
        onClearLayerDrawing?()

        // Cancel on-canvas tools and transient previews.
        overlayTool = .none
        keystoneGuides = []
        cropGestureEngaged = false
        discardMatchProposal()
        matchTask?.cancel()
        matchTask = nil
        referenceLookApplyTask?.cancel()
        referenceLookApplyTask = nil

        // Flush and await all DB recipe writes before handing off the lease.
        _ = await finishSaving()

        // Stop pushing live grid previews from this editor.
        endLiveTiles()
        tileTask?.cancel()
        tileTask = nil

        // Only the focused pane waits on the version; one that lost focus
        // (another pane of this window took over) just shows it.
        if !isTornDown, isEditFaceShown, tabLifecycle == .activeVisible, target?.id == assetID {
            leaseState = .blocked(assetID: assetID, holder: newHolder)
        } else {
            leaseState = .viewing
        }
    }

    private func promoteLease(for assetID: AssetID) {
        // A pane that is not the focused one never holds a lease; it asks
        // again when it is focused (`tabBecameActiveVisible`).
        guard !isTornDown, isEditFaceShown, tabLifecycle == .activeVisible, target?.id == assetID else { return }
        guard editLeases.tryAcquire(assetID, for: ownerID) == .acquired else { return }
        leaseState = .editing(assetID)
        let db = database
        Task { [weak self] in
            let latest = (try? await db.recipe(for: assetID)) ?? EditRecipe()
            guard let self, !self.isTornDown, self.target?.id == assetID,
                  self.leaseState == .editing(assetID),
                  self.pendingSave == nil, self.recipeWrites.isEmpty,
                  self.gestureStart == nil, self.cropStart == nil else { return }
            if latest.normalized != self.recipe.normalized {
                self.recipe = latest
                self.recipeLoaded = true
                self.markRecipeSettled()
                self.syncCanvas()
                self.updateDocumentSize()
                self.show()
            }
        }
    }

    private func syncEditLease() {
        // Only the window's active, visible tab edits. An unfocused split
        // pane still shows its picture, but never holds the version.
        let wantedID = (!isTornDown && isEditFaceShown && tabLifecycle == .activeVisible) ? target?.id : nil

        if case .stealing(let stealingID) = leaseState {
            if wantedID == stealingID { return }
            leaseState = .viewing
        }

        switch leaseState {
        case .editing(let heldID) where heldID != wantedID:
            if gestureStart != nil {
                endGesture(stepControl?.name ?? String(localized: "Adjustment"))
            }
            if cropStart != nil {
                setCrop(cropRect, phase: .ended)
            }
            onClearLayerDrawing?()
            overlayTool = .none
            keystoneGuides = []
            cropGestureEngaged = false
            _ = commitPendingSave()
            let inFlight = Array(recipeWrites.values)
            let registry = editLeases
            let owner = ownerID
            leaseState = .viewing
            if inFlight.isEmpty {
                registry.release(heldID, by: owner)
            } else {
                Task {
                    for task in inFlight { await task.value }
                    registry.release(heldID, by: owner)
                }
            }
        case .blocked(let waitedID, _) where waitedID != wantedID:
            editLeases.stopWaiting(for: waitedID, ownerID: ownerID)
            leaseState = .viewing
        default:
            break
        }

        guard let wantedID else {
            leaseState = .viewing
            autoStealAttempt = nil
            return
        }
        if leaseState == .editing(wantedID) { return }
        switch editLeases.tryAcquire(wantedID, for: ownerID) {
        case .acquired:
            leaseState = .editing(wantedID)
        case .blockedBy(let holder):
            leaseState = .blocked(assetID: wantedID, holder: holder)
            overlayTool = .none
            keystoneGuides = []
            cropGestureEngaged = false
            onClearLayerDrawing?()
            // Another tab of this window: the same person moved focus, so
            // the edit follows without the "Edit Here" prompt.
            // Once per version: a steal that failed must not retry from its
            // own `syncEditLease` forever.
            if autoStealAttempt != wantedID,
               editLeases.sameWindowHolder(of: wantedID, in: project.windowID.rawValue, excluding: ownerID) != nil {
                autoStealAttempt = wantedID
                stealEdit(automatic: true)
            }
        }
    }

    func setWindowMiniaturized(_ miniaturized: Bool) {
        guard isWindowMiniaturized != miniaturized else { return }
        isWindowMiniaturized = miniaturized
        retarget()
    }
    /// Over the grid there is no canvas: tile previews show the edit instead.
    @ObservationIgnored private lazy var tileWorker = DevelopTileWorker(
        longEdge: ThumbnailPipeline.gridTier.rawValue
    ) { [weak self] result in
        Task { @MainActor in self?.tileRendered(result) }
    }
    @ObservationIgnored private var tileGeneration = 0
    /// The source the grid tile was last previewed from.
    @ObservationIgnored private var tiledSource: DevelopSource?
    /// Histogram re-asks left while its proxy is being made (as the canvas does).
    @ObservationIgnored private var histogramRetries = 0
    /// The grid tiles a live preview was shown in, to release when editing moves on.
    @ObservationIgnored private var liveTiles: [AssetID] = []

    /// Info or Edit — the window's (`LibraryProjectModel.inspectorMode`),
    /// shared by its tabs. Remembered: someone editing a shoot edits the next
    /// frame too, and finding the panel back on Info every time is friction.
    /// Other tabs follow through `track`.
    var inspectorMode: InspectorMode {
        get { project.inspectorMode }
        set {
            guard newValue != project.inspectorMode else { return }
            project.inspectorMode = newValue
            retarget()
        }
    }

    /// Easy or Advanced. On the model rather than in the view: Show and the
    /// E key change it from outside the panel. Easy by default.
    var editMode: EditMode = EditMode(
        rawValue: UserDefaults.standard.string(forKey: AppSettings.Key.editMode) ?? ""
    ) ?? .easy {
        didSet {
            guard editMode != oldValue else { return }
            UserDefaults.standard.set(editMode.rawValue, forKey: AppSettings.Key.editMode)
            if editMode == .easy { enterEasy() }
        }
    }

    /// Advanced's tab, here for Show to pick.
    var editTab: EditTab = EditTab(
        rawValue: UserDefaults.standard.string(forKey: AppSettings.Key.editPanelTab) ?? ""
    ) ?? .adjust {
        didSet {
            guard editTab != oldValue else { return }
            UserDefaults.standard.set(editTab.rawValue, forKey: AppSettings.Key.editPanelTab)
        }
    }

    /// The Advanced section Show asked for, until the panel has scrolled to it.
    var revealSection: String?

    /// Easy's layout as the user changed it: controls kept on top of the
    /// plan's set, and controls taken away (`EasyEdit.Customization`).
    var easyControls: EasyEdit.Customization = {
        guard let data = UserDefaults.standard.data(forKey: AppSettings.Key.easyControls) else { return .init() }
        return (try? JSONDecoder().decode(EasyEdit.Customization.self, from: data)) ?? .init()
    }() {
        didSet {
            guard easyControls != oldValue else { return }
            UserDefaults.standard.set(try? JSONEncoder().encode(easyControls), forKey: AppSettings.Key.easyControls)
        }
    }

    /// Advanced's tools taken out of its layout, by `ToolSection` id
    /// (`AdvancedTools`). One in use is still shown.
    var advancedRemovedTools: Set<String> = Set(
        UserDefaults.standard.stringArray(forKey: AppSettings.Key.advancedControls) ?? []
    ) {
        didSet {
            guard advancedRemovedTools != oldValue else { return }
            UserDefaults.standard.set(advancedRemovedTools.sorted(), forKey: AppSettings.Key.advancedControls)
        }
    }

    /// The layouts are being edited: each control has its − and each
    /// section an Add Control menu. For this session only.
    var isCustomizingControls = false

    /// What the first E found, for the second to put back (`EditFaceKey`).
    @ObservationIgnored var editKeyMemory: EditFaceKey.State?

    /// The exposure warning (Capture One's): clipped highlights and shadows
    /// marked on the canvas. A viewing aid, remembered, never part of a recipe.
    var showsClipping = UserDefaults.standard.bool(forKey: AppSettings.Key.showsClipping) {
        didSet {
            guard showsClipping != oldValue else { return }
            UserDefaults.standard.set(showsClipping, forKey: AppSettings.Key.showsClipping)
            canvas.showsClipping = showsClipping
        }
    }

    /// The zone display: the tonal zones (0…10) hatched on the canvas. A
    /// viewing aid for this session, never part of a recipe.
    var shownZones: Set<Int> = [] {
        didSet {
            guard shownZones != oldValue else { return }
            canvas.zones = shownZones
            Trace.note("zone display / zones=\(shownZones.sorted().map(String.init).joined(separator: ","))")
        }
    }

    /// Focus peaking (Capture One's Focus Mask): the sharpest edges marked
    /// on the canvas. A viewing aid like the exposure warning, remembered.
    var showsFocusPeaking = UserDefaults.standard.bool(forKey: AppSettings.Key.showsFocusPeaking) {
        didSet {
            guard showsFocusPeaking != oldValue else { return }
            UserDefaults.standard.set(showsFocusPeaking, forKey: AppSettings.Key.showsFocusPeaking)
            canvas.showsFocusPeaking = showsFocusPeaking
            canvas.zones = shownZones
        }
    }
    /// How much peaking marks, 0…1. Persisted after a brief debounce so dragging
    /// the strength slider never hits UserDefaults at 60 Hz.
    @ObservationIgnored private var focusPeakingSaveTask: Task<Void, Never>?
    var focusPeakingStrength: Double = {
        UserDefaults.standard.object(forKey: AppSettings.Key.focusPeakingStrength) as? Double ?? 0.5
    }() {
        didSet {
            guard focusPeakingStrength != oldValue else { return }
            canvas.focusStrength = focusPeakingStrength
            let value = focusPeakingStrength
            focusPeakingSaveTask?.cancel()
            focusPeakingSaveTask = Task {
                try? await Task.sleep(for: .milliseconds(250))
                guard !Task.isCancelled else { return }
                UserDefaults.standard.set(value, forKey: AppSettings.Key.focusPeakingStrength)
            }
        }
    }

    /// The version being edited, and the file it renders.
    private(set) var target: Asset?
    /// Its recipe as the user is shaping it. Saved after a short pause.
    private(set) var recipe = EditRecipe() {
        didSet { warmRecipeLUT() }
    }
    /// Bumped whenever the recipe settles (gesture end, discrete commit,
    /// undo/redo, target recipe load, or 350 ms settle debounce outside a
    /// gesture) — never at 60 Hz during an active drag. Drives secondary
    /// previews (Navigator, Easy look picker) without MainActor drag storms.
    private(set) var settledRecipeVersion: Int = 0
    @ObservationIgnored private var settleTask: Task<Void, Never>?
    private static let settleDelay: Duration = .milliseconds(350)

    /// Reference-counted visibility of histogram views (Overview Histogram,
    /// Levels, Curves). Histogram rendering and pointer sampling run only
    /// while at least one observer is visible.
    @ObservationIgnored private var histogramObserverCount = 0
    var isHistogramVisible: Bool { histogramObserverCount > 0 }

    func beginHistogramObservation() {
        let wasVisible = histogramObserverCount > 0
        histogramObserverCount += 1
        if !wasVisible {
            syncHistogramWant()
            if editsInGrid, source != nil, recipeLoaded {
                refreshTile()
            }
        }
    }

    func endHistogramObservation() {
        histogramObserverCount = max(histogramObserverCount - 1, 0)
        if histogramObserverCount == 0 {
            syncHistogramWant()
            pendingPointer = nil
            if pointerSample != nil { pointerSample = nil }
        }
    }

    /// The canvas measures a histogram only for the focused pane, and only
    /// while one is on screen: a pane beside it renders its picture and
    /// nothing else.
    private func syncHistogramWant() {
        let wanted = histogramObserverCount > 0 && tabLifecycle == .activeVisible
        if canvas.wantsHistogram != wanted { canvas.wantsHistogram = wanted }
    }

    /// Opens an asset in the viewer (used by the Edit panel's clip placeholder).
    func openInViewer(_ id: AssetID) {
        viewer.open(id, within: tabSelection)
    }

    /// The decoded picture the canvas renders, while one is wanted.
    private(set) var source: DevelopSource?
    private(set) var isLoadingSource = false
    /// A RAW read that has outlasted `sourceReadNoticeDelay`, for the panel to say
    /// so. Nil otherwise: without this a slow read looks like a dead panel, and a
    /// fast one should not flash a message.
    private(set) var sourceRead: SourceRead?
    struct SourceRead: Equatable {
        var bytes: Int
        var total: Int
    }
    private nonisolated static let sourceReadNoticeDelay: Duration = .seconds(1)
    /// The target's stored recipe has been read. Until it has, `recipe` is the
    /// empty placeholder and the canvas is not given the source to draw.
    private var recipeLoaded = false
    var isRecipeLoadedForMatch: Bool { recipeLoaded }

    // MARK: Match a Look state (see DevelopModel+Match.swift)
    var matchRun: MatchRun?
    var matchProposal: MatchProposalState?
    var matchNotice: String?
    var clipboardHasPicture = false
    @ObservationIgnored var clipboardChangeCount = -1
    @ObservationIgnored var matchTask: Task<Void, Never>?
    @ObservationIgnored var matchGeneration = 0
    var lastAppliedMatch: AppliedMatchState?
    @ObservationIgnored var appliedMatchLoadTask: Task<Void, Never>?
    var referenceLookLibraryVersion: Int = 0
    var applyingReferenceLookID: UUID?
    @ObservationIgnored var referenceLookApplyTask: Task<Void, Never>?
    @ObservationIgnored let referenceLookStore = ReferenceLookStore(
        directory: BuildFlavor.supportFolder.appending(path: ReferenceLookStore.folderName)
    )

    var isEditFaceShown: Bool {
        inspectorMode == .edit && (viewer.isOpen ? viewer.isInspectorVisible : project.showsInspector)
    }

    func showMatchPreview(clearOriginal: Bool = false) {
        if clearOriginal { showsOriginal = false }
        updateDocumentSize()
        show()
    }

    /// Updates `savedLookID` on the active recipe's Match a Look provenance
    /// (without pushing an extra undo entry) and schedules a debounced save.
    func updateLookMatchProvenanceSavedID(_ savedID: UUID?, matchingProvenanceID: UUID? = nil, matchingSavedID: UUID? = nil) {
        guard var prov = recipe.lookMatchProvenance else { return }
        if let matchingProvenanceID, prov.id != matchingProvenanceID { return }
        if let matchingSavedID, prov.savedLookID != matchingSavedID { return }
        guard prov.savedLookID != savedID else { return }
        prov.savedLookID = savedID
        recipe.lookMatchProvenance = prov
        scheduleSave()
    }
    /// The stack's LUTs the catalog was last asked to warm, so a slider tick
    /// does not become an actor hop: only a new digest or domain asks again.
    private var warmedLUTs: Set<WarmedLUT> = []
    @ObservationIgnored private var lastSeenRecipeLUTs: [EditRecipe.LUT]?
    private struct WarmedLUT: Hashable {
        let digest: String
        let domain: EditRecipe.LUTDomain
    }
    private(set) var histogram: Histogram?
    /// The developed colour under the pointer while it is over the picture,
    /// display-encoded red, green and blue in 0…1 as the histogram bins them;
    /// nil when the pointer is elsewhere. For the histogram's marker.
    private(set) var pointerSample: SIMD3<Float>?
    @ObservationIgnored private var pendingPointer: CGPoint?
    @ObservationIgnored private var isSamplingPointer = false
    /// The loupe: a piece of the developed picture at 100%, around the
    /// pointer, for the panel to show pinned in one place. Off by default;
    /// while it is on, every pointer rest costs one full-size render of that
    /// piece.
    var showsLoupe = false {
        didSet {
            guard showsLoupe != oldValue else { return }
            if !showsLoupe { loupeImage = nil; pendingLoupe = nil }
        }
    }
    /// How many pixels of the picture the loupe shows on each side: the
    /// panel sets it from its own width and the display's scale.
    var loupeSide = 480
    private(set) var loupeImage: CGImage?
    @ObservationIgnored private var pendingLoupe: CGPoint?
    @ObservationIgnored private var isRenderingLoupe = false
    /// The developed picture's size at scale 1, crop and rotation applied,
    /// while the canvas shows it: the viewer's document takes this size.
    /// Its own property, so the viewer re-lays out on a crop and not on every
    /// slider tick.
    private(set) var documentSize: CGSize?
    /// An on-canvas tool taking the viewer's mouse: the crop frame, or the
    /// white-balance eyedropper. Viewer only.
    var overlayTool: OverlayTool = .none {
        didSet {
            guard overlayTool != oldValue else { return }
            // Starting a tool ends compare: they both want the viewer's
            // mouse, and a crop frame over a before/after composite is noise.
            // (The reverse direction is handled in compareMode's didSet, so
            // the two can never chase each other.)
            if overlayTool != .none { compareMode = .off }
            cropStart = nil
            keystoneGuides = []
            // The document first, then the frame: both read `shownRecipe`,
            // and the frame request should never be the only one of the two
            // that knows the new framing (see `applyStored`).
            updateDocumentSize()
            show()
        }
    }
    /// The pointer is on a crop handle or a crop drag is under way. Set by the
    /// overlay, read by the viewer so its edge peeks stay shut under a handle.
    /// Not observed: it is read at hover time, never drawn from.
    @ObservationIgnored var cropGestureEngaged = false
    /// Before / after: the canvas shows the unedited picture (crop and
    /// rotation kept, so the frame does not jump) until toggled back or edited.
    private(set) var showsOriginal = false
    /// Compare (Y): split side-by-side, or a wipe over the edited picture.
    /// Viewer only and not persisted — a way of looking, not a setting —
    /// and reset on retarget. Compare survives slider edits (comparing
    /// while tweaking is the point) and excludes the whole-frame toggle
    /// (`\`) and the on-canvas tools.
    private(set) var compareMode: CompareMode = .off {
        didSet {
            guard compareMode != oldValue else { return }
            // Entering compare ends whatever else holds the viewer's mouse.
            // (overlayTool's didSet ends compare the other way round; both
            // guards are `!= oldValue`, so this chain cannot loop.)
            if compareMode != .off {
                overlayTool = .none
                showsOriginal = false
            }
            canvas.setCompare(compareMode, divider: compareDivider)
            updateDocumentSize()
            show()
        }
    }
    /// Where the wipe's divider stands, 0…1 of the picture's width.
    /// Persisted like focus peaking's strength: the next compare starts
    /// where the last one ended — on the drag's end
    /// (`persistCompareDivider`), never on its every tick, which a 60 Hz
    /// drag would turn into sixty UserDefaults writes a second on the main
    /// actor.
    var compareDivider: Double = {
        UserDefaults.standard.object(forKey: AppSettings.Key.compareDivider) as? Double ?? 0.5
    }() {
        didSet {
            guard compareDivider != oldValue else { return }
            let clamped = min(max(compareDivider, 0), 1)
            // An out-of-range write clamps by re-entering once; the second
            // pass reaches the push, so the canvas hears the divider once.
            if clamped != compareDivider { compareDivider = clamped; return }
            if compareMode == .wipe { canvas.setCompare(.wipe, divider: clamped) }
        }
    }

    /// The divider's drag ended, or the divider was reset: the one place it
    /// persists.
    func persistCompareDivider() {
        UserDefaults.standard.set(compareDivider, forKey: AppSettings.Key.compareDivider)
    }
    /// The user's saved styles, from the library.
    private(set) var styles: [EditStyle] = []
    /// The original's sidecar holds another application's develop settings
    /// (Lightroom's, say), which sidecar writing will never overwrite. Only
    /// looked at while sidecar writing is on.
    private(set) var hasForeignDevelopSettings = false
    /// The paste chooser (⌥⇧⌘V) is up, for these versions.
    var choosingPasteFor: [AssetID]?
    /// Export Look as LUT… is up (`ExportLUTSheet`).
    var exportingLUT = false
    /// The canvas was asked for a frame and has presented nothing for
    /// `canvasStallTimeout`. While set, the develop side owns no frame: the
    /// viewer renders its own full picture rather than waiting on a canvas
    /// that may never answer (2026-11-08: a stuck Metal command buffer left
    /// the canvas silent and the viewer vetoed for good).
    private(set) var canvasStalled = false
    @ObservationIgnored private var canvasWatchdog: Task<Void, Never>?
    private static let canvasStallTimeout: Duration = .seconds(8)
    /// Bumped when something outside the LUT panel changes the LUT library —
    /// an export that also adds itself — so the panel's grid reloads.
    var lutLibraryVersion = 0

    /// How many *other* versions and saved styles apply a LUT — the panel's
    /// remove deletes a table only the open photo uses and retires one that
    /// others depend on. Nil when the library cannot answer, which the
    /// caller treats as "in use" (retire, never delete, on a guess).
    func otherUsers(ofLUT digest: String) async -> (photos: Int, styles: Int)? {
        guard let usage = try? await database.lutUsage(digest: digest) else { return nil }
        let current = target?.id
        return (usage.assets.filter { $0 != current }.count, usage.styles)
    }

    /// The camera's white balance, which "as shot" means.
    var asShot: (temperature: Double, tint: Double)? { source?.asShot }
    /// The decoder's own noise reduction and moiré, 0…100: where those
    /// sliders stand while the recipe leaves them to the decoder (nil).
    /// Zero for a still, which has no decoder reduction.
    var noiseDefaults: (luminance: Double, color: Double, detail: Double) {
        let d = source?.noiseDefaults
        return (d?.luminance ?? 0, d?.color ?? 0, d?.detail ?? 0)
    }
    var moireDefault: Double { source?.moireDefault ?? 0 }
    var isRAW: Bool { target?.kind == .raw }
    /// The picture is a RAW from a sensor without a colour filter array: the
    /// colour tools give way to the monochrome ones (`MonochromeSensor`).
    var isMonochromeSensor: Bool { source?.isMonochromeSensor ?? false }
    /// A clip is being edited: only the tools in `EditRecipe.videoTools` apply.
    var isVideo: Bool { target?.kind == .video }

    /// Immich's names for faces at these boxes (normalised, oriented picture),
    /// keyed by index; empty when Immich has nothing to say.
    func immichFaceNames(boxes: [CGRect]) async -> [Int: String] {
        guard let fileID = target?.id.fileID else { return [:] }
        return await project.immichFaceNames(forFile: fileID, boxes: boxes)
    }
    /// The clip in the viewer is log footage the viewer corrects.
    var clipIsLog: Bool { isVideo && viewer.logTreatment?.correction != nil }
    /// Applies the recipe to the player's composition for a clip.
    @ObservationIgnored private lazy var videoDriver = VideoDevelopDriver(viewer: viewer)
    @ObservationIgnored private var videoDriverActive = false

    private func syncVideo() {
        guard isVideo || videoDriverActive else { return }
        videoDriverActive = isVideo
        videoDriver.update(target: target, recipe: recipe, isEditing: inspectorMode == .edit)
    }

    private var saveTask: Task<Void, Never>?
    /// The edit resting in `saveTask`'s debounce, with the version it was
    /// made to: what a retarget or a quit writes at once.
    @ObservationIgnored private var pendingSave: (id: AssetID, recipe: EditRecipe)?
    /// Recipe writes under way, so a quit can wait for them to land.
    @ObservationIgnored private var recipeWrites: [UUID: Task<Void, Never>] = [:]
    private var tileTask: Task<Void, Never>?
    private var sourceTask: Task<Void, Never>?
    private var recipeTask: Task<Void, Never>?
    private var stylesTask: Task<Void, Never>?
    /// The recipe before the slider drag in progress, for one undo step per drag.
    private var gestureStart: EditRecipe?
    /// The control the drag in progress moved and where it ended, when it
    /// says (`EditSlider`): the step is named for it ("Contrast +12") and
    /// the section's name becomes the History row's detail.
    @ObservationIgnored private var stepControl: (name: String, value: String)?
    /// The recipe before a crop-frame drag, for one undo step per drag.
    @ObservationIgnored private var cropStart: EditRecipe?

    init(project: LibraryProjectModel, viewer: ViewerModel, tabID: TabID) {
        self.project = project
        self.viewer = viewer
        self.tabID = tabID
        canvas.onHistogram = { [weak self] in self?.histogram = $0 }
        canvas.onPresented = { [weak self] in self?.canvasPresented() }
        canvas.showsClipping = showsClipping
        canvas.showsFocusPeaking = showsFocusPeaking
        canvas.focusStrength = focusPeakingStrength
        viewer.fullRenderVeto = { [weak self] id in self?.ownsFrame(id) ?? false }
        viewer.editedFrameHold = { [weak self] item in self?.willDrawEdit(of: item) ?? false }
        canvas.onFirstFrame = { [weak self] in
            guard let self else { return }
            viewer.releaseHold(for: target?.id)
        }
        observeStyles()
        purgeRemovedLUTs()
    }

    /// Attaches the owning tab, right after it is made. Starts observing the
    /// tab's selection, contents and lifecycle now that `tab` is non-nil.
    func bind(to tab: WorkspaceTabModel) {
        self.tab = tab
        track()
    }

    /// LUTs removed for good in an earlier session go now, while the undo
    /// history and the clipboard are empty and the library alone says who
    /// still names them (`LUTCatalog.purgeRemoved`). No answer keeps a LUT.
    private func purgeRemovedLUTs() {
        Task { [database] in
            await LUTCatalog.shared.purgeRemoved { digest in
                guard let usage = try? await database.lutUsage(digest: digest) else { return false }
                return usage.assets.isEmpty && usage.styles == 0
            }
        }
    }

    private func observeStyles() {
        stylesTask = Task { [weak self, database] in
            do {
                for try await styles in database.observeStyles() { self?.styles = styles }
            } catch {}
        }
    }

    /// What a command acts on: the frame in the viewer, the grid's selection
    /// otherwise — the same rule as every other command, because the viewer
    /// does not write its position back to the selection while it is open.
    var commandTargets: [AssetID] {
        if viewer.isOpen { return target.map { [$0.id] } ?? [] }
        return editTargets(tabSelection)
    }

    /// The selection, minus the version being edited: what a sync writes to.
    var syncTargets: [AssetID] {
        guard !viewer.isOpen, let id = target?.id else { return [] }
        return editTargets(tabSelection).filter { $0 != id }
    }

    // MARK: - Following the window

    /// Re-evaluates the target whenever anything it depends on changes.
    private func track() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = desiredTarget
            _ = wantsSource
            _ = isEditFaceShown
            _ = tabLifecycle
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self, !self.isTornDown else { return }
                self.retarget()
                self.track()
            }
        }
        retarget()
    }

    private var desiredTarget: Asset? {
        if viewer.isOpen {
            guard let item = viewer.current else { return nil }
            // A clip is edited in the viewer only: its recipe is the same
            // recipe, applied to playback (`VideoDevelopDriver`), with no
            // decode and no grid tile.
            if item.kind == .video {
                return MediaClassifier.isLikelyPlayable(item.url) ? item : nil
            }
            guard item.kind.isStill else { return nil }
            if let pair = tabPair(for: item.id) {
                return viewer.pairSide == .raw ? pair.raw : pair.jpeg
            }
            return item
        }
        guard let item = tab?.inspectedItem, item.kind.isStill else { return nil }
        // The side whose edit the tile draws; the RAW for an unedited pair.
        // Always the RAW started a second recipe beside a JPEG's edit, and
        // the tile then switched to it.
        guard let pair = tabPair(for: item.id) else { return item }
        return editedHalf(of: pair)
    }

    /// The canvas runs in the viewer, for a still, while Edit is open or the
    /// frame carries an edit; anything else keeps the fast preview path.
    /// Over the grid, Edit open decodes the inspected photo too, so its tile
    /// and the histogram follow the sliders.
    private var wantsSource: Bool {
        guard !isWindowMiniaturized else { return false }
        // A hidden tab starts no read; one already in memory stays for the
        // grace period (`keepsSourceWhileHidden`).
        guard tabLifecycle != .hidden else { return false }
        guard let target = desiredTarget, !target.isMissing, target.kind.isStill else { return false }
        // Over the grid the decode feeds the Edit panel's tile and histogram,
        // which only the focused pane has: a grid in another pane holds none.
        guard viewer.isOpen else {
            return tabLifecycle == .activeVisible && inspectorMode == .edit && project.showsInspector
        }
        guard viewer.isSettled else { return false }
        return inspectorMode == .edit || project.editedAssets[target.id] != nil
    }

    /// A hidden tab keeps the picture it had until its grace period runs out
    /// (`dropSourceForHiddenTab`): switching back and forth between two tabs
    /// must not re-read a RAW each time.
    private var keepsSourceWhileHidden: Bool {
        tabLifecycle == .hidden && !sourceDroppedForHiddenTab && (source != nil || isLoadingSource)
    }

    /// A picture already decoded (or being read) stays through the viewer's
    /// settle wait. The settle gate in `wantsSource` exists so a read is not
    /// started for a frame merely passed through; it must not throw away a
    /// picture read for the grid and read it again seconds later, which is
    /// what opening the viewer on the inspected photo did (over a slow link,
    /// 2026-11-05). A changed target still drops it, in `retarget`.
    private var keepsSourceWhileSettling: Bool {
        viewer.isOpen && !viewer.isSettled && (source != nil || isLoadingSource)
            && desiredTarget?.kind.isStill == true
    }

    /// Whether edits show on the grid's tile rather than the viewer's canvas.
    private var editsInGrid: Bool { !viewer.isOpen }

    /// The viewer leaves the frame to the canvas rather than starting its own
    /// full-resolution render of the same file.
    func ownsFrame(_ id: AssetID) -> Bool {
        guard viewer.isOpen, !canvasStalled, let target, source != nil || isLoadingSource else { return false }
        let pair = tabPair(for: id)
        return id == target.id || pair?.raw.id == target.id || pair?.jpeg.id == target.id
    }

    /// The canvas will draw this item's edit, so the viewer must keep the
    /// edited preview up until it has: an edit on the side being shown, in the
    /// viewer. The same conditions as `wantsSource`, minus the settle wait.
    func willDrawEdit(of item: Asset) -> Bool {
        guard viewer.isOpen, item.kind.isStill else { return false }
        let side = tabPair(for: item.id).map { viewer.pairSide == .raw ? $0.raw : $0.jpeg } ?? item
        return !side.isMissing && side.kind.isStill && project.editedAssets[side.id] != nil
    }

    // MARK: - The canvas watchdog

    /// Armed whenever the canvas is asked for a frame; a presented frame
    /// disarms it. If nothing is presented within the timeout the canvas is
    /// treated as stalled: the viewer is told the frame is its own again and
    /// asked to render it. A later frame, or a new source, clears the flag.
    /// Avoids cancelling and re-creating a Task on every 60 Hz slider tick
    /// while a watchdog is already armed for the current target/source.
    private func armCanvasWatchdog(forceReset: Bool = false) {
        guard source != nil || isLoadingSource else {
            canvasWatchdog?.cancel()
            canvasWatchdog = nil
            return
        }
        if forceReset {
            canvasWatchdog?.cancel()
            canvasWatchdog = nil
        }
        guard canvasWatchdog == nil else { return }
        let armedTargetID = target?.id
        let armedSourceID = source?.instanceID
        canvasWatchdog = Task { [weak self] in
            try? await Task.sleep(for: Self.canvasStallTimeout)
            guard !Task.isCancelled, let self,
                  self.target?.id == armedTargetID,
                  self.source?.instanceID == armedSourceID,
                  self.source != nil || self.isLoadingSource,
                  !self.canvasStalled else { return }
            Trace.note("develop canvas stalled: no frame in \(Self.canvasStallTimeout); the viewer takes the frame")
            self.canvasStalled = true
            self.canvasWatchdog = nil
            self.viewer.releaseHold(for: self.target?.id)
            self.viewer.canvasLetGo()
        }
    }

    private func canvasPresented() {
        canvasWatchdog?.cancel()
        canvasWatchdog = nil
        if canvasStalled {
            Trace.note("develop canvas presented again after a stall")
            canvasStalled = false
        }
    }

    /// Told which photo editing just moved on from, for Immich publishing: a
    /// render need not wait out its rest period once the photo is left.
    @ObservationIgnored var onLeftPhoto: ((AssetID) -> Void)?

    private func retarget() {
        let wanted = desiredTarget
        // Before anything below drops it: a changed target drops the source on
        // its own, and the viewer has to hear about that case too.
        let hadCanvas = source != nil || isLoadingSource
        if wanted?.id != target?.id {
            matchTargetChanged(to: wanted?.id)
            if let left = target { onLeftPhoto?(left.id) }
            flushSave()
            endLiveTiles()
            target = wanted
            showsOriginal = false
            compareMode = .off
            overlayTool = .none
            activeLayerID = nil
            recipe = EditRecipe()
            histogram = nil
            gestureStart = nil
            settleTask?.cancel()
            settleTask = nil
            dropSource()
            recipeLoaded = false
            // The sidecar is not read here: only the Edit panel says anything
            // about it, so the panel asks (`checkSidecar`) when it is on
            // screen. Read on every retarget, it was a network round trip per
            // arrow press in the viewer — beside the picture being loaded —
            // with the panel closed and nothing to show it in.
            hasForeignDevelopSettings = false
            loadRecipe()
        }
        syncEditLease()
        if wantsSource {
            if source == nil, !isLoadingSource { loadSource() }
        } else if keepsSourceWhileSettling || keepsSourceWhileHidden {
            // Nothing: the picture is in memory and the viewer will want it
            // in a moment.
        } else if source != nil || isLoadingSource {
            dropSource()
            // The edit is gone or the canvas is: nothing is coming to cover
            // the held preview, so let the viewer's own picture through.
            viewer.releaseHold(for: target?.id)
        }
        if hadCanvas, !wantsSource, !keepsSourceWhileSettling, !keepsSourceWhileHidden { viewer.canvasLetGo() }
        syncCanvas()
        syncVideo()
    }

    /// The canvas draws only in the viewer. Over the grid it would render
    /// every tick into a layer nobody sees.
    private func syncCanvas() {
        let wanted = editsInGrid || !recipeLoaded ? nil : source
        if canvas.source !== wanted {
            canvas.setSource(wanted, recipe: shownRecipe)
            armCanvasWatchdog(forceReset: true)
        }
        if editsInGrid {
            // Once per picture: `retarget` runs on every library change, and
            // a scan changes the library several times a second.
            if recipeLoaded, tiledSource !== source {
                tiledSource = source
                refreshTile()
            }
        } else {
            tiledSource = nil
            endLiveTiles()
        }
        if !canUseOverlay, overlayTool != .none { overlayTool = .none }
    }

    /// What the canvas and tile show: the recipe, or for before / after the
    /// original with its framing.
    private var shownRecipe: EditRecipe {
        var shown = matchPreviewRecipe ?? recipe
        if showsOriginal {
            shown = EditRecipe()
            shown.geometry = (matchPreviewRecipe ?? recipe).geometry
        }
        if overlayTool == .crop {
            // The whole straightened frame, so the crop can grow back out.
            var geometry = shown.geometry ?? .init()
            geometry.crop = .full
            shown.geometry = geometry
        }
        if overlayTool == .keystone {
            // Guides are traced on the picture as shot: no keystone, no
            // straighten, no crop.
            var geometry = shown.geometry ?? .init()
            geometry.angle = 0
            geometry.crop = .full
            shown.geometry = geometry
            shown.keystone = nil
        }
        return shown
    }

    /// Shows the current recipe wherever this window shows the edit.
    private func show() {
        canvas.setRecipe(shownRecipe)
        armCanvasWatchdog()
        refreshTile()
        syncVideo()
        syncAppliedMatchFromRecipe()
    }

    // MARK: - Layers

    /// The layer the tool sections edit, or nil for the base edit. Reset on
    /// a photo change.
    var activeLayerID: UUID? {
        didSet { if let id = activeLayerID, layerIndex(id) == nil { activeLayerID = nil } }
    }

    var layers: [EditRecipe.Layer] { recipe.layers ?? [] }

    private func layerIndex(_ id: UUID) -> Int? { recipe.layers?.firstIndex { $0.id == id } }

    /// What the tool sections show and change: the active layer's
    /// adjustments, or the base recipe. Sections bind here, never to
    /// `recipe` directly, so one set of controls serves both.
    var toolRecipe: EditRecipe {
        guard let id = activeLayerID, let index = layerIndex(id), let layer = recipe.layers?[index] else { return recipe }
        return layer.adjustments
    }

    /// Whether a tool can be used where the sections point now: everything
    /// on the base edit, only `Tool.layerTools` inside a layer.
    func canUse(_ tool: EditRecipe.Tool) -> Bool {
        activeLayerID == nil || EditRecipe.Tool.layerTools.contains(tool)
    }

    /// `edit` for the tool sections: into the active layer when there is one.
    func editTools(_ change: (inout EditRecipe) -> Void) {
        guard let id = activeLayerID, let index = layerIndex(id) else { return edit(change) }
        edit { recipe in
            guard var layers = recipe.layers, index < layers.count else { return }
            change(&layers[index].adjustments)
            recipe.layers = layers
        }
    }

    /// `apply` for the tool sections: one undo step, into the active layer
    /// when there is one.
    func applyTools(_ name: String, _ change: (inout EditRecipe) -> Void) {
        let before = recipe
        editTools(change)
        registerUndo(from: before, name: name)
        if gestureStart == nil, cropStart == nil { markRecipeSettled() }
    }

    /// How Vision's last attempt at an AI component ended, for the mask
    /// section to say: nil while it has not finished. Reads `masksVersion`
    /// so a view asking is told when the answer lands.
    func aiMaskOutcome(for component: EditRecipe.MaskComponent) -> AIMaskStore.Outcome? {
        _ = masksVersion
        guard let source, component.shape.isAI else { return nil }
        return AIMaskStore.shared.outcome(for: source, shape: component.shape, lens: recipe.normalized.lens)
    }

    /// Call after a layer's AI components change (or appear): computes the
    /// masks Vision owes off the main actor, then redraws, since a mask
    /// arriving changes the picture without changing the recipe.
    /// Counts masks that arrived (AI, face) without the recipe changing, so
    /// the Show Mask preview, which draws from the recipe, knows to redraw.
    private(set) var masksVersion = 0

    func masksChanged() {
        guard let source else { return }
        let recipe = self.recipe
        Task {
            guard await Self.prepareMasks(source: source, recipe: recipe), self.source === source else { return }
            self.masksVersion += 1
            self.canvas.refresh()
            self.tiledSource = nil
            if self.editsInGrid { self.tiledSource = source; self.refreshTile() }
        }
    }

    @concurrent
    private static func prepareMasks(source: DevelopSource, recipe: EditRecipe) async -> Bool {
        let start = ContinuousClock.now
        defer { Trace.note("develop masks \(Trace.ms(since: start))") }
        async let ai = AIMaskStore.shared.prepare(for: source, recipe: recipe)
        async let faces = FaceMaskStore.shared.prepare(for: source, recipe: recipe)
        let (newAI, newFaces) = await (ai, faces)
        return newAI || newFaces
    }

    /// What the picture looks like around a point, for range masks picked
    /// from it: OKLCh hue (degrees) and display luminance (0…1) of the area
    /// under `point` (document coordinates, as `pickWhiteBalance` takes),
    /// as the base edit shows it. Nil for a too-dark or empty area.
    func sampleColor(at point: CGPoint) async -> (hue: Double, luminance: Double)? {
        guard let source, let context = DevelopRenderWorker.context else { return nil }
        var base = recipe
        base.layers = nil
        return await Self.sample(at: point, source: source, recipe: base, context: context)
    }

    @concurrent
    private static func sample(at point: CGPoint, source: DevelopSource, recipe: EditRecipe,
                               context: CIContext) async -> (hue: Double, luminance: Double)? {
        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        let long = max(output.width, output.height)
        guard long > 0 else { return nil }
        let developed = DevelopEngine().render(source, recipe: recipe, scale: min(1024 / Double(long), 1),
                                               cacheIntermediates: false, preferLoadedScale: true)
        let k = developed.scale, reach = 3.0
        let area = CGRect(x: point.x * k - reach, y: point.y * k - reach, width: 2 * reach, height: 2 * reach)
            .intersection(developed.image.extent)
        guard !area.isNull, let rgb = WhiteBalancePicker.average(developed.image, in: area, context: context),
              rgb.x + rgb.y + rgb.z > 1e-4 else { return nil }
        // OKLab from linear sRGB, for the hue; display luminance for the range.
        let (r, g, bl) = (rgb.x, rgb.y, rgb.z)
        let lLinear: Double = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * bl
        let mLinear: Double = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * bl
        let sLinear: Double = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * bl
        let (l, m, s) = (cbrt(lLinear), cbrt(mLinear), cbrt(sLinear))
        let a: Double = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s
        let b: Double = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s
        let hue = (atan2(b, a) * 180 / .pi + 360).truncatingRemainder(dividingBy: 360)
        let y: Double = 0.2126 * r + 0.7152 * g + 0.0722 * bl
        let display = y <= 0.0031308 ? y * 12.92 : 1.055 * pow(y, 1 / 2.4) - 0.055
        return (hue, min(max(display, 0), 1))
    }

    /// Adds a layer with one mask component and makes it active.
    func addLayer(named name: String, shape: EditRecipe.MaskShape) {
        guard canEditTarget else { return }
        let layer = EditRecipe.Layer(name: name, mask: .init(components: [.init(shape)]))
        apply(String(localized: "Add Layer")) { recipe in
            recipe.layers = (recipe.layers ?? []) + [layer]
        }
        activeLayerID = layer.id
    }

    func deleteLayer(_ id: UUID) {
        guard canEditTarget else { return }
        apply(String(localized: "Delete Layer")) { recipe in
            recipe.layers?.removeAll { $0.id == id }
        }
        if activeLayerID == id { activeLayerID = nil }
    }

    /// Changes one layer's own settings (name, opacity, on/off, mask).
    func updateLayer(_ id: UUID, name: String? = nil, live: Bool = false, _ change: (inout EditRecipe.Layer) -> Void) {
        guard canEditTarget else { return }
        let apply: ((inout EditRecipe) -> Void) -> Void = { body in
            if live { self.edit(body) } else { self.apply(name ?? String(localized: "Layer"), body) }
        }
        apply { recipe in
            guard var layers = recipe.layers, let index = layers.firstIndex(where: { $0.id == id }) else { return }
            change(&layers[index])
            recipe.layers = layers
        }
    }

    func moveLayers(from offsets: IndexSet, to destination: Int) {
        guard canEditTarget else { return }
        apply(String(localized: "Reorder Layers")) { recipe in
            guard var layers = recipe.layers else { return }
            let moving = offsets.map { layers[$0] }
            let below = offsets.filter { $0 < destination }.count
            for index in offsets.reversed() { layers.remove(at: index) }
            layers.insert(contentsOf: moving, at: destination - below)
            recipe.layers = layers
        }
    }

    // MARK: - Sidecar

    /// Whether the target's sidecar carries another app's develop settings,
    /// for the Edit panel's notice. Asked by the panel, from a task keyed on
    /// the target, so it runs only while there is a panel to show it in and
    /// is cancelled by the next frame.
    func checkSidecar() async {
        // Whether we write sidecars or not: another app's settings are worth
        // saying so about either way (one small read, off the main actor).
        // The focused pane's panel only: no read for a pane beside it.
        guard tabLifecycle == .activeVisible, let target, target.kind.isStill, target.id.copyID == nil, !target.isMissing else { return }
        let url = target.url
        let state = await Self.developState(of: url)
        guard !Task.isCancelled, self.target?.url == url else { return }
        hasForeignDevelopSettings = state == .foreign
    }

    @concurrent
    private static func developState(of media: URL) async -> XMPSidecar.DevelopState? {
        try? XMPSidecar.developState(for: media)
    }

    // MARK: Start from Lightroom settings

    /// "Start from These Settings": reads the sidecar's `crs:` develop
    /// settings and applies what maps, as one undo step. Only the tools
    /// Lightroom has an equivalent for are replaced; everything else in the
    /// photo's recipe stays. The sidecar is only read.
    func startFromForeignSettings() {
        guard canEditTarget, let target, target.kind.isStill, target.id.copyID == nil else { return }
        let id = target.id, url = target.url
        let isRAW = target.kind == .raw, orientation = target.orientation
        Task {
            let imported = await Self.importForeignSettings(from: url, isRAW: isRAW, orientation: orientation)
            guard self.target?.id == id, self.canEditTarget else { return }
            guard let imported, !imported.isIdentity else {
                NSSound.beep()
                return
            }
            apply(String(localized: "Start from Lightroom Settings")) { recipe in
                recipe = recipe.applying(imported, tools: Set(imported.tools))
            }
        }
    }

    @concurrent
    private static func importForeignSettings(from media: URL, isRAW: Bool, orientation: Int?) async -> EditRecipe? {
        guard let values = try? XMPSidecar.developSettings(for: media), !values.isEmpty else { return nil }
        return CRSImport.recipe(from: values, isRAW: isRAW, orientation: orientation)
    }

    /// Leaves the original to the other application: makes a virtual copy
    /// (which never reaches the sidecar) and moves editing to it.
    func editVirtualCopyInstead() {
        guard let id = target?.id else { return }
        Task {
            guard let made = await project.makeVirtualCopies(of: [id], contents: tabContents).first else { return }
            if viewer.isOpen {
                viewer.reveal(made)
            } else {
                tab?.selection = [made]
                tab?.scrollToItem(made)
            }
        }
    }

    // MARK: - On-canvas tools

    /// Whether the crop frame and eyedropper can be used: they work on the
    /// viewer's canvas, once the picture is decoded and the edit is showing.
    var canUseOverlay: Bool { viewer.isOpen && source != nil && !showsOriginal && canEditTarget }

    /// Whether the active layer's sliders sit on the picture beside its
    /// selection: while the Edit panel is open on a layer, and no other
    /// tool or compare holds the canvas. The mask tool does not hide them;
    /// drawing the mask does (`LayerEditState.isDrawing`).
    var showsLayerSliders: Bool {
        // Easy always edits the base picture: no layer stack on it.
        guard canUseOverlay, viewer.isInspectorVisible, inspectorMode == .edit, editMode == .advanced,
              activeLayerID != nil, compareMode == .off else { return false }
        return overlayTool == .none || overlayTool == .mask
    }

    /// A picture without colour, by its sensor or by its edit: a layer's
    /// saturation has nothing to act on there.
    var isMonochromePicture: Bool {
        isMonochromeSensor || recipe.blackAndWhite?.isEnabled == true
    }

    /// The crop in effect, in the rotated, uncropped frame (normalised,
    /// origin top-left): the stored crop constrained inside the rotated picture,
    /// or with a straighten angle and no crop, the clean inscribed rectangle.
    var cropRect: NormalizedRect {
        let geometry = recipe.geometry ?? .init()
        guard let size = orientedFrameSize else { return geometry.crop ?? .full }
        return GeometryMath.effectiveCrop(geometry, size: size)
    }

    /// The rotated (quarter turns), uncropped frame in source pixels: what
    /// the canvas shows while cropping, one document point per pixel.
    var orientedFrameSize: CGSize? {
        guard let size = source?.orientedSize else { return nil }
        let turns = (recipe.geometry ?? .init()).quarterTurns
        return turns % 2 == 1 ? CGSize(width: size.height, height: size.width) : size
    }

    /// A crop-frame drag moves the crop live; one undo step per drag.
    func setCrop(_ rect: NormalizedRect, phase: GesturePhase) {
        guard canEditTarget else { return }
        if phase == .began || cropStart == nil {
            cropStart = recipe
            settleTask?.cancel()
            settleTask = nil
        }
        let frameSize = orientedFrameSize
        edit { recipe in
            var geometry = recipe.geometry ?? .init()
            let bounded = if geometry.angle != 0, let frameSize {
                GeometryMath.constrainCrop(rect, angle: geometry.angle, size: frameSize)
            } else {
                rect
            }
            // Dragged back out to the whole frame is no crop at all, so the
            // tool reads as untouched again. Not with a straighten angle,
            // where no crop means the clean inscribed rectangle instead.
            let whole = geometry.angle == 0 && abs(bounded.x) < 1e-3 && abs(bounded.y) < 1e-3
                && abs(bounded.width - 1) < 1e-3 && abs(bounded.height - 1) < 1e-3
            geometry.crop = whole ? nil : bounded
            recipe.geometry = geometry
        }
        if phase == .ended, let start = cropStart {
            cropStart = nil
            registerUndo(from: start, name: String(localized: "Crop"))
            markRecipeSettled()
        }
    }

    enum GesturePhase { case began, changed, ended }

    /// Lines traced along edges that should be upright or level, in the
    /// uncorrected oriented frame (normalised, origin top-left), while the
    /// keystone tool is on.
    var keystoneGuides: [KeystoneSolver.Line] = []

    /// Return in the keystone tool: the keystone and straighten that make
    /// the guides parallel and upright, one undo step. Beeps when the guides
    /// say nothing.
    func applyKeystoneGuides() {
        guard canEditTarget, overlayTool == .keystone else { return }
        let aspect = (recipe.keystone ?? .init()).aspect
        guard let frame = orientedFrameSize,
              let solution = KeystoneSolver.solve(keystoneGuides, frame: frame, aspect: aspect) else {
            NSSound.beep()
            return
        }
        overlayTool = .none
        apply(String(localized: "Keystone")) { recipe in
            recipe.keystone = solution.keystone
            var geometry = recipe.geometry ?? .init()
            geometry.angle = solution.angle
            geometry.crop = nil
            recipe.geometry = geometry
        }
    }

    /// The eyedropper's click: makes the area under it neutral grey.
    /// `point` is in the viewer's document (the developed picture at scale
    /// 1, origin bottom-left), as the canvas draws it.
    func pickWhiteBalance(at point: CGPoint) {
        guard canEditTarget, let source, let context = DevelopRenderWorker.context else { return }
        let recipe = shownRecipe
        Task {
            let picked = await Self.solveWhiteBalance(at: point, source: source, recipe: recipe, context: context)
            guard self.source === source, self.canEditTarget else { return }
            guard let picked else {
                NSSound.beep()
                return
            }
            self.apply(String(localized: "Pick White Balance")) { $0.whiteBalance = picked }
        }
    }

    @concurrent
    private static func solveWhiteBalance(at point: CGPoint, source: DevelopSource, recipe: EditRecipe,
                                          context: CIContext) async -> EditRecipe.WhiteBalance? {
        let start = ContinuousClock.now
        defer { Trace.note("develop wb pick \(Trace.ms(since: start))") }
        return WhiteBalancePicker.neutral(at: point, source: source, recipe: recipe, context: context)
    }

    // MARK: - The pointer's colour

    /// The pointer moved over the picture (document coordinates, as
    /// `pickWhiteBalance` takes). Samples are coalesced: one in flight, the
    /// latest point waiting, so a fast sweep costs one read per finished one.
    func pointerMoved(toDocumentPoint point: CGPoint) {
        // A pane beside the focused one samples nothing and renders no loupe:
        // the panel those feed shows the focused pane's picture.
        guard tabLifecycle == .activeVisible else {
            pendingPointer = nil
            pendingLoupe = nil
            if pointerSample != nil { pointerSample = nil }
            return
        }
        if isHistogramVisible {
            pendingPointer = point
            samplePointerIfIdle()
        } else if pointerSample != nil {
            pendingPointer = nil
            pointerSample = nil
        }
        if showsLoupe {
            pendingLoupe = point
            renderLoupeIfIdle()
        }
    }

    /// Coalesced like the sample: one render in flight, the latest point
    /// waiting. The last piece stays when the pointer leaves the picture.
    private func renderLoupeIfIdle() {
        guard showsLoupe, !isRenderingLoupe, let point = pendingLoupe, let source,
              let context = DevelopRenderWorker.context else { return }
        pendingLoupe = nil
        isRenderingLoupe = true
        let recipe = shownRecipe, side = loupeSide
        Task {
            let image = await Self.renderLoupe(at: point, source: source, recipe: recipe, side: side, context: context)
            isRenderingLoupe = false
            guard self.source === source, showsLoupe else { return }
            if let image { loupeImage = image }
            renderLoupeIfIdle()
        }
    }

    /// `side` × `side` pixels of the picture developed at full size, centred
    /// on the pointer and kept inside the frame. Core Image renders only
    /// that piece; the local stages' small copies are the canvas's own
    /// cached ones where the recipe has not changed.
    @concurrent
    private static func renderLoupe(at point: CGPoint, source: DevelopSource, recipe: EditRecipe, side: Int,
                                    context: CIContext) async -> CGImage? {
        let start = ContinuousClock.now
        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        guard output.width > 0, output.height > 0 else { return nil }
        let image = DevelopEngine(luts: LUTCatalog.shared).render(source, recipe: recipe, scale: 1).image
        let extent = image.extent
        let k = extent.width / output.width
        let w = min(CGFloat(side), extent.width), h = min(CGFloat(side), extent.height)
        var rect = CGRect(x: (extent.minX + point.x * k - w / 2).rounded(), y: (extent.minY + point.y * k - h / 2).rounded(),
                          width: w, height: h)
        rect.origin.x = min(max(rect.minX, extent.minX), extent.maxX - w)
        rect.origin.y = min(max(rect.minY, extent.minY), extent.maxY - h)
        let space = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        let rendered = context.createCGImage(image, from: rect, format: .RGBA8, colorSpace: space)
        Trace.note("develop loupe \(Int(w))x\(Int(h)) \(Trace.ms(since: start))")
        return rendered
    }

    func pointerLeft() {
        pendingPointer = nil
        pointerSample = nil
    }

    private func samplePointerIfIdle() {
        guard isHistogramVisible else {
            pendingPointer = nil
            if pointerSample != nil { pointerSample = nil }
            return
        }
        guard !isSamplingPointer, let point = pendingPointer, let source,
              let context = DevelopRenderWorker.context else { return }
        pendingPointer = nil
        isSamplingPointer = true
        let recipe = shownRecipe
        Task {
            let sample = await Self.samplePointer(at: point, source: source, recipe: recipe, context: context)
            isSamplingPointer = false
            guard self.source === source else { return }
            // A move that arrived meanwhile clears this on its way out.
            if pendingPointer == nil || sample != nil { pointerSample = sample }
            samplePointerIfIdle()
        }
    }

    /// One pixel of the developed proxy (≤ 512 px, what the histogram is
    /// measured from), display-encoded by the same kernel, so the marker sits
    /// exactly where that pixel is counted. Nil off the picture.
    ///
    /// The proxy is rendered **whole, once per edit**, and pixels are read
    /// from that bitmap. Rendering just the pixel under the pointer made Core
    /// Image keep a small surface for every cached stage of the graph at
    /// every pointer position; with the structure family's cached bases in
    /// the graph that reached the 16,384 IOSurfaces a process may hold within
    /// minutes, after which nothing in the app could draw (2026-11-30: a
    /// beachball, 94,000 "IOSurface creation failed" lines in the log).
    @concurrent
    private static func samplePointer(at point: CGPoint, source: DevelopSource, recipe: EditRecipe,
                                      context: CIContext) async -> SIMD3<Float>? {
        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        guard output.width > 0, output.height > 0 else { return nil }
        guard let bitmap = PointerProxy.shared.bitmap(source: source, recipe: recipe, context: context) else { return nil }
        let k = Double(bitmap.width) / output.width
        let x = Int((point.x * k).rounded(.down)), y = Int((point.y * k).rounded(.down))
        guard x >= 0, y >= 0, x < bitmap.width, y < bitmap.height else { return nil }
        // Core Image's rows run bottom-up, as the pixel rectangle did.
        let i = ((bitmap.height - 1 - y) * bitmap.width + x) * 4
        return SIMD3(bitmap.pixels[i], bitmap.pixels[i + 1], bitmap.pixels[i + 2])
    }

    // MARK: - Grid tile previews

    /// The grid tile standing for the version being edited: a pair's JPEG
    /// when its RAW is what is edited.
    private var targetTile: AssetID? {
        guard let target else { return nil }
        return tabContents.pairs.first { $0.value.raw.id == target.id }?.key ?? target.id
    }

    private func refreshTile(retry: Bool = false) {
        guard editsInGrid, let source else { return }
        histogramRetries = retry ? histogramRetries - 1 : 10
        tileGeneration += 1
        tileWorker.submit(.init(source: source, recipe: shownRecipe, generation: tileGeneration))
    }

    private func tileRendered(_ result: DevelopTileWorker.Result) {
        guard editsInGrid, result.generation == tileGeneration else { return }
        histogram = result.histogram
        if !result.isHistogramCurrent, histogramRetries > 0 {
            let generation = tileGeneration
            Task { [weak self] in
                try? await Task.sleep(for: .milliseconds(250))
                guard let self, self.tileGeneration == generation else { return }
                self.refreshTile(retry: true)
            }
        }
        guard let image = result.image, let tile = targetTile else { return }
        project.provider.showLiveTile(image, tiles: [tile])
        if !liveTiles.contains(tile) { liveTiles.append(tile) }
    }

    private func endLiveTiles() {
        guard !liveTiles.isEmpty else { return }
        project.provider.endLiveTiles(liveTiles)
        liveTiles = []
    }

    /// The recipe's LUT into the catalog, so the canvas frame, the tiles and
    /// the histogram carry it. Warmth is this side's job, not a render's: a
    /// cold digest renders as passthrough there, silently by design. The
    /// recipe's `didSet` funnels every way a LUT can arrive — retarget's
    /// loaded recipe, a paste, the panel — and the panel additionally warms
    /// on a domain pick, which re-bakes through the same call.
    private func warmRecipeLUT() {
        guard recipe.luts != lastSeenRecipeLUTs else { return }
        lastSeenRecipeLUTs = recipe.luts
        let wanted = Set((recipe.luts ?? []).lazy
            .filter { $0.isEnabled && !$0.digest.isEmpty }
            .map { WarmedLUT(digest: $0.digest, domain: $0.inputDomain) })
        let fresh = wanted.subtracting(warmedLUTs)
        warmedLUTs = wanted
        guard !fresh.isEmpty else { return }
        Task {
            var baked = false
            for entry in fresh {
                let cold = LUTCatalog.shared.lutCube(for: entry.digest, domain: entry.domain) == nil
                let status = await LUTCatalog.shared.warm(digest: entry.digest, domain: entry.domain)
                if case let .failed(reason) = status {
                    Trace.note("develop lut warm \(entry.digest.prefix(8)) failed: \(reason)")
                }
                if cold, status == .ready { baked = true }
            }
            // The frames drawn while the bake ran skipped the look (bakes are
            // per domain, so a domain change starts cold too); draw again
            // once it is there, as for a mask arriving.
            guard baked, self.warmedLUTs.isSuperset(of: fresh) else { return }
            self.canvas.refresh()
            self.refreshTile()
        }
    }

    /// Continuously observes the stored recipe for `target` so passive viewing
    /// windows and blocked read-only Edit panels live-update whenever another
    /// window saves edits.
    private func loadRecipe() {
        recipeTask?.cancel()
        guard let id = target?.id else { return }
        recipeTask = Task { [weak self, database] in
            do {
                for try await stored in database.observeRecipe(for: id) {
                    guard let self, !Task.isCancelled, !self.isTornDown, self.target?.id == id else { return }
                    let incoming = stored ?? EditRecipe()
                    if !self.recipeLoaded {
                        self.recipe = incoming
                        self.recipeLoaded = true
                        self.markRecipeSettled()
                        self.syncCanvas()
                        self.updateDocumentSize()
                        self.show()
                        continue
                    }
                    if self.leaseState == .editing(id) {
                        if self.pendingSave != nil || !self.recipeWrites.isEmpty
                            || self.gestureStart != nil || self.cropStart != nil
                            || incoming.normalized == self.recipe.normalized {
                            continue
                        }
                    } else if incoming.normalized == self.recipe.normalized {
                        // The library caught up with what is on screen.
                        self.deferredStoredRecipe = nil
                        continue
                    } else if let last = self.lastExternalPreviewAt,
                              ContinuousClock.now - last < Self.externalPreviewQuiet {
                        // A pane of this window is editing this version live,
                        // and its preview is newer than this write.
                        self.deferStoredRecipe(incoming)
                        continue
                    }
                    self.recipe = incoming
                    self.markRecipeSettled()
                    self.syncCanvas()
                    self.updateDocumentSize()
                    self.show()
                }
            } catch {
                // Cancellation or DB shutdown.
            }
        }
    }

    // MARK: - The source

    /// Reads the file once (off the main actor, with the volume held so a
    /// scan does not compete for the link) and opens it for developing.
    private func loadSource() {
        guard let target else { return }
        isLoadingSource = true
        let provider = project.provider
        let inGrid = editsInGrid
        sourceTask = Task { [weak self] in
            // Read only once the photo rests, not for every frame passed: over
            // the grid the inspected photo changes with every arrow key, and on
            // a network volume a read started for nothing costs the link dearly.
            let rest = DevelopFileRead.rest(inGrid: inGrid, isLocal: await provider.isOnLocalVolume(target))
            if rest > .zero {
                try? await Task.sleep(for: rest)
                guard !Task.isCancelled else { return }
            }
            let hold = await provider.beginHold(for: target)
            // Says so at the delay even if no chunk has arrived, which on a link
            // that has stalled is when it matters most.
            let notice = Task { [weak self] in
                try? await Task.sleep(for: Self.sourceReadNoticeDelay)
                guard !Task.isCancelled else { return }
                self?.noteSourceRead(0, of: target)
            }
            let started = ContinuousClock.now
            let opened = await Self.open(target) { [weak self] bytes in
                guard ContinuousClock.now - started >= Self.sourceReadNoticeDelay else { return }
                Task { @MainActor [weak self] in self?.noteSourceRead(bytes, of: target) }
            }
            notice.cancel()
            if let hold { await provider.endHold(hold) }
            guard let self, !Task.isCancelled, self.target?.id == target.id else { return }
            self.isLoadingSource = false
            self.sourceRead = nil
            self.source = opened
            if opened == nil { self.viewer.releaseHold(for: target.id) }
            self.syncCanvas()
            self.updateDocumentSize()
            // Vision runs on a render of this picture, so a mask asked for
            // while the file was still being read (an AI Select click over
            // a slow link) could not start: start it now.
            let needsVision = self.layers.contains { layer in
                layer.mask.components.contains { component in
                    if case .face = component.shape { return true }
                    return component.shape.isAI
                }
            }
            if opened != nil, needsVision { self.masksChanged() }
            // An edited frame whose tile was never rendered from this
            // picture gets one now, while the decode is in memory.
            if self.project.editedAssets[target.id] != nil { self.scheduleTile() }
        }
    }

    /// A chunk's hop can land after the read has ended or the photo has changed,
    /// and must not bring the notice back.
    private func noteSourceRead(_ bytes: Int, of item: Asset) {
        guard isLoadingSource, target?.id == item.id, item.kind == .raw else { return }
        sourceRead = SourceRead(bytes: max(bytes, sourceRead?.bytes ?? 0), total: Int(item.size))
    }

    @concurrent
    private static func open(_ item: Asset, onChunk: @escaping @Sendable (Int) -> Void) async -> DevelopSource? {
        let start = ContinuousClock.now
        // The trace states the outcome: a failed open used to log the same
        // "develop open … 5ms" as a good one, which misled the ARW decode
        // hunt (the refused decode looked like a fast success).
        var outcome = "failed"
        defer { Trace.note("develop open \(item.fileID.description.prefix(8)) \(item.kind) "
            + "\(outcome) \(Trace.ms(since: start))") }
        if item.kind == .raw {
            // Stops within a chunk when the photo is left, freeing the link for
            // the one now being looked at. A whole-file read could not.
            let data: Data
            do {
                data = try DevelopFileRead.read(item.url, onChunk: onChunk)
            } catch is CancellationError {
                outcome = "cancelled"
                return nil
            } catch {
                return nil
            }
            guard let source = try? DevelopSource(rawData: data, identifierHint: item.url.pathExtension)
            else { return nil }
            outcome = "ok"
            return source
        }
        guard let source = try? DevelopSource(stillURL: item.url) else { return nil }
        outcome = "ok"
        return source
    }

    /// Drops the decoded picture and its decoder caches: a RAW holds over a
    /// gigabyte while open (docs/DEVELOP.md), so it goes the moment it is not
    /// on screen.
    private func dropSource() {
        sourceTask?.cancel()
        sourceTask = nil
        canvasWatchdog?.cancel()
        canvasWatchdog = nil
        canvasStalled = false
        isLoadingSource = false
        sourceRead = nil
        source = nil
        tiledSource = nil
        canvas.setSource(nil, recipe: recipe)
        histogram = nil
        updateDocumentSize()
    }

    // MARK: - Editing

    /// A live change, as a slider moves. Not an undo step by itself; the
    /// gesture around it is.
    func edit(_ change: (inout EditRecipe) -> Void) {
        guard canEditTarget else { return }
        var next = recipe
        change(&next)
        guard next != recipe else { return }
        recipe = next
        showsOriginal = false
        updateDocumentSize()
        show()
        scheduleSave()
        scheduleRecipeSettle()
        broadcastLivePreview(settled: false)
    }

    private func markRecipeSettled() {
        settleTask?.cancel()
        settleTask = nil
        settledRecipeVersion &+= 1
        canvas.flushHistogram()
        broadcastLivePreview(settled: true)
    }

    // MARK: - Same photo in another pane

    /// The edit as it moves, for other panes of this window showing the same
    /// version (`WorkspaceController` routes it): a photographer drags
    /// Exposure at Fit in one pane and watches a 100% crop of the same frame
    /// follow in the other. Throttled while a drag runs, at once when the
    /// edit settles. Nothing is written: the library hears only this pane's
    /// own debounced save, so there is one writer and no race.
    @ObservationIgnored var onLiveRecipePreview: ((AssetID, EditRecipe, _ settled: Bool) -> Void)?
    @ObservationIgnored private var lastLiveBroadcast: ContinuousClock.Instant?
    @ObservationIgnored private var liveBroadcastTask: Task<Void, Never>?
    /// About twenty frames a second to a passive pane: enough to follow a
    /// drag, half what the focused canvas draws.
    private static let liveBroadcastInterval: Duration = .milliseconds(50)

    /// When another pane's live preview last landed here, and a library
    /// recipe that arrived meanwhile — older than the preview it would have
    /// replaced, most likely, and applied only if nothing newer came.
    @ObservationIgnored private var lastExternalPreviewAt: ContinuousClock.Instant?
    @ObservationIgnored private var deferredStoredRecipe: EditRecipe?
    @ObservationIgnored private var deferredStoredTask: Task<Void, Never>?
    /// How long a live preview outranks the library's observation: past the
    /// save debounce (`saveDelay`) and its write.
    private static let externalPreviewQuiet: Duration = .milliseconds(1500)

    /// Only the editor holding the version speaks for it.
    private func broadcastLivePreview(settled: Bool) {
        guard onLiveRecipePreview != nil, let id = target?.id, leaseState == .editing(id),
              tabLifecycle == .activeVisible, !isTornDown else { return }
        let now = ContinuousClock.now
        if !settled, let last = lastLiveBroadcast, now - last < Self.liveBroadcastInterval {
            // The trailing send reads the recipe as it is when it fires.
            guard liveBroadcastTask == nil else { return }
            let wait = Self.liveBroadcastInterval - (now - last)
            liveBroadcastTask = Task { [weak self] in
                try? await Task.sleep(for: wait)
                guard !Task.isCancelled, let self else { return }
                self.liveBroadcastTask = nil
                self.sendLivePreview(settled: false)
            }
            return
        }
        liveBroadcastTask?.cancel()
        liveBroadcastTask = nil
        sendLivePreview(settled: settled)
    }

    private func sendLivePreview(settled: Bool) {
        guard let id = target?.id, leaseState == .editing(id), tabLifecycle == .activeVisible else { return }
        lastLiveBroadcast = .now
        onLiveRecipePreview?(id, recipe, settled)
    }

    /// Another pane of this window is editing the version this pane shows:
    /// its recipe, live, onto this pane's canvas. Passive panes only — the
    /// focused one, or one holding the lease, edits for itself. Nothing is
    /// saved from here.
    func applyExternalLivePreview(assetID: AssetID, recipe incoming: EditRecipe, settled: Bool) {
        guard !isTornDown, tabLifecycle == .inactiveVisible, target?.id == assetID,
              leaseState != .editing(assetID) else { return }
        lastExternalPreviewAt = .now
        // Whatever the library said before this is older than it.
        deferredStoredRecipe = nil
        deferredStoredTask?.cancel()
        deferredStoredTask = nil
        if recipeLoaded, incoming == recipe {
            if settled { markRecipeSettled() }
            return
        }
        recipe = incoming
        let wasLoaded = recipeLoaded
        recipeLoaded = true
        showsOriginal = false
        if !wasLoaded { syncCanvas() }
        updateDocumentSize()
        show()
        if settled { markRecipeSettled() }
    }

    /// The library's recipe arrived while another pane's live preview is
    /// fresher than it: kept back, and shown only if no preview comes and it
    /// still differs once the preview has gone quiet — another writer, an
    /// undo elsewhere.
    private func deferStoredRecipe(_ stored: EditRecipe) {
        deferredStoredRecipe = stored
        guard deferredStoredTask == nil else { return }
        deferredStoredTask = Task { [weak self] in
            try? await Task.sleep(for: Self.externalPreviewQuiet)
            guard !Task.isCancelled, let self else { return }
            self.deferredStoredTask = nil
            guard let stored = self.deferredStoredRecipe else { return }
            if let last = self.lastExternalPreviewAt, ContinuousClock.now - last < Self.externalPreviewQuiet {
                // Still live: look again after the next quiet stretch.
                self.deferStoredRecipe(stored)
                return
            }
            self.deferredStoredRecipe = nil
            guard !self.isTornDown, self.tabLifecycle != .activeVisible,
                  stored.normalized != self.recipe.normalized else { return }
            if let id = self.target?.id, self.leaseState == .editing(id) { return }
            self.recipe = stored
            self.markRecipeSettled()
            self.syncCanvas()
            self.updateDocumentSize()
            self.show()
        }
    }

    private func scheduleRecipeSettle() {
        guard gestureStart == nil, cropStart == nil else {
            settleTask?.cancel()
            settleTask = nil
            return
        }
        settleTask?.cancel()
        settleTask = Task { [weak self] in
            try? await Task.sleep(for: Self.settleDelay)
            guard !Task.isCancelled, let self, self.gestureStart == nil, self.cropStart == nil else { return }
            self.markRecipeSettled()
        }
    }

    /// `\`. Returns whether there was an edit on screen to compare against.
    @discardableResult
    func toggleBeforeAfter() -> Bool {
        guard source != nil, !editsInGrid else { return false }
        showsOriginal.toggle()
        if showsOriginal {
            overlayTool = .none
            // The whole-frame toggle and compare answer the same question
            // two ways; one at a time.
            compareMode = .off
        }
        show()
        return true
    }

    /// Whether compare (Y) can run: the viewer's canvas, a decoded still,
    /// and a real edit to compare against. Clips play through the video
    /// driver's own pipeline, and an identity recipe has no "after".
    var canCompare: Bool {
        viewer.isOpen && source != nil && !isVideo && !shownRecipe.isIdentity
    }

    /// `Y` cycles off → split → wipe → off. Returns whether compare is on
    /// now, for the key's status line to say.
    @discardableResult
    func cycleCompare() -> Bool {
        guard canCompare else {
            // Compare can outlive the edit that earned it — undo straight
            // back to an identity recipe — and a compare on screen must keep
            // its key, menu and pill willing to end it. Ending is the only
            // move left; starting takes a real edit to compare against.
            if compareMode != .off { compareMode = .off }
            return false
        }
        compareMode = compareMode == .off ? .split : (compareMode == .split ? .wipe : .off)
        return compareMode != .off
    }

    /// The mode picked as a mode — the viewer's pill, which names all three
    /// places to land rather than cycling. `off` is never refused (see
    /// `cycleCompare`); the other two ask the same `canCompare` the cycle
    /// does, so a pill segment can never light up a compare the model would
    /// refuse.
    func setCompare(_ mode: CompareMode) {
        guard mode != compareMode, mode == .off || canCompare else { return }
        compareMode = mode
    }

    private func updateDocumentSize() {
        var size = source.map { GeometryMath.outputSize(shownRecipe.geometry, input: $0.orientedSize) }
        // A clip has no source, but its framing still sets the document.
        if size == nil, let target, target.kind == .video,
           let width = target.pixelWidth, let height = target.pixelHeight, width > 0, height > 0 {
            let turned = (5...8).contains(target.orientation ?? 1)
            let natural = turned ? CGSize(width: height, height: width) : CGSize(width: width, height: height)
            size = GeometryMath.outputSize(recipe.videoSubset.geometry, input: natural)
        }
        // Split compare doubles the document's width: the original sits left
        // of the edited picture, both at full size. Flows to the viewer's
        // document through `documentSize`, exactly like a crop does.
        size = size.map { CompareCompositor.documentSize(editedExtent: $0, mode: compareMode) }
        // Mid-drag, a change of size alone (a straighten with no crop) keeps
        // the document: the canvas stretches the picture to fill it, and the
        // viewer neither re-fits nor changes the render scale every tick
        // (GeometryMath+Document). `endGesture` lands the real size.
        if gestureStart != nil, compareMode == .off {
            size = GeometryMath.heldDocument(current: documentSize, next: size)
        }
        if size != documentSize { documentSize = size }
    }

    /// A slider drag starts: remember where it started.
    func beginGesture() {
        guard canEditTarget else { return }
        if gestureStart == nil {
            gestureStart = recipe
            settleTask?.cancel()
            settleTask = nil
        }
    }

    /// The control a drag moved, just before it ends.
    func nameStep(control: String, value: String) {
        if gestureStart != nil { stepControl = (control, value) }
    }

    /// A slider drag ends: one undo step for the whole drag, named for the
    /// control when it said which, with the section as its detail.
    func endGesture(_ name: String) {
        let control = stepControl
        stepControl = nil
        guard let start = gestureStart else { return }
        gestureStart = nil
        // The size the drag held back (`updateDocumentSize`).
        updateDocumentSize()
        if let control {
            registerUndo(from: start, name: "\(control.name) \(control.value)",
                         detail: control.name == name ? nil : name)
        } else {
            registerUndo(from: start, name: name)
        }
        markRecipeSettled()
    }

    /// A discrete change (a button, a menu, a reset): one undo step.
    func apply(_ name: String, _ change: (inout EditRecipe) -> Void) {
        guard canEditTarget else { return }
        let before = recipe
        edit(change)
        registerUndo(from: before, name: name)
        if gestureStart == nil, cropStart == nil { markRecipeSettled() }
    }

    /// Into the window's one history, beside removals: ⌘Z is the menu's, and
    /// the menu is the project model's.
    private func registerUndo(from before: EditRecipe, name: String, detail: String? = nil) {
        guard let id = target?.id, before.normalized != recipe.normalized else { return }
        project.registerEdit(.init(name: name, before: [id: before], after: [id: recipe], detail: detail))
    }

    /// Commits a batch multi-photo recipe change as a single undo step.
    func commitBatchRecipes(_ after: [AssetID: EditRecipe?], before: [AssetID: EditRecipe?], name: String) {
        applyStored(after)
        project.registerEdit(.init(name: name, before: before, after: after))
    }

    /// Writes recipes for any versions — undo, redo, paste, sync — and shows
    /// the one on screen at once.
    func applyStored(_ recipes: [AssetID: EditRecipe?]) {
        showStored(recipes)
        writeRecipes { [database] in try? await database.setRecipes(recipes) }
    }

    /// Shows recipes another tab of this window wrote (`applyStored` there),
    /// without writing them again: undo in one split pane lands on the same
    /// picture in the other at once, not on the next library observation.
    func showStored(_ recipes: [AssetID: EditRecipe?]) {
        if let id = target?.id, let entry = recipes[id] {
            saveTask?.cancel()
            saveTask = nil
            pendingSave = nil
            recipe = entry ?? EditRecipe()
            showsOriginal = false
            // The document's new size is published before the frame is asked
            // for. The viewer applies it on its next layout pass either way,
            // and the canvas drops any frame drawn for a document the viewer
            // no longer has (`DevelopCanvasController.show`), so this is
            // order hygiene rather than a visible fix: one request, never a
            // frame whose recipe and published document disagree.
            updateDocumentSize()
            show()
            scheduleTile()
            markRecipeSettled()
        }
    }

    // MARK: - History and snapshots

    /// The version on screen's edit steps this session (`EditHistoryBook`).
    var history: EditHistory? {
        target.flatMap { project.editHistory[$0.id] }
    }

    /// A click in the History list: the picture goes back (or forward) to
    /// that step. ⌘Z takes the jump back; the list keeps every step until a
    /// new one is made from here.
    func goToHistory(_ index: Int) {
        guard canEditTarget, let id = target?.id, gestureStart == nil, let history,
              history.entries.indices.contains(index), index != history.cursor else { return }
        let before = recipe
        let after = history.entries[index].recipe
        applyStored([id: after])
        project.moveEditHistory(id, to: index)
        project.registerEdit(.init(name: String(localized: "History Step"), before: [id: before], after: [id: after]),
                             recordsHistory: false)
    }

    /// Saves the picture on screen as a snapshot of its version. Returns
    /// the new snapshot, for the list to start renaming it.
    func takeSnapshot(named name: String) async -> EditSnapshot? {
        await takeSnapshot(named: name, recipe: recipe)
    }

    /// Saves one of the History list's steps as a snapshot.
    func takeSnapshot(named name: String, recipe: EditRecipe?) async -> EditSnapshot? {
        guard let id = target?.id else { return nil }
        return try? await database.addSnapshot(named: name, recipe: recipe, for: id)
    }

    /// Puts a snapshot's recipe on screen: an ordinary step, in the History
    /// list and under ⌘Z.
    func applySnapshot(_ snapshot: EditSnapshot) {
        guard canEditTarget, target?.id == snapshot.asset, gestureStart == nil else { return }
        apply(String(localized: "Snapshot “\(snapshot.name)”")) { $0 = snapshot.recipe ?? EditRecipe() }
    }

    func updateSnapshotWithCurrent(_ snapshot: EditSnapshot) async {
        guard canEditTarget, target?.id == snapshot.asset else { return }
        try? await database.updateSnapshot(snapshot.id, recipe: recipe)
    }

    func renameSnapshot(_ snapshot: EditSnapshot, to name: String) async {
        try? await database.renameSnapshot(snapshot.id, to: name)
    }

    func deleteSnapshot(_ snapshot: EditSnapshot) async {
        try? await database.deleteSnapshot(snapshot.id)
    }

    /// The version on screen's snapshots, as they change.
    func observeSnapshots(for asset: AssetID) -> AsyncValueObservation<[EditSnapshot]> {
        database.observeSnapshots(for: asset)
    }

    // MARK: - Copy, paste, sync and styles

    /// The versions a command acts on: the frame in the viewer, else the
    /// grid's selection. A pair is edited through the half carrying its
    /// edit, the one the grid's Edit panel opens (`desiredTarget`).
    func editTargets(_ ids: Set<AssetID>) -> [AssetID] {
        ids.compactMap { id -> AssetID? in
            if let pair = tabPair(for: id) { return editedHalf(of: pair).id }
            guard let item = tabContents.item(id), item.kind.isStill else { return nil }
            return id
        }
    }

    /// The half of a pair whose recipe is "the" edit (DEVELOP.md): the
    /// RAW's, else the JPEG's, the RAW for an unedited pair.
    private func editedHalf(of pair: AssetPair) -> Asset {
        EditTargets.pairSide(raw: pair.raw, jpeg: pair.jpeg) { project.editedAssets[$0.id] != nil }
    }

    /// What File ▸ Export… takes: `commandTargets`, plus over the grid the
    /// selected clips, which edit commands leave out there. In the viewer
    /// only the frame on screen.
    var exportTargets: [AssetID] {
        EditTargets.export(commandTargets: commandTargets, selection: tabSelection,
                           viewerIsOpen: viewer.isOpen) { [tabContents] in tabContents.item($0)?.kind == .video }
    }

    /// The recipe of a version, live for the one being edited.
    private func currentRecipe(for id: AssetID) async -> EditRecipe? {
        if id == target?.id { return recipe.isIdentity ? nil : recipe }
        return (try? await database.recipe(for: id)) ?? nil
    }

    /// `Edit ▸ Copy Adjustments`: the whole recipe, every tool; the paste
    /// decides which to use.
    func copyAdjustments(from id: AssetID) {
        Task {
            AdjustmentClipboard.shared.recipe = await currentRecipe(for: id) ?? EditRecipe()
        }
    }

    /// `Edit ▸ Paste Adjustments`: these tools of the copied recipe onto
    /// each version, one undo step for all of them.
    func pasteAdjustments(to ids: [AssetID], tools: Set<EditRecipe.Tool>) {
        guard let copied = AdjustmentClipboard.shared.recipe else { return }
        let name = ids.count == 1
            ? String(localized: "Paste Adjustments")
            : String(localized: "Paste Adjustments to \(ids.count) Photos")
        change(ids, name: name) { $0.applying(copied, tools: tools) }
    }

    /// Makes the selection look like the edited version: what Lightroom calls
    /// sync, by default every tool but crop and rotation.
    func sync(from source: AssetID, to ids: [AssetID], tools: Set<EditRecipe.Tool> = EditRecipe.Tool.defaultPaste) {
        Task {
            let recipe = await currentRecipe(for: source) ?? EditRecipe()
            change(ids.filter { $0 != source }, name: String(localized: "Sync Adjustments")) {
                $0.applying(recipe, tools: tools)
            }
        }
    }

    /// A style on top of each version's own edit.
    func applyStyle(_ style: EditStyle, to ids: [AssetID]) {
        change(ids, name: String(localized: "Apply Style “\(style.name)”")) { $0.applyingStyle(style.recipe) }
    }

    /// One of the shipped black-and-white styles, on top of each version's
    /// own edit. Whether the Black & White group belongs to it is decided by
    /// the picture being edited, for the whole selection.
    func applyMonochromeStyle(_ style: MonochromeStyle, named name: String) {
        let recipe = style.recipe(monochromeSensor: isMonochromeSensor)
        // "Neutral" on a monochrome sensor's file has nothing to set.
        guard !recipe.isIdentity else { return }
        let sensor = isMonochromeSensor
        change(commandTargets, name: String(localized: "Apply Style “\(name)”")) {
            style.applied(to: $0, monochromeSensor: sensor)
        }
    }

    /// Saves these tools of the edited version as a style.
    /// Adds styles that came from files. A name already taken gets " 2",
    /// " 3"…, counting the ones added in this call too.
    func addStyles(_ incoming: [EditStyle]) {
        var taken = Set(styles.map(\.name))
        var named: [EditStyle] = []
        for var style in incoming {
            style.name = StyleFile.uniqueName(style.name, among: taken)
            taken.insert(style.name)
            named.append(style)
        }
        Task { [database] in
            for style in named { try? await database.saveStyle(style) }
        }
    }

    func saveStyle(named name: String, tools: Set<EditRecipe.Tool>) {
        let style = EditStyle(name: name, kind: .style, recipe: recipe.extracting(tools).normalized)
        Task { [database] in try? await database.saveStyle(style) }
    }

    func deleteStyle(_ style: EditStyle) {
        Task { [database] in try? await database.deleteStyle(style.id) }
    }

    /// One undoable change to many versions, skipping any assets currently
    /// leased for editing by another window.
    private func change(_ ids: [AssetID], name: String, _ transform: @escaping (EditRecipe) -> EditRecipe) {
        guard !ids.isEmpty else { return }
        let locked = editLeases.lockedAssets(in: ids, excluding: ownerID)
        let editable = ids.filter { locked[$0] == nil }
        guard !editable.isEmpty else {
            NSSound.beep()
            if let holder = locked.values.first {
                project.reportNotice(
                    String(localized: "Can’t apply adjustments — currently being edited in “\(holder.ownerTitle)”.")
                )
            }
            return
        }
        if !locked.isEmpty, let holder = locked.values.first {
            let notice = locked.count == 1
                ? String(localized: "Skipped 1 photo being edited in “\(holder.ownerTitle)”.")
                : String(localized: "Skipped \(locked.count) photos being edited in “\(holder.ownerTitle)”.")
            project.reportNotice(notice)
        }
        Task { [weak self, database, editLeases, ownerID] in
            guard let self else { return }
            var before: [AssetID: EditRecipe?] = [:]
            let stored = (try? await database.recipes(for: editable)) ?? [:]
            for id in editable {
                before[id] = id == self.target?.id ? (self.recipe.isIdentity ? nil : self.recipe) : stored[id]
            }
            var after: [AssetID: EditRecipe?] = [:]
            for id in editable {
                let next = transform((before[id] ?? nil) ?? EditRecipe()).normalized
                after[id] = next.isIdentity ? nil : next
            }
            self.applyStored(after)
            self.project.registerEdit(.init(name: name, before: before, after: after))
            for id in editable where editLeases.leases[id] != ownerID {
                self.project.publishing?.noteIdle(id)
            }
        }
    }

    // MARK: - Saving

    private static let saveDelay: Duration = .milliseconds(400)
    /// How long edits must rest before the grid tile is re-rendered.
    private static let tileDelay: Duration = .milliseconds(900)

    private func scheduleSave() {
        saveTask?.cancel()
        guard let id = target?.id else { return }
        pendingSave = (id, recipe)
        saveTask = Task { [weak self] in
            try? await Task.sleep(for: Self.saveDelay)
            guard !Task.isCancelled else { return }
            self?.commitPendingSave()
        }
        scheduleTile()
    }

    /// Starts the resting edit's write now. Returns the version written, nil
    /// when nothing was resting.
    @discardableResult
    private func commitPendingSave() -> AssetID? {
        guard let pending = pendingSave else { return nil }
        pendingSave = nil
        saveTask?.cancel()
        saveTask = nil
        writeRecipes { [database] in try? await database.setRecipe(pending.recipe, for: pending.id) }
        return pending.id
    }

    /// A recipe write the quit path can wait for (`finishSaving`).
    private func writeRecipes(_ write: @escaping @Sendable () async -> Void) {
        let key = UUID()
        recipeWrites[key] = Task { [weak self] in
            await write()
            self?.recipeWrites[key] = nil
        }
    }

    /// Quit (2026-11-09 review, item 12): an edit made under `saveDelay`
    /// before ⌘Q was lost with its debounce. Writes it now and waits for
    /// every recipe write already under way. Returns the version written
    /// here: the sidecar writer's library observation cannot see it in time.
    func finishSaving() async -> AssetID? {
        let flushed = commitPendingSave()
        while let next = recipeWrites.values.first {
            await next.value
        }
        return flushed
    }

    /// Tears down this editor when its tab closes: commits any pending edit
    /// write (returning a task callers can track until quit), stops all
    /// observation/decode tasks, and drops the decoded RAW source buffer.
    func teardown() -> Task<AssetID?, Never> {
        isTornDown = true
        overlayTool = .none
        keystoneGuides = []
        cropGestureEngaged = false
        cropAspectLock.aspect = nil
        if gestureStart != nil {
            endGesture(stepControl?.name ?? String(localized: "Adjustment"))
        }
        if cropStart != nil {
            setCrop(cropRect, phase: .ended)
        }
        onClearLayerDrawing?()
        discardMatchProposal()
        focusPeakingSaveTask?.cancel()
        focusPeakingSaveTask = nil
        settleTask?.cancel()
        settleTask = nil
        liveBroadcastTask?.cancel()
        liveBroadcastTask = nil
        deferredStoredTask?.cancel()
        deferredStoredTask = nil
        onLiveRecipePreview = nil
        matchTask?.cancel()
        matchTask = nil
        referenceLookApplyTask?.cancel()
        referenceLookApplyTask = nil
        canvasWatchdog?.cancel()
        canvasWatchdog = nil
        tileTask?.cancel()
        tileTask = nil
        sourceTask?.cancel()
        sourceTask = nil
        recipeTask?.cancel()
        recipeTask = nil
        stylesTask?.cancel()
        stylesTask = nil
        endLiveTiles()
        dropSource()
        let flushed = commitPendingSave()
        let inFlight = Array(recipeWrites.values)
        let registry = editLeases
        let owner = ownerID
        leaseState = .viewing
        if inFlight.isEmpty {
            registry.unregister(owner)
            return Task { flushed }
        }
        return Task {
            for task in inFlight { await task.value }
            registry.unregister(owner)
            return flushed
        }
    }

    @ObservationIgnored private var tileScheduleGeneration = 0

    /// Renders the grid tile from the picture already decoded, so the grid
    /// shows the edit without anyone reading the file again. Defers the
    /// `contentHash` and `pairs` lookup until after `tileDelay` so 60 Hz
    /// slider drags never run JSON encoding, SHA-256, or dictionary scans on
    /// the main actor.
    private func scheduleTile() {
        tileTask?.cancel()
        guard let id = target?.id, source != nil, !recipe.isIdentity else { return }
        tileScheduleGeneration &+= 1
        let generation = tileScheduleGeneration
        tileTask = Task { [weak self] in
            try? await Task.sleep(for: Self.tileDelay)
            guard !Task.isCancelled, let self,
                  self.tileScheduleGeneration == generation,
                  let target = self.target, target.id == id,
                  let source = self.source,
                  !self.recipe.isIdentity else { return }
            let recipe = self.recipe
            // The tile is the pair's JPEG when the RAW is what is edited.
            let tile = self.tabContents.pairs.first { $0.value.raw.id == target.id }?.key ?? target.id
            let provider = self.project.provider
            guard let (rendered, hash) = await Self.renderTile(source, recipe: recipe) else { return }
            provider.storeEditedTile(rendered, hash: hash, source: target, recipeID: target.id, tiles: [tile])
        }
    }

    @concurrent
    private static func renderTile(_ source: DevelopSource, recipe: EditRecipe) async -> (EncodedRender, String)? {
        let hash = recipe.contentHash
        // The shared catalog, so the grid tile of an edited version carries
        // its LUT as the canvas does; `preferLoadedScale: true` reuses the
        // live RAW decoder scale instead of opening another `CIRAWFilter`.
        guard let rendered = DevelopEngine(luts: LUTCatalog.shared).renderJPEG(
            source, recipe: recipe,
            longEdge: ThumbnailPipeline.gridTier.rawValue,
            preferLoadedScale: true
        ) else { return nil }
        return (rendered, hash)
    }

    /// Writes a pending change now, before the target moves on.
    private func flushSave() {
        commitPendingSave()
    }
}

/// A tool that takes the viewer's mouse while it is active.
enum OverlayTool: Sendable, Equatable {
    case none
    /// The crop frame over the whole straightened picture.
    case crop
    /// Click to make that area neutral grey.
    case whiteBalance
    /// Trace lines along verticals / horizontals; Return corrects them.
    case keystone
    /// The active layer's mask component, on the picture: brush, gradient
    /// handles or AI points, by the component's shape.
    case mask
    /// Click the picture to set the active range component's hue or
    /// luminance from what is under the pointer.
    case pickRange
}

/// The copied adjustments, shared by every window.
@MainActor
@Observable
final class AdjustmentClipboard {
    static let shared = AdjustmentClipboard()
    var recipe: EditRecipe?

    /// Which tools a plain paste uses. Remembered: whoever unticks white
    /// balance once usually means it for the whole session and the next.
    var pasteTools: Set<EditRecipe.Tool> = {
        guard let raw = UserDefaults.standard.array(forKey: AppSettings.Key.pasteTools) as? [String] else {
            return EditRecipe.Tool.defaultPaste
        }
        return Set(raw.compactMap(EditRecipe.Tool.init(rawValue:)))
    }() {
        didSet { UserDefaults.standard.set(pasteTools.map(\.rawValue).sorted(), forKey: AppSettings.Key.pasteTools) }
    }
}

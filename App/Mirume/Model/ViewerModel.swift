import AVFoundation
import Foundation
import MirumeCore
import MirumeDevelop
import MirumeMedia
import MirumeDB
import MirumeIngest
import Observation

/// The full-screen viewer: where culling actually happens.
///
/// Navigation follows the grid's current scope, sort and filter — the same set
/// the chip row describes — so arrowing never reveals an item the filter is
/// hiding and never leaves the selected source. It reads its tab's `items`
/// live rather than snapshotting, and tracks position by `AssetID` rather than
/// index, because Pass B keeps re-sorting underneath it.
///
/// One per tab. Thumbnail reads are scoped by `tabID`, so closing the viewer
/// in one split pane never cancels a render another pane is waiting on.
@MainActor
@Observable
final class ViewerModel {
    /// The window's project. Not private: the viewer's metadata inspector is
    /// the same panel the grid shows, reading the same library.
    let project: LibraryProjectModel
    /// The tab this viewer belongs to, which owns it — hence weak. Nil only
    /// once the tab is gone, when everything here answers as if empty.
    @ObservationIgnored private(set) weak var tab: WorkspaceTabModel?
    /// The tab's identity, kept apart from the weak reference: thumbnail
    /// demands are withdrawn under it even while the tab is being torn down.
    let tabID: TabID

    /// The grid the viewer walks: the linked grid's tab while linked
    /// (`link(to:)`), its own tab otherwise. Nil only once the tab is gone.
    private var sourceTab: WorkspaceTabModel? {
        // Read for observation: the weak reference below is not tracked, and
        // views reading `items` must hear the source change.
        _ = linkedSourceID
        return linkedSource ?? tab
    }
    /// The walked grid's contents, or nothing once the tab is gone.
    private var tabContents: GridContents { sourceTab?.contents ?? .empty }
    private var tabItems: [Asset] { sourceTab?.items ?? [] }

    // MARK: - Linked to a grid pane

    /// The grid tab this viewer follows, while its pane is linked to one
    /// (the chain button, ⌥⌘L). `WorkspaceController` owns the link; this is
    /// the viewer's side of it.
    private(set) var linkedSourceID: TabID?
    @ObservationIgnored private weak var linkedSource: WorkspaceTabModel?
    /// The frame on screen, as last seen in the linked grid. A filter or a
    /// scope change in that grid can take it out of the list; the view keeps
    /// showing it until the next click there rather than jumping to a
    /// neighbour or closing — and after unlinking, until this viewer's own
    /// tab has it.
    private var heldItem: Asset?
    /// A frame chosen from inside the viewer while linked (arrows, ⌥↑/⌥↓,
    /// a click): the grid's selection follows. Set by `WorkspaceController`.
    @ObservationIgnored var onLinkedNavigation: ((AssetID) -> Void)?
    /// The viewer opened or closed. `WorkspaceController` settles its links.
    @ObservationIgnored var onOpenStateChanged: (() -> Void)?

    var isLinked: Bool { linkedSourceID != nil }

    /// Follows `source`'s grid: its list is what the arrows walk, and no
    /// selection confines it.
    func link(to source: WorkspaceTabModel) {
        restriction = nil
        linkedSource = source
        linkedSourceID = source.id
        if let currentID, let item = source.contents.item(currentID) { heldItem = item }
        lastIndex = currentIndex
    }

    /// Back to this viewer's own tab. The frame on screen stays (`heldItem`)
    /// until the tab's own list has it.
    func unlink() {
        guard linkedSourceID != nil else { return }
        if let item = current { heldItem = item }
        linkedSource = nil
        linkedSourceID = nil
        lastIndex = currentIndex
    }

    /// The linked grid picked `id`: show it, opening the viewer if needed.
    func showLinked(_ id: AssetID) {
        guard isLinked, id != currentID, let item = tabContents.item(id) else { return }
        direction = (tabContents.index(of: id) ?? 0) >= (currentIndex ?? 0) ? 1 : -1
        heldItem = item
        currentID = id
        if !isOpen {
            isOpen = true
            onOpenStateChanged?()
        }
        show()
    }

    /// Navigation from inside the viewer, reported to the linked grid.
    private func reportLinkedNavigation() {
        guard isLinked, let currentID else { return }
        onLinkedNavigation?(currentID)
    }
    /// Not private: the filmstrip draws the same cached thumbnails the grid
    /// does, and going through a second cache to avoid touching this one would
    /// decode every visible frame twice.
    let provider: ThumbnailProvider
    private let logCorrections: LogCorrectionService
    /// Says when the develop canvas already owns a frame, so the viewer does
    /// not also read the whole file for its own full render. Set by the
    /// window's `DevelopModel`.
    @ObservationIgnored var fullRenderVeto: ((AssetID) -> Bool)?
    /// Says whether the develop canvas is going to draw this item itself
    /// because it carries an edit. Set by the window's `DevelopModel`.
    @ObservationIgnored var editedFrameHold: ((Asset) -> Bool)?

    /// The item whose edited preview is on screen and must not be replaced by
    /// an unedited decode of its file: the loupe and full tiers read the
    /// *original*, so landing either one flashes the photo as shot until the
    /// canvas has drawn the recipe over it. Their results wait in `parked`.
    private var heldID: AssetID?
    private var parked: (image: DecodedThumbnail, stage: Stage)?

    /// A decoded tier arrives: shown at once, or parked while the edited
    /// preview is held.
    private func land(_ decoded: DecodedThumbnail, stage: Stage, for id: AssetID) {
        // A tier read the file, so whatever said it could not be read is
        // past — a volume back, a pair's other half that renders.
        loadFailure = nil
        if heldID == id {
            if parked?.stage != .full { parked = (decoded, stage) }
            Trace.note("viewer hold parks \(stage) for \(id)")
            return
        }
        image = decoded
        self.stage = stage
    }

    /// The canvas has drawn its first frame, or will not (no source). Called
    /// with the develop target's id, which for a pair is one half of it.
    func releaseHold(for developID: AssetID?) {
        guard let held = heldID, let developID else { return }
        let pair = sourceTab?.pair(for: held)
        guard held == developID || pair?.raw.id == developID || pair?.jpeg.id == developID
        else { return }
        heldID = nil
        Trace.note("viewer hold released for \(held), parked=\(parked.map { "\($0.stage)" } ?? "none")")
        if let parked, currentID == held {
            image = parked.image
            stage = parked.stage
        }
        parked = nil
    }

    private(set) var currentID: AssetID?
    /// Stored rather than derived from `currentID`, so the window that shows
    /// the viewer depends on this alone and is not rebuilt on every arrow
    /// press — each rebuild re-created the viewer's whole view tree.
    private(set) var isOpen = false
    /// One player for the life of the viewer, owned here rather than as view
    /// state: a `@State` initialiser runs every time the view value is built,
    /// and each run allocated an `AVPlayer` and registered observers that the
    /// discarded copy never removed.
    let playback = VideoPlaybackController()
    /// What is actually on screen, and at which quality.
    private(set) var image: DecodedThumbnail?
    private(set) var stage: Stage = .none
    private(set) var isSettled = true

    /// Why the still on screen has nothing better than its tile, or nothing
    /// at all: its loupe read came back empty. Nil while loading, once any
    /// tier lands, and on every new frame — the spinner is only honest
    /// while something is still on its way.
    private(set) var loadFailure: LoadFailure?

    enum LoadFailure: Equatable {
        /// The file's volume is not mounted (the library's own mount state,
        /// no file-system call): it may well be fine once the disk is back.
        case offline
        /// The volume is there and the read still failed — a damaged file,
        /// a format this Mac cannot decode, or a share that stopped answering.
        case unreadable
    }

    /// What a failed read on this item most likely means, from what the
    /// library already knows about mount state. In memory only: on a NAS a
    /// `stat` from the main thread is the very stall a failure state must
    /// not add.
    func failureKind(for item: Asset) -> LoadFailure {
        let root = Self.trimmedPath(item.rootPath)
        let source = project.sources.first { Self.trimmedPath($0.url.path(percentEncoded: false)) == root }
        guard let source else { return .unreadable }
        return project.isOffline(source) ? .offline : .unreadable
    }

    private static func trimmedPath(_ path: String) -> String {
        path.count > 1 && path.hasSuffix("/") ? String(path.dropLast()) : path
    }

    /// The library's mount state changed. A frame that could not be read
    /// asks again — the volume may be back — rather than waiting for the
    /// user to arrow away and return.
    func mountsChanged() {
        guard isOpen else { return }
        // A warmed neighbour's asset may have failed its load while the
        // volume was gone, and an asset keeps that outcome: arriving at the
        // clip would hand the player the failure. They are re-warmed on the
        // next settle.
        trimWarmed(keeping: currentID.map { [$0] } ?? [])
        guard isSettled, loadFailure != nil, let item = current else { return }
        loadFailure = nil
        loadLoupe(for: item)
        loadFull(for: item)
    }

    /// The clip on screen is about to be loaded again after its player
    /// failed. Its asset goes first: an `AVURLAsset` keeps the outcome of
    /// its first load, so handing the same one back would fail again with
    /// the volume already back. The correction is resolved afresh with it.
    func forgetFailedClip() {
        guard isOpen, let item = current, item.kind == .video else { return }
        assets[item.id] = nil
        preparedTreatments[item.id] = nil
        preparedCompositions[item.id] = nil
        prepareTasks[item.id]?.cancel()
        prepareTasks[item.id] = nil
        if isSettled { loadLogTreatment(for: item) }
    }

    /// One flag for the whole window — see `LibraryModel.showsInspector`.
    /// Opening the panel over the grid and pressing Return has to land in the
    /// viewer with it still open.
    var showsInspector: Bool {
        get { project.showsInspector }
        set { project.showsInspector = newValue }
    }

    /// Whether the panel that shows and edits this viewer's frame is open —
    /// what the editor asks before it takes a lease, renders live or puts a
    /// tool on the picture. In a pane that panel is the window's inspector
    /// column; in Full-Window Focus Mode it is the viewer's own floating
    /// panel, pinned. Both are the one window flag (`showsInspector`, D3), so
    /// the answer is the same expression for both presentations: moving the
    /// viewer between them never drops an edit session. A peeked panel in
    /// Focus Mode is not open — it is being held open by the pointer.
    var isInspectorVisible: Bool { project.showsInspector }
    private(set) var zoom: Zoom = .fit
    /// Bumped on every explicit request, so asking for the mode you are already
    /// in still re-applies — pinching to 300% and pressing `Z` has to snap back
    /// to 100%, and the enum alone cannot say that anything happened.
    private(set) var zoomToken = 0

    func toggleZoom() {
        zoom = zoom == .fit ? .actual : .fit
        zoomToken += 1
        // 100% on a JPEG is the one time its full render is worth a second
        // read of the file; see `loadFull`.
        if zoom == .actual, isSettled, let item = current { loadFull(for: item) }
    }

    func resetZoom() {
        zoom = .fit
        zoomToken += 1
    }

    /// Whether the picture is currently drawn at or past 100%, by any route —
    /// `Z`, a double-click, the wheel or a pinch.
    ///
    /// The loupe tier is 3200 px on the long edge. Below 100% that is more
    /// than the screen can show; above it, every further step is upscaling a
    /// preview, which on a 45 MP frame is exactly the moment somebody is
    /// checking focus and exactly the moment a preview cannot answer. So
    /// magnifying is what buys the full render, rather than opening a frame
    /// doing it speculatively.
    private(set) var isMagnified = false

    func setMagnified(_ magnified: Bool) {
        guard magnified != isMagnified else { return }
        isMagnified = magnified
        guard magnified, isSettled, let item = current else { return }
        loadFull(for: item)
    }

    /// True once the pointer has gone quiet and the viewer has hidden it.
    /// The window's traffic lights follow the same signal.
    private(set) var pointerIdle = false

    func setPointerIdle(_ idle: Bool) {
        guard idle != pointerIdle else { return }
        pointerIdle = idle
    }

    /// Nothing plays and nothing loads at full quality while the user is still
    /// holding the key down.
    ///
    /// On a 12 MB/s link a loupe read for a frame they have already skipped past
    /// is pure loss, and with autoplay-with-sound the same hold would otherwise
    /// fire twenty overlapping audio starts.
    static let settleDelay: Duration = .milliseconds(150)
    /// How long a frame has to be looked at before its full render starts.
    static let fullRenderDwell: Duration = .milliseconds(700)

    enum Stage {
        case none
        /// The cached grid tile, upscaled. Always available, always instant —
        /// the viewer must never show a blank frame.
        case thumbnail
        /// The embedded preview, via Image I/O. Fast, and for RAW capped by
        /// whatever JPEG the camera happened to embed.
        case loupe
        /// The Core Image render — a real demosaic for RAW. Seconds of work, so
        /// it arrives behind `loupe` rather than instead of it.
        case full
    }

    enum Zoom {
        case fit
        case actual
    }

    init(project: LibraryProjectModel, tabID: TabID, provider: ThumbnailProvider, logCorrections: LogCorrectionService) {
        self.project = project
        self.tabID = tabID
        self.provider = provider
        self.logCorrections = logCorrections
        watchPlayback()
    }

    // MARK: - One pane plays

    /// Called when this viewer's clip starts playing (any route: Space, the
    /// play button, J/K/L). `WorkspaceController` pauses every other pane's
    /// clip, so two panes never play sound over each other (§3.5).
    @ObservationIgnored var onPlaybackStarted: (() -> Void)?
    @ObservationIgnored private var wasPlaying = false
    @ObservationIgnored private var watchesPlayback = true

    /// Edge-detects `playback.isPlaying` going true. Observation fires in
    /// willSet, so the read happens a turn later, in a task, after re-arming.
    private func watchPlayback() {
        guard watchesPlayback else { return }
        withObservationTracking {
            _ = playback.isPlaying
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in
                guard let self else { return }
                self.watchPlayback()
                let playing = self.playback.isPlaying
                defer { self.wasPlaying = playing }
                if playing, !self.wasPlaying { self.onPlaybackStarted?() }
            }
        }
    }

    /// Attaches the owning tab, right after it is made.
    func bind(to tab: WorkspaceTabModel) {
        self.tab = tab
    }

    /// A rating write did not reach the library: the stars here go back to
    /// the truth if they were stating it. `WorkspaceController` fans the
    /// project's single `ratingWriteFailed` out to every tab's viewer.
    func ratingWriteDidFail(_ ids: [AssetID], rating: Rating) {
        guard let optimistic, optimistic.rating == rating, ids.contains(optimistic.id) else { return }
        self.optimistic = nil
    }

    // MARK: - Tab lifecycle

    /// The tab went out of sight: nothing plays, nothing loads and the volume
    /// is no longer held for a clip. The frame stays (`currentID`), so
    /// coming back shows it again (`resumeForVisibleTab`).
    func suspendForHiddenTab() {
        playback.pause()
        settleTask?.cancel()
        treatmentTask?.cancel()
        loupeTask?.cancel()
        fullTask?.cancel()
        provider.cancelLoupeLoads(for: tabID, keeping: [])
        provider.cancelFullLoads(for: tabID)
        releaseVolumeHold()
        needsReshowOnReturn = isOpen
    }

    /// Hidden past the grace period: the warmed clips go too — an
    /// `AVURLAsset` per neighbour is memory and open files nobody is using.
    func trimWarmedForHiddenTab() {
        trimWarmed(keeping: [])
        // And the paused clip itself: its tab's view no longer stops it on
        // the way out (`ViewerView.onDisappear` leaves an open viewer's clip
        // alone), and a player item holds the file and a decoder open.
        playback.stop()
    }

    /// The tab is on screen again after `suspendForHiddenTab`: the settle
    /// sequence runs again for the frame it left on.
    func resumeForVisibleTab() {
        guard needsReshowOnReturn else { return }
        needsReshowOnReturn = false
        guard isOpen, current != nil else { return }
        show()
    }

    @ObservationIgnored private var needsReshowOnReturn = false

    private func releaseVolumeHold() {
        guard let previous = playbackHold?.hold else { return }
        playbackHold = nil
        Task { [provider] in
            if let hold = await previous.value { await provider.endHold(hold) }
        }
    }

    // MARK: - Log correction

    /// What the current clip is being drawn with, and what to badge it.
    ///
    /// Resolved behind the same settle gate as everything else expensive:
    /// detection can mean a sidecar read, and a held arrow key must not put one
    /// on the network per clip it flies past.
    private(set) var logTreatment: LogTreatment?
    /// What the clip resolved to, whether or not it is being applied.
    private(set) var resolvedComposition: AVVideoComposition?

    /// Whether the viewer is showing the log correction.
    ///
    /// A session-long choice, like `pairSide`: someone comparing a grade
    /// against the flat original is doing it across a run of clips, and having
    /// to re-assert it on every arrow press would make the comparison useless.
    /// It survives closing and reopening the viewer for the same reason.
    ///
    /// Viewer-only, deliberately. Grid tiles stay corrected — they are keyed by
    /// the interpretation the library concluded, and re-rendering a card's
    /// worth of tiles because someone toggled a switch to look at one clip is
    /// not a trade worth making. The divergence is visible, explicit and
    /// reversible, which is what separates it from the silent grid-vs-player
    /// mismatch PLAN.md warns about.
    ///
    /// It also survives quitting. Someone who works uncorrected is not making
    /// that choice per clip or per session — it is how they read footage — and
    /// an app that forgets it every launch asks the same question every morning.
    private(set) var appliesLogCorrection = UserDefaults.standard.object(
        forKey: AppSettings.Key.appliesLogCorrection
    ) as? Bool ?? true

    /// What the player should actually use: the develop composition when the
    /// clip on screen has one (it applies the log correction itself), else the
    /// log composition.
    var videoComposition: AVVideoComposition? {
        if let developComposition, developCompositionID == currentID { return developComposition }
        return appliesLogCorrection ? resolvedComposition : nil
    }

    /// A composition that corrects log and develops one clip, built by the
    /// develop model's video driver. Tied to that clip's id, so arriving at
    /// another clip can never play with it.
    private(set) var developComposition: AVVideoComposition?
    private var developCompositionID: AssetID?

    func setDevelopComposition(_ composition: AVVideoComposition?, for id: AssetID?) {
        developComposition = composition
        developCompositionID = id
        compositionToken += 1
    }

    func setLogCorrection(enabled: Bool) {
        guard enabled != appliesLogCorrection else { return }
        appliesLogCorrection = enabled
        UserDefaults.standard.set(enabled, forKey: AppSettings.Key.appliesLogCorrection)
        // The view watches the token, not the composition — `AVVideoComposition`
        // is a reference type with no useful equality, and turning the
        // correction *off* changes the answer to nil, which no amount of
        // comparing would notice.
        compositionToken += 1
    }
    /// Changes exactly when the composition does, so the view can react to it —
    /// `AVVideoComposition` is a reference type with no useful equality.
    private(set) var compositionToken = 0

    private var treatmentTask: Task<Void, Never>?

    // MARK: - Warmed clips
    //
    // Arrowing onto a clip used to start four network waits in series: load the
    // asset for the player, resolve the treatment, load the asset *again* to
    // build the composition, then swap that composition onto the playing item —
    // which re-buffered from zero. That is the thumbnail → first frame →
    // correction → playback staircase, a second or two per step.
    //
    // These three caches collapse it. One asset per clip, shared with the
    // composition builder; the treatment and its composition resolved for the
    // neighbours *while the current clip plays*; and, because the answer is
    // already in hand when navigation lands, the player item is created with
    // its correction already attached rather than having one pushed onto it
    // later.

    /// One `AVURLAsset` per clip, so its tracks are loaded once.
    private var assets: [AssetID: AVURLAsset] = [:]
    private var preparedTreatments: [AssetID: LogTreatment] = [:]
    /// Present *and nil* means "resolved, needs no correction" — distinct from
    /// absent, which means nobody has looked.
    private var preparedCompositions: [AssetID: AVVideoComposition?] = [:]
    private var prepareTasks: [AssetID: Task<Void, Never>] = [:]

    /// The asset the player should use for this clip.
    ///
    /// Handed to `AVPlayerItem(asset:)` rather than letting it mint its own
    /// from the URL, because the composition for the same clip is built from
    /// this one — and a loaded asset is most of what the wait was.
    func asset(for item: Asset) -> AVURLAsset {
        if let existing = assets[item.id] { return existing }
        let asset = AVURLAsset(
            url: item.url,
            // The precise-timing scan walks the whole file. For a viewer that
            // needs a duration good enough to draw a scrubber, it is minutes of
            // NAS traffic for nothing.
            options: [AVURLAssetPreferPreciseDurationAndTimingKey: false]
        )
        assets[item.id] = asset
        return asset
    }

    private func loadLogTreatment(for item: Asset) {
        treatmentTask?.cancel()
        guard item.kind == .video else { return }

        // Already warmed by the neighbour preload: publish it now, in this same
        // turn, so the player is created with its correction rather than being
        // interrupted by one.
        if let treatment = preparedTreatments[item.id],
           let composition = preparedCompositions[item.id] {
            logTreatment = treatment
            resolvedComposition = composition
            compositionToken += 1
            return
        }

        // Detection on the player's own asset: the format description it
        // reads is already loaded there, so this costs no second header read.
        let asset = self.asset(for: item)
        treatmentTask = Task { [weak self, logCorrections] in
            let treatment = await logCorrections.treatment(for: item, asset: asset)
            guard let self, self.currentID == item.id, !Task.isCancelled else { return }
            self.logTreatment = treatment

            guard treatment.isCorrected else {
                // Explicit rather than implicit: turning a correction *off* has
                // to reach the player, and leaving the old composition in place
                // would keep grading a clip the user just said is not log.
                self.resolvedComposition = nil
                self.compositionToken += 1
                return
            }
            // Built by the service rather than here: the composition is a media
            // concern, and the viewer's job is to notice when one arrives.
            let composition = await logCorrections.composition(
                for: item, treatment: treatment, asset: self.asset(for: item)
            )
            guard self.currentID == item.id, !Task.isCancelled else { return }
            self.preparedTreatments[item.id] = treatment
            self.preparedCompositions[item.id] = composition
            self.resolvedComposition = composition
            self.compositionToken += 1
        }
    }

    /// Resolves a clip's correction ahead of the user reaching it.
    ///
    /// Runs while the current clip is playing, so the expensive half — a
    /// possible sidecar read, the asset's tracks, and building the cube's
    /// composition — is already done by the time the arrow key lands.
    private func prepare(_ item: Asset) {
        guard item.kind == .video, !item.isMissing,
              MediaClassifier.isLikelyPlayable(item.url),
              preparedCompositions[item.id] == nil, prepareTasks[item.id] == nil
        else { return }

        let asset = self.asset(for: item)
        prepareTasks[item.id] = Task { [weak self, logCorrections] in
            let treatment = await logCorrections.treatment(for: item, asset: asset)
            guard let self, !Task.isCancelled else { return }
            let composition = treatment.isCorrected
                ? await logCorrections.composition(
                    for: item, treatment: treatment, asset: self.asset(for: item)
                )
                : nil
            guard !Task.isCancelled else { return }
            self.preparedTreatments[item.id] = treatment
            self.preparedCompositions[item.id] = composition
            self.prepareTasks[item.id] = nil
        }
    }

    /// Keeps the warm set to the window around the current item.
    ///
    /// An `AVURLAsset` per clip in a 10,000 file library is not a cache, it is
    /// a leak — and a composition holds a filter closure per frame request.
    private func trimWarmed(keeping wanted: Set<AssetID>) {
        for (id, task) in prepareTasks where !wanted.contains(id) {
            task.cancel()
            prepareTasks[id] = nil
        }
        assets = assets.filter { wanted.contains($0.key) }
        preparedTreatments = preparedTreatments.filter { wanted.contains($0.key) }
        preparedCompositions = preparedCompositions.filter { wanted.contains($0.key) }
    }

    /// The user's own answer about this clip, or about every clip from its body.
    ///
    /// - Parameters:
    ///   - profile: nil means "this is not log" — an answer, and one that has to
    ///     survive the next automatic pass rather than being re-detected.
    ///   - appliesToCamera: PLAN's rule that fixing one clip fixes the other 400
    ///     from that body, in every project, permanently.
    ///
    /// Thumbnails rendered under the old interpretation are not deleted: the key
    /// carries the interpretation, so they are already unreachable and age out
    /// on their own. `ThumbnailStore.discardEntries(forFiles:supersededBy:)`
    /// exists for the camera-wide case if the wait ever proves annoying.
    func setLogProfile(_ profile: LogProfile?, appliesToCamera: Bool) {
        guard let item = current else { return }
        Task { [logCorrections] in
            if appliesToCamera, let model = item.cameraModel {
                await logCorrections.setOverride(profile, forCameraModel: model, make: item.cameraMake)
                self.interpretationChanged(forCamera: model)
            } else {
                let assessment: LogAssessment = profile.map {
                    .log(LogDetection(profile: $0, confidence: .high, origin: .userPerClip))
                } ?? .notLog(origin: .userPerClip, confidence: .high)
                await logCorrections.setAssessment(assessment, for: item)
                self.interpretationChanged(for: self.versionsFollowing(item))
            }
            guard self.currentID == item.id else { return }
            self.loadLogTreatment(for: item)
        }
    }

    /// The versions whose drawing a per-clip answer on `item` can change. A
    /// virtual copy's answer is its own; an original's reaches every copy of
    /// the file that has no answer of its own — and since which those are is
    /// the service's to know, every copy is refreshed and the ones that did
    /// not change simply redraw the same.
    private func versionsFollowing(_ item: Asset) -> [AssetID] {
        guard !item.isVirtualCopy else { return [item.id] }
        return tabItems.filter { $0.fileID == item.fileID }.map(\.id)
    }

    /// Every clip from one body: the ones on screen now, and the warmed
    /// neighbours whose answers were resolved under the old setting.
    private func interpretationChanged(forCamera model: String) {
        let affected = tabItems
            .filter { $0.kind == .video && $0.cameraModel == model }
            .map(\.id)
        interpretationChanged(for: affected)
    }

    /// An interpretation changed underneath two caches that cannot notice on
    /// their own: the warmed treatments here, which `loadLogTreatment` reads
    /// *before* asking the service — so without this the menu choice took
    /// effect only after arrowing away and back — and the decoded tiles, which
    /// are keyed by file alone and would keep drawing the old grade.
    private func interpretationChanged(for ids: [AssetID]) {
        for id in ids {
            preparedTreatments[id] = nil
            preparedCompositions[id] = nil
            prepareTasks[id]?.cancel()
            prepareTasks[id] = nil
        }
        provider.discardMemory(for: ids)
    }

    /// Drops this clip's own answer so it follows its camera's setting again.
    ///
    /// Deliberately offered only when the body *has* an override: a bare "forget
    /// this clip's setting" would leave nothing to fall through to, and the next
    /// thumbnail miss would pay for a fresh detection — a network read on a NAS,
    /// bought with no visible change.
    func useCameraSetting() {
        guard let item = current else { return }
        Task { [logCorrections] in
            await logCorrections.clearAssessment(for: item)
            self.interpretationChanged(for: self.versionsFollowing(item))
            guard self.currentID == item.id else { return }
            self.loadLogTreatment(for: item)
        }
    }

    // MARK: - Position

    /// What the arrows walk.
    ///
    /// The grid's current scope, sort and filter — *unless* the viewer was
    /// opened on a multi-selection, in which case it is exactly those items, in
    /// grid order. Picking six frames out of a shoot and arrowing between them
    /// is a comparison, and arrows that wander out of the set the user just
    /// made are what breaks it.
    var items: [Asset] {
        guard let restriction, restriction.count > 1 else { return tabItems }
        // From the restriction's side, through the index: filtering the whole
        // library on every read was a full pass per arrow key, several times
        // over.
        let scoped = tabContents.assets(in: restriction)
        // A selection whose items have since been removed — or that no longer
        // contains what is on screen — is not a navigation set. Falling back
        // beats trapping the viewer on an item the arrows cannot leave.
        guard scoped.count > 1,
              currentID == nil || scoped.contains(where: { $0.id == currentID })
        else { return tabItems }
        return scoped
    }

    /// Non-nil while the viewer is confined to a selection. Ids rather than
    /// indices: the grid re-sorts underneath this as Pass B streams dates in.
    private var restriction: Set<AssetID>?

    /// The confinement as it stands, for `session.json`; nil walks the scope.
    var sessionRestriction: Set<AssetID>? {
        guard let restriction, restriction.count > 1 else { return nil }
        return restriction
    }

    /// True while navigation is actively confined to a multi-selection subset
    /// of the grid rather than walking the full current scope.
    var isRestrictedToSelection: Bool {
        guard let restriction, restriction.count > 1 else { return false }
        let scoped = tabContents.assets(in: restriction)
        return scoped.count > 1
            && scoped.count < tabItems.count
            && (currentID == nil || scoped.contains(where: { $0.id == currentID }))
    }

    /// Zero-based position and total count within the active selection subset,
    /// or `nil` when the viewer is navigating the full grid scope.
    var restrictedPosition: (index: Int, count: Int)? {
        guard isRestrictedToSelection, let index = currentIndex else { return nil }
        return (index, items.count)
    }

    /// "Open in New Window" on a frame of the strip. A confined viewer's strip
    /// is the selection, so the new window is confined to it too.
    func openInNewWindow(_ id: AssetID) {
        tab?.openInNewWindow(item: id, within: isRestrictedToSelection ? Set(items.map(\.id)) : [])
    }

    /// Releases multi-selection confinement so arrows and the filmstrip walk
    /// the full grid scope again while keeping `currentID` on the current frame.
    func clearSelectionRestriction() {
        guard restriction != nil else { return }
        restriction = nil
        lastIndex = currentIndex
        if let item = current, isSettled {
            preloadNeighbours(around: item)
        }
    }

    var current: Asset? {
        guard let currentID else { return nil }
        let found = restriction != nil
            ? items.first { $0.id == currentID }
            : tabContents.item(currentID)
        if let found { return found }
        return heldItem?.id == currentID ? heldItem : nil
    }

    var currentIndex: Int? {
        guard let currentID else { return nil }
        guard restriction != nil else { return tabContents.index(of: currentID) }
        return items.firstIndex { $0.id == currentID }
    }

    /// Where the current frame sat, so the viewer can land on whatever takes
    /// its place if it leaves the list.
    private var lastIndex: Int?

    /// Changes whenever the grid's list is replaced.
    var itemsVersion: Int { sourceTab?.itemsVersion ?? 0 }

    /// Keeps the viewer on something real when that list changes underneath it.
    ///
    /// A frame can leave while it is on screen: removed from the library, or
    /// dropped by a filter or a scope change made behind the viewer. Nothing
    /// noticed. `current` became nil, so the window went black, and every
    /// arrow key computed its next step from a position in a list the frame
    /// was no longer in — which is no position at all, so navigation was dead
    /// and `Esc` was the only way out.
    func itemsChanged() {
        // A hidden tab's contents evicted under the memory budget say nothing
        // about where the frame went: they are fetched again on return.
        guard sourceTab?.isEvicted != true else { return }
        revealIfArrived()
        guard isOpen, let currentID else { return }
        if let index = items.firstIndex(where: { $0.id == currentID }) {
            lastIndex = index
            // Back in the walked list: unlinked, nothing to hold any more.
            if !isLinked { heldItem = nil }
            return
        }
        // Linked, or just unlinked and waiting for this tab's own list: the
        // frame stays on screen until a click in the grid (or the list)
        // brings another.
        if let heldItem, heldItem.id == currentID { return }
        // A frame that left a picked set is followed by the set's next. With
        // it gone `items` is the whole grid, where the position it held in the
        // set points at some unrelated frame.
        if let restriction, let index = lastIndex {
            let scoped = tabContents.assets(in: restriction)
            if !scoped.isEmpty {
                self.currentID = scoped[min(index, scoped.count - 1)].id
                show()
                return
            }
        }
        // Whatever moved up into its place, or the last frame if the one that
        // went was at the end. An empty list has nothing to show at all.
        guard !items.isEmpty, let index = lastIndex else {
            close()
            return
        }
        self.currentID = items[min(index, items.count - 1)].id
        show()
    }

    /// - Parameter selection: the grid's selection at the moment of opening. A
    ///   single item (or none) means the viewer navigates the whole scope; two
    ///   or more confine it to those.
    func open(_ id: AssetID, within selection: Set<AssetID> = []) {
        restriction = selection.count > 1 && !isLinked ? selection : nil
        currentID = id
        let opened = !isOpen
        isOpen = true
        if opened { onOpenStateChanged?() }
        show()
    }

    /// A version made from the frame on screen — a virtual copy — waiting to
    /// appear in the grid's list so the viewer can move to it.
    private var pendingReveal: AssetID?

    /// Moves to `id` as soon as the grid has it. A copy is written to the
    /// library first and reaches the list on the next observation, so the
    /// move usually happens a moment later rather than now. A viewer confined
    /// to a selection takes the new copy into it.
    func reveal(_ id: AssetID) {
        guard isOpen else { return }
        restriction?.insert(id)
        pendingReveal = id
        revealIfArrived()
    }

    private func revealIfArrived() {
        guard isOpen, let id = pendingReveal, tabContents.index(of: id) != nil else { return }
        pendingReveal = nil
        select(id)
    }

    func close() {
        // Nothing plays on once the viewer is gone, whichever way it went —
        // the corner button and `Esc` stop first, but a tab's viewer closed
        // while hidden (an ejected card, a project switch) has no view left
        // to stop it, and its paused clip would hold the file open.
        playback.stop()
        pendingReveal = nil
        // The grid returns to whichever item you ended on, not the one you
        // opened. Arrowing 200 frames forward and pressing Esc must not dump
        // you back where you started.
        // A linked viewer walked another pane's grid; its own has nothing to
        // return to.
        if !isLinked { tab?.scrollToItem(currentID) }
        restriction = nil
        currentID = nil
        pairSideFrame = nil
        let wasOpen = isOpen
        isOpen = false
        heldItem = nil
        linkedSource = nil
        linkedSourceID = nil
        heldID = nil
        parked = nil
        image = nil
        stage = .none
        loadFailure = nil
        optimistic = nil
        isMagnified = false
        zoom = .fit
        logTreatment = nil
        resolvedComposition = nil
        settleTask?.cancel()
        treatmentTask?.cancel()
        loupeTask?.cancel()
        // The demosaic and the warmed neighbours too: a multi-second render
        // completing into a guard that discards it is still a multi-second
        // read of the volume.
        fullTask?.cancel()
        provider.cancelLoupeLoads(for: tabID, keeping: [])
        provider.cancelFullLoads(for: tabID)
        trimWarmed(keeping: [])
        holdVolumeForPlayback()
        if wasOpen { onOpenStateChanged?() }
    }

    /// Tears down this viewer when its tab closes: stops playback, cancels
    /// every pending load/warm task, and releases volume holds.
    func teardown() {
        if isOpen {
            close()
        } else {
            settleTask?.cancel()
            treatmentTask?.cancel()
            loupeTask?.cancel()
            fullTask?.cancel()
            provider.cancelLoupeLoads(for: tabID, keeping: [])
            provider.cancelFullLoads(for: tabID)
            trimWarmed(keeping: [])
            holdVolumeForPlayback()
        }
        playback.stop()
        // The view that would have paired this with `activate()` may never
        // see its `onDisappear` once the window is going.
        playback.invalidate()
        watchesPlayback = false
        onPlaybackStarted = nil
        onLinkedNavigation = nil
        onOpenStateChanged = nil
    }

    // MARK: - The link, for a clip

    private var playbackHold: (id: AssetID, hold: Task<ThumbnailPipeline.VolumeHold?, Never>)?

    /// Keeps the scan off the volume while a clip is the frame on screen.
    ///
    /// A still loads through the volume's queue, at the viewer's priority, and
    /// the queue already holds background work back until it is in. A clip
    /// does not: AVFoundation streams it straight off the share, invisible to
    /// the queue, and over Wi-Fi a scan's header reads and hashes beside it
    /// were enough to make playback stall. So for as long as a clip is open the
    /// volume is held — the scan resumes the moment the viewer moves to a
    /// still or closes.
    private func holdVolumeForPlayback() {
        let wanted = isOpen ? current.flatMap { $0.kind == .video ? $0 : nil } : nil
        guard wanted?.id != playbackHold?.id else { return }
        if let previous = playbackHold?.hold {
            Task { [provider] in
                if let hold = await previous.value { await provider.endHold(hold) }
            }
        }
        playbackHold = wanted.map { item in
            (item.id, Task { [provider] in await provider.beginHold(for: item) })
        }
    }

    // MARK: - Navigation

    /// Go to a named frame — the filmstrip's click, and the one navigation
    /// that is not relative.
    ///
    /// Silent when the id is not in the current set rather than falling back to
    /// something near it: the set is what the grid's filter and the selection
    /// say it is, and landing on a neighbour because the asked-for frame was
    /// filtered out is worse than not moving.
    func select(_ id: AssetID) {
        guard id != currentID, let target = items.firstIndex(where: { $0.id == id })
        else { return }
        direction = target > (currentIndex ?? target) ? 1 : -1
        currentID = id
        show()
        reportLinkedNavigation()
    }

    func step(_ delta: Int) {
        guard let index = currentIndex else { return }
        let next = index + delta
        guard items.indices.contains(next) else { return }
        direction = delta > 0 ? 1 : -1
        currentID = items[next].id
        show()
        reportLinkedNavigation()
    }

    /// The one toggle the frame in front of you has.
    ///
    /// Both arrow keys do the same thing here, deliberately: what they switch
    /// between is a *pair* of states, not a list, and giving them directions
    /// would imply an order that does not exist. Which pair depends on what is
    /// on screen, because a still and a clip are being asked the same question
    /// — show me the other version of this. For a shot that exists twice it is
    /// the camera's JPEG against the RAW; for a log clip it is as-shot against
    /// corrected for display.
    ///
    /// Reachable from the keyboard because the switch it drives is hover-only
    /// chrome, and reaching for the mouse to compare two renderings both
    /// interrupts the comparison and brings back the pointer the viewer just
    /// hid.
    ///
    /// - Returns: whether there was anything to toggle, so the caller can
    ///   confirm a switch that happened and stay silent about one that did not.
    @discardableResult
    func toggleAlternateRendition() -> Bool {
        guard let item = current else { return false }
        if item.kind == .video {
            // Nothing to switch between unless a correction actually resolved.
            guard resolvedComposition != nil else { return false }
            setLogCorrection(enabled: !appliesLogCorrection)
            return true
        }
        guard currentPair != nil else { return false }
        selectPairSide(pairSide == .raw ? .jpeg : .raw)
        return true
    }

    /// `⌥↑`/`⌥↓`: the previous or next capture day, for traversing a long shoot.
    func stepDay(_ delta: Int) {
        guard let index = currentIndex, let currentDay = day(of: items[index]) else { return }
        let range = delta > 0
            ? Array(items.indices.dropFirst(index + 1))
            : Array(items.indices.prefix(index).reversed())

        guard let target = range.first(where: { day(of: items[$0]) != currentDay }) else { return }
        direction = delta > 0 ? 1 : -1
        currentID = items[target].id
        show()
        reportLinkedNavigation()
    }

    private func day(of item: Asset) -> DateComponents? {
        guard let date = item.captureDate?.date else { return nil }
        return Calendar.current.dateComponents([.year, .month, .day], from: date)
    }

    // MARK: - Progressive display

    private var direction = 1
    private var settleTask: Task<Void, Never>?
    private var loupeTask: Task<Void, Never>?
    private var fullTask: Task<Void, Never>?

    /// Stage one, synchronously where possible: the grid tile the user was just
    /// looking at. Then the loupe tier, but only once they stop moving.
    private func show() {
        guard let item = current else { return }
        lastIndex = currentIndex
        if pairSideFrame != item.id {
            pairSideFrame = item.id
            pairSide = currentPair.flatMap(project.editedSide(of:)) ?? preferredPairSide
        }
        holdVolumeForPlayback()
        loupeTask?.cancel()
        fullTask?.cancel()

        // Cleared before the next clip appears, for the same reason audio stops
        // before it: a stale composition would grade one clip with another's
        // curve for as long as it took the new one to resolve. A clip already
        // warmed by the neighbour preload skips straight to its own answer, so
        // the player is built with the correction instead of being interrupted
        // by it a second later.
        optimistic = nil
        loadFailure = nil
        // A new frame opens fitted, whatever the last one was left at — and
        // the zoom mode says so too. The view fits every new item on its own
        // (`itemToken`), so a mode left at `.actual` made the next `Z` ask
        // for the fit already on screen, and it took a second press to zoom.
        isMagnified = false
        zoom = .fit
        logTreatment = preparedTreatments[item.id]
        resolvedComposition = preparedCompositions[item.id] ?? nil
        compositionToken += 1

        // Per item, always. Leaving the previous item's picture and stage in
        // place meant that on a grid-cache miss the viewer kept showing the
        // last frame under the new filename, the fallback below never ran
        // (`image` was not nil), and a `stage` still reading `.full` made
        // `loadLoupe` refuse the new item's preview as a downgrade.
        // Decided before anything can land, and `false` while the answer is
        // unknown: an unedited photo behaves exactly as it always did.
        heldID = editedFrameHold?(item) == true ? item.id : nil
        parked = nil
        if let cached = provider.cached(item.id) {
            image = cached
            stage = .thumbnail
        } else {
            image = nil
            stage = .none
        }

        isSettled = false
        settleTask?.cancel()
        settleTask = Task { [weak self] in
            try? await Task.sleep(for: Self.settleDelay)
            guard let self, !Task.isCancelled, self.currentID == item.id else { return }
            self.isSettled = true
            self.loadLoupe(for: item)
            self.loadLogTreatment(for: item)
            self.preloadNeighbours(around: item)
            // The whole-file render waits for a real dwell, not the 150 ms
            // that separates a keypress from a held key. Starting it with the
            // loupe committed the volume to a 25–60 MB read for every frame
            // looked at for a moment — 5 s over SMB — and once started it
            // cannot be cancelled, so the next frame's loupe queued behind it.
            try? await Task.sleep(for: Self.fullRenderDwell)
            guard !Task.isCancelled, self.currentID == item.id else { return }
            self.loadFull(for: item)
        }

        // A cache miss still has to paint something: fall back to generating
        // the grid tile, which is small enough to be worth waiting on.
        if image == nil {
            loupeTask = Task { [weak self, provider] in
                guard let decoded = await provider.image(for: item, priority: .viewer) else { return }
                guard let self, self.currentID == item.id, self.stage != .loupe else { return }
                self.image = decoded
                self.stage = .thumbnail
            }
        }
    }

    private func loadLoupe(for item: Asset) {
        loupeTask?.cancel()
        loupeTask = Task { [weak self, provider, owner = tabID] in
            guard let decoded = await provider.loupeImage(for: item, priority: .viewer, owner: owner) else {
                // Empty means the file could not be read — unless this ask
                // was superseded (another side, another frame, a close),
                // which unwinds the same way and says nothing about the
                // file. A still only: a clip's own failure is its player's
                // to report (`VideoPlaybackController.failedURL`). And only
                // while nothing better is on screen or parked: a pair whose
                // RAW rendered has a picture whatever its JPEG did.
                guard let self, !Task.isCancelled, self.isOpen, self.currentID == item.id,
                      item.kind.isStill, self.stage != .loupe, self.stage != .full,
                      self.parked == nil
                else { return }
                self.loadFailure = self.failureKind(for: item)
                return
            }
            guard let self, self.currentID == item.id else { return }
            // Only if nothing better has already landed: on a second visit the
            // Core Image render comes back from the disk cache in milliseconds
            // and can beat the preview, and stepping back down to it would be a
            // visible downgrade.
            if self.stage != .full, self.parked?.stage != .full {
                self.land(decoded, stage: .loupe, for: item.id)
            }
        }
    }

    // MARK: - RAW + JPEG

    /// Which half of a pair the full view is rendering.
    enum PairSide: String, CaseIterable, Sendable {
        case jpeg
        case raw

        var label: String {
            switch self {
            case .jpeg: return "JPG"
            case .raw: return "RAW"
            }
        }
    }

    /// The side an unedited pair opens on. RAW by default: the grid earns its
    /// speed from the embedded JPEG, and the full view is the one place the
    /// demosaic is worth its seconds.
    ///
    /// Kept across items, across opening the viewer again, and across quitting,
    /// like `appliesLogCorrection`. Someone comparing the camera's JPEG against
    /// the RAW is comparing a run of frames, not one — and someone who has
    /// decided they cull on the JPEG has decided it for good, not for an hour.
    ///
    /// Read through `PairSide(rawValue:)` with the default as the fallback, so
    /// a defaults entry from an older build — or a hand-edited one — lands on
    /// RAW rather than leaving the viewer with no side at all.
    private(set) var preferredPairSide: PairSide = UserDefaults.standard.string(
        forKey: AppSettings.Key.pairSide
    ).flatMap(PairSide.init(rawValue:)) ?? .raw

    /// The side of the frame on screen.
    ///
    /// An edited pair opens on its edit, whatever side is remembered: the
    /// side its tile draws (`LibraryModel.editedSide`), so the viewer shows
    /// what was clicked. Culling on the JPEG and arriving at a frame whose
    /// RAW was edited showed the untouched JPEG under an edited tile, and the
    /// edit went unnoticed (the user, 2026-11-08).
    ///
    /// Decided once, as the frame arrives, never live: resetting the edit, or
    /// starting one, must not swap the picture for the other file mid-edit.
    private(set) var pairSide: PairSide = .raw
    /// The frame `pairSide` was decided for; nil once the viewer closes, so
    /// opening it again decides afresh.
    private var pairSideFrame: AssetID?

    /// The pair the current item stands for, if it stands for one.
    var currentPair: AssetPair? { sourceTab?.pair(for: currentID) }

    /// Which halves of the pair on screen carry an edit, live, for the strip
    /// to mark: the edit stays findable after ↓ to the other side.
    var editedPairSides: Set<PairSide> {
        guard let pair = currentPair else { return [] }
        var sides = Set<PairSide>()
        if project.editedAssets[pair.raw.id] != nil { sides.insert(.raw) }
        if project.editedAssets[pair.jpeg.id] != nil { sides.insert(.jpeg) }
        return sides
    }

    /// ↓ and the strip's RAW/JPG choice. Also what unedited pairs open on
    /// from now on; an edited one still opens on its edit next time.
    func selectPairSide(_ side: PairSide) {
        if side != preferredPairSide {
            preferredPairSide = side
            UserDefaults.standard.set(side.rawValue, forKey: AppSettings.Key.pairSide)
        }
        guard side != pairSide else { return }
        pairSide = side
        guard let item = current else { return }
        Trace.note("pair side \(side.rawValue) on \(item.id), stage=\(stage), paired=\(currentPair != nil)")
        // The edit lives on one side: the hold follows the side now shown.
        heldID = editedFrameHold?(item) == true ? item.id : nil
        parked = nil

        // Switching sides changes which *file* is on screen, so the quality
        // ladder has to start again rather than continue. `stage` ranks how
        // good a picture is on the assumption that every rung came from the
        // same file, and across a pair that assumption is false: a RAW sitting
        // at `.full` is not a better version of the JPEG somebody just asked
        // for. Leaving the stage alone is what made the switch appear to do
        // nothing at all — most visibly on a body shooting monochrome JPEGs
        // beside colour RAWs, where the wrong half is unmistakable.
        guard side == .jpeg else {
            // Nothing is cleared going the other way: the RAW render replaces
            // the picture when it lands, and blanking first would flash the
            // JPEG in front of the RAW that is about to cover it.
            loadFull(for: item)
            return
        }
        // The loupe tier is rendered from the pair's representative, which is
        // the JPEG — so the picture being asked for is usually already in
        // memory and lands in the same turn.
        stage = .none
        // Asked again, so not failed until this read says so.
        loadFailure = nil
        loadLoupe(for: item)
        loadFull(for: item)
    }

    /// The file the full render should read.
    ///
    /// For a pair that is the RAW — the whole point of keeping both halves —
    /// unless the user has asked for the JPEG. For everything else it is simply
    /// the item.
    private func fullRenderTarget(for item: Asset) -> Asset {
        guard let pair = sourceTab?.pair(for: item.id) else { return item }
        return pairSide == .raw ? pair.raw : pair.jpeg
    }

    /// Stage three: the true render, cross-faded in behind the preview.
    ///
    /// Stills only, and never speculatively — see `ThumbnailPipeline`. A 24 MP
    /// ARW measures 5.4 s over SMB the first time and comes from the disk cache
    /// after that, so this is the one stage that can visibly take a while, and
    /// the one whose absence nobody notices because there is already a picture
    /// on screen.
    private func loadFull(for item: Asset) {
        fullTask?.cancel()
        guard item.kind.isStill else { return }
        guard fullRenderVeto?(item.id) != true else {
            Trace.note("viewer full for \(item.id) left to the canvas")
            return
        }
        let target = fullRenderTarget(for: item)
        // A RAW earns the demosaic. A JPEG or HEIC does not: the loupe tier
        // already decoded the whole file, and the full tier would read it
        // again for a 3200 → 4096 px resample nobody sees at fit. Magnified,
        // the extra pixels are the whole point — `Z`, a double-click, the
        // wheel and a pinch all arrive here through `isMagnified`.
        // `selectPairSide` reaches the JPEG through the loupe instead.
        guard target.kind == .raw || zoom == .actual || isMagnified else { return }
        Trace.note("viewer full for \(item.id) reads \(target.id) (\(target.kind))")
        fullTask = Task { [weak self, provider, owner = tabID] in
            guard let decoded = await provider.fullImage(for: target, priority: .viewer, owner: owner) else {
                Trace.note("viewer full for \(target.id) came back empty")
                return
            }
            // Cancelled means another side was asked for since. A render can
            // still come back after that, and landing it would cover the side
            // on screen and, at `.full`, stop the loupe tier replacing it.
            guard let self, !Task.isCancelled, self.currentID == item.id else {
                Trace.note("viewer full for \(target.id) dropped")
                return
            }
            Trace.note("viewer full for \(target.id) lands")
            self.land(decoded, stage: .full, for: item.id)
        }
    }

    /// The canvas stopped drawing this frame. While it was, `loadFull` left the
    /// frame to it (`fullRenderVeto`), and nothing else would ask again. Without
    /// this, switching a pair from an edited JPEG to its RAW, which has no edit
    /// and so no canvas, left the JPEG on screen for good.
    ///
    /// Not while settling: the dwell below starts its own render.
    func canvasLetGo() {
        guard isOpen, isSettled, let item = current else { return }
        Trace.note("viewer asks again for \(item.id): the canvas let go")
        loadFull(for: item)
    }

    /// A sliding window biased in the direction of travel, re-aimed the moment
    /// direction reverses — without it every arrow press waits on a network read.
    private func preloadNeighbours(around item: Asset) {
        guard let index = currentIndex else { return }
        let ahead = [1, 2, 3].map { index + $0 * direction }
        let behind = [index - direction]
        let wanted = (ahead + behind)
            .filter { items.indices.contains($0) }
            .map { items[$0] }

        let keep = Set(wanted.map(\.id) + [item.id])
        provider.cancelLoupeLoads(for: tabID, keeping: keep)
        provider.prefetchLoupe(wanted, for: tabID)

        // Clips only, and biased the same way: the correction for the frame
        // after this one is worth having before the user asks for it.
        trimWarmed(keeping: keep)
        for neighbour in wanted { prepare(neighbour) }
    }

    // MARK: - Rating

    /// What the viewer should draw, which is not always what the last query
    /// said.
    ///
    /// The grid coalesces its updates over 100 ms, so a rating set here is not
    /// in `items` yet. Two presses of `↑` inside that window would both read
    /// the same stale star count and set the same value — a rating that
    /// refuses to climb during exactly the fast pass the key exists for — and
    /// the pill would answer a keypress a beat late, which is the wrong side
    /// of the line for feedback.
    var currentRating: Rating {
        guard let item = current else { return Rating() }
        if let optimistic, optimistic.id == item.id { return optimistic.rating }
        return item.rating
    }

    private var optimistic: (id: AssetID, rating: Rating)?

    /// The library's failure line changed. A rating write that failed says
    /// so only there (`LibraryModel.writeRating`): the grid's tiles drop
    /// back to the truth, and the stars here must too, rather than keep
    /// stating a rating the library never took. So a failure arriving while
    /// this frame's optimistic rating is still not what the library holds
    /// drops it.
    ///
    /// Inferred, not told: the library has no per-write failure signal. An
    /// unrelated failure landing inside a successful write's fetch window
    /// shows the old stars for that one fetch, and a second failure with the
    /// identical message (the banner never closed) changes nothing to hear.
    func libraryFailureChanged() {
        guard project.failureMessage != nil, let optimistic, let item = current,
              optimistic.id == item.id, item.rating != optimistic.rating
        else { return }
        self.optimistic = nil
    }

    /// Rating does not auto-advance. A number key changes the frame's rating and
    /// leaves you on it; moving is the arrow keys' job.
    func rate(_ rating: Rating) {
        guard let id = currentID else { return }
        optimistic = (id, rating)
        project.setRating(rating, for: id)
    }

    /// `↑`: one more star, and from five back to unrated.
    ///
    /// A cycle rather than a cap, so the one key reaches every value — and
    /// the cycle's bottom is unrated, not a stored zero-stared rating. The
    /// key map's own `0` writes `Rating()` (as `u` does): `Core` holds both
    /// a `nil` and a zero as real, distinct facts, but nothing here writes
    /// the second, and a wrap that did would be the one key that could
    /// surprise a filter or a sidecar with a state no pill ever showed.
    /// (A zero can only arrive in a sidecar's rating; raising through it
    /// believes its count and moves on.)
    func raiseRating() {
        let rating = currentRating
        // Raising un-rejects. The reject mark and the stars are one scale in
        // the user's head, and leaving it set on a frame somebody has just
        // given a star to would state something nobody said.
        let base = rating.isRejected ? 0 : (rating.stars ?? 0)
        rate(base >= 5 ? Rating() : Rating(stars: base + 1))
    }
}

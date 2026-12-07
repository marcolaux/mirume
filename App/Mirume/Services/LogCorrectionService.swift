import AVFoundation
import Foundation
import MirumeCore
// `Asset` is `GridItem`, defined in the DB layer: with MemberImportVisibility on,
// reading its members needs the defining module imported, not merely the alias.
import MirumeDB
import MirumeMedia

/// What the app knows about one clip's colour, and what it draws it with.
///
/// `nonisolated` because the app target defaults to `MainActor` and this is read
/// from `LogCorrectionService`'s own actor, off the main thread.
nonisolated struct LogTreatment: Sendable {
    let assessment: LogAssessment?
    /// Nil when nothing is being corrected — the clip is not log, the guess is
    /// too weak to impose, or it is a profile we can neither convert nor find a
    /// LUT for.
    let correction: LogCorrection?
    /// What the camera-wide override says for this body, when there is one.
    /// Present even when the clip is not following it.
    let cameraOverride: CameraOverride?

    var isCorrected: Bool { correction != nil }
    var interpretation: ColorInterpretationID { correction?.interpretation ?? .none }

    /// The profile to name in the UI. Present even when nothing is applied: a
    /// low-confidence guess is what "Interpret as Log…" is offering.
    var profile: LogProfile? { assessment?.profile }
    var confidence: LogConfidence? { assessment?.confidence }
    var isUserSpecified: Bool { assessment?.isUserSpecified ?? false }

    /// True when this clip is ignoring a camera-wide choice because it has an
    /// answer of its own. Correct — the clip is the more specific statement —
    /// and invisible unless the UI says so, which is the whole reason this
    /// field exists rather than being derived where it is needed.
    var overridesItsCamera: Bool {
        assessment?.origin == .userPerClip && cameraOverride != nil && !isCopysOwnAnswer
    }

    /// True when this is a virtual copy's own answer rather than its file's.
    /// The way out of it is "follow the original", not "follow the camera".
    var isCopysOwnAnswer = false

    static let none = LogTreatment(assessment: nil, correction: nil, cameraOverride: nil)
}

/// What the user has declared about this clip's camera body, if anything.
nonisolated enum CameraOverride: Sendable, Equatable {
    case profile(LogProfile)
    /// The body was declared not to be log — an answer, not an absence.
    case notLog

    var displayName: String {
        switch self {
        case let .profile(profile): return profile.displayName
        case .notLog: return String(localized: "Not Log")
        }
    }
}

/// Detection and correction for the whole app.
///
/// Three layers of answer, cheapest first, which is the whole point of the
/// design:
///
/// 1. **A per-camera override**, held in memory — tens of bodies against
///    thousands of clips, so the whole map costs less than a lookup per cell.
///    It outranks automatic detection but not a choice made about this one clip.
/// 2. **A stored assessment**, read from the library. An absent row means nobody
///    has looked; a `.notLog` row means somebody has, which is what stops
///    ordinary footage being re-examined on every launch.
/// 3. **Detection**, which costs a format description and sometimes a sidecar
///    read — a network round trip on a NAS. Run once per clip, recorded, and
///    never repeated for a clip that reached a conclusion.
///
/// Corrections themselves are cached per profile because a 64³ cube is a
/// quarter of a million evaluations of the conversion.
actor LogCorrectionService {
    private let library: LibraryDatabase
    private let detector = LogDetector()
    private let luts: LUTLibrary

    private var assessments: [FileID: LogAssessment] = [:]
    /// Files we have read the library for and found nothing. Without this, every
    /// cache-hit repaint of an un-examined clip is another query.
    private var knownAbsent: Set<FileID> = []
    /// Clips detection looked at and could not decide about, keyed by the
    /// file state it looked at. Deliberately in memory only: an inconclusive
    /// answer is not worth freezing in the library, but re-running the
    /// detection — a `moov` parse over the network — on every visit, every
    /// neighbour warm-up and every tile miss was the other extreme. Ordinary
    /// 709 footage from most vendors lands here, which is most of a library.
    private var inconclusive: [FileID: ThumbnailSource] = [:]
    private var overrides: [String: LogProfile?] = [:]
    private var overridesLoaded = false
    private var inFlight: [FileID: Task<LogDetectionOutcome, Never>] = [:]
    /// Virtual copies' own answers, read once per copy. A nil value is a copy
    /// that follows its file — known, and distinct from not yet read.
    private var copyAnswers: [VirtualCopyID: LogAssessment?] = [:]
    private var corrections: [LogProfile: LogCorrection] = [:]

    init(library: LibraryDatabase, luts: LUTLibrary = LUTLibrary()) {
        self.library = library
        self.luts = luts
    }

    // MARK: - The display path

    /// What a tile should be keyed and drawn with, **without ever going to the
    /// file**.
    ///
    /// This is what the grid asks on a cache hit. Detection is deliberately not
    /// reachable from here: keying a tile is not worth a network read, and a
    /// clip nobody has examined simply draws uncorrected until something that is
    /// already reading it — a thumbnail generation, or the viewer — settles the
    /// question.
    func storedTreatment(for item: Asset) async -> LogTreatment {
        guard item.kind == .video else { return .none }
        await loadOverridesIfNeeded()

        let resolved = await resolve(item)
        guard let assessment = resolved.assessment else {
            return LogTreatment(assessment: nil, correction: nil, cameraOverride: resolved.cameraOverride)
        }
        var result = treatment(from: assessment, cameraOverride: resolved.cameraOverride)
        result.isCopysOwnAnswer = resolved.isCopysOwn
        return result
    }

    func storedInterpretation(for item: Asset) async -> ColorInterpretationID {
        await storedTreatment(for: item).interpretation
    }

    /// The full path: the stored answer if there is one, detection if there is
    /// not. Call it where a read of the file is already happening.
    ///
    /// - Parameter asset: the asset the caller already has open for this clip.
    ///   Detection reads a format description, and a fresh `AVURLAsset` for
    ///   that is a second `moov` parse — a megabyte and a round trip on a NAS.
    func treatment(for item: Asset, asset: AVURLAsset? = nil) async -> LogTreatment {
        guard item.kind == .video, !item.isMissing else { return .none }
        await loadOverridesIfNeeded()

        let resolved = await resolve(item)
        if let assessment = resolved.assessment {
            var result = treatment(from: assessment, cameraOverride: resolved.cameraOverride)
            result.isCopysOwnAnswer = resolved.isCopysOwn
            return result
        }
        if inconclusive[item.fileID] == item.thumbnailSource {
            return LogTreatment(assessment: nil, correction: nil, cameraOverride: resolved.cameraOverride)
        }

        // One detection per clip even when the grid, the prefetcher and the
        // viewer all arrive at once: on a NAS this is a real read.
        let outcome: LogDetectionOutcome
        if let running = inFlight[item.fileID] {
            outcome = await running.value
            // The detection that started first has already stored its answer.
            if let settled = assessments[item.fileID] {
                return treatment(from: settled, cameraOverride: resolved.cameraOverride)
            }
        } else {
            let task = Task { [detector] in
                await detector.detect(
                    asset: asset ?? AVURLAsset(
                        url: item.url, options: [AVURLAssetPreferPreciseDurationAndTimingKey: false]
                    ),
                    url: item.url
                )
            }
            inFlight[item.fileID] = task
            outcome = await task.value
            inFlight[item.fileID] = nil
        }

        guard let assessment = outcome.assessment else {
            // Inconclusive is not a conclusion, and storing it would freeze a
            // volume being away into a permanent verdict. Remembered for this
            // session and this file state only.
            inconclusive[item.fileID] = item.thumbnailSource
            return LogTreatment(assessment: nil, correction: nil, cameraOverride: resolved.cameraOverride)
        }
        assessments[item.fileID] = assessment
        knownAbsent.remove(item.fileID)
        inconclusive[item.fileID] = nil
        try? await library.recordLogAssessment(assessment, for: item.fileID)
        return treatment(from: assessment, cameraOverride: resolved.cameraOverride)
    }

    /// The composition for a player item, and the same object for a poster
    /// frame — that sharing is what keeps the grid and the viewer in agreement.
    func composition(for item: Asset) async -> AVVideoComposition? {
        await composition(for: item, treatment: treatment(for: item))
    }

    /// - Parameter asset: the asset the *player* will use, when the caller has
    ///   one. Building a composition loads the file's tracks, and minting a
    ///   second `AVURLAsset` here meant paying for that a second time — a whole
    ///   extra header read over the network, in series with the one the player
    ///   was already waiting on. Sharing the asset makes it one.
    /// - Parameter maxRenderDimension: the longest edge to render at. The
    ///   player's default is UHD; a poster frame for a 512 px tile has no use
    ///   for a UHD Core Image pass and a 33 MB readback before its downscale.
    ///   The cube is the same either way, so tile and player still agree.
    func composition(
        for item: Asset,
        treatment: LogTreatment,
        asset: AVURLAsset? = nil,
        maxRenderDimension: CGFloat = LogCorrection.playbackRenderLimit
    ) async -> AVVideoComposition? {
        guard let correction = treatment.correction else { return nil }
        return try? await correction.videoComposition(
            for: asset ?? AVURLAsset(url: item.url, options: [AVURLAssetPreferPreciseDurationAndTimingKey: false]),
            maxRenderDimension: maxRenderDimension
        )
    }

    /// Warms the assessment cache for a page of the grid in one query.
    func prefetchAssessments(for items: [Asset]) async {
        await loadOverridesIfNeeded()
        let wanted = items
            .filter { $0.kind == .video }
            .map(\.fileID)
            .filter { assessments[$0] == nil && !knownAbsent.contains($0) }
        guard !wanted.isEmpty else { return }

        guard let found = try? await library.logAssessments(for: wanted) else { return }
        assessments.merge(found) { _, new in new }
        knownAbsent.formUnion(wanted.filter { found[$0] == nil })
    }

    // MARK: - The user's own answers

    /// A choice about one clip. Outranks detection and every later automatic
    /// pass, and outranks the camera override too — the clip is the more
    /// specific statement.
    ///
    /// For a virtual copy, the choice is the copy's alone: the file, and every
    /// other version of it, keep what they had.
    func setAssessment(_ assessment: LogAssessment, for item: Asset) async {
        if let copy = item.id.copyID {
            copyAnswers[copy] = .some(assessment)
            try? await library.setLogAssessment(assessment, for: item.id)
            return
        }
        assessments[item.fileID] = assessment
        knownAbsent.remove(item.fileID)
        inconclusive[item.fileID] = nil
        try? await library.setLogAssessment(assessment, for: item.id)
    }

    /// A choice about a camera body: fixing one clip fixes the other four
    /// hundred from that body, in every project, permanently.
    ///
    /// - Parameter profile: nil declares the body **not** log, which is an
    ///   answer. Removing the override entirely is `clearOverride`.
    func setOverride(_ profile: LogProfile?, forCameraModel model: String, make: String?) async {
        overrides[model] = profile
        try? await library.setCameraLogOverride(profile: profile, cameraModel: model, cameraMake: make)
    }

    /// Forgets which files we looked up and found nothing for.
    ///
    /// **We are not the only writer.** Pass B carries a detection on
    /// `FileMetadata`, and `storeMetadata` stores it through the same guard as
    /// `recordLogAssessment` — so a clip whose *absence* this cache recorded can
    /// acquire a stored detection underneath it. Its tile is already cached
    /// under `.none`, so no miss ever occurs to re-read, and it would stay
    /// uncorrected until relaunch with the database saying otherwise: the same
    /// shape as the clip that ignored its camera, with a different writer.
    ///
    /// Cheap to be wrong about in this direction — forgetting an absence costs
    /// one local query the next time the file is drawn.
    func forgetAbsences() {
        knownAbsent.removeAll()
        inconclusive.removeAll()
    }

    /// Drops this clip's own answer, returning it to the layer below: the camera
    /// override if the body has one, automatic detection otherwise.
    ///
    /// The way out of "this clip is ignoring the setting I just made for the
    /// whole camera" — a state that is correct and, without this, unexplainable.
    ///
    /// For a virtual copy, the layer below is its file: it follows the
    /// original again.
    func clearAssessment(for item: Asset) async {
        if let copy = item.id.copyID {
            copyAnswers.updateValue(nil, forKey: copy)
            try? await library.clearLogAssessment(for: item.id)
            return
        }
        assessments.removeValue(forKey: item.fileID)
        knownAbsent.remove(item.fileID)
        inconclusive[item.fileID] = nil
        try? await library.clearLogAssessment(for: item.id)
    }

    func clearOverride(forCameraModel model: String) async {
        overrides.removeValue(forKey: model)
        try? await library.clearCameraLogOverride(forCameraModel: model)
    }

    func override(forCameraModel model: String) async -> LogProfile?? {
        await loadOverridesIfNeeded()
        return overrides[model]
    }

    // MARK: - Resolution

    private func resolve(
        _ item: Asset
    ) async -> (assessment: LogAssessment?, cameraOverride: CameraOverride?, isCopysOwn: Bool) {
        let cameraOverride: CameraOverride? = item.cameraModel
            .flatMap { overrides[$0] }
            .map { $0.map(CameraOverride.profile) ?? .notLog }

        // A virtual copy's own answer is more specific still than its file's:
        // it is what the user chose for this version and no other.
        if let copy = item.id.copyID, let own = await copyAnswer(for: copy) {
            return (own, cameraOverride, true)
        }

        let stored = await cachedAssessment(for: item)

        // A per-clip choice is the most specific thing anyone has said, so it
        // survives a camera-wide override. Anything else the camera override
        // wins, which is the point of setting one.
        if let stored, stored.origin == .userPerClip { return (stored, cameraOverride, false) }
        switch cameraOverride {
        case let .profile(profile):
            return (.log(LogDetection(profile: profile, confidence: .high, origin: .userPerCameraModel)), cameraOverride, false)
        case .notLog:
            return (.notLog(origin: .userPerCameraModel, confidence: .high), cameraOverride, false)
        case nil:
            return (stored, nil, false)
        }
    }

    /// A copy's own answer, or nil when it follows its file.
    private func copyAnswer(for copy: VirtualCopyID) async -> LogAssessment? {
        if let known = copyAnswers[copy] { return known }
        // A failed read is not "follows its file": leave it unread so the next
        // draw asks again, rather than freezing a locked database into an
        // answer.
        guard let stored = try? await library.copyLogAssessment(for: copy) else { return nil }
        copyAnswers.updateValue(stored, forKey: copy)
        return stored
    }

    private func cachedAssessment(for item: Asset) async -> LogAssessment? {
        if let known = assessments[item.fileID] { return known }
        guard !knownAbsent.contains(item.fileID) else { return nil }

        do {
            let stored = try await library.logAssessment(for: item.fileID)
            if let stored {
                assessments[item.fileID] = stored
            } else {
                knownAbsent.insert(item.fileID)
            }
            return stored
        } catch {
            // A failed read is not evidence of absence: caching it would turn a
            // locked database into "nobody has ever looked at this clip".
            return nil
        }
    }

    private func treatment(
        from assessment: LogAssessment,
        cameraOverride: CameraOverride?
    ) -> LogTreatment {
        guard assessment.confidence.appliesAutomatically, let profile = assessment.profile else {
            return LogTreatment(assessment: assessment, correction: nil, cameraOverride: cameraOverride)
        }
        return LogTreatment(
            assessment: assessment,
            correction: correction(for: profile),
            cameraOverride: cameraOverride
        )
    }

    private func correction(for profile: LogProfile) -> LogCorrection? {
        if let built = corrections[profile] { return built }
        guard let correction = LogCorrection.correction(for: profile, luts: luts) else { return nil }
        corrections[profile] = correction
        return correction
    }

    private func loadOverridesIfNeeded() async {
        guard !overridesLoaded else { return }
        overridesLoaded = true
        overrides = (try? await library.cameraLogOverrides()) ?? [:]
    }
}

nonisolated private extension LogDetectionOutcome {
    /// The storable half of a detection. `.unknown` deliberately has none — an
    /// inconclusive answer usually means a tier could not run, and freezing it
    /// would turn a transient failure into a permanent verdict.
    var assessment: LogAssessment? {
        switch self {
        case let .log(detection): return .log(detection)
        // Everything that reaches `.notLog` in the detector is definitive: a
        // camera stating its own gamma.
        case let .notLog(origin): return .notLog(origin: origin, confidence: .high)
        case .unknown: return nil
        }
    }
}

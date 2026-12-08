import Foundation
import MirumeCore
import MirumeDB
import MirumeIngest
import MirumeMedia

/// Wires the scanner to the library: enumerate, resolve identity, hash where the
/// filesystem gave us nothing durable, then read metadata for whatever still
/// needs it.
///
/// This is the only place that knows about both `MirumeIngest` and
/// `MirumeDB`. Keeping them ignorant of each other is what lets the
/// measurement CLI and both test suites run without a database.
public actor ScanCoordinator {
    private let library: LibraryDatabase
    private let matcher: FileIdentityMatcher
    private var scanner: FolderScanner
    private let metadataPass: MetadataPass
    private let detector = LogDetector()
    private let hasher: ContentHasher
    private let scheduler: ScanScheduler
    /// Batches whose hashing and Pass B may be outstanding at once.
    ///
    /// The walk lists a NAS far faster than three bandwidth slots can hash it,
    /// and every batch handed on starts a task per file that then waits in the
    /// volume's queue. Unbounded, that was ~3 KB per file the walk had found:
    /// 600 MB for 200,000 files before a single one was identified. Past this
    /// many batches the scan stops taking new ones until the oldest is done;
    /// the default is enough to keep every slot of a NAS busy.
    private let batchesInFlight: Int

    /// Absolute URL per root, so an `ObservedFile`'s `(rootID, relativePath)`
    /// can be resolved back to something openable.
    private var rootURLs: [RootID: URL] = [:]
    private var volumeTraits: [VolumeID: VolumeTraits] = [:]
    /// Scanner-minted root ID → the canonical one already in the library.
    private var canonicalRootIDs: [RootID: RootID] = [:]
    private let resolveRootID: RootIdentityResolver?
    /// Answers Pass B's questions from somewhere cheaper than the file, when
    /// something can. `nil` is the plain scan: every file is read.
    private let externalMetadata: ExternalMetadataProvider?

    /// Answers "what `RootID` does the library already use for this folder?".
    ///
    /// Optional, and normally left nil: `registerRoot` resolves the same
    /// question authoritatively and we take its answer. The seam remains for a
    /// caller that needs to decide a root's identity *before* registration —
    /// the relink case, where the point is to hand an existing root a new path.
    public typealias RootIdentityResolver = @Sendable (URL, VolumeID) async -> RootID?

    public init(
        library: LibraryDatabase,
        scheduler: ScanScheduler = ScanScheduler(),
        metadataPass: MetadataPass = MetadataPass(),
        hasher: ContentHasher = ContentHasher(),
        batchSize: Int = 256,
        batchesInFlight: Int = 16,
        resolveRootID: RootIdentityResolver? = nil,
        externalMetadata: ExternalMetadataProvider? = nil,
        probeVolume: @escaping VolumeProbing = { VolumeProbe.traits(for: $0) }
    ) {
        self.library = library
        self.matcher = FileIdentityMatcher(database: library)
        self.scheduler = scheduler
        self.scanner = FolderScanner(scheduler: scheduler, batchSize: batchSize)
        self.metadataPass = metadataPass
        self.hasher = hasher
        self.batchesInFlight = max(1, batchesInFlight)
        self.resolveRootID = resolveRootID
        self.externalMetadata = externalMetadata
        self.probeVolume = probeVolume
    }

    /// Folders no scan enters from now on: the Immich edits root, which holds
    /// renders Mirume wrote and must never come back in as source media.
    /// A dropped folder that is, or sits inside, one yields nothing.
    public func setExcludedFolders(_ folders: [String]) {
        scanner.excludedFolders = folders
    }

    public var excludedFolders: [String] { scanner.excludedFolders }

    // MARK: - Export folders

    /// The export folders inside sources (the user, 2026-11-16), spelled as
    /// the library has them and normalised without touching the disk: what a
    /// scan that was already running checks its files against.
    private var exportFolderSpellings: Set<String> = []
    /// Each source path resolved once (resolving touches the disk).
    private var resolvedRootKeys: [String: String] = [:]
    /// Moves on every registration, so a running scan knows to look.
    private var exclusionGeneration = 0

    /// The export folders every walk skips, as the walk compares them.
    public var excludedExportFolderKeys: Set<String> { scanner.excludedFolderKeys }

    /// Records export folders and keeps every scan out of them from now on,
    /// including one already running, whose batches are filtered from here.
    /// Call it before the first file is written.
    public func registerExportFolders(_ placements: [ExportFolderPlacement]) async throws {
        try await library.registerExportFolders(placements)
        // The library's list, not the arguments: it skips a source it doesn't hold.
        if let all = try? await library.exportFolders() { await applyExportFolders(all) }
        exclusionGeneration += 1
    }

    /// The library's export folders into the walk's exclusions, before every
    /// scan: one registered before a relaunch, or by another window, is never
    /// walked. A failed read keeps the last list.
    private func refreshExportExclusions() async {
        guard let placements = try? await library.exportFolders() else { return }
        await applyExportFolders(placements)
    }

    private func applyExportFolders(_ placements: [ExportFolderPlacement]) async {
        exportFolderSpellings = Set(placements.map(Self.spelling))
        let unresolved = Set(placements.map(\.rootPath)).subtracting(resolvedRootKeys.keys)
        if !unresolved.isEmpty {
            // Off the actor, like `probe`: a share that has stopped answering
            // holds a symlink resolution for the SMB timeout.
            let resolved = await Task.detached {
                Dictionary(unresolved.map { ($0, FolderExclusion.normalize($0)) }, uniquingKeysWith: { a, _ in a })
            }.value
            resolvedRootKeys.merge(resolved) { _, new in new }
        }
        scanner.excludedFolderKeys = Set(placements.map { placement in
            (resolvedRootKeys[placement.rootPath] ?? FolderExclusion.normalize(placement.rootPath, resolving: false))
                + "/" + FolderExclusion.normalize(placement.relativePath, resolving: false)
        })
    }

    private static func spelling(_ placement: ExportFolderPlacement) -> String {
        FolderExclusion.normalize(placement.rootPath + "/" + placement.relativePath, resolving: false)
    }

    /// The batch without files under an export folder registered after its
    /// scan started (the walk itself skips the ones known at its start).
    func withoutExportFolders(_ batch: ScanBatch) -> ScanBatch {
        guard !exportFolderSpellings.isEmpty, let root = rootURL(for: batch) else { return batch }
        let kept = batch.files.filter { file in
            let key = FolderExclusion.normalize(root.path + "/" + file.relativePath, resolving: false)
            // Each enclosing folder, nearest last: one set lookup per level.
            var index = key.startIndex
            while let slash = key[index...].firstIndex(of: "/") {
                if slash > key.startIndex, exportFolderSpellings.contains(String(key[..<slash])) { return false }
                index = key.index(after: slash)
            }
            return true
        }
        return kept.count == batch.files.count ? batch : ScanBatch(rootID: batch.rootID, volumeID: batch.volumeID, files: kept)
    }

    /// How the coordinator asks what volume a path is on.
    ///
    /// A seam because the two answers that matter most here cannot be produced
    /// on a test machine: a volume that does not support persistent IDs — the
    /// ordinary SMB case, where every file takes the content-hash path — and a
    /// volume that goes away mid-scan. Both decide whether files get marked
    /// missing, so neither can go untested.
    public typealias VolumeProbing = @Sendable (URL) -> VolumeTraits?

    private let probeVolume: VolumeProbing

    public struct Progress: Sendable, Hashable {
        /// A scan that has started and counted nothing yet — the state a
        /// progress bar needs between the drop and the first batch.
        public init() {}

        public var discovered = 0
        /// Sidecars and camera proxies. Tracked because we store them (for XMP
        /// ratings and Sony's log sidecar) but they are never grid items, so a
        /// UI must not report them as photos found.
        public var companions = 0
        public var new = 0
        public var existing = 0
        public var changed = 0
        public var moved = 0
        public var hashed = 0
        public var metadataRead = 0
        /// Files whose metadata an `ExternalMetadataProvider` supplied, so Pass
        /// B never opened them. Counted apart from `metadataRead` because the
        /// two have opposite costs, and the point of the provider is to make
        /// this number large on a NAS.
        public var metadataProvided = 0
        public var metadataFailed = 0
        public var issues = 0
        /// `issues` split by what they cost, so a status line can say
        /// "skipped" only about files that really are not in the grid.
        /// Failures are not among them: a failure is a whole batch or root,
        /// counted in `failures` and named on its own row.
        public var skipped = 0
        public var incomplete = 0
        public var notices = 0
        /// What the walk passed over on purpose, counted and never named —
        /// a card dump can hold tens of thousands of `.THM` and `.LRF` files,
        /// and none of them is a problem.
        public var ignoredUnsupported = 0
        public var ignoredPackages = 0
        public var ignoredSymlinkedFolders = 0
        /// Issues that broke a whole batch or root rather than one file. A
        /// non-zero value here means the grid is short for a structural reason
        /// and someone has to be told.
        public var failures = 0

        /// Files that need Pass B and Pass C. `.existing` is the case that makes
        /// a rescan cheap, so it is deliberately excluded.
        public var needsWork: Int { new + changed }
    }

    public enum Event: Sendable {
        case rootRegistered(RootID, URL)
        /// This root has been walked in full.
        ///
        /// Emitted per root rather than only at the end, because a sidebar
        /// scoped to five dropped folders wants to stop saying "scanning…" on
        /// the first one while the fifth is still going. Never emitted for a
        /// root the stream was cancelled part-way through — which is what makes
        /// it safe to stamp `markRootScanned` from.
        case rootFinished(RootID)
        /// What reconciling that root against the library found. Emitted before
        /// `.rootFinished`, and only when the root was actually reconciled —
        /// `report.skipped` says why nothing was marked when nothing was.
        case reconciled(ReconciliationReport)
        /// Emitted after each batch is resolved, so a UI can show a live count
        /// while Pass A is still walking.
        case progress(Progress)
        /// The identities this batch resolved to, in the order they were found.
        ///
        /// Exists for the project layer, which needs the files a scan actually
        /// ingested rather than everything the library happens to hold under
        /// the same root. The two differ the moment a scan is selective — a
        /// drop of three clips out of a card — and they differ again whenever a
        /// root was scanned before by some other project, which is the common
        /// case rather than the exotic one.
        case ingested([FileID])
        case issue(ScanIssue)
        /// The scan is structurally broken, not merely imperfect.
        ///
        /// Separate from `.issue` because the two need opposite responses. An
        /// issue is one odd file among thousands and belongs in a counter; a
        /// failure means a whole batch — or a whole root — resolved to nothing,
        /// and the honest report to the user is an empty grid *with a reason*.
        /// Folding this into `progress.issues` is how a scan that produced no
        /// items at all looks exactly like a scan that skipped one sidecar.
        case failed(Failure)
        case finished(Progress)
    }

    public struct Failure: Sendable, Hashable {
        public enum Kind: Sendable, Hashable {
            /// The batch's volume or root was never registered, so nothing in it
            /// could be resolved. Registration failing part-way through a drop
            /// is the realistic cause — a volume that goes away between
            /// `.rootStarted` and the first batch.
            case unregistered
            /// Registration itself threw, so the root never entered the library.
            case registrationFailed
            case other
        }

        /// What broke, for grouping — never for wording.
        ///
        /// Neither unregistered case is a user state: registration precedes
        /// resolution by construction, so in a correct build neither is
        /// reachable. There is no action that tells them apart, and "this
        /// folder imported nothing and it is our fault" is the whole of what
        /// anyone can act on. What the distinction *does* carry is blast
        /// radius: an unregistered root is one folder, while an unregistered
        /// volume takes every root on that volume with it — a five-folder drop
        /// from one card reader is five failures with one cause, and five
        /// identical red rows would be five times as alarming as the truth.
        public enum Cause: Sendable, Hashable {
            case volume(VolumeID)
            case root(RootID)
            case unknown
        }

        public var kind: Kind
        public var cause: Cause
        /// The folder this happened to, when we know it.
        public var url: URL?
        /// The underlying error, already described. Shown to the user, so it
        /// comes from a type that explains itself rather than from
        /// `localizedDescription` on a bare Swift error.
        public var message: String

        init(_ error: any Error, url: URL?, registering: Bool = false) {
            self.url = url
            message = (error as? any CustomStringConvertible)?.description
                ?? error.localizedDescription

            // Only the two unregistered cases are grouped by what they broke.
            // `contentKeyCountMismatch` is a bug in this file's own hashing
            // path, not a registration problem — labelling it `.unregistered`
            // would send whoever reads the report looking in the wrong module.
            switch error {
            case IdentityMatcherError.unregisteredVolume(let id):
                kind = .unregistered
                cause = .volume(id)
            case IdentityMatcherError.unregisteredRoot(let id):
                kind = .unregistered
                cause = .root(id)
            default:
                kind = registering ? .registrationFailed : .other
                cause = .unknown
            }
        }
    }

    /// Ingest one or more dropped folders.
    ///
    /// Nested roots are discarded by the scanner before any I/O, so dropping
    /// both `/Trip` and `/Trip/CamA` scans and shows each file once.
    ///
    /// **The event loop never waits on the volume.** Each batch is resolved
    /// against the library in one transaction and reported as `.ingested` at
    /// once; anything that needs the file itself — a content hash for a file
    /// the filesystem could not identify, and Pass B — runs in a background
    /// task per batch while the walk carries on. On a NAS every file on a
    /// first drop takes the hash path, and doing that inline meant the grid
    /// filled at the speed of a 1.25 MiB read per file, three at a time, with
    /// enumeration and metadata waiting their turn behind it. A root is
    /// reconciled only once its own batches have finished, and `.finished`
    /// waits for everything.
    public func ingest(_ urls: [URL]) -> AsyncStream<Event> {
        AsyncStream(bufferingPolicy: .unbounded) { continuation in
            let task = Task {
                await self.refreshExportExclusions()
                let generation = self.exclusionGeneration
                await self.run(await self.scanner.scan(urls), continuation: continuation, exclusionsAt: generation)
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    /// Ingest exactly these files of one folder, named by their paths relative
    /// to it. The folder becomes one source; nothing else in it is read.
    ///
    /// - Parameter urgent: someone is looking at an empty grid waiting for
    ///   exactly these files — an album whose members the folder walk has not
    ///   reached yet. Their hashing and Pass B then run at on-screen priority,
    ///   ahead of the walk's own, instead of behind every file it found first.
    ///   Safe to run beside a walk of the same folder: identity resolution is
    ///   one write transaction per batch, and each ingest reconciles only
    ///   against what it saw itself.
    public func ingest(selection names: Set<String>, in folder: URL, urgent: Bool = false) -> AsyncStream<Event> {
        AsyncStream(bufferingPolicy: .unbounded) { continuation in
            let task = Task {
                await self.refreshExportExclusions()
                let generation = self.exclusionGeneration
                await self.run(
                    await self.scanner.scan(selection: names, in: folder),
                    continuation: continuation,
                    urgent: urgent,
                    exclusionsAt: generation
                )
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    /// Everything one `ingest` call accumulates. Touched only on the actor.
    private final class Ingest {
        let continuation: AsyncStream<Event>.Continuation
        /// Content hashing, then Pass B. Raised together for an urgent ingest.
        let hashPriority: WorkPriority
        let metadataPriority: WorkPriority
        var progress = Progress()
        /// Every background task, for the final wait and for cancellation.
        var background: [Task<Void, Never>] = []
        /// The batch tasks each root is still waiting on before it can be
        /// reconciled. Emptied when the root's `.rootFinished` arrives.
        var perRoot: [RootID: [Task<Void, Never>]] = [:]
        /// What this ingest has seen of each root, for reconciliation.
        ///
        /// Per ingest, not per coordinator: two ingests can now run at once —
        /// a whole-folder walk and a handful of files someone is waiting for
        /// in the same folder — and a shared record let the second one reset
        /// the first's, so the walk reconciled against half of what it had
        /// seen and marked the other half missing.
        var observations: [RootID: RootObservation] = [:]

        init(continuation: AsyncStream<Event>.Continuation, urgent: Bool = false) {
            self.continuation = continuation
            hashPriority = urgent ? .visibleMetadata : .opportunistic
            metadataPriority = urgent ? .visibleMetadata : .backgroundMetadata
        }

        func track(_ task: Task<Void, Never>, root: RootID?) {
            background.append(task)
            if let root { perRoot[root, default: []].append(task) }
        }

        func reportProgress() {
            continuation.yield(.progress(progress))
        }

        /// Counts an issue by its severity and passes it on.
        func report(_ issue: ScanIssue) {
            progress.issues += 1
            switch issue.severity {
            case .skipped: progress.skipped += 1
            case .incomplete: progress.incomplete += 1
            case .notice: progress.notices += 1
            }
            continuation.yield(.issue(issue))
        }

        /// Counts a structural failure and passes it on.
        func report(_ failure: Failure) {
            progress.issues += 1
            progress.failures += 1
            continuation.yield(.failed(failure))
        }
    }

    private func run(
        _ events: AsyncStream<ScanEvent>,
        continuation: AsyncStream<Event>.Continuation,
        urgent: Bool = false,
        exclusionsAt generation: Int = 0
    ) async {
        let ingest = Ingest(continuation: continuation, urgent: urgent)
        // Oldest first. Awaiting the head rather than whichever finishes first
        // is a slightly looser bound and needs no bookkeeping.
        var outstanding: [Task<Void, Never>] = []

        for await event in events {
            if Task.isCancelled { break }

            switch event {
            case .rootStarted(let rootID, let url):
                do {
                    // The canonical ID, not the scanner's — a UI that
                    // scopes the grid to "this source" needs the identity
                    // the library actually uses for the folder.
                    let canonical = try await register(rootID: rootID, url: url)
                    // Seeded here, not on the first resolved file, so that a
                    // root which now holds nothing still reconciles. A card
                    // folder emptied to zero produces no batches at all, and
                    // that is the maximal case of the feature — "everything
                    // here is gone" — not the one to skip.
                    if let volumeID = rootVolumes[canonical] {
                        ingest.observations[canonical] = RootObservation(volumeID: volumeID)
                    }
                    continuation.yield(.rootRegistered(canonical, url))
                } catch {
                    ingest.report(Failure(error, url: url, registering: true))
                }

            case .batch(let incoming):
                // An export folder registered since this scan began: the
                // walk didn't know it, so its files are dropped here.
                let batch = exclusionGeneration == generation ? incoming : withoutExportFolders(incoming)
                if batch.files.isEmpty { continue }
                ingest.progress.discovered += batch.files.count
                do {
                    let resolved = try await resolve(batch, ingest: ingest)
                    // The file reads for this batch overlap with the walk and
                    // with every other batch's; the volume's queue is what
                    // keeps that from becoming a flood.
                    let task = Task { await self.finish(resolved, ingest: ingest) }
                    ingest.track(task, root: resolved.rootID)
                    outstanding.append(task)
                    if outstanding.count >= batchesInFlight {
                        await outstanding.removeFirst().value
                    }
                } catch {
                    // Everything in this batch is lost, not one file of
                    // it — the whole batch shares the volume and root
                    // the matcher rejected.
                    ingest.report(Failure(error, url: rootURL(for: batch)))
                }
                ingest.reportProgress()

            case .issue(let issue):
                ingest.report(issue)

            case .rootFinished(let rootID, let stats):
                // In the scanner's vocabulary; the library knows the
                // root by the identity registration handed back.
                let canonical = canonicalRootID(for: rootID)
                ingest.progress.ignoredUnsupported += stats.unsupportedSeen
                ingest.progress.ignoredPackages += stats.packagesSkipped
                ingest.progress.ignoredSymlinkedFolders += stats.symlinkedDirectoriesSkipped
                // Only once this root's own hashing and Pass B are done:
                // reconciliation compares what was observed against what
                // the library holds, and a batch still hashing has observed
                // nothing yet. Awaited off the loop, so a root finishing
                // early does not hold up the next root's batches.
                let pending = ingest.perRoot.removeValue(forKey: canonical) ?? []
                let task = Task {
                    for batchTask in pending { await batchTask.value }
                    guard !Task.isCancelled else { return }
                    if let report = await self.reconcile(root: canonical, stats: stats, ingest: ingest) {
                        continuation.yield(.reconciled(report))
                    }
                    continuation.yield(.rootFinished(canonical))
                }
                ingest.track(task, root: nil)

            case .finished:
                break
            }
        }

        if Task.isCancelled {
            for task in ingest.background { task.cancel() }
        }
        for task in ingest.background { await task.value }

        continuation.yield(.finished(ingest.progress))
        continuation.finish()
    }

    /// Promotes Pass B for files the user can see.
    ///
    /// A 10,000-file drop reads headers in the order the walk found them;
    /// without this the date badge under a visible row lands whenever its
    /// batch happens to come up. Only work still queued moves — a read in
    /// flight is left to finish, since abandoning it wastes the bytes already
    /// fetched. Cheap to call for files no scan is reading: unknown ids are
    /// ignored.
    public func prioritizeMetadata(for fileIDs: [FileID]) async {
        for id in fileIDs {
            await metadataPass.reprioritize(id, to: .visibleMetadata)
        }
    }

    // MARK: - Registration

    /// The matcher throws `unregisteredVolume`/`unregisteredRoot` rather than
    /// letting a foreign-key violation surface, so registration has to happen
    /// before the root's first batch. `FolderScanner` guarantees `.rootStarted`
    /// precedes it.
    ///
    /// - Returns: the identity the library uses for this folder.
    @discardableResult
    private func register(rootID scannerRootID: RootID, url: URL) async throws -> RootID {
        guard let traits = await probe(url) else {
            rootURLs[scannerRootID] = url
            return scannerRootID
        }
        volumeTraits[traits.id] = traits
        try await library.registerVolume(traits, name: url.lastPathComponent)

        // `registerRoot` is idempotent on (volume, path) and answers with the
        // identity that location *already* had, which need not be the one we
        // asked for. Taking its answer rather than assuming ours was accepted is
        // what makes a rescan work at all: on the second scan of a folder the
        // scanner mints a fresh `RootID`, the library keeps the original and
        // inserts nothing — so writing files against the fresh one would point
        // every row at a root row that does not exist, and the whole batch would
        // fail identity matching and come back as issues.
        let requested = await resolveRootID?(url, traits.id) ?? scannerRootID
        let canonical = try await library.registerRoot(
            id: requested,
            volumeID: traits.id,
            path: url.path,
            displayName: url.lastPathComponent
        )
        canonicalRootIDs[scannerRootID] = canonical
        rootURLs[canonical] = url
        rootVolumes[canonical] = traits.id
        return canonical
    }

    /// A `stat`, taken off the actor. A mounted share that has stopped
    /// answering can hold one for the SMB timeout, and holding the actor for
    /// that long freezes every progress event with it.
    private func probe(_ url: URL) async -> VolumeTraits? {
        let probeVolume = self.probeVolume
        return await Task.detached { probeVolume(url) }.value
    }

    /// The library's identity for a root the scanner minted an ID for. Falls
    /// back to the scanner's own when registration never happened — a root on a
    /// volume we could not probe.
    private func canonicalRootID(for scannerRootID: RootID) -> RootID {
        canonicalRootIDs[scannerRootID] ?? scannerRootID
    }

    private func rootURL(for batch: ScanBatch) -> URL? {
        guard let rootID = batch.files.first?.rootID else { return nil }
        return rootURLs[canonicalRootID(for: rootID)]
    }

    // MARK: - Reconciliation

    /// What one root's scan has seen, accumulated so the root can be reconciled
    /// the moment it finishes rather than at the end of the whole ingest.
    ///
    /// Sixteen bytes per file: ten thousand files is 160 KB, which is nothing
    /// next to being able to tell the user a card is missing shots.
    fileprivate struct RootObservation {
        var volumeID: VolumeID
        var observed: Set<FileID> = []
        var hasUnidentifiedFiles = false
    }

    /// The volume each registered root is on, for seeding an observation.
    private var rootVolumes: [RootID: VolumeID] = [:]

    private func record(_ id: FileID, for file: ObservedFile, volumeID: VolumeID, ingest: Ingest) {
        ingest.observations[file.rootID, default: .init(volumeID: volumeID)].observed.insert(id)
    }

    /// Marks whatever this root used to hold and no longer does.
    ///
    /// Deliberately per root and at the moment that root finishes: a five-folder
    /// drop where one folder is on an unplugged drive should still reconcile the
    /// other four.
    ///
    /// Both of `reconcile`'s guards are fed from here, and `isComplete` is the
    /// one worth reading twice. A walk that *ended* is not a walk that *looked
    /// everywhere*: an unreadable directory, a depth limit, a package root or a
    /// file we could not identify each leave a hole, and everything behind that
    /// hole would otherwise be reported to the user as lost.
    private func reconcile(root: RootID, stats: WalkStats, ingest: Ingest) async -> ReconciliationReport? {
        guard let observation = ingest.observations.removeValue(forKey: root) else { return nil }

        let outcome = RootScanOutcome(
            rootID: root,
            volumeID: observation.volumeID,
            observed: observation.observed,
            isComplete: !observation.hasUnidentifiedFiles && Self.walkWasExhaustive(stats)
        )
        let state = await volumeState(for: observation.volumeID)
        return try? await library.reconcile(outcome, volumeState: state)
    }

    /// Is the volume still mounted — asked of the *volume*, not of the root.
    ///
    /// The difference decides which of two very different things the user is
    /// told. Probing the root folder answers "is this folder reachable", so a
    /// folder deleted or renamed on a perfectly healthy drive comes back
    /// unmounted, reconciliation skips, and the sidebar reports an unplugged
    /// disk for a folder the user moved this morning. Probing the mount point
    /// separates them: the drive is there, the walk was not exhaustive, and the
    /// report says `.scanIncomplete`, which is what happened.
    ///
    /// The identity comparison matters as much as the probe. Unmounting can
    /// leave an empty directory behind at the mount path, which resolves
    /// happily — to the boot volume. A different `VolumeID` back is a volume
    /// that is gone, however reachable its old path looks.
    ///
    /// `VolumeTraits.isMounted` is deliberately not consulted: `VolumeProbe`
    /// hardcodes it true, because a probe that returned anything at all was
    /// looking at something mounted.
    private func volumeState(for volumeID: VolumeID) async -> VolumeState {
        guard let registered = volumeTraits[volumeID],
              let current = await probe(registered.mountPoint),
              current.id == registered.id
        else { return .unmounted }
        return .mounted
    }

    /// Whether the walker actually reached everything under the root.
    ///
    /// `keySetRejected` is the one issue that does not disqualify a walk: the
    /// volume refused a prefetch key array and the walk retried without it, so
    /// it was slower but no less complete. Every other kind means a subtree we
    /// never looked at, and `unplaceableEntries` means files the walker found
    /// but could not place — seen, yet absent from `observed`.
    ///
    /// `scannedSelectionOnly` is the one case that is incomplete by design
    /// rather than by failure: the user dropped individual files, so the walk
    /// looked at those names and nothing else. Dropping one clip back into a
    /// folder the library already holds would otherwise reconcile the other
    /// 3,999 files into `missing`.
    private static func walkWasExhaustive(_ stats: WalkStats) -> Bool {
        stats.unplaceableEntries == 0
            && !stats.scannedSelectionOnly
            && stats.issues.allSatisfy { $0.kind == .keySetRejected }
    }

    /// Rewrites scanner-minted root IDs to their canonical form before anything
    /// touches the database.
    private func canonicalized(_ files: [ObservedFile]) -> [ObservedFile] {
        files.map { file in
            guard let canonical = canonicalRootIDs[file.rootID], canonical != file.rootID else { return file }
            var copy = file
            copy.rootID = canonical
            return copy
        }
    }

    // MARK: - Per-batch pipeline

    /// One batch after the library has been consulted: what resolved, and
    /// what still needs the file read before it can.
    private struct ResolvedBatch {
        let volumeID: VolumeID
        let rootID: RootID?
        let files: [ObservedFile]
        /// Identities settled by tiers 1 and 2, already reported.
        var fileIDs: [FileID]
        var byFileID: [FileID: ObservedFile]
        /// Indices into `files` that need a content hash.
        let pending: [Int]
        /// `.xmp` companions this batch saw new or changed. The media beside
        /// them may be perfectly valid — Lightroom rewrote the keywords and
        /// touched nothing else — so Pass B would skip those files and the
        /// sidecar's tags would sit unread. Re-read after the batch.
        var changedSidecars: [(rootID: RootID, relativePath: String)] = []
    }

    /// Tiers 1 and 2: one transaction, no file access, and everything it
    /// settles is reported as `.ingested` before this returns.
    private func resolve(_ batch: ScanBatch, ingest: Ingest) async throws -> ResolvedBatch {
        let files = canonicalized(batch.files)
        let resolutions = try await matcher.resolve(files)

        var resolved = ResolvedBatch(
            volumeID: batch.volumeID,
            rootID: files.first?.rootID,
            files: files,
            fileIDs: [],
            byFileID: [:],
            // Files the filesystem could not identify durably. Routine on SMB,
            // where volume UUID and document ID are both absent — so on a NAS
            // this is the common path rather than a fallback.
            pending: resolutions.indices.filter {
                if case .needsContentHash = resolutions[$0] { return true }
                return false
            }
        )
        for (index, resolution) in resolutions.enumerated() {
            guard case .needsContentHash = resolution else {
                accept(resolution, for: files[index], into: &resolved, ingest: ingest)
                continue
            }
        }
        if !resolved.fileIDs.isEmpty {
            ingest.continuation.yield(.ingested(resolved.fileIDs))
        }
        return resolved
    }

    /// Books a settled identity: counts it, records it for reconciliation,
    /// and queues it for Pass B.
    private func accept(
        _ resolution: FileResolution,
        for observed: ObservedFile,
        into resolved: inout ResolvedBatch,
        ingest: Ingest
    ) {
        let id: FileID
        switch resolution {
        case .existing(let existing):
            if observed.kind.isDisplayable { ingest.progress.existing += 1 } else { ingest.progress.companions += 1 }
            id = existing
        case .changed(let changed):
            ingest.progress.changed += 1
            id = changed
        case .moved(let moved, _, _):
            ingest.progress.moved += 1
            id = moved
        case .new(let new):
            if observed.kind.isDisplayable { ingest.progress.new += 1 } else { ingest.progress.companions += 1 }
            id = new
        case .needsContentHash:
            return
        }
        if isXmpChange(resolution, for: observed) {
            resolved.changedSidecars.append((observed.rootID, observed.relativePath))
        }
        resolved.fileIDs.append(id)
        resolved.byFileID[id] = observed
        record(id, for: observed, volumeID: resolved.volumeID, ingest: ingest)
    }

    /// The half that reads files: content hashes for what tiers 1 and 2
    /// could not settle, then Pass B for the whole batch. Runs in the
    /// background, one task per batch.
    private func finish(_ batch: ResolvedBatch, ingest: Ingest) async {
        var resolved = batch
        if !batch.pending.isEmpty, !Task.isCancelled {
            await hash(&resolved, ingest: ingest)
            ingest.reportProgress()
        }
        guard !Task.isCancelled else { return }
        await readMetadata(
            for: resolved.fileIDs, observed: resolved.byFileID,
            volumeID: resolved.volumeID, ingest: ingest
        )
        if !resolved.changedSidecars.isEmpty, !Task.isCancelled {
            await reconcileChangedSidecars(resolved.changedSidecars, volumeID: resolved.volumeID, priority: ingest.metadataPriority)
        }
        ingest.reportProgress()
    }

    private func hash(_ resolved: inout ResolvedBatch, ingest: Ingest) async {
        let candidates = resolved.pending.map { resolved.files[$0] }
        let queue = await scheduler.queue(for: traits(for: resolved.volumeID))

        // Hashing moves megabytes, so it runs on the bandwidth budget and
        // yields to anything the user is actually looking at.
        let keys = await hasher.contentKeys(
            for: candidates.map { (url: url(for: $0), size: $0.size) },
            on: queue,
            priority: ingest.hashPriority
        )
        guard !Task.isCancelled else { return }

        // Only files we actually got a digest for can be re-resolved; a
        // failed read leaves the file unidentified rather than inventing an
        // answer.
        var hashedFiles: [ObservedFile] = []
        var hashedKeys: [ContentKey] = []
        var unidentified: [ObservedFile] = []
        for (offset, key) in keys.enumerated() {
            if let key {
                hashedFiles.append(candidates[offset])
                hashedKeys.append(key)
            } else {
                unidentified.append(candidates[offset])
            }
        }

        var added: [FileID] = []
        if !hashedFiles.isEmpty {
            ingest.progress.hashed += hashedFiles.count
            do {
                let relinkable = await relinkableFiles(for: hashedFiles, keys: hashedKeys)
                let rehashed = try await matcher.resolve(
                    hashedFiles, withContentKeys: hashedKeys, relinkable: relinkable
                )
                let before = resolved.fileIDs.count
                for (offset, resolution) in rehashed.enumerated() where offset < hashedFiles.count {
                    if case .needsContentHash = resolution {
                        unidentified.append(hashedFiles[offset])
                    } else {
                        accept(resolution, for: hashedFiles[offset], into: &resolved, ingest: ingest)
                    }
                }
                added = Array(resolved.fileIDs[before...])
            } catch {
                ingest.report(Failure(error, url: resolved.rootID.flatMap { rootURLs[$0] }))
                unidentified.append(contentsOf: hashedFiles)
            }
        }
        if !added.isEmpty {
            ingest.continuation.yield(.ingested(added))
        }

        for observed in unidentified {
            // A file we saw but could not identify is a hole in the search.
            // Reconciliation compares what we found against what the library
            // holds, so an unidentified file would look like an absent one
            // and get marked missing while sitting right there on disk. And
            // it is named, not just counted: a file that is on disk and not
            // in the grid needs an explanation the user can find.
            ingest.observations[observed.rootID, default: .init(volumeID: resolved.volumeID)]
                .hasUnidentifiedFiles = true
            ingest.report(ScanIssue(
                kind: .fileUnidentified, path: url(for: observed).path,
                message: "could not be read to establish its identity"
            ))
        }
    }

    /// Which known rows this batch is allowed to *become* rather than duplicate.
    ///
    /// Tier 3 only re-points a row the library already believes is gone. That
    /// guard is right — two genuine copies of one shot hash identically, and
    /// merging them would make one vanish from the grid and take its ratings
    /// with it — and it is also why a shoot moved to a new folder used to come
    /// back as a stranger. On a volume with no persistent identifiers the
    /// content hash is the *only* cross-session identity, so every file in the
    /// moved folder was added a second time: nothing had yet had reason to look
    /// at the folder it left.
    ///
    /// This is that looking, done where filesystem access belongs. A candidate
    /// row is claimable in two cases:
    ///
    /// - **It is literally the path in front of us**, reached through a second
    ///   root. Dropping a folder and later dropping its parent does exactly
    ///   this, and one file must not become two rows because two roots can see
    ///   it.
    /// - **It is not where we left it, and the volume is there to be asked.**
    ///   An unplugged NAS answers "not there" to every question, and reading
    ///   that as a move is the failure the whole reconciliation design exists
    ///   to refuse.
    private func relinkableFiles(for files: [ObservedFile], keys: [ContentKey]) async -> Set<FileID> {
        guard let matches = try? await library.presentFiles(matching: keys), !matches.isEmpty else {
            return []
        }
        var relinkable: Set<FileID> = []
        // One answer per root, not per file: a moved folder is thousands of
        // files asking the identical question about the identical directory.
        var volumeReachable: [String: Bool] = [:]

        for (file, key) in zip(files, keys) {
            guard let candidates = matches[key] else { continue }
            let observedPath = url(for: file).standardizedFileURL.path
            for candidate in candidates {
                if candidate.url.standardizedFileURL.path == observedPath {
                    relinkable.insert(candidate.fileID)
                    continue
                }
                guard !FileManager.default.fileExists(atPath: candidate.url.path) else { continue }
                let rootKey = candidate.rootURL.standardizedFileURL.path
                let reachable: Bool
                if let known = volumeReachable[rootKey] {
                    reachable = known
                } else {
                    reachable = await volumeIsReachable(candidate)
                    volumeReachable[rootKey] = reachable
                }
                if reachable { relinkable.insert(candidate.fileID) }
            }
        }
        return relinkable
    }

    /// Is the volume this row lived on still mounted?
    ///
    /// Answered by walking up from the root's recorded path to the nearest
    /// ancestor that still answers, and comparing volume identity. The walk is
    /// the point: when a whole folder is moved its root path is gone too, so
    /// probing only the root would report an unplugged drive for a folder
    /// somebody renamed this morning. Comparing the identity is the other half
    /// — an unmount can leave an empty directory behind at the mount path that
    /// resolves perfectly happily, to the boot volume.
    private func volumeIsReachable(_ candidate: LibraryDatabase.ContentMatch) async -> Bool {
        var path = candidate.rootURL.standardizedFileURL
        for _ in 0..<Self.ancestorProbeLimit {
            if let traits = await probe(path) { return traits.id == candidate.volumeID }
            let parent = path.deletingLastPathComponent()
            guard parent.path != path.path else { break }
            path = parent
        }
        return false
    }

    /// Deep enough to climb out of any plausible shoot folder and reach a
    /// mount point; short enough that an unreachable path costs a handful of
    /// stats rather than a walk to the filesystem root.
    private static let ancestorProbeLimit = 12

    /// Pass B is scheduled from storage, never from the resolution verdict.
    ///
    /// A file can be both moved *and* changed; a single verdict carries only one
    /// of those, so branching on it would leave a stale capture date and the
    /// previous file's thumbnail in place indefinitely. The query answers from
    /// the metadata row's own validity columns instead, which cannot be
    /// forgotten at a call site.
    ///
    /// Outcomes are written in runs, not one transaction per file: every
    /// commit that touches `file_metadata` wakes the grid's observation, and
    /// ten thousand commits were ten thousand grid fetches.
    private func readMetadata(
        for fileIDs: [FileID],
        observed: [FileID: ObservedFile],
        volumeID: VolumeID,
        ingest: Ingest
    ) async {
        guard !fileIDs.isEmpty else { return }
        guard var needing = try? await library.filesNeedingMetadata(among: fileIDs), !needing.isEmpty else { return }

        // The tag half rides the same "needs metadata" wave — a first scan or
        // a changed file — reading the `.xmp` beside each file for its
        // `dc:subject` keywords. Provider-covered files are included: Immich's
        // metadata carries no keywords, so the provider's answer never makes
        // the sidecar's a duplicate. Beside the metadata pass rather than
        // inside it, so neither pass's reads wait behind the other's; the
        // guards below join it before returning.
        // A copy of the needing list and the priority alone — not `ingest`,
        // which the actor keeps mutating, and not the array itself, whose
        // later `removeAll` would race the child's read of it.
        let keywordTargets = needing
        let keywordPriority = ingest.metadataPriority
        async let keywords: Void = readKeywords(
            for: keywordTargets, observed: observed, volumeID: volumeID, priority: keywordPriority)

        // Whatever is already known elsewhere is stored first, as an ordinary
        // valid `file_metadata` row. The skip then needs no flag: Pass B only
        // ever asks `filesNeedingMetadata`, and these files no longer qualify.
        if let provider = externalMetadata {
            let provided = await provideMetadata(for: needing, observed: observed, from: provider, ingest: ingest)
            needing.removeAll { provided.contains($0) }
            guard !needing.isEmpty else { await keywords; return }
        }

        let requests: [MetadataRequest] = needing.compactMap { id in
            guard let file = observed[id], file.kind.isDisplayable else { return nil }
            return MetadataRequest(
                fileID: id,
                url: url(for: file),
                kind: file.kind,
                filesystemDate: file.modificationDate,
                priority: ingest.metadataPriority
            )
        }
        guard !requests.isEmpty else { await keywords; return }

        // Built once for the batch: the scan has already listed these
        // directories, so a clip's sidecar is something we can look up rather
        // than ask the volume about a second time.
        let sidecars = sidecarIndex(among: observed)

        var pendingMetadata: [(fileID: FileID, metadata: FileMetadata)] = []
        var pendingURLs: [URL] = []
        var pendingAssessments: [(fileID: FileID, assessment: LogAssessment)] = []

        let queue = await scheduler.queue(for: traits(for: volumeID))
        for await outcome in await metadataPass.run(requests, on: queue) {
            if let failure = outcome.failure {
                ingest.progress.metadataFailed += 1
                ingest.report(ScanIssue(kind: .metadataUnreadable, path: outcome.url.path, message: failure))
                continue
            }
            pendingMetadata.append((outcome.fileID, outcome.metadata))
            pendingURLs.append(outcome.url)
            if let assessment = logAssessment(for: outcome, sidecars: sidecars) {
                pendingAssessments.append((outcome.fileID, assessment))
            }
            if pendingMetadata.count >= Self.metadataWriteBatch {
                await store(pendingMetadata, urls: pendingURLs, assessments: pendingAssessments, ingest: ingest)
                pendingMetadata.removeAll(keepingCapacity: true)
                pendingURLs.removeAll(keepingCapacity: true)
                pendingAssessments.removeAll(keepingCapacity: true)
            }
        }
        await store(pendingMetadata, urls: pendingURLs, assessments: pendingAssessments, ingest: ingest)
        await keywords
    }

    /// Stores what the provider knows and returns the files it covered.
    ///
    /// Only displayable files are asked about — companions never get metadata
    /// rows — and only hits are written. A provider's answer is stored through
    /// the same path as Pass B's, so the grid's validity join treats it the
    /// same: it goes stale when the file changes, and is re-asked then.
    private func provideMetadata(
        for fileIDs: [FileID],
        observed: [FileID: ObservedFile],
        from provider: ExternalMetadataProvider,
        ingest: Ingest
    ) async -> Set<FileID> {
        var idsByURL: [URL: FileID] = [:]
        for id in fileIDs {
            guard let file = observed[id], file.kind.isDisplayable else { continue }
            idsByURL[url(for: file)] = id
        }
        guard !idsByURL.isEmpty else { return [] }

        let known = await provider.metadata(for: Array(idsByURL.keys))
        guard !known.isEmpty, !Task.isCancelled else { return [] }

        let batch: [(fileID: FileID, metadata: FileMetadata)] = known.compactMap { url, metadata in
            idsByURL[url].map { ($0, metadata) }
        }
        do {
            // Immich is the one provider there is; the origin column exists so
            // a row like this can be told from a Pass B read later. If a second
            // provider ever appears, the origin moves into the protocol.
            try await library.storeMetadata(batch, origin: .immich)
            ingest.progress.metadataProvided += batch.count
            return Set(batch.map(\.fileID))
        } catch {
            // Not stored means not skipped: Pass B reads them as if nobody had
            // answered, which is slower and correct.
            return []
        }
    }

    /// One transaction for the metadata, one for the conclusions drawn from it.
    private func store(
        _ metadata: [(fileID: FileID, metadata: FileMetadata)],
        urls: [URL],
        assessments: [(fileID: FileID, assessment: LogAssessment)],
        ingest: Ingest
    ) async {
        guard !metadata.isEmpty else { return }
        do {
            try await library.storeMetadata(metadata)
            ingest.progress.metadataRead += metadata.count
        } catch {
            ingest.progress.metadataFailed += metadata.count
            // Read fine, lost on the way into the library: each file is
            // named, because each one now sorts by the wrong date.
            let reason = String(describing: error)
            for url in urls {
                ingest.report(ScanIssue(kind: .metadataUnreadable, path: url.path, message: reason))
            }
        }
        // Failing to store is not a scan failure. A clip with no conclusion
        // is examined again later by whatever draws it.
        try? await library.recordLogAssessments(assessments)
    }

    /// Outcomes per `file_metadata` transaction. Small enough that the first
    /// dates land within a second of the batch starting; large enough that a
    /// 10,000-file scan is a few hundred commits rather than ten thousand.
    private static let metadataWriteBatch = 64

    /// Turns Pass B's colour evidence into a stored conclusion.
    ///
    /// This is the one place a scan draws a judgement from what it read, and it
    /// is deliberately not in Ingest: `LogDetector.evaluate` is the single
    /// implementation of the confidence policy, and a second copy in the scanner
    /// would drift from the one the viewer badges. Evidence crosses module
    /// boundaries; conclusions do not.
    ///
    /// Stored by the caller in the same run as the metadata it came from.
    private func logAssessment(
        for outcome: MetadataOutcome,
        sidecars: [String: URL]
    ) -> LogAssessment? {
        guard let evidence = outcome.colorEvidence else { return nil }

        // Tier 1 costs a read, so it is never spent guessing. The scan has
        // already enumerated these directories — Sony's `C0001M01.XML` is a
        // companion with a row of its own — so a sidecar it saw is a dictionary
        // lookup, not a question for the volume.
        //
        // The probe survives only as the fallback for a clip whose sidecar
        // landed in a different batch, and stays gated on the vendor there: two
        // failed opens per file is 20,000 round trips on a 10,000-clip shoot to
        // learn nothing, and Sony is the only vendor that writes them.
        let gamma: SonyGamma?
        if let known = sidecars[sidecarKey(forClipAt: outcome.url)] {
            gamma = SonyClipMetadata.gamma(atSidecar: known)
        } else if evidence.vendor.contains("sony") {
            gamma = SonyClipMetadata.gamma(besideClip: outcome.url)
        } else {
            gamma = nil
        }

        return detector.evaluate(evidence, sidecar: gamma).assessment
    }

    /// Every `.xml` companion in the batch, keyed the way a clip will ask for it.
    ///
    /// Sony names the sidecar for its clip, so the key is the directory plus the
    /// name the clip would expect — which makes the lookup work for a body whose
    /// make string we do not recognise, and that is the half the vendor gate
    /// cannot do.
    private func sidecarIndex(among observed: [FileID: ObservedFile]) -> [String: URL] {
        var index: [String: URL] = [:]
        for file in observed.values
        where (file.relativePath as NSString).pathExtension.lowercased() == "xml" {
            let sidecar = url(for: file)
            index[Self.sidecarKey(directory: sidecar.deletingLastPathComponent(),
                                  basename: sidecar.deletingPathExtension().lastPathComponent)] = sidecar
        }
        return index
    }

    /// Both sides of the lookup go through here, on absolute URLs.
    ///
    /// The index is built from `ObservedFile.relativePath` and queried with the
    /// clip's absolute URL, so keying one on one and one on the other would miss
    /// every time — and miss *silently*, because the vendor-gated probe would
    /// still find Sony's sidecars and nothing would look wrong.
    private static func sidecarKey(directory: URL, basename: String) -> String {
        directory.standardizedFileURL.path.lowercased() + "/" + basename.lowercased()
    }

    private func sidecarKey(forClipAt url: URL) -> String {
        Self.sidecarKey(
            directory: url.deletingLastPathComponent(),
            basename: SonyClipMetadata.sidecarBasename(forClipNamed: url.lastPathComponent)
        )
    }

    // MARK: - XMP keywords

    /// Pass B's tag half: the `dc:subject` keywords of the `.xmp` beside the
    /// files this batch is reading anyway, reconciled into the library's tag
    /// rows at the same cadence the metadata itself stores in.
    ///
    /// One read per sidecar, not per file: a RAW+JPEG pair shares its sidecar
    /// (Adobe's naming gives both halves the same `.xmp`), and both files get
    /// the same keywords out of the one read.
    private func readKeywords(
        for fileIDs: [FileID],
        observed: [FileID: ObservedFile],
        volumeID: VolumeID,
        priority: WorkPriority
    ) async {
        let sidecars = xmpSidecarIndex(among: observed)
        guard !sidecars.isEmpty else { return }

        var filesBySidecar: [URL: [FileID]] = [:]
        var order: [URL] = []
        for id in fileIDs {
            guard let file = observed[id], file.kind.isDisplayable,
                  let sidecar = xmpSidecar(for: file, in: sidecars) else { continue }
            if filesBySidecar[sidecar] == nil { order.append(sidecar) }
            filesBySidecar[sidecar, default: []].append(id)
        }
        guard !order.isEmpty else { return }
        let queue = await scheduler.queue(for: traits(for: volumeID))

        var pendingKeywords: [(fileID: FileID, keywords: [String])] = []
        var pendingRatings: [(fileID: FileID, rating: Int?, label: String?)] = []
        await withTaskGroup(of: (URL, XMPSidecar.SidecarMetadata?).self) { group in
            for sidecar in order {
                group.addTask {
                    // A kilobyte of XML, so the blocking path — the same
                    // reasoning as a header read. A thrown read and a
                    // vanished sidecar both land as nil: absent is not a
                    // wrong answer, and the next change re-reads it.
                    let meta = (try? await queue.runBlocking(
                        .latencyBound, priority: priority, ticket: nil
                    ) {
                        try XMPSidecar.readMetadata(atSidecar: sidecar)
                    }) ?? nil
                    return (sidecar, meta)
                }
            }
            for await (sidecar, meta) in group {
                guard let meta else { continue }
                for fileID in filesBySidecar[sidecar] ?? [] {
                    pendingKeywords.append((fileID, meta.keywords ?? []))
                    if meta.rating != nil || meta.label != nil {
                        pendingRatings.append((fileID, meta.rating, meta.label))
                    }
                    if pendingKeywords.count >= Self.metadataWriteBatch {
                        try? await library.reconcileTags(Array(pendingKeywords.prefix(Self.metadataWriteBatch)))
                        pendingKeywords.removeFirst(Self.metadataWriteBatch)
                    }
                    if pendingRatings.count >= Self.metadataWriteBatch {
                        try? await library.reconcileSidecarRatings(Array(pendingRatings.prefix(Self.metadataWriteBatch)))
                        pendingRatings.removeFirst(Self.metadataWriteBatch)
                    }
                }
            }
        }
        if !pendingKeywords.isEmpty { try? await library.reconcileTags(pendingKeywords) }
        if !pendingRatings.isEmpty { try? await library.reconcileSidecarRatings(pendingRatings) }
    }

    /// The sibling lane: sidecars Lightroom (or anything) rewrote while
    /// touching none of the media beside them. Pass B skips unchanged media,
    /// so these keywords and ratings are fresher than the library's rows and
    /// nothing else would read them.
    ///
    /// A file that also appears in the metadata-needing set is read twice —
    /// once here, once in `readKeywords` — which costs a repeated sidecar
    /// read and nothing else: reconciliation is a set operation, and applying
    /// the same answer twice changes nothing.
    private func reconcileChangedSidecars(
        _ sidecars: [(rootID: RootID, relativePath: String)],
        volumeID: VolumeID,
        priority: WorkPriority
    ) async {
        let queue = await scheduler.queue(for: traits(for: volumeID))
        var pendingKeywords: [(fileID: FileID, keywords: [String])] = []
        var pendingRatings: [(fileID: FileID, rating: Int?, label: String?)] = []
        for sidecar in sidecars {
            guard let root = rootURLs[sidecar.rootID] else { continue }
            let url = root.appending(path: sidecar.relativePath)
            guard let files = try? await library.fileIDs(forSidecarAt: sidecar.rootID, relativePath: sidecar.relativePath),
                  !files.isEmpty else { continue }
            // A failed read leaves the rows their answer — a transient NAS
            // error must not strip tags. A successful read of a vanished
            // sidecar is nil, and nil *is* the answer: the sidecar is gone,
            // and its rows go with it.
            let outcome: XMPSidecar.SidecarMetadata?
            do {
                outcome = try await queue.runBlocking(
                    .latencyBound, priority: priority, ticket: nil,
                    operation: { try XMPSidecar.readMetadata(atSidecar: url) })
            } catch {
                continue
            }
            for fileID in files {
                pendingKeywords.append((fileID, outcome?.keywords ?? []))
                pendingRatings.append((fileID, outcome?.rating, outcome?.label))
                if pendingKeywords.count >= Self.metadataWriteBatch {
                    try? await library.reconcileTags(Array(pendingKeywords.prefix(Self.metadataWriteBatch)))
                    pendingKeywords.removeFirst(Self.metadataWriteBatch)
                }
                if pendingRatings.count >= Self.metadataWriteBatch {
                    try? await library.reconcileSidecarRatings(Array(pendingRatings.prefix(Self.metadataWriteBatch)))
                    pendingRatings.removeFirst(Self.metadataWriteBatch)
                }
            }
        }
        if !pendingKeywords.isEmpty { try? await library.reconcileTags(pendingKeywords) }
        if !pendingRatings.isEmpty { try? await library.reconcileSidecarRatings(pendingRatings) }
    }

    /// An `.xmp` companion the batch resolved as new, changed or moved — the
    /// one whose keywords have to be re-read no matter what the media did.
    private func isXmpChange(_ resolution: FileResolution, for observed: ObservedFile) -> Bool {
        switch resolution {
        case .existing, .needsContentHash:
            return false
        case .new, .changed, .moved:
            return (observed.relativePath as NSString).pathExtension.lowercased() == "xmp"
        }
    }

    /// Every `.xmp` companion in the batch, keyed by the media basename it
    /// serves (directory + stem, lowercased). `IMG_1234.xmp` is keyed
    /// `IMG_1234`; `IMG_1234.CR3.xmp` is keyed `IMG_1234.CR3` — the two
    /// namings Adobe tools leave behind, both answering for the media beside
    /// them.
    private func xmpSidecarIndex(among observed: [FileID: ObservedFile]) -> [String: URL] {
        var index: [String: URL] = [:]
        for file in observed.values
        where (file.relativePath as NSString).pathExtension.lowercased() == "xmp" {
            let sidecar = url(for: file)
            let stem = sidecar.deletingPathExtension().lastPathComponent
            index[Self.sidecarKey(directory: sidecar.deletingLastPathComponent(), basename: stem)] = sidecar
        }
        return index
    }

    /// A media file's sidecar from the index: Adobe's short name first, then
    /// the full one — the same preference `XMPSidecar.url(for:)` applies, so
    /// the writer, the reader and the scan never disagree about which file is
    /// "the" sidecar.
    private func xmpSidecar(for file: ObservedFile, in index: [String: URL]) -> URL? {
        let media = url(for: file)
        let directory = media.deletingLastPathComponent()
        if let short = index[Self.sidecarKey(
            directory: directory, basename: media.deletingPathExtension().lastPathComponent)] {
            return short
        }
        return index[Self.sidecarKey(directory: directory, basename: media.lastPathComponent)]
    }

    // MARK: - Helpers

    private func url(for file: ObservedFile) -> URL {
        guard let root = rootURLs[file.rootID] else {
            return URL(fileURLWithPath: file.relativePath)
        }
        return root.appending(path: file.relativePath)
    }

    private func traits(for volumeID: VolumeID) -> VolumeTraits {
        volumeTraits[volumeID] ?? VolumeTraits(
            id: volumeID,
            mountPoint: URL(fileURLWithPath: "/"),
            isLocal: true
        )
    }
}

// MARK: - Duplicates

extension ScanCoordinator {
    /// Finds sets of files in the library that are the same media stored more
    /// than once.
    ///
    /// The library does not merge two copies that are both present, and that
    /// is deliberate rather than an omission: a card copied twice, or a
    /// `Selects` folder duplicated, produces files that are identical and both
    /// real, and folding them into one row would make one of them disappear
    /// from the grid along with whatever had been said about it. Two files are
    /// two files. Which of them you want is a question only the person who
    /// made them can answer, so this finds them and says so, and the answering
    /// happens somewhere a human is looking.
    ///
    /// Most of the cost is hashing, and most of that is avoided: only files
    /// whose byte length collides with another's are read at all. Nothing here
    /// writes to, moves or deletes any file.
    ///
    /// - Parameter onProgress: files hashed so far, and how many will be.
    public func findDuplicates(
        onProgress: @escaping @Sendable (Int, Int) -> Void = { _, _ in }
    ) async throws -> [DuplicateGroup] {
        let candidates = try await library.unhashedDuplicateCandidates()
        onProgress(0, candidates.count)

        if !candidates.isEmpty {
            var digests: [FileID: ContentKey] = [:]
            var done = 0
            // Per volume, so each read is admitted against the budget of the
            // disk or share it actually comes from.
            for (volumeID, group) in Dictionary(grouping: candidates, by: \.volumeID) {
                try Task.checkCancellation()
                guard let first = group.first else { continue }
                let traits = await probe(first.url) ?? self.traits(for: volumeID)
                let queue = await scheduler.queue(for: traits)
                let keys = await hasher.contentKeys(
                    for: group.map { (url: $0.url, size: $0.size) },
                    on: queue,
                    priority: .opportunistic
                )
                for (offset, key) in keys.enumerated() where offset < group.count {
                    if let key { digests[group[offset].id] = key }
                }
                done += group.count
                onProgress(done, candidates.count)
            }
            try await library.storeContentKeys(digests)
        }

        return try await library.duplicateGroups()
    }
}

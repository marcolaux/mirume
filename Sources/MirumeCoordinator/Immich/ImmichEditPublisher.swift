import Foundation
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeImmich
import MirumeIngest

/// Publishes edited photos to Immich: renders each edited version of a file
/// Immich knows into the **edits root**, an external library folder, tells
/// Immich to scan it, and stacks the render over the original.
///
/// Guards (docs/DEVELOP.md §Immich, each with a test):
/// - Off until configured, and the edits root must pass `ImmichPublishGuard`
///   (outside every source folder and the app's data).
/// - Only `<stem>__edit[-N].<ext>` files under the edits root are written,
///   atomically. A path is replaced or removed only if the
///   `published_render` ledger lists it; any other file there is left alone
///   and reported.
/// - Originals and their folders are never written; the originals are only
///   read, as the exporter reads them.
/// - Turning publishing off stops new work and deletes nothing. Renders are
///   deleted for a reset-to-identity edit while publishing is on, or on an
///   explicit `removeAllPublished()`.
public actor ImmichEditPublisher {
    public enum Format: String, Sendable, Equatable, CaseIterable {
        case heic, jpeg

        var fileExtension: String { self == .heic ? "heic" : "jpg" }
    }

    public struct Config: Sendable, Equatable {
        /// Nil means no edits root chosen.
        public var editsRoot: URL?
        /// The user's switch. Publishing runs only with a valid root too.
        public var isEnabled: Bool
        public var isPaused: Bool
        public var format: Format
        /// A recipe must have been still this long before it is published.
        public var restSeconds: Double
        /// The Immich library to scan after writing; nil leaves it to the
        /// server's own periodic scan (a non-admin key cannot trigger one).
        public var libraryID: String?

        public init(editsRoot: URL? = nil, isEnabled: Bool = false, isPaused: Bool = false,
                    format: Format = .heic, restSeconds: Double = 30, libraryID: String? = nil) {
            self.editsRoot = editsRoot
            self.isEnabled = isEnabled
            self.isPaused = isPaused
            self.format = format
            self.restSeconds = restSeconds
            self.libraryID = libraryID
        }
    }

    /// Claims the volume holding a file before it is read; returns what
    /// releases the claim.
    public typealias VolumeHold = @Sendable (URL) async -> (@Sendable () async -> Void)?

    public struct Status: Sendable, Equatable {
        /// Renders on disk matching their photo's current edit.
        public var published = 0
        /// Edited photos whose render is missing or out of date.
        public var pending = 0
        /// Renders left unstacked because the original is in another stack.
        public var notStacked = 0
        public var lastError: String?
        public var isWorking = false
        public var currentName: String?
        public init() {}
    }

    private let library: LibraryDatabase
    private let client: ImmichClient
    private let accountID: String
    private let sourceRoots: @Sendable () async -> [URL]
    private let dataFolders: [URL]
    private let syncMirror: @Sendable () async -> Void
    private let holdVolume: VolumeHold?
    /// Renders carry the app's LUT resolver, so a published version shows the
    /// look its recipe shows on the canvas. Nil (the default) renders without
    /// LUTs, as before; the app wires its shared catalog in.
    private let renderEngine: DevelopEngine
    /// Loads the looks a recipe draws and holds them for one render, or nil
    /// when one will not load. `luts` alone answers from a cache that holds
    /// only what the canvas has shown this session, and a miss there renders
    /// the photo without its look, which must never be what reaches Immich.
    private let pinLUTs: (@Sendable (EditRecipe) async -> (any LUTResolving)?)?
    private let now: @Sendable () -> Date
    private let sleep: @Sendable (Duration) async -> Void
    private let backoff: [Duration]

    private var config = Config()
    private var forced: Set<AssetID> = []
    private var forceAll = false
    private var isTicking = false
    private var runner: Task<Void, Never>?
    private var continuation: AsyncStream<Status>.Continuation?
    private(set) var status = Status() {
        didSet { if status != oldValue { continuation?.yield(status) } }
    }
    /// Attempts left to find a render's asset, per path, so a render the
    /// server never indexes stops being polled.
    private var attempts: [String: Int] = [:]
    private static let maximumAttempts = 8

    /// - Parameters:
    ///   - sourceRoots: the library's source folders, asked before each write.
    ///   - dataFolders: the app's own folders the edits root may not be in.
    ///   - syncMirror: refreshes the Immich mirror (a delta sync), so a
    ///     scanned render shows up as an asset. Failures are its own.
    ///   - holdVolume: called with an original's URL before it is read, and
    ///     returns the release to call after: the app's claim on the
    ///     volume's link, so a publish read competes fairly with scanning.
    ///     Nil reads without one.
    public init(
        library: LibraryDatabase,
        client: ImmichClient,
        accountID: String,
        sourceRoots: @escaping @Sendable () async -> [URL],
        dataFolders: [URL] = [],
        syncMirror: @escaping @Sendable () async -> Void,
        holdVolume: VolumeHold? = nil,
        luts: (any LUTResolving)? = nil,
        pinLUTs: (@Sendable (EditRecipe) async -> (any LUTResolving)?)? = nil,
        now: @escaping @Sendable () -> Date = { Date() },
        sleep: @escaping @Sendable (Duration) async -> Void = { try? await Task.sleep(for: $0) },
        backoff: [Duration] = [.seconds(2), .seconds(5), .seconds(10), .seconds(20), .seconds(30)]
    ) {
        self.library = library
        self.client = client
        self.accountID = accountID
        self.sourceRoots = sourceRoots
        self.dataFolders = dataFolders
        self.syncMirror = syncMirror
        self.holdVolume = holdVolume
        self.renderEngine = DevelopEngine(luts: luts)
        self.pinLUTs = pinLUTs
        self.now = now
        self.sleep = sleep
        self.backoff = backoff
    }

    // MARK: - Control

    public func configure(_ config: Config) {
        self.config = config
    }

    /// Status changes, starting with the current one.
    public func statusUpdates() -> AsyncStream<Status> {
        AsyncStream { continuation in
            continuation.yield(status)
            self.continuation = continuation
        }
    }

    /// The user left the photo: its pending render need not wait out the rest.
    public func noteIdle(_ id: AssetID) {
        forced.insert(id)
    }

    /// "Publish Now": everything pending skips the rest period.
    public func publishNow() {
        forceAll = true
    }

    /// Runs `tick` every `interval` while the publisher is started.
    public func start(interval: Duration = .seconds(5)) {
        guard runner == nil else { return }
        runner = Task { [weak self] in
            while !Task.isCancelled {
                await self?.tick()
                try? await Task.sleep(for: interval)
            }
        }
    }

    public func stop() {
        runner?.cancel()
        runner = nil
    }

    /// Deletes every render the ledger lists, and the rows. The one
    /// deliberate bulk removal. Returns how many files were removed.
    @discardableResult
    public func removeAllPublished() async throws -> Int {
        var removed = 0
        for row in try await library.publishedRenders(accountID: accountID) {
            if FileManager.default.fileExists(atPath: row.path) {
                try FileManager.default.removeItem(atPath: row.path)
                removed += 1
            }
            try await library.removePublishedRender(atPath: row.path)
        }
        await refreshStatus(candidates: nil)
        return removed
    }

    public func publishedCount() async -> Int {
        (try? await library.publishedRenders(accountID: accountID).count) ?? 0
    }

    // MARK: - One pass

    /// Whether publishing may write now: switched on, not paused, with an
    /// edits root that passes the guard.
    private func activeRoot() async -> URL? {
        guard config.isEnabled, !config.isPaused, let root = config.editsRoot else { return nil }
        let sources = await sourceRoots()
        guard ImmichPublishGuard.validate(editsRoot: root, sourceRoots: sources, dataFolders: dataFolders) == nil
        else {
            status.lastError = "The edits folder is not usable; publishing is off."
            return nil
        }
        return root
    }

    /// Reconciles the edited versions with the ledger, publishes the ones
    /// that have rested, deletes renders of reset edits, and settles the
    /// server side (asset lookup and stacking).
    public func tick() async {
        guard !isTicking else { return }
        isTicking = true
        defer { isTicking = false }

        guard let root = await activeRoot() else {
            // Off or paused: report, but never write or delete.
            await refreshStatus(candidates: nil)
            return
        }
        guard let candidates = try? await library.publishCandidates(accountID: accountID),
              let ledger = try? await library.publishedRenders(accountID: accountID) else { return }

        let byVersion = Dictionary(ledger.map { ($0.assetIDOfVersion, $0) }, uniquingKeysWith: { first, _ in first })
        let current = Set(candidates.map(\.version))

        // Edits reset to identity: remove our render (and only ours). A
        // photo that left the library keeps its render: that was not an edit.
        let stale = ledger.filter { !current.contains($0.assetIDOfVersion) }
        if !stale.isEmpty {
            let present = (try? await library.versionsPresent(stale.map(\.assetIDOfVersion))) ?? []
            for row in stale where present.contains(row.assetIDOfVersion) {
                await remove(row)
            }
        }

        // Publish what is due, one at a time (a RAW decode holds gigabytes).
        let sources = await sourceRoots()
        for candidate in candidates {
            if Task.isCancelled { break }
            guard config.isEnabled, !config.isPaused else { break }
            guard candidate.immichAssetID != nil, !candidate.isMissing, candidate.kind != "video" else { continue }
            if byVersion[candidate.version]?.recipeHash == candidate.recipeHash { continue }
            guard isDue(candidate) else { continue }
            await publish(candidate, existing: byVersion[candidate.version], root: root, ledger: ledger, sources: sources)
        }
        forceAll = false
        forced = forced.filter { id in candidates.contains { $0.version == id } }

        await settleServerSide(candidates: candidates)
        await refreshStatus(candidates: candidates)
    }

    private func isDue(_ candidate: PublishCandidate) -> Bool {
        if forceAll || forced.contains(candidate.version) { return true }
        return now().timeIntervalSince(candidate.editedAt) >= config.restSeconds
    }

    // MARK: Publishing one version

    private func publish(_ candidate: PublishCandidate, existing: PublishedRenderRecord?, root: URL,
                         ledger: [PublishedRenderRecord], sources: [URL]) async {
        let ext = config.format.fileExtension
        // A path another version's render owns gets the original's
        // extension in its stem, so two files of one name stay two renders.
        var suffix = ""
        var destination = ImmichPublishGuard.renderURL(editsRoot: root, candidate: candidate, fileExtension: ext)
        if let url = destination,
           ledger.contains(where: { $0.path == url.path && $0.assetIDOfVersion != candidate.version }) {
            let original = (candidate.relativePath as NSString).pathExtension.lowercased()
            suffix = original.isEmpty ? "" : "-\(original)"
            destination = ImmichPublishGuard.renderURL(editsRoot: root, candidate: candidate, fileExtension: ext, stemSuffix: suffix)
        }
        guard let destination else {
            status.lastError = "Can't place a render for \((candidate.relativePath as NSString).lastPathComponent)."
            return
        }
        guard ImmichPublishGuard.mayWrite(destination, editsRoot: root, sourceRoots: sources) else {
            status.lastError = "A render's path was outside the edits folder; nothing was written."
            return
        }

        // The ledger decides what may be replaced. A file that is there and
        // not ours is never touched.
        let owned = existing?.path == destination.path
        let onDisk = FileManager.default.fileExists(atPath: destination.path)
        if onDisk, !owned {
            let known = (try? await library.publishedRender(atPath: destination.path)) != nil
            status.lastError = known
                ? "\(destination.lastPathComponent) belongs to another photo's render."
                : "\(destination.lastPathComponent) already exists and wasn't published by Mirume; left alone."
            return
        }

        status.isWorking = true
        status.currentName = destination.lastPathComponent
        defer {
            status.isWorking = false
            status.currentName = nil
        }

        do {
            guard let recipe = try await library.recipe(for: candidate.version), !recipe.isIdentity else { return }
            let original = URL(fileURLWithPath: candidate.originalPath)
            let options = ExportOptions(
                format: config.format == .heic ? .heif8(quality: 0.9) : .jpeg(quality: 0.92),
                size: .original,
                colorSpace: config.format == .heic ? .displayP3 : .sRGB,
                metadata: .all)
            let isRAW = candidate.kind == "raw"
            var engine = renderEngine
            if let pinLUTs {
                guard let pinned = await pinLUTs(recipe) else {
                    status.lastError = "Couldn't publish \(destination.lastPathComponent): one of its looks could not be loaded."
                    return
                }
                engine = DevelopEngine(luts: pinned)
            }
            // The read (a RAW is read whole, then decoded) happens under the
            // hold, and the hold is let go however it ends.
            let release = await holdVolume?(original)
            let data: Data
            do {
                data = try await Self.render(original: original, isRAW: isRAW, recipe: recipe, options: options,
                                              engine: engine)
            } catch {
                await release?()
                throw error
            }
            await release?()

            try PublishedFileWriter.write(data, to: destination, replacingOurOwn: owned && onDisk)

            // The same version's render at another path (its folder moved):
            // ours by the ledger, so it goes.
            if let old = existing, old.path != destination.path, FileManager.default.fileExists(atPath: old.path) {
                try? FileManager.default.removeItem(atPath: old.path)
            }
            var row = PublishedRenderRecord(
                path: destination.path, accountID: accountID, fileID: candidate.version.fileID,
                copyID: candidate.version.copyID, recipeHash: recipe.contentHash,
                format: ext, writtenAt: now())
            if let old = existing, old.path == destination.path {
                // The same file, re-rendered: the server's asset and the
                // stack survive an overwrite in place.
                row.assetID = old.assetID
                row.stackID = old.stackID
                row.stackState = old.stackState
            }
            try await library.upsertPublishedRender(row)
            attempts[destination.path] = nil
            status.lastError = nil
            if let libraryID = config.libraryID { await requestScan(libraryID) }
        } catch is CancellationError {
            return
        } catch {
            status.lastError = "Couldn't publish \(destination.lastPathComponent): \(error)"
        }
    }

    @concurrent
    private static func render(original: URL, isRAW: Bool, recipe: EditRecipe, options: ExportOptions,
                               engine: DevelopEngine) async throws -> Data {
        let source: DevelopSource
        if isRAW {
            let data = try Data(contentsOf: original)
            source = try DevelopSource(rawData: data, identifierHint: original.pathExtension)
        } else {
            source = try DevelopSource(stillURL: original)
        }
        return try ExportRenderer.render(source: source, recipe: recipe, options: options,
                                         metadataFrom: original, engine: engine).data
    }

    private func requestScan(_ libraryID: String) async {
        do {
            try await client.scanLibrary(id: libraryID)
        } catch ImmichError.forbidden {
            status.lastError = "This API key can't start a scan; Immich will find the renders on its own schedule."
        } catch {
            // The server's own periodic scan still finds the file.
        }
    }

    // MARK: Removing

    /// Removes a render the ledger lists. The ledger is checked by the
    /// caller's rows and again here against the file's name.
    private func remove(_ row: PublishedRenderRecord) async {
        let url = URL(fileURLWithPath: row.path)
        guard url.lastPathComponent.contains("__edit") else {
            // A ledger row that doesn't look like a render isn't deleted.
            try? await library.removePublishedRender(atPath: row.path)
            return
        }
        do {
            if FileManager.default.fileExists(atPath: row.path) {
                try FileManager.default.removeItem(at: url)
            }
            try await library.removePublishedRender(atPath: row.path)
            attempts[row.path] = nil
        } catch {
            status.lastError = "Couldn't remove \(url.lastPathComponent): \(error)"
        }
    }

    // MARK: The server side

    /// Finds the asset Immich made for each new render and stacks it over
    /// its original. Bounded: it gives up on a render the server never
    /// indexes until the next edit.
    private func settleServerSide(candidates: [PublishCandidate]) async {
        guard var rows = try? await library.publishedRenders(accountID: accountID) else { return }
        let originals = Dictionary(candidates.map { ($0.version, $0.immichAssetID) }, uniquingKeysWith: { a, _ in a })

        func unsettled(_ row: PublishedRenderRecord) -> Bool {
            row.stackState == .pending && (attempts[row.path] ?? 0) < Self.maximumAttempts
        }
        var round = 0
        while rows.contains(where: unsettled) {
            if round > 0 {
                guard round <= backoff.count else { break }
                await sleep(backoff[round - 1])
                guard !Task.isCancelled else { return }
            }
            if round > 0 || rows.contains(where: { $0.assetID == nil && unsettled($0) }) { await syncMirror() }
            for row in rows where unsettled(row) {
                await settle(row, originalAsset: originals[row.assetIDOfVersion] ?? nil)
            }
            guard let updated = try? await library.publishedRenders(accountID: accountID) else { break }
            rows = updated
            round += 1
        }
        // Whatever is still unsettled counts one attempt for this pass.
        for row in rows where row.stackState == .pending { attempts[row.path, default: 0] += 1 }
    }

    private func settle(_ row: PublishedRenderRecord, originalAsset: String?) async {
        var row = row
        if row.assetID == nil {
            // The mirror stores the mapped path as the server reported it;
            // ours may be spelled with another symlink prefix.
            let url = URL(fileURLWithPath: row.path)
            var spellings: [String] = []
            // `realpath` keeps /private (what a mount is spelled when a
            // server path was mapped through the real location);
            // `resolvingSymlinksInPath` strips it.
            let real = realpath(row.path, nil).map { pointer -> String in
                defer { free(pointer) }
                return ImmichPaths.normalize(String(cString: pointer))
            }
            for spelling in [ImmichPaths.normalize(row.path), ImmichPaths.key(for: url),
                             ImmichPaths.key(for: url.resolvingSymlinksInPath()), real ?? ""]
            where !spelling.isEmpty && !spellings.contains(spelling) {
                spellings.append(spelling)
            }
            for spelling in spellings {
                if let found = try? await library.immichAssetID(atLocalPath: spelling, accountID: accountID) {
                    row.assetID = found
                    break
                }
            }
            if row.assetID != nil { try? await library.upsertPublishedRender(row) }
        }
        guard let renderAsset = row.assetID, let original = originalAsset else { return }
        if row.stackID != nil {
            row.stackState = .stacked
            try? await library.upsertPublishedRender(row)
            return
        }
        do {
            let stack = try await client.createStack(assetIDs: [renderAsset, original])
            row.stackID = stack.id
            row.stackState = .stacked
            row.lastError = nil
        } catch ImmichError.server(let code, let body) where (400..<500).contains(code) {
            // The original is in a stack that isn't ours: not touched.
            row.stackState = .notStacked
            row.lastError = "Not stacked: \(body.prefix(120))"
        } catch ImmichError.notFound {
            return
        } catch {
            row.lastError = "Stacking failed: \(error)"
            status.lastError = row.lastError
        }
        try? await library.upsertPublishedRender(row)
    }

    // MARK: Status

    private func refreshStatus(candidates: [PublishCandidate]?) async {
        let rows = (try? await library.publishedRenders(accountID: accountID)) ?? []
        let cands: [PublishCandidate]
        if let candidates {
            cands = candidates
        } else {
            cands = (try? await library.publishCandidates(accountID: accountID)) ?? []
        }
        let hashes = Dictionary(rows.map { ($0.assetIDOfVersion, $0.recipeHash) }, uniquingKeysWith: { a, _ in a })
        var next = status
        next.published = cands.filter { hashes[$0.version] == $0.recipeHash }.count
        next.pending = cands.filter {
            $0.immichAssetID != nil && !$0.isMissing && $0.kind != "video" && hashes[$0.version] != $0.recipeHash
        }.count
        next.notStacked = rows.filter { $0.stackState == .notStacked }.count
        status = next
    }
}

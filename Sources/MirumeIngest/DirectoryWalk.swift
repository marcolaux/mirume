import Foundation
import MirumeCore

/// A non-fatal problem hit while scanning. Enumeration never stops for one of
/// these — a single unreadable folder must not cost the user the other 9,000
/// files — but they are surfaced rather than swallowed.
public struct ScanIssue: Sendable, Hashable {
    public enum Kind: String, Sendable, Hashable {
        case directoryUnreadable
        case rootUnreachable
        /// The user dropped a bundle (`.photoslibrary`, `.app`, `.fcpbundle`).
        /// We do not descend into packages, so this would otherwise show up as a
        /// folder that silently contains nothing.
        case rootIsPackage
        /// The volume rejected the prefetch key array; retried with none.
        case keySetRejected
        case depthLimitReached
        /// A file the user dropped by name that we cannot show. Only ever
        /// raised for an explicit drop: an unsupported file *found* during a
        /// walk is counted and forgotten, but one the user dragged in by hand
        /// has to explain its absence from the grid.
        case droppedFileUnsupported
        /// A file the walk found but whose identity could not be established —
        /// the read for its content hash failed. It is not in the library and
        /// not in the grid, and the folder it sits in cannot be reconciled
        /// until it is.
        case fileUnidentified
        /// A dropped folder that sits inside another dropped folder. Nothing
        /// is lost — its files arrive through the outer one — so it is a
        /// notice, not a skip.
        case rootAlreadyCovered
        /// The file is in the library, but Pass B could not read its capture
        /// date or camera metadata. It sorts by modification date until a
        /// later scan succeeds.
        case metadataUnreadable
    }

    /// What an issue cost the user, which is what a status line counts by.
    public enum Severity: Sendable, Hashable, CaseIterable {
        /// Something on disk is not in the grid.
        case skipped
        /// It is in the grid, but with less than it should have.
        case incomplete
        /// Nothing was lost; worth knowing, not worth a warning triangle.
        case notice
    }

    public var kind: Kind
    public var path: String
    public var message: String

    public init(kind: Kind, path: String, message: String) {
        self.kind = kind
        self.path = path
        self.message = message
    }

    public var severity: Severity {
        switch kind {
        case .directoryUnreadable, .rootUnreachable, .rootIsPackage,
             .droppedFileUnsupported, .fileUnidentified, .depthLimitReached:
            .skipped
        case .metadataUnreadable:
            .incomplete
        case .keySetRejected, .rootAlreadyCovered:
            .notice
        }
    }
}

/// How to read a directory tree.
///
/// Two strategies exist because the plan's assumption needs testing.
/// `FileManager.enumerator` does give one bulk query per directory, but it
/// visits directories strictly one at a time — so on a NAS a 500-directory tree
/// pays 500 serialized round trips no matter how well the keys are prefetched.
/// The parallel walker keeps the same bulk-per-directory read and overlaps
/// directories up to the volume's latency budget. Which one wins, and by how
/// much, is exactly what `scanbench` is for.
public enum WalkStrategy: String, Sendable, CaseIterable {
    /// `FileManager.enumerator`, the plan's literal approach. One directory at a
    /// time, recursion handled by Foundation.
    case serialEnumerator
    /// Bounded fan-out over `contentsOfDirectory`. Same bulk read per directory,
    /// but up to `concurrency` directories in flight.
    case parallelDirectories
}

public struct WalkOptions: Sendable {
    public var keySet: ResourceKeySet
    public var strategy: WalkStrategy
    /// Files per emitted batch. 256 keeps UI coalescing cheap without making the
    /// first batch feel late.
    public var batchSize: Int
    /// Directories in flight, parallel strategy only. Comes from the volume's
    /// latency-bound budget.
    public var concurrency: Int
    public var skipsHiddenFiles: Bool
    public var skipsPackageDescendants: Bool
    /// Directory symlinks are not followed. A read-only scanner has nothing to
    /// gain from them and a symlink cycle would walk forever.
    public var followsDirectorySymlinks: Bool
    public var maxDepth: Int
    /// When false, `.unsupported` files are counted but not emitted. Companions
    /// are always emitted — log detection and the XMP reader need them.
    public var emitsUnsupportedFiles: Bool
    /// Entry names to scan directly inside the root, or nil to walk the tree.
    ///
    /// Set only for a drop of individual files (see `DroppedRoot.selection`).
    /// The strategy is ignored when it is present: there is no tree to walk.
    public var selection: Set<String>?
    /// Folders the walk never enters, as absolute paths. A root equal to or
    /// inside one yields nothing. For folders that are ours to write into
    /// and never source media (the Immich edits root): see `FolderExclusion`.
    public var excludedFolders: [String] = []
    /// More of them, already normalised by `FolderExclusion.normalize`: the
    /// export folders inside sources, which can number in the hundreds.
    /// Normalising resolves symlinks — round trips on a NAS — so the caller
    /// does it once instead of every walk doing it for every folder.
    public var excludedFolderKeys: Set<String> = []

    public init(
        keySet: ResourceKeySet = .baseline,
        strategy: WalkStrategy = .parallelDirectories,
        batchSize: Int = 256,
        concurrency: Int = 16,
        skipsHiddenFiles: Bool = true,
        skipsPackageDescendants: Bool = true,
        followsDirectorySymlinks: Bool = false,
        maxDepth: Int = 64,
        emitsUnsupportedFiles: Bool = false,
        selection: Set<String>? = nil,
        excludedFolders: [String] = [],
        excludedFolderKeys: Set<String> = []
    ) {
        self.keySet = keySet
        self.strategy = strategy
        self.batchSize = batchSize
        self.concurrency = concurrency
        self.skipsHiddenFiles = skipsHiddenFiles
        self.skipsPackageDescendants = skipsPackageDescendants
        self.followsDirectorySymlinks = followsDirectorySymlinks
        self.maxDepth = maxDepth
        self.emitsUnsupportedFiles = emitsUnsupportedFiles
        self.selection = selection
        self.excludedFolders = excludedFolders
        self.excludedFolderKeys = excludedFolderKeys
    }
}

public struct WalkStats: Sendable, Hashable {
    public var directoriesVisited = 0
    public var entriesSeen = 0
    public var filesEmitted = 0
    public var packagesSkipped = 0
    public var symlinkedDirectoriesSkipped = 0
    /// Folders left unentered because they are excluded (never source media).
    public var excludedFoldersSkipped = 0
    public var totalBytes: Int64 = 0
    public var issues: [ScanIssue] = []
    /// Files whose kind was `.unsupported` — a sanity check on the extension
    /// sets. A big number here means we are dropping media we should classify.
    public var unsupportedSeen = 0
    public var companionsSeen = 0
    /// Entries the serial enumerator handed back that could not be placed under
    /// the root. Should always be zero; a non-zero value means relative paths
    /// are being derived wrongly and the tree structure is corrupt.
    public var unplaceableEntries = 0
    /// The walk looked only at named entries — a drop of individual files.
    ///
    /// It says nothing about the rest of the root, so what it did *not* observe
    /// is not evidence of anything. A caller that reconciles a root against a
    /// walk must skip it: dropping one clip back into a folder already in the
    /// library would otherwise mark every other file in it missing.
    public var scannedSelectionOnly = false

    public init() {}

    mutating func merge(_ other: WalkStats) {
        directoriesVisited += other.directoriesVisited
        entriesSeen += other.entriesSeen
        filesEmitted += other.filesEmitted
        packagesSkipped += other.packagesSkipped
        symlinkedDirectoriesSkipped += other.symlinkedDirectoriesSkipped
        excludedFoldersSkipped += other.excludedFoldersSkipped
        totalBytes += other.totalBytes
        unsupportedSeen += other.unsupportedSeen
        companionsSeen += other.companionsSeen
        unplaceableEntries += other.unplaceableEntries
        scannedSelectionOnly = scannedSelectionOnly || other.scannedSelectionOnly
        issues.append(contentsOf: other.issues)
    }
}

/// Walks one dropped root and emits `ObservedFile` batches.
///
/// Strictly read-only: it opens no file, writes nothing, and touches no
/// timestamp. The only syscalls involved are directory reads and attribute
/// fetches (invariant 1).
public struct DirectoryWalk: Sendable {
    public let root: URL
    public let rootID: RootID
    public let volumeID: VolumeID
    public let options: WalkOptions
    /// The volume's work queue. Every directory read is admitted through it, so
    /// five folders dropped from one NAS share one budget instead of each
    /// claiming a full one — the difference between 16 requests in flight and
    /// 80, which on an SMB session is the difference between fast and unusable.
    /// Nil runs unthrottled, which is only appropriate in tests.
    private let admission: (any WorkAdmitting)?

    private let rootPathCandidates: [String]
    /// `options.excludedFolders`, normalised, and the root's own normalised
    /// path to join entries onto. Empty when nothing is excluded.
    private let excluded: Set<String>
    private let normalizedRoot: String
    /// Precomputed once. These are touched once per *file*, so building the set
    /// on demand made enumeration timings track key-set construction cost rather
    /// than the syscall cost the whole exercise is trying to measure.
    private let prefetchKeys: [URLResourceKey]?
    private let fetchKeys: Set<URLResourceKey>

    public init(
        root: URL,
        rootID: RootID,
        volumeID: VolumeID,
        options: WalkOptions,
        admission: (any WorkAdmitting)? = nil
    ) {
        self.root = root
        self.rootID = rootID
        self.volumeID = volumeID
        self.options = options
        self.admission = admission
        self.rootPathCandidates = ObservedFileBuilder.rootPathCandidates(for: root)
        let excluded = Set(options.excludedFolders.map { FolderExclusion.normalize($0) })
            .union(options.excludedFolderKeys)
        self.excluded = excluded
        self.normalizedRoot = excluded.isEmpty ? "" : FolderExclusion.normalize(root.path)

        if let keys = options.keySet.keysOrNil {
            // Even the most minimal set has to be able to tell a file from a
            // directory, so these three are always present.
            var set = Set(keys)
            set.formUnion([.isRegularFileKey, .isDirectoryKey, .nameKey])
            self.prefetchKeys = Array(set)
            self.fetchKeys = set
        } else {
            self.prefetchKeys = nil
            self.fetchKeys = Self.fallbackFetchKeys
        }
    }

    public typealias BatchSink = @Sendable ([ObservedFile]) async -> Void

    /// Whether an entry (by its path relative to the root) is an excluded folder.
    private func isExcluded(relativePath: String) -> Bool {
        guard !excluded.isEmpty else { return false }
        return excluded.contains(FolderExclusion.normalize(normalizedRoot + "/" + relativePath, resolving: false))
    }

    public func run(sink: @escaping BatchSink) async -> WalkStats {
        if FolderExclusion.contains(normalizedRoot, in: excluded) {
            var stats = WalkStats()
            stats.excludedFoldersSkipped += 1
            stats.issues.append(ScanIssue(
                kind: .rootAlreadyCovered, path: root.path,
                message: "inside a folder Mirume writes renders or exports into, which is never scanned"
            ))
            return stats
        }
        if let selection = options.selection {
            return await runSelection(selection, sink: sink)
        }
        switch options.strategy {
        case .serialEnumerator: return await runSerial(sink: sink)
        case .parallelDirectories: return await runParallel(sink: sink)
        }
    }

    // MARK: - Shared helpers

    private var enumerationOptions: FileManager.DirectoryEnumerationOptions {
        var opts: FileManager.DirectoryEnumerationOptions = []
        if options.skipsHiddenFiles { opts.insert(.skipsHiddenFiles) }
        if options.skipsPackageDescendants { opts.insert(.skipsPackageDescendants) }
        return opts
    }

    /// In nil-keys mode nothing was prefetched, so size and dates need their own
    /// fetch per file. This is the degraded SMB fallback and it is slow by
    /// construction — but a slow scan beats an enumeration that fails outright.
    private static let fallbackFetchKeys: Set<URLResourceKey> = [
        .isRegularFileKey, .isDirectoryKey, .isSymbolicLinkKey, .nameKey,
        .fileSizeKey, .contentModificationDateKey, .creationDateKey,
    ]

    private func values(for url: URL) -> URLResourceValues? {
        try? url.resourceValues(forKeys: fetchKeys)
    }

    /// Decide what to do with one directory entry. Returns the file to emit, or
    /// nil when the entry is a directory, a skip, or filtered out.
    private func classify(
        url: URL,
        relativePath: String,
        values: URLResourceValues?,
        stats: inout WalkStats
    ) -> ObservedFile? {
        stats.entriesSeen += 1
        guard values?.isRegularFile == true else { return nil }

        let file = ObservedFileBuilder.make(
            url: url, relativePath: relativePath, rootID: rootID,
            volumeID: volumeID, values: values
        )
        switch file.kind {
        case .unsupported:
            stats.unsupportedSeen += 1
            guard options.emitsUnsupportedFiles else { return nil }
        case .companion:
            // Always emitted. Tier 1 log detection needs the Sony XDROOT XML and
            // the ratings reader needs the `.xmp` beside the RAW; both are found
            // here or not at all.
            stats.companionsSeen += 1
        default:
            break
        }
        stats.filesEmitted += 1
        stats.totalBytes += file.size
        return file
    }

    // MARK: - Selected files

    /// The dropped-files case: the root is the folder, but only the named
    /// entries inside it were dropped.
    ///
    /// Statted by name rather than listed and filtered, because the names are
    /// already exact — three clips dragged out of a 4,000-file card should cost
    /// three attribute fetches, not an enumeration of the card. Never recursive:
    /// anything the user dropped that *is* a folder arrives here as a root of
    /// its own, never as a name in a selection.
    private func runSelection(_ names: Set<String>, sink: @escaping BatchSink) async -> WalkStats {
        let ordered = names.sorted()
        let result: DirectoryResult
        if let admission {
            // One ticket for the whole selection rather than one per file: the
            // reads are sequential anyway, and a drop of 500 clips must not
            // enter the volume's queue 500 times ahead of a folder scan.
            result = (try? await admission.run(.latencyBound, priority: .enumeration, ticket: nil) {
                readSelection(ordered)
            }) ?? DirectoryResult()
        } else {
            result = readSelection(ordered)
        }

        var batch: [ObservedFile] = []
        batch.reserveCapacity(min(result.files.count, options.batchSize))
        for file in result.files {
            batch.append(file)
            if batch.count >= options.batchSize {
                await sink(batch)
                batch.removeAll(keepingCapacity: true)
            }
        }
        if !batch.isEmpty { await sink(batch) }
        return result.stats
    }

    private func readSelection(_ names: [String]) -> DirectoryResult {
        var result = DirectoryResult()
        result.stats.scannedSelectionOnly = true
        for name in names {
            if Task.isCancelled { break }
            let url = root.appending(path: name, directoryHint: .notDirectory)
            let entryValues = values(for: url)
            guard entryValues?.isRegularFile == true else {
                result.stats.entriesSeen += 1
                result.stats.issues.append(ScanIssue(
                    kind: .rootUnreachable, path: url.path,
                    message: "dropped file could not be read"
                ))
                continue
            }
            // Exact by construction, as in the parallel walker: the name the
            // user dropped is the path relative to the folder holding it.
            guard let file = classify(
                url: url, relativePath: name, values: entryValues, stats: &result.stats
            ) else {
                result.stats.issues.append(ScanIssue(
                    kind: .droppedFileUnsupported, path: url.path,
                    message: "not an image or video Mirume can show"
                ))
                continue
            }
            result.files.append(file)
        }
        return result
    }

    // MARK: - Serial strategy

    private func runSerial(sink: @escaping BatchSink) async -> WalkStats {
        var stats = WalkStats()
        var options = self.enumerationOptions
        options.insert(.producesRelativePathURLs)

        let manager = FileManager()
        var keys = prefetchKeys
        var enumerator = manager.enumerator(
            at: root, includingPropertiesForKeys: keys, options: options,
            errorHandler: { _, _ in true }  // never stop for one bad directory
        )

        // Some SMB servers reject an enumeration outright when handed a key
        // array they cannot satisfy. Asking for nothing always works.
        if enumerator == nil, keys != nil {
            stats.issues.append(ScanIssue(
                kind: .keySetRejected, path: root.path,
                message: "enumeration failed with a key array; retried with nil keys"
            ))
            keys = nil
            enumerator = manager.enumerator(
                at: root, includingPropertiesForKeys: nil, options: options,
                errorHandler: { _, _ in true }
            )
        }

        guard let enumerator else {
            stats.issues.append(ScanIssue(
                kind: .rootUnreachable, path: root.path, message: "could not enumerate"
            ))
            return stats
        }

        var batch: [ObservedFile] = []
        batch.reserveCapacity(self.options.batchSize)

        // `for ... in enumerator` is unavailable from an async context (its
        // iterator blocks); pulling one object at a time is the same walk.
        while let url = enumerator.nextObject() as? URL {
            if Task.isCancelled { break }
            let resourceValues = values(for: url)
            if resourceValues?.isDirectory == true { stats.directoriesVisited += 1 }
            guard let relative = ObservedFileBuilder.relativePath(
                of: url, rootPathCandidates: rootPathCandidates
            ) else {
                stats.unplaceableEntries += 1
                continue
            }
            if resourceValues?.isDirectory == true, isExcluded(relativePath: relative) {
                enumerator.skipDescendants()
                stats.excludedFoldersSkipped += 1
                continue
            }
            guard let file = classify(url: url, relativePath: relative, values: resourceValues, stats: &stats) else { continue }
            batch.append(file)
            if batch.count >= self.options.batchSize {
                await sink(batch)
                batch.removeAll(keepingCapacity: true)
            }
        }
        if !batch.isEmpty { await sink(batch) }
        return stats
    }

    // MARK: - Parallel strategy

    private struct DirectoryResult: Sendable {
        var files: [ObservedFile] = []
        var subdirectories: [(url: URL, depth: Int, relativePath: String)] = []
        var stats = WalkStats()
    }

    private func runParallel(sink: @escaping BatchSink) async -> WalkStats {
        var stats = WalkStats()

        if options.skipsPackageDescendants, isPackage(root) {
            stats.issues.append(ScanIssue(
                kind: .rootIsPackage, path: root.path,
                message: "dropped item is a package, not a folder — not descended into"
            ))
            return stats
        }

        // Breadth-first with an index cursor: O(1) dequeue, and it fills the
        // shallow levels first so the grid shows a spread of the tree early
        // rather than one deep branch.
        var pending: [(url: URL, depth: Int, relativePath: String)] = [(root, 0, "")]
        var cursor = 0
        var active = 0
        var batch: [ObservedFile] = []
        batch.reserveCapacity(options.batchSize)

        await withTaskGroup(of: DirectoryResult.self) { group in
            while true {
                while active < max(1, options.concurrency), cursor < pending.count {
                    let next = pending[cursor]
                    cursor += 1
                    active += 1
                    group.addTask { await readDirectoryAdmitted(at: next.url, depth: next.depth, relativePath: next.relativePath) }
                }
                guard active > 0, let result = await group.next() else { break }
                active -= 1
                stats.merge(result.stats)
                pending.append(contentsOf: result.subdirectories)
                batch.append(contentsOf: result.files)
                while batch.count >= options.batchSize {
                    let chunk = Array(batch.prefix(options.batchSize))
                    batch.removeFirst(options.batchSize)
                    await sink(chunk)
                }
                if Task.isCancelled {
                    group.cancelAll()
                    break
                }
            }
        }
        if !batch.isEmpty { await sink(batch) }
        return stats
    }

    /// A directory read, taken through the volume's budget when there is one.
    private func readDirectoryAdmitted(at url: URL, depth: Int, relativePath: String) async -> DirectoryResult {
        guard let admission else {
            return readDirectory(at: url, depth: depth, relativePath: relativePath)
        }
        do {
            return try await admission.runBlocking(.latencyBound, priority: .enumeration, ticket: nil) {
                readDirectory(at: url, depth: depth, relativePath: relativePath)
            }
        } catch {
            // The only error admission raises is cancellation, and the caller
            // is already checking for that.
            return DirectoryResult()
        }
    }

    /// One bulk directory read. Blocking, but short — a single round trip — and
    /// the caller bounds how many run at once.
    private func readDirectory(at url: URL, depth: Int, relativePath: String) -> DirectoryResult {
        var result = DirectoryResult()
        result.stats.directoriesVisited = 1

        let manager = FileManager()
        var keys = prefetchKeys
        var entries: [URL]
        do {
            entries = try manager.contentsOfDirectory(
                at: url, includingPropertiesForKeys: keys, options: enumerationOptions
            )
        } catch {
            // Retry once with no keys: the SMB fallback from the plan.
            if keys != nil, let retry = try? manager.contentsOfDirectory(
                at: url, includingPropertiesForKeys: nil, options: enumerationOptions
            ) {
                result.stats.issues.append(ScanIssue(
                    kind: .keySetRejected, path: url.path,
                    message: "directory read failed with a key array; retried with nil keys"
                ))
                keys = nil
                entries = retry
            } else {
                result.stats.issues.append(ScanIssue(
                    kind: .directoryUnreadable, path: url.path,
                    message: error.localizedDescription
                ))
                return result
            }
        }

        for entry in entries {
            let entryValues = values(for: entry)
            // Exact by construction: the parent's relative path plus this
            // entry's name. No prefix stripping, so no way for a `/private`
            // style path rewrite to silently detach a subtree from its root.
            let name = entryValues?.name ?? entry.lastPathComponent
            let entryRelativePath = relativePath.isEmpty ? name : relativePath + "/" + name
            // Checked before the directory test, because a symlink answers
            // `isDirectory == false` even when it points at one — so the
            // directory branch never saw a symlink, the counter stayed at zero
            // forever, and the link fell through to `classify`, which dropped
            // it as not a regular file. Same policy (never followed), now
            // counted.
            if !options.followsDirectorySymlinks, entryValues?.isSymbolicLink == true {
                result.stats.symlinkedDirectoriesSkipped += 1
                continue
            }
            if entryValues?.isDirectory == true {
                if isExcluded(relativePath: entryRelativePath) {
                    result.stats.excludedFoldersSkipped += 1
                    continue
                }
                if options.skipsPackageDescendants, isPackage(entry, cached: entryValues) {
                    result.stats.packagesSkipped += 1
                    continue
                }
                guard depth + 1 <= options.maxDepth else {
                    result.stats.issues.append(ScanIssue(
                        kind: .depthLimitReached, path: entry.path,
                        message: "stopped at depth \(options.maxDepth)"
                    ))
                    continue
                }
                result.stats.entriesSeen += 1
                result.subdirectories.append((entry, depth + 1, entryRelativePath))
                continue
            }
            if let file = classify(url: entry, relativePath: entryRelativePath, values: entryValues, stats: &result.stats) {
                result.files.append(file)
            }
        }
        return result
    }

    /// Package check, for directories only. `.isPackageKey` is not free, but
    /// there are orders of magnitude fewer directories than files, so paying it
    /// per directory is fine where paying it per file would not be.
    private func isPackage(_ url: URL, cached: URLResourceValues? = nil) -> Bool {
        if let cached, let isPackage = cached.isPackage { return isPackage }
        // A package is a directory with an extension Launch Services knows
        // (`.photoslibrary`, `.fcpbundle`). A bare-named folder — every
        // `DCIM`, `100CANON`, `Day 2` on a card — cannot be one, and asking
        // costs a round trip plus a Launch Services lookup per directory on
        // exactly the volume we are trying not to hammer.
        guard !url.pathExtension.isEmpty else { return false }
        return (try? url.resourceValues(forKeys: [.isPackageKey]))?.isPackage ?? false
    }
}

/// Folders a scan must never enter: the places Mirume writes into — the
/// renders for Immich, and the export folders inside sources. Compared as
/// normalised paths (symlinks resolved, NFC,
/// case-folded, no trailing slash), so how the folder was spelled does not
/// matter.
public enum FolderExclusion {
    public static func normalize(_ path: String, resolving: Bool = true) -> String {
        var text = path
        if resolving { text = URL(fileURLWithPath: text).resolvingSymlinksInPath().standardizedFileURL.path }
        while text.count > 1, text.hasSuffix("/") { text.removeLast() }
        return text.precomposedStringWithCanonicalMapping.lowercased()
    }

    /// Whether `path` (normalised) is one of `folders` or inside one.
    public static func contains(_ path: String, in folders: Set<String>) -> Bool {
        guard !path.isEmpty, !folders.isEmpty else { return false }
        return folders.contains { path == $0 || path.hasPrefix($0 + "/") }
    }

    /// Whether `url` is, or is inside, one of the folders.
    public static func contains(_ url: URL, in folders: [String]) -> Bool {
        contains(normalize(url.path), in: Set(folders.map { normalize($0) }))
    }
}

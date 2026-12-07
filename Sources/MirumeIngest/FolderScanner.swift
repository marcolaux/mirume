import Foundation
import MirumeCore

/// A batch of files as Pass A found them.
///
/// Batched rather than streamed one at a time because Pass A can discover
/// thousands of files a second, and applying a UI snapshot or a database
/// transaction per file would spend the entire budget on bookkeeping.
public struct ScanBatch: Sendable {
    public let rootID: RootID
    public let volumeID: VolumeID
    public let files: [ObservedFile]

    public init(rootID: RootID, volumeID: VolumeID, files: [ObservedFile]) {
        self.rootID = rootID
        self.volumeID = volumeID
        self.files = files
    }
}

public enum ScanEvent: Sendable {
    case rootStarted(RootID, URL)
    case batch(ScanBatch)
    case rootFinished(RootID, WalkStats)
    /// Non-fatal. A folder we could not read, a package that was dropped
    /// directly, a key set the volume rejected.
    case issue(ScanIssue)
    case finished(ScanSummary)
}

public struct ScanSummary: Sendable {
    public var stats = WalkStats()
    public var rootsScanned = 0
    public var nestedRootsDiscarded = 0
    public var duplicateRootsDiscarded = 0
    public var unreachableRoots: [URL] = []
    public var seconds: Double = 0
}

/// Pass A: turn a drop into a stream of observed files, fast.
///
/// The drop handler returns immediately and this runs as a cancellable
/// background job. Nothing here opens a file — it is directory reads and
/// attribute fetches only, which is what lets a 10,000 file tree become a
/// correctly ordered grid in seconds rather than minutes (invariant 1 besides:
/// the scan is strictly read-only).
public struct FolderScanner: Sendable {
    public let scheduler: ScanScheduler
    /// Overrides for measurement and testing; production reads both from the
    /// volume's traits.
    public var strategyOverride: WalkStrategy?
    public var keySetOverride: ResourceKeySet?
    public var batchSize: Int
    /// Folders no walk enters (see `WalkOptions.excludedFolders`).
    public var excludedFolders: [String]
    /// The same, already normalised (see `WalkOptions.excludedFolderKeys`).
    public var excludedFolderKeys: Set<String> = []

    public init(
        scheduler: ScanScheduler = ScanScheduler(),
        strategyOverride: WalkStrategy? = nil,
        keySetOverride: ResourceKeySet? = nil,
        batchSize: Int = 256,
        excludedFolders: [String] = []
    ) {
        self.excludedFolders = excludedFolders
        self.scheduler = scheduler
        self.strategyOverride = strategyOverride
        self.keySetOverride = keySetOverride
        self.batchSize = batchSize
    }

    /// Scan the dropped URLs.
    ///
    /// Roots are reduced first — nested and duplicate drops collapse before any
    /// I/O — then walked concurrently. Concurrency across roots is *not* the sum
    /// of their individual budgets: every directory read is admitted through the
    /// volume's single queue, so five folders from one NAS behave like one
    /// scanner, while a local folder dropped alongside them runs at full local
    /// speed on its own queue.
    ///
    /// Walking roots concurrently rather than one after another is also what
    /// makes the grid fill evenly instead of leaving the last dropped folder
    /// empty until the end.
    public func scan(_ urls: [URL]) -> AsyncStream<ScanEvent> {
        scan(prepared: nil, urls: urls)
    }

    /// Scan exactly these files inside one folder, by their paths relative to
    /// it — `ab/cd/IMG_1.jpg` as well as `IMG_1.jpg`.
    ///
    /// For files someone else chose: the photos of another Immich user that
    /// the account can see, which live scattered through that user's folder
    /// among many it cannot. The folder becomes one source, and only the
    /// named files are ever touched.
    public func scan(selection names: Set<String>, in folder: URL) -> AsyncStream<ScanEvent> {
        let root = DroppedRoot(
            url: folder.standardizedFileURL, selection: names, volume: VolumeProbe.traits(for: folder)
        )
        return scan(prepared: [root], urls: [])
    }

    private func scan(prepared: [DroppedRoot]?, urls: [URL]) -> AsyncStream<ScanEvent> {
        AsyncStream(bufferingPolicy: .unbounded) { continuation in
            let task = Task {
                let clock = ContinuousClock()
                let start = clock.now
                var summary = ScanSummary()

                var reduction = RootDeduplicator.Result()
                if let prepared {
                    reduction.roots = prepared
                } else {
                    reduction = RootDeduplicator.reduce(urls)
                }
                summary.nestedRootsDiscarded = reduction.nested.count
                summary.duplicateRootsDiscarded = reduction.duplicates.count
                summary.unreachableRoots = reduction.unreachable

                for (discarded, container) in reduction.nested {
                    continuation.yield(.issue(ScanIssue(
                        kind: .rootAlreadyCovered, path: discarded.path,
                        message: "already covered by \(container.path) — not scanned twice"
                    )))
                }
                for url in reduction.unreachable {
                    continuation.yield(.issue(ScanIssue(
                        kind: .rootUnreachable, path: url.path,
                        message: "could not be reached"
                    )))
                }

                await withTaskGroup(of: WalkStats.self) { group in
                    for root in reduction.roots {
                        let traits = root.volume ?? VolumeTraits(
                            id: VolumeID(mountPoint: root.url),
                            mountPoint: root.url,
                            // Unknown volumes are assumed remote: throttling a
                            // local disk wastes some speed, flooding a NAS
                            // wastes the user's afternoon.
                            isLocal: false
                        )
                        let queue = await scheduler.queue(for: traits)
                        let options = WalkOptions(
                            keySet: keySetOverride ?? .forEnumeration(traits),
                            strategy: strategyOverride ?? .parallelDirectories,
                            batchSize: batchSize,
                            concurrency: traits.latencyBoundConcurrency,
                            selection: root.selection,
                            excludedFolders: excludedFolders,
                            excludedFolderKeys: excludedFolderKeys
                        )
                        group.addTask {
                            continuation.yield(.rootStarted(root.id, root.url))
                            let walk = DirectoryWalk(
                                root: root.url, rootID: root.id, volumeID: traits.id,
                                options: options, admission: queue
                            )
                            let stats = await walk.run { files in
                                continuation.yield(.batch(ScanBatch(
                                    rootID: root.id, volumeID: traits.id, files: files
                                )))
                            }
                            for issue in stats.issues { continuation.yield(.issue(issue)) }
                            continuation.yield(.rootFinished(root.id, stats))
                            return stats
                        }
                    }
                    for await stats in group {
                        summary.stats.merge(stats)
                        summary.rootsScanned += 1
                    }
                }

                let elapsed = start.duration(to: clock.now)
                summary.seconds = Double(elapsed.components.seconds)
                    + Double(elapsed.components.attoseconds) / 1e18
                continuation.yield(.finished(summary))
                continuation.finish()
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }
}

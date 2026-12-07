import Foundation
import MirumeCore
import MirumeIngest

/// One measured configuration.
struct BenchConfig: Sendable, Hashable {
    var strategy: WalkStrategy
    var keySet: ResourceKeySet
    var concurrency: Int

    var label: String {
        strategy == .serialEnumerator
            ? "serial"
            : "parallel×\(concurrency)"
    }
}

struct BenchRun: Sendable {
    var config: BenchConfig
    var seconds: Double
    var stats: WalkStats
    var diskBytesRead: UInt64
    var interfaceDeltas: [(name: String, bytesIn: UInt64, bytesOut: UInt64)]
}

struct KindCensus: Sendable {
    var counts: [MediaKind: Int] = [:]
    /// Extensions we failed to classify, most common first. A long tail here
    /// means the extension sets in Core are missing formats the user actually
    /// shoots — cheaper to find now than as an empty grid later.
    var unsupportedExtensions: [String: Int] = [:]
}

actor BenchCollector {
    private(set) var census = KindCensus()
    private(set) var sampleURLs: [URL] = []
    /// Candidates for the hash benchmark: big enough that the head+tail recipe
    /// actually issues two reads rather than swallowing the whole file.
    private(set) var hashCandidates: [(url: URL, size: Int64)] = []
    private let sampleLimit: Int
    private let root: URL

    init(root: URL, sampleLimit: Int) {
        self.root = root
        self.sampleLimit = sampleLimit
    }

    func ingest(_ files: [ObservedFile]) {
        for file in files {
            census.counts[file.kind, default: 0] += 1
            if file.kind == .unsupported, !file.fileExtension.isEmpty {
                census.unsupportedExtensions[file.fileExtension.lowercased(), default: 0] += 1
            }
            if sampleURLs.count < sampleLimit, file.kind.isDisplayable {
                sampleURLs.append(root.appendingPathComponent(file.relativePath))
            }
            if hashCandidates.count < 400, file.kind.isDisplayable,
               file.size > ContentKey.wholeFileThreshold {
                hashCandidates.append((root.appendingPathComponent(file.relativePath), file.size))
            }
        }
    }
}

enum Benchmark {
    static func run(
        root: URL,
        rootID: RootID,
        volume: VolumeTraits,
        config: BenchConfig,
        batchSize: Int,
        collector: BenchCollector?,
        measuresNetwork: Bool
    ) async -> BenchRun {
        let options = WalkOptions(
            keySet: config.keySet,
            strategy: config.strategy,
            batchSize: batchSize,
            concurrency: config.concurrency,
            // Counted so the census can report what we would have dropped.
            emitsUnsupportedFiles: true
        )
        let walk = DirectoryWalk(root: root, rootID: rootID, volumeID: volume.id, options: options)

        let netBefore = measuresNetwork ? InterfaceCounters.now() : nil
        let diskBefore = DiskIOSample.now()
        let clock = ContinuousClock()
        let start = clock.now

        let stats = await walk.run { files in
            await collector?.ingest(files)
        }

        let elapsed = start.duration(to: clock.now)
        let diskAfter = DiskIOSample.now()
        let netAfter = measuresNetwork ? InterfaceCounters.now() : nil

        var diskRead: UInt64 = 0
        if let diskBefore, let diskAfter {
            diskRead = diskAfter.delta(since: diskBefore).bytesRead
        }
        var interfaces: [(name: String, bytesIn: UInt64, bytesOut: UInt64)] = []
        if let netBefore, let netAfter {
            interfaces = netAfter.delta(since: netBefore)
        }

        return BenchRun(
            config: config,
            seconds: Double(elapsed.components.seconds)
                + Double(elapsed.components.attoseconds) / 1e18,
            stats: stats,
            diskBytesRead: diskRead,
            interfaceDeltas: interfaces
        )
    }

    static func median(_ values: [Double]) -> Double {
        guard !values.isEmpty else { return 0 }
        let sorted = values.sorted()
        let middle = sorted.count / 2
        return sorted.count.isMultiple(of: 2)
            ? (sorted[middle - 1] + sorted[middle]) / 2
            : sorted[middle]
    }
}

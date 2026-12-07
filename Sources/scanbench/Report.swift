import Foundation
import MirumeCore
import MirumeIngest

/// Formats the measurement as markdown, because the result of this tool is an
/// argument to be pasted into a design discussion, not a number to be admired
/// in a terminal.
enum Report {
    static func print(
        root: URL,
        volume: VolumeTraits,
        configs: [BenchConfig],
        runsByConfig: [BenchConfig: [BenchRun]],
        census: KindCensus,
        identity: VolumeProbe.IdentityAvailability?,
        measuredNetwork: Bool
    ) {
        let medians = runsByConfig.mapValues { Benchmark.median($0.map(\.seconds)) }
        let representative = runsByConfig.compactMapValues(\.first)

        out("")
        out("================================================================")
        out("## scanbench results — \(root.lastPathComponent)")
        out("")
        let idSupport = volume.supportsPersistentIDs ? "supported" : "**not** supported"
        out("- Volume: `\(volume.id)` — **\(volume.isLocal ? "local" : "network")**, persistent IDs \(idSupport)")
        let fileCounts = representative.values.map(\.stats.filesEmitted)
        let commonCount = fileCounts.reduce(into: [Int: Int]()) { $0[$1, default: 0] += 1 }
            .max(by: { $0.value < $1.value })?.key ?? 0
        out("- Tree: \(commonCount) files, "
            + "\(representative.values.first?.stats.directoriesVisited ?? 0) directories")
        out("")

        // MARK: Consistency check
        //
        // Every configuration walks the same tree, so every configuration must
        // find the same number of files. A mismatch means one key set is
        // silently dropping entries, which would make the timings meaningless.
        let counts = Set(representative.values.map(\.stats.filesEmitted))
        if counts.count > 1 {
            out("> ⚠️ **Configurations disagree on the file count** (\(counts.sorted().map(String.init).joined(separator: ", "))).")
            out("> The timings below are not comparable until that is explained — most likely a key set is failing to identify regular files.")
            out("")
        }

        // MARK: Timing table
        out("### Enumeration throughput")
        out("")
        out("| strategy | key set | files/s | median s | runs | disk read |")
        out("|---|---|---:|---:|---|---:|")
        for config in configs {
            guard let seconds = medians[config], let run = representative[config] else { continue }
            let filesPerSecond = seconds > 0 ? Double(run.stats.filesEmitted) / seconds : 0
            let all = runsByConfig[config]?.map { String(format: "%.2f", $0.seconds) }.joined(separator: " ") ?? ""
            out("| \(config.label) | `\(config.keySet.name)` | "
                + String(format: "%.0f", filesPerSecond) + " | "
                + String(format: "%.3f", seconds) + " | \(all) | "
                + (run.diskBytesRead > 0 ? formatBytes(run.diskBytesRead) : "—") + " |")
        }
        out("")

        // MARK: The question this tool exists to answer
        out("### Marginal cost of each prefetched key")
        out("")
        out("Relative to `baseline` (structural + size + dates) at the same strategy and concurrency.")
        out("")
        out("| strategy | key added | median s | vs baseline | verdict |")
        out("|---|---|---:|---:|---|")

        let groups = Dictionary(grouping: configs) { "\($0.strategy.rawValue)|\($0.concurrency)" }
        var fileIdentifierVerdicts: [String] = []
        for key in groups.keys.sorted() {
            guard let group = groups[key],
                  let baselineConfig = group.first(where: { $0.keySet == .baseline }),
                  let baselineSeconds = medians[baselineConfig], baselineSeconds > 0 else { continue }
            for config in group where config.keySet != .baseline {
                guard let seconds = medians[config] else { continue }
                let ratio = seconds / baselineSeconds
                let verdict: String
                switch ratio {
                case ..<1.10: verdict = "free"
                case ..<1.35: verdict = "measurable"
                case ..<3.0:  verdict = "**expensive**"
                default:      verdict = "**ruinous**"
                }
                out("| \(config.label) | `\(config.keySet.name)` | "
                    + String(format: "%.3f", seconds) + " | "
                    + String(format: "%.2f×", ratio) + " | \(verdict) |")
                if config.keySet == .identity {
                    fileIdentifierVerdicts.append("\(config.label): \(String(format: "%.2f×", ratio)) (\(verdict))")
                }
            }
        }
        out("")

        // MARK: Verdicts
        out("### Verdict")
        out("")
        if !fileIdentifierVerdicts.isEmpty {
            out("**`.fileIdentifierKey` on this volume:** " + fileIdentifierVerdicts.joined(separator: ", "))
            out("")
            out(volume.isLocal
                ? "> This is a *local* volume, so it does not settle the SMB question. Pass A keeps the conservative network key set until this same run happens against the NAS."
                : "> This is a network volume — this is the number Pass A's per-volume key set should be built on.")
            out("")
        }
        if let best = medians.min(by: { $0.value < $1.value }) {
            out("**Fastest configuration:** \(best.key.label) with `\(best.key.keySet.name)` at "
                + String(format: "%.3f s", best.value) + ".")
            let serialBest = medians.filter { $0.key.strategy == .serialEnumerator }.min(by: { $0.value < $1.value })
            let parallelBest = medians.filter { $0.key.strategy == .parallelDirectories }.min(by: { $0.value < $1.value })
            if let serialBest, let parallelBest, serialBest.value > 0 {
                let speedup = serialBest.value / parallelBest.value
                out("**Parallel vs serial:** " + String(format: "%.2f×", speedup)
                    + (speedup > 1.2
                        ? " — concurrent directory reads win; Pass A should fan out rather than use `FileManager.enumerator`."
                        : " — no meaningful win here; the serial enumerator is sufficient on this volume."))
            }
        }
        out("")

        // MARK: Identity availability
        if let identity {
            out("### Durable identity keys (risk spike #2)")
            out("")
            out("```")
            out(identity.summary)
            out("```")
            out("")
            if !identity.hasVolumeUUID || identity.fileIdentifierCount == 0 {
                out("> No stable filesystem identity here — cross-session matching on this volume has to go through the partial content hash.")
                out("")
            }
        }

        // MARK: Classification census
        out("### Classification census")
        out("")
        for kind in MediaKind.allCases {
            let count = census.counts[kind] ?? 0
            guard count > 0 else { continue }
            out("- `\(kind.rawValue)`: \(count)")
        }
        let unknown = census.unsupportedExtensions.sorted { $0.value > $1.value }.prefix(15)
        if !unknown.isEmpty {
            out("")
            out("Unclassified extensions (candidates for the Core extension sets):")
            out("")
            for (ext, count) in unknown { out("- `.\(ext)` × \(count)") }
        }
        out("")

        // MARK: Network
        if measuredNetwork {
            out("### Network bytes")
            out("")
            let withTraffic = representative.filter { !$0.value.interfaceDeltas.isEmpty }
            if withTraffic.isEmpty {
                out("No interface moved more than 64 KB during a run. Either the tree was already cached by the SMB client, or the volume is not actually remote.")
            } else {
                out("| strategy | key set | interface | bytes in | bytes out |")
                out("|---|---|---|---:|---:|")
                for config in configs {
                    guard let run = representative[config] else { continue }
                    for delta in run.interfaceDeltas {
                        out("| \(config.label) | `\(config.keySet.name)` | \(delta.name) | "
                            + formatBytes(delta.bytesIn) + " | " + formatBytes(delta.bytesOut) + " |")
                    }
                }
                out("")
                out("> Machine-wide counters — anything else using the network lands in these numbers too.")
            }
            out("")
        }

        // MARK: Hygiene
        out("### Measuring this properly")
        out("")
        out("macOS caches directory metadata hard, and the SMB client caches on top of that.")
        out("A repeat run measures the cache, not the NAS. For a genuine cold number:")
        out("")
        out("```sh")
        out("sudo purge                                   # drop the local caches")
        out("sudo umount /Volumes/<share> && open smb://…  # or remount the share")
        out("swift run scanbench <path> --no-warmup --repeat 1")
        out("")
        out("# What the syscalls actually cost, per file:")
        out("sudo fs_usage -w -f filesys | grep -i scanbench")
        out("")
        out("# SMB traffic is kernel-attributed and will NOT show up under the process,")
        out("# so watch the interface rather than the pid:")
        out("netstat -ibn   # before and after; diff the Ibytes column")
        out("```")
        out("================================================================")
    }

    private static func out(_ line: String) { Swift.print(line) }
}

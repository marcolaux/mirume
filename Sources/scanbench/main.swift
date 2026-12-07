import Foundation
import MirumeCore
import MirumeIngest

// scanbench — Pass A measurement tool.
//
// Answers the three questions the ingest design is currently guessing at:
//   1. Which prefetch resource keys are free on this volume, and which force a
//      round trip per file. Specifically `.fileIdentifierKey` on SMB — if it is
//      expensive, Pass A's key set has to vary per volume type.
//   2. Whether walking directories concurrently beats Foundation's serial
//      enumerator, and at what concurrency.
//   3. Which durable identity keys this volume actually populates, which decides
//      whether cross-session identity can use inodes or has to fall back to a
//      content hash.
//
// It is strictly read-only: directory listings and attribute fetches, no file
// is opened, nothing is written, no timestamp is touched (invariant 1).

struct Arguments {
    var path: String?
    var repeats = 3
    var warmup = true
    var strategies: [WalkStrategy] = WalkStrategy.allCases
    var keySets: [ResourceKeySet] = ResourceKeySet.measurementLadder
    var concurrencies: [Int] = []
    var batchSize = 256
    var probes = true
    var measuresNetwork: Bool?
    var hashBenchFiles: Int?
    var showsHelp = false
}

/// Plain-text parse failure. `String` cannot be a `Result` failure type, and a
/// CLI has no use for a richer error than the sentence it prints.
struct UsageError: Error { var message: String }

/// Deterministic shuffling, so two runs of the same command order their
/// configurations identically and stay comparable.
struct SeededGenerator: RandomNumberGenerator {
    private var state: UInt64
    init(seed: UInt64) { state = seed == 0 ? 0x9E3779B97F4A7C15 : seed }
    mutating func next() -> UInt64 {
        state ^= state << 13
        state ^= state >> 7
        state ^= state << 17
        return state
    }
}

func parseArguments(_ argv: [String]) -> Result<Arguments, UsageError> {
    var args = Arguments()
    var index = 0
    func next(_ flag: String) -> String? {
        index += 1
        return index < argv.count ? argv[index] : nil
    }

    while index < argv.count {
        let argument = argv[index]
        switch argument {
        case "-h", "--help":
            args.showsHelp = true
        case "--repeat":
            guard let value = next(argument), let n = Int(value), n > 0 else {
                return .failure(UsageError(message: "--repeat needs a positive integer"))
            }
            args.repeats = n
        case "--no-warmup":
            args.warmup = false
        case "--batch":
            guard let value = next(argument), let n = Int(value), n > 0 else {
                return .failure(UsageError(message: "--batch needs a positive integer"))
            }
            args.batchSize = n
        case "--strategy":
            switch next(argument) {
            case "serial": args.strategies = [.serialEnumerator]
            case "parallel": args.strategies = [.parallelDirectories]
            case "both", .none: args.strategies = WalkStrategy.allCases
            case .some(let other): return .failure(UsageError(message: "unknown strategy '\(other)' (serial|parallel|both)"))
            }
        case "--keysets":
            guard let value = next(argument) else { return .failure(UsageError(message: "--keysets needs a value")) }
            switch value {
            case "ladder": args.keySets = ResourceKeySet.measurementLadder
            case "production": args.keySets = [.baseline, .full]
            default:
                let wanted = value.split(separator: ",").map(String.init)
                let matched = ResourceKeySet.measurementLadder.filter { set in
                    wanted.contains { set.name.localizedCaseInsensitiveContains($0) }
                }
                guard !matched.isEmpty else { return .failure(UsageError(message: "no key set matched '\(value)'")) }
                args.keySets = matched
            }
        case "--concurrency":
            guard let value = next(argument) else { return .failure(UsageError(message: "--concurrency needs a value")) }
            let parsed = value.split(separator: ",").compactMap { Int($0) }.filter { $0 > 0 }
            guard !parsed.isEmpty else { return .failure(UsageError(message: "--concurrency needs positive integers")) }
            args.concurrencies = parsed
        case "--sweep":
            args.concurrencies = [1, 4, 8, 16, 24, 32]
        case "--hash":
            // Optional count; defaults when the next token is another flag.
            if index + 1 < argv.count, let count = Int(argv[index + 1]), count > 0 {
                index += 1
                args.hashBenchFiles = count
            } else {
                args.hashBenchFiles = 40
            }
        case "--no-probe":
            args.probes = false
        case "--net":
            args.measuresNetwork = true
        case "--no-net":
            args.measuresNetwork = false
        default:
            if argument.hasPrefix("-") { return .failure(UsageError(message: "unknown option '\(argument)'")) }
            args.path = argument
        }
        index += 1
    }
    return .success(args)
}

let usage = """
scanbench — Mirume Pass A enumeration measurement (read-only)

USAGE
  swift run scanbench <path> [options]

OPTIONS
  --repeat N          timed rounds per configuration (default 3, median reported)
  --no-warmup         skip the census/warm-up walk entirely so the first timed
                      round is genuinely cold (census + identity sections are
                      then omitted, since collecting them would warm the cache)
  --strategy S        serial | parallel | both            (default both)
  --keysets S         ladder | production | name,name,…   (default ladder)
  --concurrency N,N   directory fan-out values to try     (default: volume budget)
  --sweep             shorthand for --concurrency 1,4,8,16,24,32
  --batch N           files per emitted batch             (default 256)
  --hash [N]          also time the content-key recipes (v1 vs v2) over N files
                      each, on disjoint file sets so neither reads a file the
                      other already warmed (default 40). Reads real bytes:
                      roughly N × 1.25 MiB for v2 and N × 192 KiB for v1.
  --no-probe          skip identity-key availability sampling
  --net / --no-net    force interface byte counting on/off (default: on for network volumes)

NOTES
  Cold cache matters. macOS caches directory metadata aggressively, so a second
  run of the same tree is not the number a user experiences on a first drop.
  Run `sudo purge` between invocations for a true cold measurement, or unmount
  and remount the NAS share.
"""

switch parseArguments(Array(CommandLine.arguments.dropFirst())) {
case .failure(let error):
    FileHandle.standardError.write(Data("scanbench: \(error.message)\n\n\(usage)\n".utf8))
    exit(2)

case .success(let args):
    if args.showsHelp || args.path == nil {
        print(usage)
        exit(args.showsHelp ? 0 : 2)
    }

    let root = URL(fileURLWithPath: args.path!).resolvingSymlinksInPath().standardizedFileURL
    guard let isDirectory = (try? root.resourceValues(forKeys: Set<URLResourceKey>([.isDirectoryKey])))?.isDirectory,
          isDirectory else {
        FileHandle.standardError.write(Data("scanbench: \(root.path) is not a readable directory\n".utf8))
        exit(1)
    }
    guard let volume = VolumeProbe.traits(for: root) else {
        FileHandle.standardError.write(Data("scanbench: could not determine the volume for \(root.path)\n".utf8))
        exit(1)
    }

    let concurrencies = args.concurrencies.isEmpty
        ? [volume.latencyBoundConcurrency]
        : args.concurrencies
    let measuresNetwork = args.measuresNetwork ?? !volume.isLocal

    var configs: [BenchConfig] = []
    for strategy in args.strategies {
        for keySet in args.keySets {
            // Concurrency is meaningless for the serial enumerator; running it
            // once per value would just pad the table with identical rows.
            let values = strategy == .serialEnumerator ? [1] : concurrencies
            for concurrency in values {
                configs.append(BenchConfig(strategy: strategy, keySet: keySet, concurrency: concurrency))
            }
        }
    }

    print("scanbench — Mirume Pass A measurement")
    print("")
    print("Target:      \(root.path)")
    print("Volume:      \(VolumeProbe.name(for: root) ?? "?")  "
        + "(\(volume.isLocal ? "local" : "NETWORK")\(volume.isReadOnly ? ", read-only" : "")"
        + ", persistent IDs: \(volume.supportsPersistentIDs ? "yes" : "no"))")
    print("Volume ID:   \(volume.id)")
    print("Budgets:     latency-bound \(volume.latencyBoundConcurrency), "
        + "bandwidth-bound \(volume.bandwidthBoundConcurrency)")
    print("Plan:        \(configs.count) configurations × \(args.repeats) timed rounds"
        + (args.warmup ? " (+1 warm-up)" : " (no warm-up — first round is cold)"))
    if measuresNetwork {
        print("Network:     interface byte counters enabled — keep other network activity quiet")
    }
    print("")

    let rootID = RootID()
    let collector = BenchCollector(root: root, sampleLimit: 400)

    // The census walk doubles as the warm-up. Collecting during the timed rounds
    // would both distort them and count every file once per configuration, which
    // is how the first version of this tool reported five times more RAW files
    // than the tree contained.
    //
    // It also, unavoidably, warms the cache — so `--no-warmup` skips it entirely
    // rather than merely skipping the timing. On a network volume the difference
    // between a cold and a warm walk is the measurement, and a census pass that
    // quietly warmed everything first would answer the wrong question.
    var haveCensus = false
    if args.warmup {
        print("census + warm-up…", terminator: "")
        fflush(stdout)
        let censusRun = await Benchmark.run(
            root: root, rootID: rootID, volume: volume,
            config: BenchConfig(strategy: .parallelDirectories, keySet: .full,
                                concurrency: volume.latencyBoundConcurrency),
            batchSize: args.batchSize, collector: collector, measuresNetwork: false
        )
        haveCensus = true
        print(" \(censusRun.stats.filesEmitted) files, \(censusRun.stats.directoriesVisited) directories"
            + (censusRun.stats.packagesSkipped > 0 ? ", \(censusRun.stats.packagesSkipped) package(s) not descended into" : ""))
        for issue in censusRun.stats.issues.prefix(5) {
            print("  ⚠️ \(issue.kind.rawValue): \(issue.path) — \(issue.message)")
        }
    } else {
        print("cold mode: no census or warm-up walk — the first timed round is cold")
    }

    // Rounds rotate through every configuration rather than repeating one at a
    // time, so a cold cache or a busy moment is spread evenly instead of
    // landing entirely on whichever key set happened to go first.
    var runsByConfig: [BenchConfig: [BenchRun]] = [:]
    // Configurations are shuffled within each round as well as repeated across
    // rounds. Without this, a fixed order lets every configuration warm the
    // cache for the next one, and the last key set in the list always looks the
    // cheapest — which is exactly backwards from what the tool is asked to
    // decide. Seeded so a run is reproducible.
    var rng = SeededGenerator(seed: 0x5CA1AB1E)
    for round in 1...args.repeats {
        for config in configs.shuffled(using: &rng) {
            print("round \(round)/\(args.repeats): \(config.label) \(config.keySet.name)…", terminator: "")
            fflush(stdout)
            let run = await Benchmark.run(
                root: root, rootID: rootID, volume: volume,
                config: config, batchSize: args.batchSize,
                collector: nil,
                measuresNetwork: measuresNetwork
            )
            runsByConfig[config, default: []].append(run)
            print(String(format: " %.2fs  %d files", run.seconds, run.stats.filesEmitted))
        }
    }

    if let hashFiles = args.hashBenchFiles {
        let candidates = await collector.hashCandidates
        print("hashing \(min(hashFiles, candidates.count / 2)) files per recipe…")
        HashBench.report(
            HashBench.run(candidates: candidates, perAlgorithm: hashFiles),
            volumeIsLocal: volume.isLocal
        )
    }

    Report.print(
        root: root,
        volume: volume,
        configs: configs,
        runsByConfig: runsByConfig,
        census: await collector.census,
        identity: args.probes && haveCensus
            ? VolumeProbe.probeIdentity(files: await collector.sampleURLs, volumeRoot: volume.mountPoint)
            : nil,
        measuredNetwork: measuresNetwork
    )
}

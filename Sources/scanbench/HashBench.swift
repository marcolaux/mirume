import Foundation
import MirumeCore
import MirumeIngest

/// Times the two content-key recipes against each other on real files.
///
/// The content hash is the only cross-session identity for files on an SMB
/// share, so its read shape is on the common path for every NAS library rather
/// than being an exotic fallback. `sampledHeadTailV2` was chosen from
/// single-file latency numbers plus reasoning; this measures it end to end.
///
/// **Each recipe gets its own disjoint half of the sample.** Hashing a file
/// warms it, so timing both recipes against the same files would measure the
/// second one against a cache and flatter it enormously.
enum HashBench {
    struct Result: Sendable {
        var algorithm: ContentKey.Algorithm
        var files: Int
        var seconds: Double
        var bytesRead: Int
        var reads: Int

        var msPerFile: Double { files > 0 ? seconds * 1000 / Double(files) : 0 }
        var bytesPerFile: Int { files > 0 ? bytesRead / files : 0 }
        var readsPerFile: Double { files > 0 ? Double(reads) / Double(files) : 0 }
    }

    static func run(
        candidates: [(url: URL, size: Int64)],
        perAlgorithm: Int
    ) -> [Result] {
        guard candidates.count >= 2 else { return [] }
        let usable = min(perAlgorithm, candidates.count / 2)
        let halves: [(ContentKey.Algorithm, ArraySlice<(url: URL, size: Int64)>)] = [
            (.sampled64KiBv1, candidates.prefix(usable)),
            (.sampledHeadTailV2, candidates.dropFirst(usable).prefix(usable)),
        ]

        var results: [Result] = []
        for (algorithm, files) in halves {
            let hasher = ContentHasher(algorithm: algorithm)
            var result = Result(algorithm: algorithm, files: 0, seconds: 0, bytesRead: 0, reads: 0)
            let clock = ContinuousClock()
            let start = clock.now
            for file in files {
                guard let outcome = try? hasher.contentKey(for: file.url, size: file.size) else { continue }
                result.files += 1
                result.bytesRead += outcome.bytesRead
                result.reads += outcome.windowCount
            }
            let elapsed = start.duration(to: clock.now)
            result.seconds = Double(elapsed.components.seconds)
                + Double(elapsed.components.attoseconds) / 1e18
            results.append(result)
        }
        return results
    }

    static func report(_ results: [Result], volumeIsLocal: Bool) {
        guard !results.isEmpty else {
            print("\n### Content-key recipes\n\nNo files large enough to compare recipes on.")
            return
        }
        print("")
        print("### Content-key recipes (disjoint file sets, cold)")
        print("")
        print("| recipe | files | ms/file | bytes/file | reads/file | total |")
        print("|---|---:|---:|---:|---:|---:|")
        for result in results {
            let name = result.algorithm == .sampled64KiBv1
                ? "v1 (3 × 64 KiB)" : "**v2 (1 MiB + 256 KiB)**"
            print("| \(name) | \(result.files) | "
                + String(format: "%.1f", result.msPerFile) + " | "
                + formatBytes(UInt64(result.bytesPerFile)) + " | "
                + String(format: "%.1f", result.readsPerFile) + " | "
                + String(format: "%.2f s", result.seconds) + " |")
        }
        print("")
        if let v1 = results.first(where: { $0.algorithm == .sampled64KiBv1 }),
           let v2 = results.first(where: { $0.algorithm == .sampledHeadTailV2 }),
           v1.msPerFile > 0, v2.msPerFile > 0 {
            let ratio = v1.msPerFile / v2.msPerFile
            let sampling = Double(v2.bytesPerFile) / Double(max(v1.bytesPerFile, 1))
            print(String(format: "**v2 is %.2f× %@ per file while sampling %.1f× more bytes.**",
                         ratio >= 1 ? ratio : 1 / ratio,
                         ratio >= 1 ? "faster" : "SLOWER", sampling))
            print("")
            if ratio < 1 {
                print("> v2 is slower here, which contradicts the reasoning it was chosen on. Worth a v3 discussion before a NAS library is hashed under it.")
            } else {
                print("> Confirms the choice: fewer, larger reads win because the seek dominates.")
            }
            if volumeIsLocal {
                print("")
                print("> Local volume — seeks are cheap here, so this understates v2's advantage on a network share.")
            }
        }
    }
}

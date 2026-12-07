import CryptoKit
import Foundation
import MirumeCore

/// Computes the partial content fingerprint that identifies a file when the
/// filesystem cannot.
///
/// On SMB this is not a fallback, it is the main path. The share reports no
/// volume UUID, no document identifier, and `volumeSupportsPersistentIDs ==
/// false` — so inodes are valid within a session only and every file that is not
/// a path+size+mtime hit needs a digest to be recognised across sessions.
///
/// Runs on the **bandwidth** budget, not the latency one: this is the only part
/// of ingest that deliberately moves megabytes, and it must yield to anything
/// the user is waiting to see. It is background work and one-time per file.
public struct ContentHasher: Sendable {

    /// Byte layout of the digest input, pinned here because `ContentKey`'s
    /// recipe ("size ‖ first 1 MiB ‖ last 256 KiB") does not say how the *size*
    /// is encoded — and two implementations that disagree would produce
    /// different digests for identical files. That failure is silent: it looks
    /// like every file on the NAS being new, not like an error.
    ///
    /// Pinned as **little-endian UInt64 of the file size**, followed by the
    /// sampled windows in ascending offset order.
    public static let digestInputLayout =
        "SHA-256( UInt64LE(size) ‖ ranges in ascending order )"

    /// Which recipe to compute. v2 by default; v1 exists only to recompute rows
    /// stored under the old recipe.
    public var algorithm: ContentKey.Algorithm

    public init(algorithm: ContentKey.Algorithm = .sampledHeadTailV2) {
        self.algorithm = algorithm
    }

    public struct Outcome: Sendable {
        public var key: ContentKey
        public var bytesRead: Int
        /// Number of separate reads issued. Each one costs a seek — ~8 ms on
        /// this NAS — which is the cost v2 was reshaped to reduce, so it is
        /// worth reporting rather than inferring.
        public var windowCount: Int
    }

    /// The byte ranges to read, ascending, for a file of this size.
    ///
    /// v2 comes straight from Core so the ingest and persistence layers cannot
    /// drift apart on the recipe. v1 is reconstructed here because it exists
    /// only to recompute legacy rows and does not deserve space in Core.
    public static func ranges(
        forSize size: Int64, algorithm: ContentKey.Algorithm
    ) -> [Range<Int64>] {
        guard size > 0 else { return [] }
        switch algorithm {
        case .sampledHeadTailV2:
            return ContentKey.v2Ranges(forSize: size)

        case .sampled64KiBv1:
            let window = Int64(ContentKey.windowSize)
            if size <= window { return [0..<size] }
            var result: [Range<Int64>] = [0..<window]
            if size > ContentKey.middleWindowThreshold {
                let middle = max(window, min(size / 2 - window / 2, size - 2 * window))
                result.append(middle..<(middle + window))
            }
            let tailOffset = size - window
            // Disjoint windows only. The v1 recipe as written ("first 64 KiB ‖
            // last 64 KiB") overlaps for any file between one and two windows,
            // which would hash the overlap twice and make the digest something
            // other than what the recipe claims. No rows were ever written under
            // v1 — it was only ever a doc comment — so the overlap is resolved
            // here rather than faithfully reproduced.
            if tailOffset >= result[result.count - 1].upperBound {
                result.append(tailOffset..<size)
            }
            return result
        }
    }

    /// Read the sampled windows and digest them. Strictly read-only.
    public func contentKey(for url: URL, size: Int64? = nil) throws -> Outcome {
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }

        let fileSize: Int64
        if let size {
            fileSize = size
        } else {
            fileSize = Int64((try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0)
        }

        var hasher = SHA256()
        withUnsafeBytes(of: UInt64(fileSize).littleEndian) { hasher.update(bufferPointer: $0) }

        var bytesRead = 0
        let ranges = Self.ranges(forSize: fileSize, algorithm: algorithm)
        for range in ranges {
            try Task.checkCancellation()
            try handle.seek(toOffset: UInt64(range.lowerBound))
            let length = Int(range.upperBound - range.lowerBound)
            guard let data = try handle.read(upToCount: length), !data.isEmpty else { continue }
            hasher.update(data: data)
            bytesRead += data.count
        }

        return Outcome(
            key: ContentKey(algorithm: algorithm, digest: Data(hasher.finalize())),
            bytesRead: bytesRead,
            windowCount: ranges.count
        )
    }

    /// Hash a batch on the volume's bandwidth budget, preserving order.
    ///
    /// The result is index-aligned with `files`, which is what
    /// `resolve(_:withContentKeys:)` requires — so a file that cannot be read
    /// still occupies its slot rather than shifting every later key onto the
    /// wrong file.
    public func contentKeys(
        for files: [(url: URL, size: Int64)],
        on queue: VolumeWorkQueue,
        priority: WorkPriority = .opportunistic
    ) async -> [ContentKey?] {
        await withTaskGroup(of: (Int, ContentKey?).self) { group in
            for (index, file) in files.enumerated() {
                group.addTask {
                    do {
                        let outcome = try await queue.runBlocking(
                            .bandwidthBound, priority: priority, ticket: nil
                        ) {
                            try contentKey(for: file.url, size: file.size)
                        }
                        return (index, outcome.key)
                    } catch {
                        return (index, nil)
                    }
                }
            }
            var results = [ContentKey?](repeating: nil, count: files.count)
            for await (index, key) in group { results[index] = key }
            return results
        }
    }
}

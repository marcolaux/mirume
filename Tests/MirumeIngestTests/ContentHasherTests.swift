import CryptoKit
import Foundation
import Testing
import MirumeCore
@testable import MirumeIngest

@Suite("Content hashing")
struct ContentHasherTests {

    static func write(_ tree: FixtureTree, _ name: String, bytes: Int, seed: UInt8 = 0) throws -> URL {
        var data = Data(count: bytes)
        for index in stride(from: 0, to: bytes, by: 4096) {
            data[index] = UInt8((index / 4096 + Int(seed)) % 251)
        }
        let url = tree.root.appendingPathComponent(name)
        try data.write(to: url)
        return url
    }

    @Test("v2 reads one range for a small file and two for a large one")
    func v2RangeShape() {
        let small = ContentHasher.ranges(forSize: 100_000, algorithm: .sampledHeadTailV2)
        #expect(small.count == 1)
        #expect(small[0] == 0..<100_000)

        let large = ContentHasher.ranges(forSize: 60_000_000, algorithm: .sampledHeadTailV2)
        #expect(large.count == 2)
        #expect(large[0] == 0..<Int64(ContentKey.headWindowSize))
        #expect(large[1].upperBound == 60_000_000)
        #expect(large[1].count == ContentKey.tailWindowSize)
    }

    /// Ranges must never overlap or run backwards, at any size. An overlap
    /// hashes the same bytes twice, which is harmless but means the digest is
    /// not what the recipe says it is.
    @Test("Ranges are ascending and disjoint at every size boundary")
    func rangesAreSane() {
        let sizes: [Int64] = [
            1, 1024, 65_535, 65_536, 65_537, 131_072,
            1_048_576, 1_310_719, 1_310_720, 1_310_721,
            4 * 1024 * 1024, 60_000_000, 4_000_000_000,
        ]
        for algorithm in [ContentKey.Algorithm.sampled64KiBv1, .sampledHeadTailV2] {
            for size in sizes {
                let ranges = ContentHasher.ranges(forSize: size, algorithm: algorithm)
                #expect(!ranges.isEmpty, "size \(size) produced no ranges")
                for range in ranges {
                    #expect(range.lowerBound >= 0)
                    #expect(range.upperBound <= size, "range past EOF at size \(size) (\(algorithm))")
                    #expect(range.lowerBound < range.upperBound)
                }
                for (a, b) in zip(ranges, ranges.dropFirst()) {
                    #expect(a.upperBound <= b.lowerBound,
                            "overlapping ranges at size \(size) (\(algorithm))")
                }
            }
        }
    }

    @Test("Identical content hashes identically; different content does not")
    func discriminates() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        let a = try Self.write(tree, "a.bin", bytes: 3_000_000, seed: 1)
        let b = try Self.write(tree, "b.bin", bytes: 3_000_000, seed: 1)
        let c = try Self.write(tree, "c.bin", bytes: 3_000_000, seed: 2)

        let hasher = ContentHasher()
        let keyA = try hasher.contentKey(for: a).key
        let keyB = try hasher.contentKey(for: b).key
        let keyC = try hasher.contentKey(for: c).key

        #expect(keyA == keyB)
        #expect(keyA != keyC)
        #expect(keyA.algorithm == .sampledHeadTailV2)
    }

    /// The reason the tail window survived the v2 reshape: an editor rewriting
    /// trailing metadata leaves the head identical. A head-only recipe would
    /// call these one file and merge them.
    @Test("Files differing only near the end are still distinguished")
    func tailSensitivity() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        let size = 8_000_000
        let a = try Self.write(tree, "a.bin", bytes: size, seed: 3)
        let b = try Self.write(tree, "b.bin", bytes: size, seed: 3)

        // Change one byte inside the final 256 KiB.
        let handle = try FileHandle(forWritingTo: b)
        try handle.seek(toOffset: UInt64(size - 1000))
        try handle.write(contentsOf: Data([0xFF]))
        try handle.close()

        let hasher = ContentHasher()
        #expect(try hasher.contentKey(for: a).key != hasher.contentKey(for: b).key)
    }

    @Test("Size is part of the digest, so equal samples still differ")
    func sizeParticipates() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        // Both below the whole-file threshold, same leading bytes, different length.
        let a = tree.root.appendingPathComponent("a.bin")
        let b = tree.root.appendingPathComponent("b.bin")
        try Data(repeating: 0xAB, count: 1000).write(to: a)
        try Data(repeating: 0xAB, count: 2000).write(to: b)

        let hasher = ContentHasher()
        #expect(try hasher.contentKey(for: a).key != hasher.contentKey(for: b).key)
    }

    /// The pinned layout, asserted against an independently computed digest. If
    /// the persistence layer ever hashes a file itself, this is the vector that
    /// proves the two agree — a silent disagreement would look like every file
    /// on the NAS being new.
    @Test("The digest matches the documented byte layout exactly")
    func layoutIsPinned() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        let bytes = 2_000_000
        let url = try Self.write(tree, "pinned.bin", bytes: bytes, seed: 9)
        let data = try Data(contentsOf: url)

        var expected = SHA256()
        withUnsafeBytes(of: UInt64(bytes).littleEndian) { expected.update(bufferPointer: $0) }
        for range in ContentKey.v2Ranges(forSize: Int64(bytes)) {
            expected.update(data: data[Int(range.lowerBound)..<Int(range.upperBound)])
        }

        let outcome = try ContentHasher().contentKey(for: url)
        #expect(outcome.key.digest == Data(expected.finalize()))
        #expect(outcome.windowCount == 2)
        #expect(outcome.bytesRead == ContentKey.headWindowSize + ContentKey.tailWindowSize)
    }

    @Test("v2 reads far less than the file and fewer ranges than v1")
    func v2IsCheaperThanV1() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        let bytes = 40_000_000
        let url = try Self.write(tree, "big.bin", bytes: bytes, seed: 4)

        let v2 = try ContentHasher(algorithm: .sampledHeadTailV2).contentKey(for: url)
        let v1 = try ContentHasher(algorithm: .sampled64KiBv1).contentKey(for: url)

        // Fewer seeks is the point — each one is ~8 ms on the NAS.
        #expect(v2.windowCount < v1.windowCount)
        #expect(v2.bytesRead > v1.bytesRead, "v2 should sample more, not less")
        #expect(v2.bytesRead < bytes / 10)
    }

    @Test("Hashing never modifies the file")
    func hashingIsReadOnly() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        _ = try Self.write(tree, "a.bin", bytes: 3_000_000)

        let before = tree.snapshot()
        _ = try ContentHasher().contentKey(for: tree.root.appendingPathComponent("a.bin"))
        let after = tree.snapshot()
        for (path, original) in before {
            #expect(after[path]?.size == original.size)
            #expect(after[path]?.modified == original.modified, "mtime changed for \(path)")
        }
    }

    /// `resolve(_:withContentKeys:)` requires the keys to line up with the batch
    /// it was given, so an unreadable file must hold its slot rather than
    /// shifting every later key onto the wrong file.
    @Test("Batch results stay index-aligned even when a file cannot be read")
    func batchStaysAligned() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        let good = try Self.write(tree, "good.bin", bytes: 100_000, seed: 5)
        let missing = tree.root.appendingPathComponent("nope.bin")
        let alsoGood = try Self.write(tree, "also.bin", bytes: 100_000, seed: 6)

        let queue = VolumeWorkQueue(traits: VolumeTraits(
            id: VolumeID(rawValue: "t"), mountPoint: tree.root, isLocal: false
        ))
        let keys = await ContentHasher().contentKeys(
            for: [(good, 100_000), (missing, 100_000), (alsoGood, 100_000)], on: queue
        )
        #expect(keys.count == 3)
        #expect(keys[0] != nil)
        #expect(keys[1] == nil)
        #expect(keys[2] != nil)
        #expect(keys[0] != keys[2])
    }
}

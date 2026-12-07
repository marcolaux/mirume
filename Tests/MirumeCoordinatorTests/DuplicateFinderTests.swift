import Testing
import Foundation
import Synchronization
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import MirumeCore
import MirumeDB
import MirumeIngest
@testable import MirumeCoordinator

/// Finding the same media stored more than once.
@Suite("Duplicate finder")
struct DuplicateFinderTests {
    private static func writeJPEG(to url: URL, seed: Int) throws {
        let w = 64 + seed, h = 48 + seed
        let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
                            space: CGColorSpaceCreateDeviceRGB(),
                            bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        ctx.setFillColor(CGColor(red: Double(seed) / 10.0, green: 0.4, blue: 0.7, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
        let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil)!
        CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
        _ = CGImageDestinationFinalize(dest)
    }

    private struct Tree: ~Copyable {
        let base: URL
        var card: URL { base.appendingPathComponent("Card") }
        var backup: URL { base.appendingPathComponent("Backup") }
        let libraryDir: URL

        init(fileCount: Int) throws {
            base = URL(fileURLWithPath: NSTemporaryDirectory())
                .appendingPathComponent("mirume-dupes-\(UUID().uuidString)")
            libraryDir = base.appendingPathComponent("Library")
            for dir in ["Card", "Backup", "Library"] {
                try FileManager.default.createDirectory(
                    at: base.appendingPathComponent(dir), withIntermediateDirectories: true)
            }
            for i in 0..<fileCount {
                try DuplicateFinderTests.writeJPEG(to: card.appendingPathComponent("IMG_\(3000 + i).jpg"), seed: i)
            }
        }
        deinit { try? FileManager.default.removeItem(at: base) }
    }

    private func makeLibrary(_ dir: URL) throws -> LibraryDatabase {
        let location = DatabaseLocation(directory: dir)
        try location.prepare()
        return try LibraryDatabase(location: location)
    }

    /// The case the whole feature exists for: a card copied into a second
    /// folder, on a volume whose identifiers work — so identity matching never
    /// needed a hash and never wrote one.
    @Test("A folder copied to a second place is found, and the library has to hash to find it")
    func copiesOnALocalVolumeAreFound() async throws {
        let tree = try Tree(fileCount: 3)
        let library = try makeLibrary(tree.libraryDir)
        for name in try FileManager.default.contentsOfDirectory(atPath: tree.card.path) {
            try FileManager.default.copyItem(
                at: tree.card.appendingPathComponent(name),
                to: tree.backup.appendingPathComponent(name)
            )
        }
        let coordinator = ScanCoordinator(library: library)
        for await _ in await coordinator.ingest([tree.card, tree.backup]) {}

        // Six rows, because six files exist. Nothing is merged behind the
        // user's back.
        #expect(try await library.itemIDs(GridQuery()).count == 6)
        // And nothing has been hashed: this volume's inodes are trustworthy,
        // so identity never had to read a byte of content.
        #expect(try await library.duplicateGroups().isEmpty)
        #expect(try await library.unhashedDuplicateCandidates().count == 6)

        let hashedTotal = Mutex(0)
        let groups = try await coordinator.findDuplicates { _, total in
            hashedTotal.withLock { $0 = total }
        }
        #expect(hashedTotal.withLock { $0 } == 6, "only the size collisions are read")
        #expect(groups.count == 3, "three shots, each stored twice")
        #expect(groups.allSatisfy { $0.files.count == 2 })
    }

    /// Distinct photographs must never be offered up for removal.
    @Test("Different pictures are not duplicates, whatever their size")
    func distinctFilesAreNotGrouped() async throws {
        let tree = try Tree(fileCount: 4)
        let library = try makeLibrary(tree.libraryDir)
        let coordinator = ScanCoordinator(library: library)
        for await _ in await coordinator.ingest([tree.card]) {}

        #expect(try await coordinator.findDuplicates().isEmpty)
    }

    /// The suggestion has to survive being looked at: a rated copy is the one
    /// with work in it.
    @Test("The copy someone rated is the one suggested for keeping")
    func aRatedCopyIsSuggested() async throws {
        let tree = try Tree(fileCount: 1)
        let library = try makeLibrary(tree.libraryDir)
        let name = try #require(try FileManager.default.contentsOfDirectory(atPath: tree.card.path).first)
        try FileManager.default.copyItem(
            at: tree.card.appendingPathComponent(name),
            to: tree.backup.appendingPathComponent(name)
        )
        let coordinator = ScanCoordinator(library: library)
        for await _ in await coordinator.ingest([tree.card, tree.backup]) {}

        // Rate the second copy, which is *not* the one first seen — so the
        // rating has to outrank the tiebreak rather than agree with it.
        let all = try await library.items(GridQuery()).sorted { $0.url.path < $1.url.path }
        let rated = try #require(all.last)
        try await library.setRating(Rating(stars: 4), for: rated.id)

        let group = try #require(try await coordinator.findDuplicates().first)
        #expect(group.suggestedKeep == rated.fileID)
        #expect(group.redundantBytes == group.files[0].size)
    }

    /// Removal takes rows, never files. The invariant this whole app rests on
    /// does not get an exception for a feature whose name sounds like deletion.
    @Test("INVARIANT: removing a duplicate leaves both files on disk")
    func removingADuplicateNeverTouchesDisk() async throws {
        let tree = try Tree(fileCount: 1)
        let library = try makeLibrary(tree.libraryDir)
        let name = try #require(try FileManager.default.contentsOfDirectory(atPath: tree.card.path).first)
        try FileManager.default.copyItem(
            at: tree.card.appendingPathComponent(name),
            to: tree.backup.appendingPathComponent(name)
        )
        let coordinator = ScanCoordinator(library: library)
        for await _ in await coordinator.ingest([tree.card, tree.backup]) {}

        let group = try #require(try await coordinator.findDuplicates().first)
        let keep = try #require(group.suggestedKeep)
        let drop = group.files.map(\.id).filter { $0 != keep }
        _ = try await library.removeFiles(drop)

        #expect(try await library.itemIDs(GridQuery()).count == 1, "the library keeps one row")
        for file in group.files {
            #expect(
                FileManager.default.fileExists(atPath: file.url.path),
                "every file is still exactly where it was: \(file.url.lastPathComponent)"
            )
        }
    }
}

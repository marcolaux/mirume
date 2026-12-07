import Testing
import Foundation
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import MirumeCore
import MirumeDB
import MirumeIngest
@testable import MirumeCoordinator

/// Re-adding files the library has already seen.
///
/// The promise: a file that moves is the *same* file. Its identity, rating,
/// capture date and thumbnails follow it to the new location — it does not
/// arrive as a stranger and it never appears twice.
///
/// Both volume kinds are exercised, because they take different routes to that
/// answer and only one of them is reachable on a NAS. A local volume matches on
/// the inode (tier 2). An SMB share reports `supportsPersistentIDs == false`,
/// so the inode is untrustworthy across sessions and the partial content hash
/// (tier 3) is the *only* cross-session identity there.
@Suite("Re-adding known files")
struct ReAddIdentityTests {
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

    /// A volume that reports no persistent identifiers — the measured NAS.
    /// The real volume with one trait bent, so file rows are still written
    /// against an identity the walker itself derives.
    private static let noPersistentIDs: ScanCoordinator.VolumeProbing = { url in
        guard var traits = VolumeProbe.traits(for: url) else { return nil }
        traits.supportsPersistentIDs = false
        return traits
    }

    private static let localVolume: ScanCoordinator.VolumeProbing = { VolumeProbe.traits(for: $0) }

    private struct Tree: ~Copyable {
        let base: URL
        var from: URL { base.appendingPathComponent("Card") }
        var to: URL { base.appendingPathComponent("Trip 2026") }
        let libraryDir: URL

        init(fileCount: Int = 4) throws {
            base = URL(fileURLWithPath: NSTemporaryDirectory())
                .appendingPathComponent("mirume-readd-\(UUID().uuidString)")
            libraryDir = base.appendingPathComponent("Library")
            try FileManager.default.createDirectory(at: base.appendingPathComponent("Card"), withIntermediateDirectories: true)
            try FileManager.default.createDirectory(at: base.appendingPathComponent("Trip 2026"), withIntermediateDirectories: true)
            try FileManager.default.createDirectory(at: libraryDir, withIntermediateDirectories: true)
            for i in 0..<fileCount {
                try ReAddIdentityTests.writeJPEG(to: from.appendingPathComponent("IMG_\(2000 + i).jpg"), seed: i)
            }
        }
        deinit { try? FileManager.default.removeItem(at: base) }
    }

    private func makeLibrary(_ dir: URL) throws -> LibraryDatabase {
        let location = DatabaseLocation(directory: dir)
        try location.prepare()
        return try LibraryDatabase(location: location)
    }

    private func scan(_ urls: [URL], _ library: LibraryDatabase, _ probe: @escaping ScanCoordinator.VolumeProbing) async {
        for await _ in await ScanCoordinator(library: library, probeVolume: probe).ingest(urls) {}
    }

    /// Moving files to another folder and adding that folder must not double
    /// the library — on either kind of volume.
    @Test("Files moved to a new folder are recognised, not re-added", arguments: [true, false])
    func movedFilesKeepTheirIdentity(persistentIDs: Bool) async throws {
        let tree = try Tree(fileCount: 4)
        let library = try makeLibrary(tree.libraryDir)
        let probe = persistentIDs ? Self.localVolume : Self.noPersistentIDs

        await scan([tree.from], library, probe)
        let before = try await library.itemIDs(GridQuery())
        #expect(before.count == 4)

        // The user moves the shoot out of the card folder and drops the new
        // one in. The old folder is never rescanned, so nothing has had the
        // chance to notice the files left it.
        for name in try FileManager.default.contentsOfDirectory(atPath: tree.from.path) {
            try FileManager.default.moveItem(
                at: tree.from.appendingPathComponent(name),
                to: tree.to.appendingPathComponent(name)
            )
        }
        await scan([tree.to], library, probe)

        let after = try await library.itemIDs(GridQuery())
        #expect(after.count == 4, "the same four files, not eight")
        #expect(Set(after) == Set(before), "and the same identities, so ratings and dates follow them")

        let items = try await library.items(GridQuery())
        #expect(items.allSatisfy { $0.url.path.contains("Trip 2026") }, "pointing at where they now are")
    }

    /// Dropping a folder and later dropping its parent must not show every
    /// file twice.
    @Test("The same file reached through two roots stays one file")
    func nestedRootsDoNotDuplicate() async throws {
        let tree = try Tree(fileCount: 3)
        let library = try makeLibrary(tree.libraryDir)

        // The inner folder first, then the folder above it in a later session
        // — which is a different root, so location alone cannot recognise the
        // files, and on a NAS the content hash is all that is left.
        await scan([tree.from], library, Self.noPersistentIDs)
        let before = try await library.itemIDs(GridQuery())
        #expect(before.count == 3)

        await scan([tree.base], library, Self.noPersistentIDs)

        let after = try await library.itemIDs(GridQuery())
        #expect(after.count == 3, "one file seen through two roots is still one file")
        #expect(Set(after) == Set(before))
    }

    /// The signal the app's resume relies on.
    @Test("An interrupted scan leaves the root unstamped, a finished one stamps it")
    func interruptedScanIsDistinguishable() async throws {
        let tree = try Tree(fileCount: 6)
        let library = try makeLibrary(tree.libraryDir)

        // Quitting mid-import is a consumer that stops reading: the stream is
        // cancelled, the root never finishes, and `lastScannedAt` is never
        // stamped. That absence is the only durable record that this folder
        // was left half-seen.
        for await event in await ScanCoordinator(library: library, probeVolume: Self.localVolume).ingest([tree.from]) {
            if case .progress = event { break }
        }
        let interrupted = try await library.sources()
        #expect(interrupted.count == 1)
        #expect(interrupted.first?.lastScannedAt == nil, "nothing claims this folder was seen through")

        await scan([tree.from], library, Self.localVolume)
        let finished = try await library.sources()
        #expect(finished.first?.lastScannedAt != nil, "a complete walk says so")
    }

    /// The guard that stops two genuine copies being merged into one row.
    @Test("Two copies of one image in two folders stay two files")
    func duplicateCopiesAreNotMerged() async throws {
        let tree = try Tree(fileCount: 2)
        let library = try makeLibrary(tree.libraryDir)

        for name in try FileManager.default.contentsOfDirectory(atPath: tree.from.path) {
            try FileManager.default.copyItem(
                at: tree.from.appendingPathComponent(name),
                to: tree.to.appendingPathComponent(name)
            )
        }
        await scan([tree.from, tree.to], library, Self.noPersistentIDs)

        // Identical bytes, both present. Merging them would make one vanish
        // from the grid, which is worse than a duplicate and destroys ratings.
        #expect(try await library.itemIDs(GridQuery()).count == 4)
    }
}

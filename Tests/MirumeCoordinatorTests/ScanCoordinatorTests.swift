import Testing
import Foundation
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import CryptoKit
import MirumeCore
import MirumeDB
import MirumeIngest
@testable import MirumeCoordinator

/// A disposable fixture tree plus a disposable library directory.
private struct Fixture: ~Copyable {
    let root: URL
    let libraryDir: URL

    init(fileCount: Int = 6, subfolders: Bool = true) throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("mirume-coord-\(UUID().uuidString)")
        root = base.appendingPathComponent("Shoot")
        libraryDir = base.appendingPathComponent("Library")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: libraryDir, withIntermediateDirectories: true)

        let nested = root.appendingPathComponent("100CANON")
        if subfolders {
            try FileManager.default.createDirectory(at: nested, withIntermediateDirectories: true)
        }

        for i in 0..<fileCount {
            let dir = (subfolders && i % 2 == 0) ? nested : root
            try Self.writeJPEG(to: dir.appendingPathComponent("IMG_\(1000 + i).jpg"), seed: i)
        }
        // A companion file that must never appear as an item.
        try Data("<xmp/>".utf8).write(to: root.appendingPathComponent("IMG_1000.xmp"))
    }

    deinit { try? FileManager.default.removeItem(at: root.deletingLastPathComponent()) }

    static func writeJPEG(to url: URL, seed: Int) throws {
        let w = 64 + seed, h = 48 + seed
        let cs = CGColorSpaceCreateDeviceRGB()
        let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8,
                            bytesPerRow: 0, space: cs,
                            bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        ctx.setFillColor(CGColor(red: Double(seed) / 10.0, green: 0.4, blue: 0.7, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
        let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil)!
        CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
        _ = CGImageDestinationFinalize(dest)
    }
}

/// Digest of every file in a tree, for the invariant check.
private func treeDigest(_ root: URL) throws -> [String: String] {
    var out: [String: String] = [:]
    let e = FileManager.default.enumerator(at: root, includingPropertiesForKeys: [.isRegularFileKey])!
    for case let url as URL in e {
        guard (try url.resourceValues(forKeys: [.isRegularFileKey])).isRegularFile == true else { continue }
        let data = try Data(contentsOf: url)
        let mtime = (try url.resourceValues(forKeys: [.contentModificationDateKey])).contentModificationDate
        out[url.lastPathComponent] = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
            + "@" + String(mtime?.timeIntervalSince1970 ?? 0)
    }
    return out
}

/// Stands in for the library's persistent path→RootID mapping.
private actor RootRegistry {
    private var ids: [String: RootID] = [:]
    func id(for url: URL) -> RootID {
        let key = url.standardizedFileURL.path
        if let existing = ids[key] { return existing }
        let minted = RootID()
        ids[key] = minted
        return minted
    }
}

private func makeLibrary(_ dir: URL) throws -> LibraryDatabase {
    let location = DatabaseLocation(directory: dir)
    try location.prepare()
    return try LibraryDatabase(location: location)
}

@Suite("Scan coordinator")
struct ScanCoordinatorTests {
    @Test("A dropped folder is walked, resolved and given metadata")
    func endToEndIngest() async throws {
        let fixture = try Fixture(fileCount: 6)
        let library = try makeLibrary(fixture.libraryDir)
        let coordinator = ScanCoordinator(library: library)

        var final: ScanCoordinator.Progress?
        for await event in await coordinator.ingest([fixture.root]) {
            if case .finished(let p) = event { final = p }
        }

        let progress = try #require(final)
        // Six JPEGs. The .xmp is stored (we read ratings from it) but counted
        // separately, because a UI reporting "7 photos found" would be lying.
        #expect(progress.new == 6)
        #expect(progress.companions == 1)
        #expect(progress.existing == 0)
        #expect(progress.metadataRead == 6)
        #expect(progress.issues == 0)
    }

    @Test("A file whose metadata cannot be read is named, and counted as incomplete rather than skipped")
    func unreadableMetadataIsNamed() async throws {
        let fixture = try Fixture(fileCount: 2, subfolders: false)
        // Image I/O shrugs at a garbage JPEG and returns no properties;
        // AVFoundation refuses a garbage clip, which is the failure we want.
        let bad = fixture.root.appendingPathComponent("C0001.MOV")
        try Data(repeating: 0x5A, count: 4096).write(to: bad)
        let library = try makeLibrary(fixture.libraryDir)

        var final: ScanCoordinator.Progress?
        var issues: [ScanIssue] = []
        for await event in await ScanCoordinator(library: library).ingest([fixture.root]) {
            switch event {
            case .finished(let p): final = p
            case .issue(let issue): issues.append(issue)
            default: break
            }
        }

        let progress = try #require(final)
        // Still in the library — it sorts by its modification date — so it
        // is not "skipped", and the status line must not say so.
        #expect(progress.new == 3)
        #expect(progress.skipped == 0)
        #expect(progress.incomplete == 1)
        #expect(issues.map(\.kind) == [.metadataUnreadable])
        #expect(issues.first?.path == bad.path)
        #expect(issues.first?.message.isEmpty == false)
    }

    @Test("Re-scanning the same folder is nearly free")
    func rescanIsCheap() async throws {
        let fixture = try Fixture(fileCount: 5)
        let library = try makeLibrary(fixture.libraryDir)

        // A root is its location, so its ID must outlive a single scan —
        // otherwise tier-1 matching keys on a fresh rootID and everything looks
        // new. This stands in for the library's own path→RootID lookup.
        let roots = RootRegistry()
        let resolver: ScanCoordinator.RootIdentityResolver = { url, _ in await roots.id(for: url) }

        for await _ in await ScanCoordinator(library: library, resolveRootID: resolver).ingest([fixture.root]) {}

        var second: ScanCoordinator.Progress?
        for await event in await ScanCoordinator(library: library, resolveRootID: resolver).ingest([fixture.root]) {
            if case .finished(let p) = event { second = p }
        }

        let progress = try #require(second)
        // This is the property the whole cross-project reuse story rests on:
        // nothing is new, and nothing needs re-reading.
        #expect(progress.existing == 5)
        #expect(progress.new == 0)
        #expect(progress.needsWork == 0)
        #expect(progress.metadataRead == 0)
    }

    @Test("Re-scanning is cheap without a resolver, and the root keeps its identity")
    func rescanNeedsNoResolver() async throws {
        let fixture = try Fixture(fileCount: 5)
        let library = try makeLibrary(fixture.libraryDir)

        // No `resolveRootID`: the app has no reason to maintain a second
        // path→RootID map when `registerRoot` already is one. If the coordinator
        // ignored what registration answered, the second scan would write files
        // against a root row that was never inserted and every batch would fail.
        var firstRoot: RootID?
        for await event in await ScanCoordinator(library: library).ingest([fixture.root]) {
            if case .rootRegistered(let id, _) = event { firstRoot = id }
        }

        var secondRoot: RootID?
        var second: ScanCoordinator.Progress?
        for await event in await ScanCoordinator(library: library).ingest([fixture.root]) {
            switch event {
            case .rootRegistered(let id, _): secondRoot = id
            case .finished(let p): second = p
            default: break
            }
        }

        let originalRoot = try #require(firstRoot)
        #expect(try #require(secondRoot) == originalRoot)
        let progress = try #require(second)
        #expect(progress.existing == 5)
        #expect(progress.new == 0)
        #expect(progress.issues == 0)
        #expect(progress.needsWork == 0)
    }

    @Test("Each root reports finishing, under the identity the library uses")
    func rootFinishedIsCanonical() async throws {
        let fixture = try Fixture(fileCount: 4)
        let library = try makeLibrary(fixture.libraryDir)

        // Twice, because the second scan is where a scanner-minted ID and the
        // library's identity differ — a per-source "scanning…" badge keyed on
        // the wrong one would never clear.
        for await _ in await ScanCoordinator(library: library).ingest([fixture.root]) {}

        var registered: RootID?
        var finished: [RootID] = []
        for await event in await ScanCoordinator(library: library).ingest([fixture.root]) {
            switch event {
            case .rootRegistered(let id, _): registered = id
            case .rootFinished(let id): finished.append(id)
            default: break
            }
        }

        #expect(finished == [try #require(registered)])
    }

    @Test("A file deleted between scans is marked missing")
    func reconcilesVanishedFiles() async throws {
        let fixture = try Fixture(fileCount: 6)
        let library = try makeLibrary(fixture.libraryDir)

        for await _ in await ScanCoordinator(library: library).ingest([fixture.root]) {}
        #expect(try await library.missingFileIDs().isEmpty)

        // The user deletes two shots in Finder. Nothing else changes.
        try FileManager.default.removeItem(at: fixture.root.appendingPathComponent("100CANON/IMG_1000.jpg"))
        try FileManager.default.removeItem(at: fixture.root.appendingPathComponent("100CANON/IMG_1002.jpg"))

        var reports: [ReconciliationReport] = []
        for await event in await ScanCoordinator(library: library).ingest([fixture.root]) {
            if case .reconciled(let report) = event { reports.append(report) }
        }

        let report = try #require(reports.first)
        #expect(report.skipped == nil)
        #expect(report.markedMissing.count == 2)
        // Marked, never deleted: membership and ratings hang off these rows, and
        // the file has to come back intact when the folder does.
        #expect(try await library.missingFileIDs().count == 2)
        #expect(try await library.items(GridQuery()).count == 6)
    }

    @Test("A cancelled scan marks nothing missing")
    func cancelledScanReconcilesNothing() async throws {
        let fixture = try Fixture(fileCount: 40)
        let library = try makeLibrary(fixture.libraryDir)

        for await _ in await ScanCoordinator(library: library).ingest([fixture.root]) {}

        // Stop after the first batch. The scan has seen a fraction of the root,
        // and treating that as authoritative would mark most of the library
        // missing. Two things stop it, and this covers the outer one: a
        // cancelled stream never reaches the root's completion, so reconcile is
        // never called at all. `isComplete` is the backstop behind it.
        let coordinator = ScanCoordinator(library: library, batchSize: 4)
        let stream = await coordinator.ingest([fixture.root])
        var seen = 0
        for await event in stream {
            if case .progress = event {
                seen += 1
                if seen == 1 { break }
            }
        }

        // Let the cancelled task unwind before reading.
        try await Task.sleep(for: .milliseconds(200))
        #expect(try await library.missingFileIDs().isEmpty)
    }

    @Test("An unreadable directory makes the scan inconclusive, not the files missing")
    func unreadableDirectoryBlocksReconciliation() async throws {
        let fixture = try Fixture(fileCount: 6)
        let library = try makeLibrary(fixture.libraryDir)
        for await _ in await ScanCoordinator(library: library).ingest([fixture.root]) {}

        // A subfolder the walker cannot enter. Its files are still there; we
        // simply cannot see them, which is not the same as their being gone.
        let nested = fixture.root.appendingPathComponent("100CANON")
        try FileManager.default.setAttributes([.posixPermissions: 0o000], ofItemAtPath: nested.path)
        defer { try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: nested.path) }

        var reports: [ReconciliationReport] = []
        for await event in await ScanCoordinator(library: library).ingest([fixture.root]) {
            if case .reconciled(let report) = event { reports.append(report) }
        }

        let report = try #require(reports.first)
        #expect(report.skipped == .scanIncomplete)
        #expect(report.markedMissing.isEmpty)
        #expect(try await library.missingFileIDs().isEmpty)
    }

    /// Dropping a file into a folder the library already holds looks, to the
    /// reconciler, exactly like a folder that lost everything else. The walk has
    /// to declare itself selective or the second drop marks the first drop's
    /// files missing.
    @Test("Dropping one file back into a scanned folder marks nothing missing")
    func droppedFileDoesNotReconcileItsFolder() async throws {
        let fixture = try Fixture(fileCount: 6, subfolders: false)
        let library = try makeLibrary(fixture.libraryDir)

        for await _ in await ScanCoordinator(library: library).ingest([fixture.root]) {}
        let before = try await library.items(GridQuery()).count
        #expect(before == 6)

        var reports: [ReconciliationReport] = []
        let one = fixture.root.appendingPathComponent("IMG_1000.jpg")
        for await event in await ScanCoordinator(library: library).ingest([one]) {
            if case .reconciled(let report) = event { reports.append(report) }
        }

        #expect(reports.first?.skipped == .scanIncomplete)
        #expect(try await library.missingFileIDs().isEmpty)
        #expect(try await library.items(GridQuery()).count == before)
    }

    /// An album's files are read ahead of the walk of the folder they are in,
    /// by a second ingest running beside it on the same coordinator. Each must
    /// reconcile only against what it saw: when the two shared one record per
    /// root, the selection reset the walk's, and the walk then marked every
    /// file it had seen before that moment missing.
    @Test("An urgent selection beside a walk of the same folder marks nothing missing")
    func urgentSelectionBesideAWalk() async throws {
        let fixture = try Fixture(fileCount: 40, subfolders: true)
        let library = try makeLibrary(fixture.libraryDir)
        let roots = RootRegistry()
        let coordinator = ScanCoordinator(
            library: library, batchSize: 4,
            resolveRootID: { url, _ in await roots.id(for: url) }
        )
        for await _ in await coordinator.ingest([fixture.root]) {}
        #expect(try await library.items(GridQuery()).count == 40)

        async let walk: [ReconciliationReport] = {
            var reports: [ReconciliationReport] = []
            for await event in await coordinator.ingest([fixture.root]) {
                if case .reconciled(let report) = event { reports.append(report) }
            }
            return reports
        }()
        async let selection: Void = {
            for await _ in await coordinator.ingest(
                selection: ["IMG_1001.jpg", "100CANON/IMG_1000.jpg"], in: fixture.root, urgent: true
            ) {}
        }()
        let reports = await walk
        await selection

        #expect(reports.allSatisfy { $0.markedMissing.isEmpty })
        #expect(try await library.missingFileIDs().isEmpty)
        #expect(try await library.items(GridQuery()).count == 40)
    }

    /// The whole point of the drop: a file from a folder that was never scanned
    /// arrives in the grid on its own.
    @Test("A file dropped from an unscanned folder is added")
    func droppedFileIsAdded() async throws {
        let fixture = try Fixture(fileCount: 6, subfolders: false)
        let library = try makeLibrary(fixture.libraryDir)

        for await _ in await ScanCoordinator(library: library)
            .ingest([fixture.root.appendingPathComponent("IMG_1002.jpg")]) {}

        let items = try await library.items(GridQuery())
        #expect(items.count == 1)
        #expect(items.first?.filename == "IMG_1002.jpg")
        #expect(items.first?.url.lastPathComponent == "IMG_1002.jpg")
        #expect(FileManager.default.fileExists(atPath: try #require(items.first).url.path))
    }

    @Test("A folder emptied down to nothing still reconciles")
    func emptiedRootReconciles() async throws {
        let fixture = try Fixture(fileCount: 6)
        let library = try makeLibrary(fixture.libraryDir)
        for await _ in await ScanCoordinator(library: library).ingest([fixture.root]) {}

        // Every file gone, the folder still there. This produces no batches at
        // all, so a reconciliation keyed off the first resolved file would skip
        // the one case that matters most: the whole card is empty.
        for url in try FileManager.default.contentsOfDirectory(
            at: fixture.root.appendingPathComponent("100CANON"),
            includingPropertiesForKeys: nil
        ) {
            try FileManager.default.removeItem(at: url)
        }
        for url in try FileManager.default.contentsOfDirectory(at: fixture.root, includingPropertiesForKeys: nil)
        where url.lastPathComponent != "100CANON" {
            try FileManager.default.removeItem(at: url)
        }

        var reports: [ReconciliationReport] = []
        for await event in await ScanCoordinator(library: library).ingest([fixture.root]) {
            if case .reconciled(let report) = event { reports.append(report) }
        }

        let report = try #require(reports.first)
        #expect(report.skipped == nil)
        #expect(report.markedMissing.count == 7)
        #expect(try await library.missingFileIDs().count == 7)
    }

    /// A NAS walk outruns its three hashing slots by orders of magnitude, and
    /// every batch handed on parks a task per file in the volume's queue. With
    /// hashing stalled outright, what waits must stay at the cap — not grow to
    /// the size of the tree — and lifting the stall must still finish the scan.
    @Test("A stalled volume holds only a bounded backlog")
    func backlogIsBounded() async throws {
        let fixture = try Fixture(fileCount: 300)
        let library = try makeLibrary(fixture.libraryDir)
        let smb: ScanCoordinator.VolumeProbing = { url in
            guard var traits = VolumeProbe.traits(for: url) else { return nil }
            traits.supportsPersistentIDs = false
            return traits
        }
        let traits = try #require(smb(fixture.root))
        let scheduler = ScanScheduler()
        let queue = await scheduler.queue(for: traits)

        // Hashing makes no progress until the blockers are cancelled.
        var blockers: [Task<Void, Never>] = []
        for _ in 0..<traits.bandwidthBoundConcurrency {
            blockers.append(Task {
                try? await queue.run(.bandwidthBound, priority: WorkPriority(rawValue: 1000)) {
                    try await Task.sleep(for: .seconds(600))
                }
            })
        }
        while await queue.inFlight(.bandwidthBound) < traits.bandwidthBoundConcurrency {
            try await Task.sleep(for: .milliseconds(1))
        }

        let batchSize = 10, batchesInFlight = 4
        let coordinator = ScanCoordinator(
            library: library, scheduler: scheduler,
            batchSize: batchSize, batchesInFlight: batchesInFlight, probeVolume: smb
        )
        let scan = Task { for await _ in await coordinator.ingest([fixture.root]) {} }

        let cap = batchSize * batchesInFlight
        let deadline = ContinuousClock().now + .seconds(10)
        while await queue.queueDepth(.bandwidthBound) < cap, ContinuousClock().now < deadline {
            try await Task.sleep(for: .milliseconds(1))
        }
        // Long enough for an unbounded scan to queue all 300 on this machine.
        try await Task.sleep(for: .milliseconds(500))
        #expect(await queue.queueDepth(.bandwidthBound) == cap)

        for blocker in blockers { blocker.cancel() }
        await scan.value
        #expect(try await library.itemIDs(GridQuery()).count == 300)
    }

    @Test("A volume that supports no persistent IDs still reconciles")
    func contentHashedScanReconciles() async throws {
        let fixture = try Fixture(fileCount: 6)
        let library = try makeLibrary(fixture.libraryDir)

        // The ordinary NAS: no persistent IDs, so every file is identified by
        // content hash. `hasUnidentifiedFiles` is only safe because a
        // successful rehash overwrites the `.needsContentHash` verdict — if it
        // ever stopped doing that, this feature would go silently dead on
        // exactly the volumes it was built for.
        //
        // The real volume with one trait bent, not an invented one: the walker
        // derives volume identity itself, and file rows are written against
        // that. A wholly fake `VolumeID` makes every batch fail registration,
        // which looks like a passing test and exercises nothing.
        let smb: ScanCoordinator.VolumeProbing = { url in
            guard var traits = VolumeProbe.traits(for: url) else { return nil }
            traits.supportsPersistentIDs = false
            return traits
        }

        for await _ in await ScanCoordinator(library: library, probeVolume: smb).ingest([fixture.root]) {}
        #expect(try await library.missingFileIDs().isEmpty)

        try FileManager.default.removeItem(at: fixture.root.appendingPathComponent("100CANON/IMG_1000.jpg"))

        var reports: [ReconciliationReport] = []
        for await event in await ScanCoordinator(library: library, probeVolume: smb).ingest([fixture.root]) {
            if case .reconciled(let report) = event { reports.append(report) }
        }

        let report = try #require(reports.first)
        #expect(report.skipped == nil)
        #expect(report.markedMissing.count == 1)
    }

    @Test("An unmounted volume is offline, not a folder full of missing files")
    func unmountedVolumeMarksNothing() async throws {
        let fixture = try Fixture(fileCount: 6)
        let library = try makeLibrary(fixture.libraryDir)

        // A real first scan, so there are rows to falsely mark. Half this test
        // is establishing that there was something to lose.
        for await _ in await ScanCoordinator(library: library).ingest([fixture.root]) {}
        #expect(try await library.items(GridQuery()).count == 6)

        // Now the share drops: the mount point stops resolving while the files
        // the walker already knows about are still listed. Their files are
        // fine, the drive is asleep, and marking them is the Lightroom failure
        // this guard exists to prevent.
        let mountPoint = try #require(VolumeProbe.traits(for: fixture.root)).mountPoint
        let unmounted: ScanCoordinator.VolumeProbing = { url in
            url.standardizedFileURL == mountPoint.standardizedFileURL ? nil : VolumeProbe.traits(for: url)
        }

        var reports: [ReconciliationReport] = []
        for await event in await ScanCoordinator(library: library, probeVolume: unmounted).ingest([fixture.root]) {
            if case .reconciled(let report) = event { reports.append(report) }
        }

        #expect(try #require(reports.first).skipped == .volumeUnmounted)
        #expect(try await library.missingFileIDs().isEmpty)
        // And the grid stays browsable, which is the point of not marking them.
        #expect(try await library.items(GridQuery()).count == 6)
    }

    @Test("A renamed root marks nothing missing")
    func renamedRootMarksNothing() async throws {
        let fixture = try Fixture(fileCount: 4)
        let library = try makeLibrary(fixture.libraryDir)
        for await _ in await ScanCoordinator(library: library).ingest([fixture.root]) {}

        // The user renames the folder in Finder. Every file is still on the
        // disk, under a path we no longer know — the relink case, and the one
        // where marking four files missing would be both alarming and wrong.
        let moved = fixture.root.deletingLastPathComponent().appendingPathComponent("Shoot-Renamed")
        try FileManager.default.moveItem(at: fixture.root, to: moved)
        defer { try? FileManager.default.moveItem(at: moved, to: fixture.root) }

        for await _ in await ScanCoordinator(library: library).ingest([fixture.root]) {}
        #expect(try await library.missingFileIDs().isEmpty)
        #expect(try await library.items(GridQuery()).count == 4)
    }

    @Test("A scan that resolves nothing says so, instead of finishing quietly")
    func structuralFailureIsReported() async throws {
        let fixture = try Fixture(fileCount: 4)
        let library = try makeLibrary(fixture.libraryDir)

        // The volume the coordinator registers is not the one the walker writes
        // files against, so the matcher rejects every batch. This is the exact
        // shape that made three tests in this file pass over an empty database:
        // no items, no error, and a number in a counter nobody can interpret.
        let mismatched: ScanCoordinator.VolumeProbing = { url in
            guard var traits = VolumeProbe.traits(for: url) else { return nil }
            traits.id = VolumeID(rawValue: "not-the-volume-the-walker-found")
            return traits
        }

        // Small batches, so one broken volume produces several failures. They
        // must all carry the same cause: a banner that renders one row per
        // failure would shout five times about one problem.
        var failures: [ScanCoordinator.Failure] = []
        var final: ScanCoordinator.Progress?
        let coordinator = ScanCoordinator(library: library, batchSize: 2, probeVolume: mismatched)
        for await event in await coordinator.ingest([fixture.root]) {
            switch event {
            case .failed(let failure): failures.append(failure)
            case .finished(let progress): final = progress
            default: break
            }
        }

        #expect(failures.count > 1)
        #expect(failures.allSatisfy { $0.kind == .unregistered })
        #expect(Set(failures.map(\.cause)).count == 1)
        // The cause names the volume the walker wrote files against — the one
        // that is *missing* from the library, not the one we registered.
        #expect(failures.allSatisfy {
            if case .volume = $0.cause { return true } else { return false }
        })
        // The message is shown to the user, so it has to say something.
        #expect(failures.allSatisfy { !$0.message.isEmpty })
        #expect(try #require(final).failures > 0)
        #expect(try await library.items(GridQuery()).isEmpty)
    }

    @Test("An ordinary scan reports no failures")
    func healthyScanHasNoFailures() async throws {
        let fixture = try Fixture(fileCount: 4)
        let library = try makeLibrary(fixture.libraryDir)

        var failures = 0
        var final: ScanCoordinator.Progress?
        for await event in await ScanCoordinator(library: library).ingest([fixture.root]) {
            switch event {
            case .failed: failures += 1
            case .finished(let progress): final = progress
            default: break
            }
        }

        // The other half of the pair: a banner that cries wolf on every healthy
        // drop is worth as little as no banner at all.
        #expect(failures == 0)
        #expect(try #require(final).failures == 0)
    }

    @Test("Nested dropped roots do not produce duplicates")
    func nestedRootsDeduplicated() async throws {
        let fixture = try Fixture(fileCount: 4)
        let library = try makeLibrary(fixture.libraryDir)
        let nested = fixture.root.appendingPathComponent("100CANON")

        var final: ScanCoordinator.Progress?
        // Dropping a folder and its own subfolder together is an ordinary
        // mistake; each file must still appear exactly once.
        for await event in await ScanCoordinator(library: library).ingest([fixture.root, nested]) {
            if case .finished(let p) = event { final = p }
        }

        let progress = try #require(final)
        #expect(progress.new == 4)
        #expect(progress.discovered == progress.new + progress.companions)
    }

    @Test("Progress is emitted while the scan is still running")
    func progressStreams() async throws {
        let fixture = try Fixture(fileCount: 3)
        let library = try makeLibrary(fixture.libraryDir)

        var sawProgressBeforeFinish = false
        var finished = false
        for await event in await ScanCoordinator(library: library).ingest([fixture.root]) {
            switch event {
            case .progress: if !finished { sawProgressBeforeFinish = true }
            case .finished: finished = true
            default: break
            }
        }
        #expect(sawProgressBeforeFinish)
    }

    @Test("INVARIANT: a full scan leaves every source file byte-identical")
    func scanNeverModifiesSourceMedia() async throws {
        let fixture = try Fixture(fileCount: 6)
        let before = try treeDigest(fixture.root)
        #expect(!before.isEmpty)

        let library = try makeLibrary(fixture.libraryDir)
        for await _ in await ScanCoordinator(library: library).ingest([fixture.root]) {}

        let after = try treeDigest(fixture.root)

        // Invariant 1: this app never modifies, moves, renames or deletes source
        // media. Content AND modification date must be untouched — a scan that
        // bumped mtime would silently invalidate every cached thumbnail.
        #expect(after == before, "scan modified source media")
        #expect(after.count == before.count, "scan added or removed files")
    }
}

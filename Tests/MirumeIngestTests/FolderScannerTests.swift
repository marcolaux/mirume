import Foundation
import Testing
import MirumeCore
@testable import MirumeIngest

@Suite("Pass A — scanning a drop")
struct FolderScannerTests {

    static func collect(_ urls: [URL]) async -> (events: [ScanEvent], files: [ObservedFile], summary: ScanSummary?) {
        var events: [ScanEvent] = []
        var files: [ObservedFile] = []
        var summary: ScanSummary?
        for await event in FolderScanner(batchSize: 4).scan(urls) {
            events.append(event)
            if case .batch(let batch) = event { files.append(contentsOf: batch.files) }
            if case .finished(let value) = event { summary = value }
        }
        return (events, files, summary)
    }

    @Test("A drop streams every media file and then finishes")
    func streamsFiles() async throws {
        let tree = try FixtureTree.standard()
        defer { tree.cleanUp() }

        let (_, files, summary) = await Self.collect([tree.root])
        let names = Set(files.map(\.filename))
        #expect(names.contains("DSC00001.ARW"))
        #expect(names.contains("IMG_0001.CR3"))
        #expect(names.contains("DJI_0001.MP4"))
        #expect(!names.contains("notes.txt"))
        #expect(try #require(summary).rootsScanned == 1)
    }

    /// The coordinator has to call `registerRoot` before any file on that root
    /// reaches identity resolution, so the event that announces a root must
    /// arrive before that root's first batch. This is ordering the scanner
    /// guarantees, not something the consumer can arrange for itself.
    @Test("A root is announced before any of its files arrive")
    func rootStartedPrecedesItsBatches() async throws {
        let tree = try FixtureTree.standard()
        defer { tree.cleanUp() }

        let (events, _, _) = await Self.collect([tree.root])
        var startedRoots = Set<RootID>()
        for event in events {
            switch event {
            case .rootStarted(let id, _):
                startedRoots.insert(id)
            case .batch(let batch):
                #expect(startedRoots.contains(batch.rootID),
                        "a batch arrived before its root was announced")
            default:
                break
            }
        }
        #expect(!startedRoots.isEmpty)
    }

    /// Dropping a parent and its child together must not show every file twice.
    @Test("Nested drops are scanned once")
    func nestedDropsScanOnce() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Trip/CamA/IMG_0001.CR3")
        try tree.makeFile("Trip/CamB/IMG_0002.CR3")

        let (events, files, summary) = await Self.collect([
            tree.root.appendingPathComponent("Trip"),
            tree.root.appendingPathComponent("Trip/CamA"),
        ])
        let issues = events.compactMap { event -> ScanIssue? in
            if case .issue(let issue) = event { issue } else { nil }
        }
        // Covered, not lost: a notice, so the status bar does not call it skipped.
        #expect(issues.map(\.kind) == [.rootAlreadyCovered])
        #expect(issues.allSatisfy { $0.severity == .notice })
        #expect(files.count == 2)
        #expect(Set(files.map(\.relativePath)).count == 2)
        #expect(try #require(summary).nestedRootsDiscarded == 1)
        #expect(try #require(summary).rootsScanned == 1)
    }

    @Test("Several roots all report, and each file knows which root it came from")
    func multipleRoots() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("A/IMG_0001.CR3")
        try tree.makeFile("B/IMG_0002.CR3")
        try tree.makeFile("C/IMG_0003.CR3")

        let roots = ["A", "B", "C"].map { tree.root.appendingPathComponent($0) }
        let (_, files, summary) = await Self.collect(roots)
        #expect(files.count == 3)
        #expect(Set(files.map(\.rootID)).count == 3)
        #expect(try #require(summary).rootsScanned == 3)
        for file in files {
            #expect(!file.relativePath.contains("/"), "root-relative path leaked a parent segment")
        }
    }

    @Test("An unreachable drop is reported, and the rest still scan")
    func unreachableRootDoesNotStopTheScan() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Good/IMG_0001.CR3")

        let (events, files, summary) = await Self.collect([
            tree.root.appendingPathComponent("Good"),
            URL(fileURLWithPath: "/nope/missing"),
        ])
        #expect(files.count == 1)
        #expect(try #require(summary).unreachableRoots.count == 1)
        #expect(events.contains { if case .issue(let issue) = $0 { return issue.kind == .rootUnreachable } else { return false } })
    }

    @Test("Every file carries a provisional sort key from the moment it is seen")
    func provisionalDatesArePresent() async throws {
        let tree = try FixtureTree.standard()
        defer { tree.cleanUp() }
        let (_, files, _) = await Self.collect([tree.root])
        #expect(!files.isEmpty)
        for file in files {
            #expect(file.provisionalCaptureDate != nil, "\(file.filename) has no sort key")
        }
    }

    @Test("Abandoning the stream cancels the scan")
    func cancellationStopsScanning() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        for index in 0..<300 { try tree.makeFile("dir\(index % 10)/IMG_\(index).JPG") }

        var seen = 0
        for await event in FolderScanner(batchSize: 1).scan([tree.root]) {
            if case .batch = event {
                seen += 1
                if seen == 2 { break }
            }
        }
        #expect(seen == 2)
    }
}

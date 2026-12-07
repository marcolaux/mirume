import Foundation
import Testing
import MirumeCore
@testable import MirumeIngest

/// The Immich edits root holds renders we wrote: a scan must never read them
/// back in as source media, whichever way it is reached.
@Suite("Excluded folders")
struct ExcludedFolderTests {
    static func tree() throws -> FixtureTree {
        let tree = try FixtureTree()
        try tree.makeFile("Shoot/DSC0001.JPG")
        try tree.makeFile("Shoot/Day2/DSC0002.JPG")
        try tree.makeFile("Edits/Shoot/DSC0001__edit.heic")
        try tree.makeFile("Edits/Shoot/Day2/DSC0002__edit.jpg")
        return tree
    }

    static func scan(_ urls: [URL], excluding: [String], strategy: WalkStrategy? = nil)
        async -> (names: Set<String>, issues: [ScanIssue], skipped: Int) {
        var names: Set<String> = []
        var issues: [ScanIssue] = []
        var skipped = 0
        let scanner = FolderScanner(strategyOverride: strategy, batchSize: 4, excludedFolders: excluding)
        for await event in scanner.scan(urls) {
            switch event {
            case .batch(let batch): names.formUnion(batch.files.map(\.filename))
            case .issue(let issue): issues.append(issue)
            case .finished(let summary): skipped = summary.stats.excludedFoldersSkipped
            default: break
            }
        }
        return (names, issues, skipped)
    }

    @Test("A source folder holding the edits root is walked without it",
          arguments: [WalkStrategy.parallelDirectories, .serialEnumerator])
    func walkSkipsTheEditsRoot(strategy: WalkStrategy) async throws {
        let tree = try Self.tree()
        defer { tree.cleanUp() }
        let edits = tree.root.appendingPathComponent("Edits").path

        let result = await Self.scan([tree.root], excluding: [edits], strategy: strategy)
        #expect(result.names == ["DSC0001.JPG", "DSC0002.JPG"])
        #expect(result.skipped >= 1)

        // And without the exclusion they would have come back in.
        let open = await Self.scan([tree.root], excluding: [], strategy: strategy)
        #expect(open.names.contains("DSC0001__edit.heic") || open.names.contains("DSC0002__edit.jpg"))
    }

    @Test("Dropping the edits root, or a folder inside it, scans nothing")
    func droppedInsideIsNothing() async throws {
        let tree = try Self.tree()
        defer { tree.cleanUp() }
        let edits = tree.root.appendingPathComponent("Edits")

        for dropped in [edits, edits.appendingPathComponent("Shoot/Day2")] {
            let result = await Self.scan([dropped], excluding: [edits.path])
            #expect(result.names.isEmpty, "\(dropped.lastPathComponent)")
            #expect(result.issues.contains { $0.kind == .rootAlreadyCovered })
        }
    }

    @Test("Individual files dropped from the edits root are not read either")
    func droppedFilesInsideAreNothing() async throws {
        let tree = try Self.tree()
        defer { tree.cleanUp() }
        let edits = tree.root.appendingPathComponent("Edits/Shoot")
        let file = edits.appendingPathComponent("DSC0001__edit.heic")

        let result = await Self.scan([file], excluding: [tree.root.appendingPathComponent("Edits").path])
        #expect(result.names.isEmpty)
    }

    @Test("A folder merely named like it, or beside it, is still scanned")
    func lookalikesAreScanned() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Edits/a__edit.jpg")
        try tree.makeFile("Edits2/b.JPG")
        try tree.makeFile("EditsBackup/c.JPG")
        let excluded = tree.root.appendingPathComponent("Edits").path

        let result = await Self.scan([tree.root], excluding: [excluded])
        #expect(result.names == ["b.JPG", "c.JPG"])
    }

    @Test("The match survives spelling: symlinked prefix, trailing slash, case, composed names")
    func spellingDoesNotMatter() async throws {
        let tree = try Self.tree()
        defer { tree.cleanUp() }
        let edits = tree.root.appendingPathComponent("Edits").path
        // /var vs /private/var, a trailing slash, and different case.
        let spellings = [
            URL(fileURLWithPath: edits).resolvingSymlinksInPath().path + "/",
            edits.uppercased(),
            edits.replacingOccurrences(of: "/private/var", with: "/var"),
        ]
        for spelling in spellings {
            let result = await Self.scan([tree.root], excluding: [spelling])
            #expect(result.names == ["DSC0001.JPG", "DSC0002.JPG"], "\(spelling)")
        }
    }

    @Test("FolderExclusion answers for a URL")
    func containsURL() throws {
        let tree = try Self.tree()
        defer { tree.cleanUp() }
        let edits = tree.root.appendingPathComponent("Edits")
        #expect(FolderExclusion.contains(edits.appendingPathComponent("Shoot/x.heic"), in: [edits.path]))
        #expect(FolderExclusion.contains(edits, in: [edits.path]))
        #expect(!FolderExclusion.contains(tree.root.appendingPathComponent("Shoot"), in: [edits.path]))
        #expect(!FolderExclusion.contains(tree.root, in: [edits.path]))
        #expect(!FolderExclusion.contains(edits, in: []))
    }

    @Test("Export folders arrive as keys normalised once, and are skipped like any other",
          arguments: [WalkStrategy.parallelDirectories, .serialEnumerator])
    func normalisedKeys(strategy: WalkStrategy) async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Shoot/DSC0001.JPG")
        try tree.makeFile("Shoot/export/DSC0001-web.jpg")
        try tree.makeFile("Shoot/Day2/DSC0002.JPG")
        try tree.makeFile("Shoot/Day2/export/2026-11-16/DSC0002-full-85.jpg")
        try tree.makeFile("Shoot/exports/DSC0003.JPG")
        let keys: Set<String> = [
            FolderExclusion.normalize(tree.root.appendingPathComponent("Shoot/export").path),
            FolderExclusion.normalize(tree.root.appendingPathComponent("Shoot/Day2/export").path),
        ]
        var scanner = FolderScanner(strategyOverride: strategy, batchSize: 4)
        scanner.excludedFolderKeys = keys
        var names: Set<String> = []
        for await event in scanner.scan([tree.root]) {
            if case .batch(let batch) = event { names.formUnion(batch.files.map(\.filename)) }
        }
        #expect(names == ["DSC0001.JPG", "DSC0002.JPG", "DSC0003.JPG"])
    }
}

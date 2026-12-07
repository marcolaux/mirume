import Foundation
import Testing
import MirumeCore
@testable import MirumeIngest

@Suite("Pass A enumeration")
struct DirectoryWalkTests {

    @Test("Both walk strategies produce identical records")
    func strategiesAgree() async throws {
        let tree = try FixtureTree.standard()
        defer { tree.cleanUp() }

        let serial = await tree.walk(strategy: .serialEnumerator)
        let parallel = await tree.walk(strategy: .parallelDirectories)

        let serialPaths = Set(serial.files.map(\.relativePath))
        let parallelPaths = Set(parallel.files.map(\.relativePath))
        #expect(serialPaths == parallelPaths)
        #expect(serial.stats.filesEmitted == parallel.stats.filesEmitted)
    }

    /// The regression test for a bug that shipped silently in the first draft:
    /// `standardizedFileURL` rewrites `/private/tmp` to `/tmp`, the root path
    /// then failed to prefix-match the enumerated URLs, and the fallback
    /// returned the bare filename — flattening every subfolder into the root.
    /// Nothing threw and no count changed, so only a structural assertion
    /// catches it.
    @Test("Relative paths keep their full depth")
    func relativePathsKeepDepth() async throws {
        let tree = try FixtureTree.standard()
        defer { tree.cleanUp() }

        for strategy in WalkStrategy.allCases {
            let result = await tree.walk(strategy: strategy)
            let raw = try #require(result.files.first { $0.filename == "DSC00001.ARW" })
            #expect(raw.relativePath == "A7IV/100MEDIA/DSC00001.ARW",
                    "\(strategy.rawValue) produced \(raw.relativePath)")
            #expect(result.stats.unplaceableEntries == 0)
            // And the path must actually resolve back to a real file.
            let rebuilt = tree.root.appendingPathComponent(raw.relativePath)
            #expect(FileManager.default.fileExists(atPath: rebuilt.path))
        }
    }

    @Test("A URL outside the root is reported, never guessed at")
    func unplaceableURLReturnsNil() {
        let candidates = ObservedFileBuilder.rootPathCandidates(for: URL(fileURLWithPath: "/Volumes/NAS/Trip"))
        #expect(ObservedFileBuilder.relativePath(
            of: URL(fileURLWithPath: "/Volumes/NAS/Other/IMG.JPG"), rootPathCandidates: candidates
        ) == nil)
        #expect(ObservedFileBuilder.relativePath(
            of: URL(fileURLWithPath: "/Volumes/NAS/Trip/CamA/IMG.JPG"), rootPathCandidates: candidates
        ) == "CamA/IMG.JPG")
    }

    @Test("The /private path rewrite does not detach files from their root")
    func privatePathAliasing() {
        // `/tmp` is a symlink to `/private/tmp`, and standardizing rewrites one
        // into the other. Both spellings have to resolve.
        let candidates = ObservedFileBuilder.rootPathCandidates(for: URL(fileURLWithPath: "/tmp/drop"))
        #expect(candidates.contains("/tmp/drop"))
        #expect(ObservedFileBuilder.relativePath(
            of: URL(fileURLWithPath: "/private/tmp/drop/A/IMG.JPG"), rootPathCandidates: candidates
        ) == "A/IMG.JPG")
    }

    @Test("Companions are emitted, unsupported files are not")
    func companionsSurvive() async throws {
        let tree = try FixtureTree.standard()
        defer { tree.cleanUp() }
        let result = await tree.walk()

        let names = Set(result.files.map(\.filename))
        // Tier 1 log detection needs the Sony XML; the ratings reader needs the
        // sidecar. If Pass A drops these they cannot be recovered later.
        #expect(names.contains("C0001M01.XML"))
        #expect(names.contains("DSC00001.xmp"))
        #expect(names.contains("DJI_0001.LRV"))
        #expect(!names.contains("notes.txt"))

        let lrv = try #require(result.files.first { $0.filename == "DJI_0001.LRV" })
        #expect(lrv.kind == .companion)
        #expect(!lrv.kind.isDisplayable)
    }

    @Test("Hidden folders and packages are not descended into")
    func skipsHiddenAndPackages() async throws {
        let tree = try FixtureTree.standard()
        defer { tree.cleanUp() }
        let result = await tree.walk()
        let paths = Set(result.files.map(\.relativePath))
        #expect(!paths.contains { $0.hasPrefix(".hidden") })
        #expect(!paths.contains { $0.contains("Old.photoslibrary") })
    }

    @Test("Dropping a package directly is reported rather than silently empty")
    func packageRootIsReported() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Library.photoslibrary/originals/a.JPG")

        let walk = DirectoryWalk(
            root: tree.root.appendingPathComponent("Library.photoslibrary"),
            rootID: RootID(), volumeID: VolumeID(rawValue: "test"),
            options: WalkOptions(strategy: .parallelDirectories)
        )
        let stats = await walk.run { _ in }
        #expect(stats.issues.contains { $0.kind == .rootIsPackage })
    }

    @Test("Sizes and modification dates come back populated")
    func metadataPopulated() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("A/IMG_0001.CR3", bytes: 4096)

        let result = await tree.walk()
        let file = try #require(result.files.first)
        #expect(file.size == 4096)
        #expect(file.modificationDate != nil)
        // The provisional sort key must exist from the first moment — the grid
        // orders on it long before Pass B runs.
        #expect(file.provisionalCaptureDate?.source == .filesystemModification)
    }

    @Test("The nil-key fallback still yields sizes and dates")
    func nilKeyFallback() async throws {
        let tree = try FixtureTree.standard()
        defer { tree.cleanUp() }
        let result = await tree.walk(keySet: .none)
        let raw = try #require(result.files.first { $0.filename == "DSC00001.ARW" })
        #expect(raw.size > 0)
        #expect(raw.modificationDate != nil)
        #expect(raw.relativePath == "A7IV/100MEDIA/DSC00001.ARW")
    }

    /// Invariant 1, at the ingest layer. Pass A must be indistinguishable from
    /// not having run at all.
    @Test("Scanning never modifies the tree")
    func scanningIsReadOnly() async throws {
        let tree = try FixtureTree.standard()
        defer { tree.cleanUp() }

        let before = tree.snapshot()
        for strategy in WalkStrategy.allCases {
            _ = await tree.walk(strategy: strategy, emitsUnsupportedFiles: true)
        }
        let after = tree.snapshot()

        #expect(before.count == after.count)
        for (path, original) in before {
            let current = try #require(after[path], "\(path) disappeared during a scan")
            #expect(current.size == original.size)
            #expect(current.modified == original.modified, "mtime changed for \(path)")
        }
    }

    @Test("Cancellation stops the walk")
    func cancellation() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        for index in 0..<400 { try tree.makeFile("dir\(index % 20)/IMG_\(index).JPG") }

        let walk = DirectoryWalk(
            root: tree.root, rootID: RootID(), volumeID: VolumeID(rawValue: "test"),
            options: WalkOptions(batchSize: 1, concurrency: 1)
        )
        let task = Task { await walk.run { _ in try? await Task.sleep(for: .milliseconds(5)) } }
        try await Task.sleep(for: .milliseconds(20))
        task.cancel()
        let stats = await task.value
        #expect(stats.filesEmitted < 400)
    }
}

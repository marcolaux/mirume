import Foundation
import Testing
import MirumeCore
@testable import MirumeIngest

/// Dropping individual files, not folders.
///
/// This used to add nothing at all: every root went into the tree walker, which
/// asked `contentsOfDirectory` for a `.mov` and got an error it filed as an
/// unreadable directory. The drop looked accepted and the grid stayed empty.
@Suite("Dropped files")
struct DroppedFilesTests {

    @Test("A dropped file becomes its folder plus a one-name selection")
    func fileBecomesFolderRoot() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Trip/clip.mov")

        let result = RootDeduplicator.reduce([tree.root.appendingPathComponent("Trip/clip.mov")])
        #expect(result.roots.count == 1)
        #expect(result.roots.first?.url.lastPathComponent == "Trip")
        #expect(result.roots.first?.selection == ["clip.mov"])
    }

    /// Ten clips off one card must not register ten sources in the sidebar.
    @Test("Files sharing a folder collapse into one root")
    func filesGroupByFolder() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Trip/a.mov")
        try tree.makeFile("Trip/b.mov")
        try tree.makeFile("Other/c.mov")

        let result = RootDeduplicator.reduce([
            tree.root.appendingPathComponent("Trip/a.mov"),
            tree.root.appendingPathComponent("Trip/b.mov"),
            tree.root.appendingPathComponent("Other/c.mov"),
        ])
        #expect(result.roots.count == 2)
        let trip = result.roots.first { $0.url.lastPathComponent == "Trip" }
        #expect(trip?.selection == ["a.mov", "b.mov"])
        #expect(result.roots.first { $0.url.lastPathComponent == "Other" }?.selection == ["c.mov"])
    }

    @Test("A file inside a dropped folder stays discarded, not promoted to a root")
    func fileInsideDroppedFolderDiscarded() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Trip/clip.mov")

        let result = RootDeduplicator.reduce([
            tree.root.appendingPathComponent("Trip"),
            tree.root.appendingPathComponent("Trip/clip.mov"),
        ])
        #expect(result.roots.count == 1)
        #expect(result.roots.first?.selection == nil)
        #expect(result.nested.count == 1)
    }

    @Test("Dropped .mov files are scanned and emitted")
    func scanEmitsDroppedFiles() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Card/a.mov")
        try tree.makeFile("Card/b.MOV")
        try tree.makeFile("Card/ignored.mov")

        var files: [ObservedFile] = []
        for await event in FolderScanner().scan([
            tree.root.appendingPathComponent("Card/a.mov"),
            tree.root.appendingPathComponent("Card/b.MOV"),
        ]) {
            if case .batch(let batch) = event { files.append(contentsOf: batch.files) }
        }

        #expect(files.count == 2)
        #expect(Set(files.map(\.relativePath)) == ["a.mov", "b.MOV"])
        #expect(files.allSatisfy { $0.kind == .video })
        // The unselected sibling proves the root is not walked as a folder.
        #expect(!files.contains { $0.filename == "ignored.mov" })
    }

    /// `(root, relativePath)` is how a file's location is stored, and the grid
    /// rebuilds the URL by appending one to the other. A root that was the file
    /// itself would produce `…/clip.mov/clip.mov` and never open.
    @Test("The rebuilt URL is the file the user dropped")
    func rebuiltURLResolves() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Card/a.mov")
        let dropped = tree.root.appendingPathComponent("Card/a.mov")

        var roots: [RootID: URL] = [:]
        var files: [ObservedFile] = []
        for await event in FolderScanner().scan([dropped]) {
            switch event {
            case .rootStarted(let id, let url): roots[id] = url
            case .batch(let batch): files.append(contentsOf: batch.files)
            default: break
            }
        }

        let file = try #require(files.first)
        let root = try #require(roots[file.rootID])
        let rebuilt = URL(filePath: root.path, directoryHint: .isDirectory)
            .appending(path: file.relativePath, directoryHint: .notDirectory)
        #expect(rebuilt.resolvingSymlinksInPath() == dropped.resolvingSymlinksInPath())
        #expect(FileManager.default.fileExists(atPath: rebuilt.path))
    }

    /// A file found during a walk is counted and forgotten. One the user
    /// dragged in by hand has to say why it is not in the grid.
    @Test("An unsupported dropped file raises an issue rather than vanishing")
    func unsupportedDroppedFileIsExplained() async throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeFile("Card/notes.txt")

        var issues: [ScanIssue] = []
        var files: [ObservedFile] = []
        for await event in FolderScanner().scan([tree.root.appendingPathComponent("Card/notes.txt")]) {
            switch event {
            case .issue(let issue): issues.append(issue)
            case .batch(let batch): files.append(contentsOf: batch.files)
            default: break
            }
        }

        #expect(files.isEmpty)
        #expect(issues.contains { $0.kind == .droppedFileUnsupported })
    }
}

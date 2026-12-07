import Foundation
import MirumeCore
@testable import MirumeIngest

/// Builds a throwaway tree that looks like a real card dump: nested camera
/// folders, RAW+JPEG pairs, companions, a hidden folder and a package.
struct FixtureTree {
    let root: URL

    init(name: String = UUID().uuidString) throws {
        root = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("mirume-tests")
            .appendingPathComponent(name)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    func makeFile(_ relativePath: String, bytes: Int = 16) throws {
        let url = root.appendingPathComponent(relativePath)
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true
        )
        try Data(repeating: 0x41, count: bytes).write(to: url)
    }

    func makeDirectory(_ relativePath: String) throws {
        try FileManager.default.createDirectory(
            at: root.appendingPathComponent(relativePath), withIntermediateDirectories: true
        )
    }

    func cleanUp() { try? FileManager.default.removeItem(at: root) }

    /// The standard shape used by most tests here.
    static func standard() throws -> FixtureTree {
        let tree = try FixtureTree()
        try tree.makeFile("A7IV/100MEDIA/DSC00001.ARW")
        try tree.makeFile("A7IV/100MEDIA/DSC00001.JPG")
        try tree.makeFile("A7IV/100MEDIA/DSC00001.xmp")
        try tree.makeFile("A7IV/101MEDIA/DSC00002.ARW")
        try tree.makeFile("A7IV/XDROOT/Clip/C0001M01.XML")
        try tree.makeFile("R5/100CANON/IMG_0001.CR3")
        try tree.makeFile("R5/100CANON/notes.txt")
        try tree.makeFile("Drone/DJI_0001.MP4")
        try tree.makeFile("Drone/DJI_0001.LRV")
        try tree.makeFile(".hidden/secret.JPG")
        try tree.makeFile("Old.photoslibrary/originals/inside.JPG")
        return tree
    }

    func walk(
        strategy: WalkStrategy = .parallelDirectories,
        keySet: ResourceKeySet = .full,
        emitsUnsupportedFiles: Bool = false
    ) async -> (files: [ObservedFile], stats: WalkStats) {
        let walk = DirectoryWalk(
            root: root,
            rootID: RootID(),
            volumeID: VolumeID(rawValue: "test"),
            options: WalkOptions(
                keySet: keySet, strategy: strategy, batchSize: 4, concurrency: 4,
                emitsUnsupportedFiles: emitsUnsupportedFiles
            )
        )
        let collected = Collected()
        let stats = await walk.run { await collected.add($0) }
        return (await collected.files, stats)
    }

    actor Collected {
        var files: [ObservedFile] = []
        func add(_ batch: [ObservedFile]) { files.append(contentsOf: batch) }
    }

    /// Every file in the tree with its size and mtime — the input to the
    /// read-only invariant check.
    func snapshot() -> [String: (size: Int64, modified: Date?)] {
        var result: [String: (Int64, Date?)] = [:]
        let keys: Set<URLResourceKey> = [.fileSizeKey, .contentModificationDateKey, .isRegularFileKey]
        guard let enumerator = FileManager.default.enumerator(
            at: root, includingPropertiesForKeys: Array(keys)
        ) else { return [:] }
        while let url = enumerator.nextObject() as? URL {
            guard let values = try? url.resourceValues(forKeys: keys),
                  values.isRegularFile == true else { continue }
            result[url.path] = (Int64(values.fileSize ?? 0), values.contentModificationDate)
        }
        return result.mapValues { (size: $0.0, modified: $0.1) }
    }
}

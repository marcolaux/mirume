import Testing
import Foundation
@testable import MirumeMedia

/// A loadable `.cube` for the store's tests. The entries are a plain ramp —
/// deterministic, so two writes of the same text produce the same bytes and
/// therefore the same digest, which is what the dedupe case leans on.
private func makeCubeText(title: String) throws -> String {
    let dimension = 2
    var text = "TITLE \"\(title)\"\nLUT_3D_SIZE \(dimension)\n"
    let step = 1.0 / Double(dimension - 1)
    for blue in 0..<dimension {
        for green in 0..<dimension {
            for red in 0..<dimension {
                text += "\(Double(red) * step) \(Double(green) * step) \(Double(blue) * step)\n"
            }
        }
    }
    return text
}

private func writeCube(
    _ text: String,
    directory: URL,
    named name: String
) throws -> URL {
    let url = directory.appending(path: name)
    try text.write(to: url, atomically: true, encoding: .utf8)
    return url
}

private func makeDirectory() throws -> URL {
    let url = URL(fileURLWithPath: NSTemporaryDirectory())
        .appending(path: "lutstore-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
    return url
}

private func contents(_ directory: URL) throws -> Set<String> {
    let items = try FileManager.default.contentsOfDirectory(atPath: directory.path)
    return Set(items)
}

@Suite("LUT store")
struct LUTStoreTests {
    @Test("An import round-trips: entry, digest-named file, loadable table")
    func importRoundTrip() throws {
        let storeDirectory = try makeDirectory()
        let sourceDirectory = try makeDirectory()
        defer { for directory in [storeDirectory, sourceDirectory] { try? FileManager.default.removeItem(at: directory) } }

        let source = try writeCube(try makeCubeText(title: "Portra"), directory: sourceDirectory, named: "My Look.cube")
        let store = LUTStore(directory: storeDirectory)

        let entry = try store.importLUT(at: source)
        #expect(entry.name == "Portra")
        #expect(!entry.digest.isEmpty)

        let listed = try #require(try store.list().first)
        #expect(listed == entry)

        let cube = try #require(try store.cube(for: entry.digest))
        #expect(cube.dimension == 2)
        // The file on disk is the digest, not the display name it came with.
        let files = try contents(storeDirectory)
        #expect(files.contains("\(entry.digest).cube"))
        let digestFiles = files.filter { $0.hasSuffix(".cube") }
        #expect(digestFiles.count == 1)
    }

    @Test("The same bytes under two filenames dedupe to one entry and one file")
    func dedupesByDigest() throws {
        let storeDirectory = try makeDirectory()
        let sourceDirectory = try makeDirectory()
        defer { for directory in [storeDirectory, sourceDirectory] { try? FileManager.default.removeItem(at: directory) } }

        let text = try makeCubeText(title: "Same Look")
        let first = try writeCube(text, directory: sourceDirectory, named: "First.cube")
        let second = try writeCube(text, directory: sourceDirectory, named: "Second.cube")
        let store = LUTStore(directory: storeDirectory)

        let firstEntry = try store.importLUT(at: first)
        let secondEntry = try store.importLUT(at: second)
        #expect(firstEntry == secondEntry)
        #expect(try store.list().count == 1)
        #expect(try contents(storeDirectory).filter { $0.hasSuffix(".cube") }.count == 1)
    }

    @Test("A rename persists across a fresh LUTStore of the same folder")
    func renamePersists() throws {
        let storeDirectory = try makeDirectory()
        let sourceDirectory = try makeDirectory()
        defer { for directory in [storeDirectory, sourceDirectory] { try? FileManager.default.removeItem(at: directory) } }

        let source = try writeCube(try makeCubeText(title: "Portra"), directory: sourceDirectory, named: "look.cube")
        let store = LUTStore(directory: storeDirectory)
        let entry = try store.importLUT(at: source)

        try store.rename(entry.digest, to: "Renamed")

        let reopened = LUTStore(directory: storeDirectory)
        // The plain ramp reads as a display look, and the detection rides
        // along with the entry through the rename.
        #expect(try reopened.list() == [StoredLUT(digest: entry.digest, name: "Renamed",
                                                  inputDomain: .displaySRGB, domainEvidence: .display)])
    }

    @Test("A remove deletes the entry and the table file")
    func removesEntryAndFile() throws {
        let storeDirectory = try makeDirectory()
        let sourceDirectory = try makeDirectory()
        defer { for directory in [storeDirectory, sourceDirectory] { try? FileManager.default.removeItem(at: directory) } }

        let source = try writeCube(try makeCubeText(title: "Portra"), directory: sourceDirectory, named: "look.cube")
        let store = LUTStore(directory: storeDirectory)
        let entry = try store.importLUT(at: source)

        try store.remove(entry.digest)
        #expect(try store.list().isEmpty)
        #expect(try store.cube(for: entry.digest) == nil)
        #expect(try contents(storeDirectory).filter { $0.hasSuffix(".cube") }.isEmpty)

        // Removing something the library never had must be named, not silently
        // swallowed — a UI's delete button that does nothing is a bug-hider.
        #expect(throws: LUTStoreError.notFound(digest: "nope")) {
            try store.remove("nope")
        }
        #expect(throws: LUTStoreError.notFound(digest: "nope")) {
            try store.rename("nope", to: "Whatever")
        }
    }

    @Test("A retire hides the entry from the picker but keeps the table resolving")
    func retireKeepsTheLook() throws {
        let storeDirectory = try makeDirectory()
        let sourceDirectory = try makeDirectory()
        defer { for directory in [storeDirectory, sourceDirectory] { try? FileManager.default.removeItem(at: directory) } }

        let source = try writeCube(try makeCubeText(title: "Portra"), directory: sourceDirectory, named: "look.cube")
        let store = LUTStore(directory: storeDirectory)
        let entry = try store.importLUT(at: source)

        try store.retire(entry.digest)
        // Out of the picker…
        #expect(try store.list().isEmpty)
        // …but a recipe that names the digest still finds its table: the
        // whole point — photos edited with the LUT do not break.
        #expect(try store.cube(for: entry.digest) != nil)
        let retired = try #require(try store.list(includingRetired: true).first)
        #expect(retired.isRetired && retired.digest == entry.digest && retired.name == "Portra")
        // The flag survives a fresh store on the same folder.
        #expect(try LUTStore(directory: storeDirectory).list(includingRetired: true).first?.isRetired == true)

        // Restore lists it again under its name.
        try store.restore(entry.digest)
        #expect(try store.list() == [StoredLUT(digest: entry.digest, name: "Portra",
                                               inputDomain: .displaySRGB, domainEvidence: .display)])

        // Retiring twice is idempotent; an unknown digest is named.
        try store.retire(entry.digest)
        try store.retire(entry.digest)
        #expect(throws: LUTStoreError.notFound(digest: "nope")) { try store.retire("nope") }
        #expect(throws: LUTStoreError.notFound(digest: "nope")) { try store.restore("nope") }
    }

    @Test("Re-importing a retired LUT's bytes lists it again instead of duplicating it")
    func reimportRestores() throws {
        let storeDirectory = try makeDirectory()
        let sourceDirectory = try makeDirectory()
        defer { for directory in [storeDirectory, sourceDirectory] { try? FileManager.default.removeItem(at: directory) } }

        let source = try writeCube(try makeCubeText(title: "Portra"), directory: sourceDirectory, named: "look.cube")
        let store = LUTStore(directory: storeDirectory)
        let entry = try store.importLUT(at: source)
        try store.rename(entry.digest, to: "My Portra")
        try store.retire(entry.digest)

        let again = try store.importLUT(at: source)
        #expect(again.digest == entry.digest)
        #expect(!again.isRetired)
        #expect(try store.list() == [StoredLUT(digest: entry.digest, name: "My Portra",
                                               inputDomain: .displaySRGB, domainEvidence: .display)])
        #expect(try contents(storeDirectory).filter { $0.hasSuffix(".cube") }.count == 1)
    }

    @Test("A cube Finder dropped into the folder is reconciled: indexed and renamed")
    func reconcilesFinderStray() throws {
        let storeDirectory = try makeDirectory()
        defer { try? FileManager.default.removeItem(at: storeDirectory) }

        // Written straight into the store's folder — the import path never
        // saw this file.
        let stray = try writeCube(try makeCubeText(title: "Stray Look"), directory: storeDirectory, named: "dropped here.cube")
        let store = LUTStore(directory: storeDirectory)

        let listed = try store.list()
        #expect(listed.count == 1)
        #expect(listed.first?.name == "Stray Look")

        // The stray has been renamed to its digest, so the catalog addresses
        // it the same way as an imported one.
        let digest = try #require(listed.first?.digest)
        #expect(try contents(storeDirectory).contains("\(digest).cube"))
        #expect(FileManager.default.fileExists(atPath: stray.path) == false)

        // Reconciling again is a no-op, not a second entry.
        #expect(try store.list() == listed)
    }

    @Test("A corrupt import throws and leaves the library untouched")
    func corruptImportLeavesLibraryUntouched() throws {
        let storeDirectory = try makeDirectory()
        let sourceDirectory = try makeDirectory()
        defer { for directory in [storeDirectory, sourceDirectory] { try? FileManager.default.removeItem(at: directory) } }

        let corrupt = try writeCube("not a cube at all\n", directory: sourceDirectory, named: "broken.cube")
        let store = LUTStore(directory: storeDirectory)

        #expect(throws: CubeLUTError.missingSize(corrupt)) {
            try store.importLUT(at: corrupt)
        }

        // No entry, no copied file, not even an index — the throw happened
        // before the library was touched at all.
        #expect(try store.list().isEmpty)
        #expect(try contents(storeDirectory).filter { $0.hasSuffix(".cube") }.isEmpty)
    }

    @Test("The original of an import survives byte-identical")
    func originalSurvivesByteIdentical() throws {
        let storeDirectory = try makeDirectory()
        let sourceDirectory = try makeDirectory()
        defer { for directory in [storeDirectory, sourceDirectory] { try? FileManager.default.removeItem(at: directory) } }

        let source = try writeCube(try makeCubeText(title: "Portra"), directory: sourceDirectory, named: "My Look.cube")
        let before = try Data(contentsOf: source)
        let beforeAttributes = try FileManager.default.attributesOfItem(atPath: source.path)

        let store = LUTStore(directory: storeDirectory)
        _ = try store.importLUT(at: source)

        // The copy must not be a move or a rewrite: the app touches no file
        // it was not handed, and this assertion is the read-only invariant at
        // the store's boundary.
        #expect(FileManager.default.fileExists(atPath: source.path))
        let after = try Data(contentsOf: source)
        #expect(after == before)
        let afterAttributes = try FileManager.default.attributesOfItem(atPath: source.path)
        #expect(
            afterAttributes[.modificationDate] as? Date == beforeAttributes[.modificationDate] as? Date
        )
    }

    @Test("An absent folder is the ordinary empty library, not an error")
    func absentFolderIsEmptyLibrary() throws {
        let store = LUTStore(directory: URL(fileURLWithPath: NSTemporaryDirectory())
            .appending(path: "lutstore-absent-\(UUID().uuidString)"))

        #expect(try store.list().isEmpty)
        #expect(try store.cube(for: "any") == nil)
    }
}
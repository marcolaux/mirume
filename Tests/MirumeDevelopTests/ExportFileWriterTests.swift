import Darwin
import Foundation
import Testing
@testable import MirumeDevelop

/// The rule behind every export: a new file under a free name, never over
/// anything, nothing left behind.
@Suite("Export file writer")
struct ExportFileWriterTests {
    func folder() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("export-writer-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    func names(in folder: URL) throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: folder.path).sorted()
    }

    @Test("Free names are numbered -2, -3…, and nothing is left behind")
    func numbering() throws {
        let dir = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let first = try ExportFileWriter.writeNew(Data("1".utf8), base: "IMG_1-web", ext: "jpg", in: dir)
        let second = try ExportFileWriter.writeNew(Data("2".utf8), base: "IMG_1-web", ext: "jpg", in: dir)
        let third = try ExportFileWriter.writeNew(Data("3".utf8), base: "IMG_1-web", ext: "jpg", in: dir)
        #expect([first, second, third].map(\.lastPathComponent) == ["IMG_1-web.jpg", "IMG_1-web-2.jpg", "IMG_1-web-3.jpg"])
        #expect(try names(in: dir) == ["IMG_1-web-2.jpg", "IMG_1-web-3.jpg", "IMG_1-web.jpg"], "no temporary files")
        #expect(try Data(contentsOf: first) == Data("1".utf8))
    }

    @Test("An existing file is never replaced")
    func neverReplaces() throws {
        let dir = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let existing = dir.appendingPathComponent("IMG_1.jpg")
        try Data("original".utf8).write(to: existing)
        let written = try ExportFileWriter.writeNew(Data("export".utf8), base: "IMG_1", ext: "jpg", in: dir)
        #expect(written.lastPathComponent == "IMG_1-2.jpg")
        #expect(try Data(contentsOf: existing) == Data("original".utf8))
    }

    @Test("A name taken between the check and the move is skipped, not replaced")
    func raceIsSkipped() throws {
        let dir = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        // The file system reports the first name taken, as if another writer
        // had just created it.
        let racing = ExportFileWriter.FileSystem(
            renameExclusive: { from, to in
                to.hasSuffix("/IMG_1.jpg") ? EEXIST : (renamex_np(from, to, UInt32(RENAME_EXCL)) == 0 ? 0 : errno)
            },
            link: ExportFileWriter.FileSystem.live.link
        )
        let written = try ExportFileWriter.writeNew(Data("x".utf8), base: "IMG_1", ext: "jpg", in: dir, fileSystem: racing)
        #expect(written.lastPathComponent == "IMG_1-2.jpg")
        #expect(try names(in: dir) == ["IMG_1-2.jpg"])
    }

    @Test("Many writers at once get distinct names")
    func parallelWriters() async throws {
        let dir = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let urls = await withTaskGroup(of: URL?.self) { group in
            for index in 0..<24 {
                group.addTask { try? ExportFileWriter.writeNew(Data("\(index)".utf8), base: "IMG_1", ext: "jpg", in: dir) }
            }
            var all: [URL] = []
            for await url in group { if let url { all.append(url) } }
            return all
        }
        #expect(urls.count == 24)
        #expect(Set(urls.map(\.lastPathComponent)).count == 24)
        #expect(try names(in: dir).count == 24, "no temporary files")
    }

    @Test("Without an exclusive rename, a link stands in; without links, a non-replacing move")
    func fallbacks() throws {
        let noRename = ExportFileWriter.FileSystem(renameExclusive: { _, _ in ENOTSUP },
                                                   link: ExportFileWriter.FileSystem.live.link)
        let nothing = ExportFileWriter.FileSystem(renameExclusive: { _, _ in ENOTSUP }, link: { _, _ in ENOTSUP })
        for system in [noRename, nothing] {
            let dir = try folder()
            defer { try? FileManager.default.removeItem(at: dir) }
            try Data("original".utf8).write(to: dir.appendingPathComponent("IMG_1.jpg"))
            let written = try ExportFileWriter.writeNew(Data("export".utf8), base: "IMG_1", ext: "jpg", in: dir,
                                                        fileSystem: system)
            #expect(written.lastPathComponent == "IMG_1-2.jpg")
            #expect(try Data(contentsOf: written) == Data("export".utf8))
            #expect(try Data(contentsOf: dir.appendingPathComponent("IMG_1.jpg")) == Data("original".utf8))
            #expect(try names(in: dir) == ["IMG_1-2.jpg", "IMG_1.jpg"], "no temporary files")
        }
    }

    @Test("Any other failure says what it was")
    func otherErrorsSurface() throws {
        let dir = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let full = ExportFileWriter.FileSystem(renameExclusive: { _, _ in ENOSPC }, link: { _, _ in ENOSPC })
        #expect(throws: POSIXError(.ENOSPC)) {
            _ = try ExportFileWriter.writeNew(Data("x".utf8), base: "IMG_1", ext: "jpg", in: dir, fileSystem: full)
        }
        #expect(try names(in: dir).isEmpty, "the temporary file is gone")
    }

    @Test("A long name is shortened to fit, on a character boundary")
    func longNames() throws {
        let long = String(repeating: "ä", count: 200)   // 400 UTF-8 bytes as typed, 600 decomposed
        func decomposed(_ text: String) -> Int { text.decomposedStringWithCanonicalMapping.utf8.count }
        let fitted = ExportFileWriter.fitted(long, ext: "jpg")
        #expect(decomposed(fitted) <= ExportFileWriter.maximumNameBytes - 6 - 3)
        #expect(fitted.allSatisfy { $0 == "ä" })
        #expect(ExportFileWriter.fitted("IMG_1-web", ext: "jpg") == "IMG_1-web")
        let dir = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let written = try ExportFileWriter.writeNew(Data("x".utf8), base: long, ext: "jpg", in: dir)
        #expect(decomposed(written.lastPathComponent) <= 255)
    }
}

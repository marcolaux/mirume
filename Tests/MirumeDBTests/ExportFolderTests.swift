import Foundation
import Testing
import MirumeCore
@testable import MirumeDB

/// The export folders the app writes into inside a source: recorded per
/// source, carried by it, and asked about before any is made.
@Suite("Export folders")
struct ExportFolderTests {
    let camA = "/Users/example/Trip/CamA"

    @Test("Recorded once per source, listed under the source's path; an unknown source is skipped")
    func register() async throws {
        try await withLibrary { library in
            let db = library.database
            try await db.registerExportFolders([
                ExportFolderPlacement(rootPath: camA, relativePath: "Day 1/export"),
                ExportFolderPlacement(rootPath: camA, relativePath: "Day 1/export"),
                ExportFolderPlacement(rootPath: "/Nowhere", relativePath: "export"),
            ])
            #expect(try await db.exportFolderPaths() == ["/Users/example/Trip/CamA/Day 1/export"])
        }
    }

    @Test("Files under a folder are found by whole components: export, not export2")
    func libraryFilesUnder() async throws {
        try await withLibrary { library in
            let files = [
                observedFile(root: library.rootA, volume: library.local, path: "Day 1/IMG_1.jpg", inode: 9001),
                observedFile(root: library.rootA, volume: library.local, path: "Day 1/export2/IMG_2.jpg", inode: 9002),
                observedFile(root: library.rootA, volume: library.local, path: "Day 2/Selects/IMG_3.jpg", inode: 9003),
            ]
            _ = try await library.matcher.resolve(files)
            let db = library.database
            func holds(_ folder: String) async throws -> Bool {
                try await db.hasLibraryFiles(under: ExportFolderPlacement(rootPath: camA, relativePath: folder))
            }
            #expect(try await holds("Day 1/export") == false)
            #expect(try await holds("Day 1/export2") == true)
            #expect(try await holds("Day 2/Selects") == true)
            #expect(try await holds("Day 2/Selects/") == true)
            #expect(try await holds("Day 2") == true)
            #expect(try await holds("Day 3") == false)
            #expect(try await holds("") == true, "the source itself")
            #expect(try await db.hasLibraryFiles(
                under: ExportFolderPlacement(rootPath: "/Users/example/Trip/CamB", relativePath: "Day 2")) == false)
        }
    }

    @Test("Removing a source takes its export folders; undoing the removal brings them back")
    func removalRoundTrip() async throws {
        try await withLibrary { library in
            let db = library.database
            try await db.registerExportFolders([
                ExportFolderPlacement(rootPath: camA, relativePath: "export"),
                ExportFolderPlacement(rootPath: "/Users/example/Trip/CamB", relativePath: "export"),
            ])
            let removed = try await db.removeRoot(library.rootA)
            #expect(try await db.exportFolderPaths() == ["/Users/example/Trip/CamB/export"])
            try await db.restore(removed)
            #expect(try await db.exportFolderPaths() == ["/Users/example/Trip/CamA/export", "/Users/example/Trip/CamB/export"])
        }
    }
}

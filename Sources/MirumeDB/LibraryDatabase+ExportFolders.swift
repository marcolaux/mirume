import Foundation
import GRDB
import MirumeCore

// Exports inside a library source (the user, 2026-11-16): an export may go
// next to the original, in a subfolder such as `export`, but never come back
// into the library as photos. Every such folder the app writes into is
// recorded here, and every scan skips it (`ScanCoordinator`).

/// An export folder as one source sees it: the source's path, and the
/// folder's path below it.
public struct ExportFolderPlacement: Sendable, Hashable {
    public var rootPath: String
    public var relativePath: String

    public init(rootPath: String, relativePath: String) {
        self.rootPath = rootPath
        self.relativePath = relativePath
    }
}

extension LibraryDatabase {
    /// Records export folders. A placement whose source the library doesn't
    /// hold is skipped; one already recorded keeps its date.
    public func registerExportFolders(_ placements: [ExportFolderPlacement]) async throws {
        guard !placements.isEmpty else { return }
        let now = clock().timeIntervalSince1970
        try await pool.write { db in
            for placement in placements {
                try db.execute(
                    sql: """
                        INSERT OR IGNORE INTO export_folder (root_key, relative_path, created_at)
                        SELECT key, ?, ? FROM root WHERE path = ?
                        """,
                    arguments: [placement.relativePath, now, placement.rootPath]
                )
            }
        }
    }

    /// Every recorded export folder as its source sees it, under the source's
    /// current path.
    public func exportFolders() async throws -> [ExportFolderPlacement] {
        try await pool.read { db in
            try Row.fetchAll(
                db,
                sql: """
                    SELECT root.path AS root_path, export_folder.relative_path
                    FROM export_folder JOIN root ON root.key = export_folder.root_key
                    """
            ).map { ExportFolderPlacement(rootPath: $0["root_path"], relativePath: $0["relative_path"]) }
        }
    }

    /// Every recorded export folder as an absolute path, under its source's
    /// current path (a relinked source carries its folders along).
    public func exportFolderPaths() async throws -> [String] {
        try await pool.read { db in
            try String.fetchAll(
                db,
                sql: """
                    SELECT root.path || '/' || export_folder.relative_path
                    FROM export_folder JOIN root ON root.key = export_folder.root_key
                    ORDER BY 1
                    """
            )
        }
    }

    /// Whether the library holds any file under this folder of this source.
    ///
    /// One range over the `(root_key, relative_path)` index: everything
    /// strictly between `folder/` and `folder0` ('0' follows '/'). The match is
    /// as stored, so the caller passes the folder's name as it is on disk.
    public func hasLibraryFiles(under placement: ExportFolderPlacement) async throws -> Bool {
        var trimmed = placement.relativePath
        while trimmed.hasSuffix("/") { trimmed.removeLast() }
        let folder = trimmed
        guard !folder.isEmpty else {
            // The source itself.
            return try await pool.read { db in
                try Bool.fetchOne(
                    db,
                    sql: "SELECT EXISTS (SELECT 1 FROM file JOIN root ON root.key = file.root_key WHERE root.path = ?)",
                    arguments: [placement.rootPath]
                ) ?? false
            }
        }
        return try await pool.read { db in
            try Bool.fetchOne(
                db,
                sql: """
                    SELECT EXISTS (
                        SELECT 1 FROM file
                        WHERE file.root_key IN (SELECT key FROM root WHERE path = ?)
                          AND file.relative_path > ? AND file.relative_path < ?
                    )
                    """,
                arguments: [placement.rootPath, folder + "/", folder + "0"]
            ) ?? false
        }
    }

    /// Every local folder that is Immich's: media roots and external library
    /// paths, as the account's path mapping has them. A placeholder prefix of
    /// "/" names no folder and is left out.
    public func immichLocalPrefixes() async throws -> [String] {
        try await pool.read { db in
            try String.fetchAll(db, sql: "SELECT DISTINCT local_prefix FROM immich_path_mapping")
                .filter { !$0.trimmingCharacters(in: CharacterSet(charactersIn: "/")).isEmpty }
        }
    }

    /// The paths of the sources that belong to an Immich account.
    public func immichSourceRootPaths() async throws -> [String] {
        try await pool.read { db in
            try String.fetchAll(
                db, sql: "SELECT root.path FROM immich_source JOIN root ON root.key = immich_source.root_key"
            )
        }
    }
}

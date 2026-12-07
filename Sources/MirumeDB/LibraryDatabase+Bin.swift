import Foundation
import GRDB
import MirumeCore

// Mirume's own bin (PLAN.md, "The bins"; the user, 2026-11-08). Moving a
// file to it is a row in `file_bin` and nothing else: the file stays where it
// is, and every scope but the bin's leaves it out. Only Empty Bin, in the app,
// sends the original to the macOS Trash, and then forgets it with
// `removeFiles`.

/// Where Delete may send a file, by facts only the library knows.
public enum BinPlacement: Sendable, Hashable {
    /// Mirume's own bin.
    case local
    /// A file in Immich's media folder. Only the Immich bin may take it, and
    /// never the macOS Trash: those files are the server's.
    case immichMediaRoot
    /// On a camera card, which nothing deletes from.
    case card
}

/// A binned original, as Empty Bin needs it.
public struct BinnedFile: Sendable, Hashable {
    public var id: FileID
    public var url: URL
    /// The source folder it is under. A file that is not there while its
    /// folder is has gone; one whose folder is not there is offline.
    public var rootURL: URL
    /// The disk it was on when the library last saw it. Whatever answers at
    /// `url` on another disk is not this file.
    public var volumeID: VolumeID
    public var placement: BinPlacement

    public init(id: FileID, url: URL, rootURL: URL, volumeID: VolumeID, placement: BinPlacement) {
        self.id = id
        self.url = url
        self.rootURL = rootURL
        self.volumeID = volumeID
        self.placement = placement
    }
}

extension LibraryDatabase {
    /// Moves these files into the bin. Already binned ones keep their date.
    public func moveToBin(_ ids: Set<FileID>) async throws {
        guard !ids.isEmpty else { return }
        let now = clock().timeIntervalSince1970
        try await pool.write { db in
            try db.execute(
                sql: """
                    INSERT OR IGNORE INTO file_bin (file_key, binned_at)
                    SELECT key, ? FROM file WHERE id IN (SELECT value FROM json_each(?))
                    """,
                arguments: [now, Self.jsonIDList(ids)]
            )
        }
    }

    /// Puts these files back where every scope shows them.
    public func restoreFromBin(_ ids: Set<FileID>) async throws {
        guard !ids.isEmpty else { return }
        try await pool.write { db in
            try db.execute(
                sql: """
                    DELETE FROM file_bin
                    WHERE file_key IN (SELECT key FROM file WHERE id IN (SELECT value FROM json_each(?)))
                    """,
                arguments: [Self.jsonIDList(ids)]
            )
        }
    }

    /// Moves virtual copies into Mirume's own bin without touching their
    /// original files. Already binned copies keep their timestamp.
    public func moveVirtualCopiesToBin(_ ids: Set<VirtualCopyID>) async throws {
        guard !ids.isEmpty else { return }
        let now = clock().timeIntervalSince1970
        try await pool.write { db in
            try db.execute(
                sql: """
                    UPDATE virtual_copy
                    SET binned_at = COALESCE(binned_at, ?)
                    WHERE id IN (SELECT value FROM json_each(?))
                    """,
                arguments: [now, Self.jsonList(ids.lazy.map(\.rawValue.uuidString))]
            )
        }
    }

    /// Puts individually binned virtual copies back into normal scopes.
    public func restoreVirtualCopiesFromBin(_ ids: Set<VirtualCopyID>) async throws {
        guard !ids.isEmpty else { return }
        try await pool.write { db in
            try db.execute(
                sql: """
                    UPDATE virtual_copy
                    SET binned_at = NULL
                    WHERE id IN (SELECT value FROM json_each(?))
                    """,
                arguments: [Self.jsonList(ids.lazy.map(\.rawValue.uuidString))]
            )
        }
    }

    /// Individually binned virtual copies (whose original is not itself in
    /// `file_bin`), within a project's membership when one is given.
    public func binnedVirtualCopies(
        in membership: MembershipScope?,
        only ids: Set<VirtualCopyID>? = nil
    ) async throws -> [VirtualCopyID] {
        if let ids, ids.isEmpty { return [] }
        return try await pool.read { db in
            var clauses = [
                "c.binned_at IS NOT NULL",
                "c.file_key NOT IN (SELECT file_key FROM file_bin)",
            ]
            var arguments = StatementArguments()
            if let membership {
                clauses.append("c.file_key IN (SELECT file_key FROM scope_member WHERE scope_key = ?)")
                arguments += [membership.key]
            }
            if let ids {
                clauses.append("c.id IN (SELECT value FROM json_each(?))")
                arguments += [Self.jsonList(ids.lazy.map(\.rawValue.uuidString))]
            }
            return try VirtualCopyID.fetchAll(
                db,
                sql: "SELECT c.id FROM virtual_copy c WHERE " + clauses.joined(separator: " AND "),
                arguments: arguments
            )
        }
    }

    /// Where each of these files may go. A file the library no longer has is
    /// left out.
    public func binPlacements(_ ids: Set<FileID>) async throws -> [FileID: BinPlacement] {
        guard !ids.isEmpty else { return [:] }
        return try await pool.read { db in
            var placements: [FileID: BinPlacement] = [:]
            for row in try Row.fetchAll(
                db,
                sql: Self.placementSelect + " WHERE f.id IN (SELECT value FROM json_each(?))",
                arguments: [Self.jsonIDList(ids)]
            ) {
                let id: FileID = row["id"]
                placements[id] = Self.placement(row)
            }
            return placements
        }
    }

    /// The binned originals, within a project's membership when one is given.
    /// Narrowed to `ids` when it is not nil: emptying a selection.
    public func binnedFiles(in membership: MembershipScope?, only ids: Set<FileID>? = nil) async throws -> [BinnedFile] {
        try await pool.read { db in
            var clauses = ["f.key IN (SELECT file_key FROM file_bin)"]
            var arguments = StatementArguments()
            if let membership {
                clauses.append("f.key IN (SELECT file_key FROM scope_member WHERE scope_key = ?)")
                arguments += [membership.key]
            }
            if let ids {
                clauses.append("f.id IN (SELECT value FROM json_each(?))")
                arguments += [Self.jsonIDList(ids)]
            }
            return try Row.fetchAll(
                db,
                sql: Self.placementSelect + " WHERE " + clauses.joined(separator: " AND "),
                arguments: arguments
            ).map { row in
                let root: String = row["root_path"]
                let relative: String = row["relative_path"]
                let rootURL = URL(filePath: root, directoryHint: .isDirectory)
                return BinnedFile(
                    id: row["id"],
                    url: rootURL.appending(path: relative, directoryHint: .notDirectory),
                    rootURL: rootURL,
                    volumeID: row["volume_id"],
                    placement: Self.placement(row)
                )
            }
        }
    }

    /// The bin's badge: binned originals plus individually binned virtual
    /// copies within the membership, missing or not.
    public func binCount(in membership: MembershipScope?) async throws -> Int {
        try await pool.read { db in
            if let membership {
                let originals = try Int.fetchOne(db, sql: """
                    SELECT count(*) FROM file_bin
                    WHERE file_key IN (SELECT file_key FROM scope_member WHERE scope_key = ?)
                    """, arguments: [membership.key]) ?? 0
                let copies = try Int.fetchOne(db, sql: """
                    SELECT count(*) FROM virtual_copy
                    WHERE binned_at IS NOT NULL
                      AND file_key NOT IN (SELECT file_key FROM file_bin)
                      AND file_key IN (SELECT file_key FROM scope_member WHERE scope_key = ?)
                    """, arguments: [membership.key]) ?? 0
                return originals + copies
            }
            let originals = try Int.fetchOne(db, sql: "SELECT count(*) FROM file_bin") ?? 0
            let copies = try Int.fetchOne(db, sql: """
                SELECT count(*) FROM virtual_copy
                WHERE binned_at IS NOT NULL
                  AND file_key NOT IN (SELECT file_key FROM file_bin)
                """) ?? 0
            return originals + copies
        }
    }

    // Immich's folder by its source rows, and by path as well: a broader source
    // the user added around the media root has rows of its own for the same
    // files, and those are the server's all the same.
    private static let placementSelect = """
        SELECT f.id, f.relative_path, f.volume_id, r.path AS root_path, v.is_card,
               (f.root_key IN (SELECT root_key FROM immich_source WHERE kind = 'mediaRoot')
                OR EXISTS (
                    SELECT 1 FROM immich_path_mapping m
                    WHERE m.kind = 'mediaRoot' AND rtrim(m.local_prefix, '/') <> ''
                      AND substr(rtrim(r.path, '/') || '/' || f.relative_path, 1,
                                 length(rtrim(m.local_prefix, '/')) + 1) = rtrim(m.local_prefix, '/') || '/'
                )) AS in_media_root
        FROM file f
        JOIN root r ON r.key = f.root_key
        JOIN volume v ON v.id = f.volume_id
        """

    private static func placement(_ row: Row) -> BinPlacement {
        if row["is_card"] as Bool { return .card }
        if row["in_media_root"] as Bool { return .immichMediaRoot }
        return .local
    }
}

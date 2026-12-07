import Foundation
import GRDB
import MirumeCore

/// A second version of a file, held only in the library.
public struct VirtualCopy: Sendable, Hashable {
    public var id: VirtualCopyID
    public var fileID: FileID
    /// "Copy 1", "Copy 2". Unique within the file while the copy exists.
    public var number: Int
    public var createdAt: Date

    public var assetID: AssetID { AssetID(fileID, copy: id) }
}

// MARK: - Making and removing copies

/// Virtual copies: every write here is to `virtual_copy`, one of our own
/// tables. A copy never touches, duplicates or sits beside the file it is a
/// version of (invariant 1) — and its rating never reaches an `.xmp` sidecar,
/// which can only describe one version of a file and describes the original's.
extension LibraryDatabase {
    /// Makes a new virtual copy of a version.
    ///
    /// The copy takes the *edits* of the version it was made from and none of
    /// its judgements: a copy is made to try something different, so it starts
    /// unrated and without a note, but with the same colour interpretation the
    /// user was looking at. An interpretation the user chose for the original
    /// is copied rather than followed, so changing one version later does not
    /// quietly change the other; one that detection settled stays a fact about
    /// the file, and the copy follows it.
    ///
    /// - Returns: nil when the file is no longer in the library.
    public func createVirtualCopy(of source: AssetID) async throws -> VirtualCopy? {
        let id = VirtualCopyID()
        let now = clock()
        return try await pool.write { db in
            guard let fileKey = try Self.fileKey(source.fileID, in: db) else { return nil }

            let number = try Int.fetchOne(
                db,
                sql: "SELECT COALESCE(MAX(number), 0) + 1 FROM virtual_copy WHERE file_key = ?",
                arguments: [fileKey]
            ) ?? 1

            var logOverride = false
            var logProfile: LogProfile?
            var editRecipe: Data?
            var editRecipeHash: String?
            if let sourceCopy = source.copyID {
                if let row = try Row.fetchOne(
                    db,
                    sql: "SELECT log_override, log_profile, edit_recipe, edit_recipe_hash FROM virtual_copy WHERE id = ?",
                    arguments: [sourceCopy]
                ) {
                    logOverride = row["log_override"] ?? false
                    logProfile = row["log_profile"]
                    editRecipe = row["edit_recipe"]
                    editRecipeHash = row["edit_recipe_hash"]
                }
            } else {
                if let row = try Row.fetchOne(
                    db,
                    sql: "SELECT profile FROM log_detection WHERE file_key = ? AND origin = ?",
                    arguments: [fileKey, LogProfileOrigin.userPerClip]
                ) {
                    logOverride = true
                    logProfile = row["profile"]
                }
                if let row = try Row.fetchOne(
                    db, sql: "SELECT recipe, recipe_hash FROM file_edit WHERE file_key = ?", arguments: [fileKey]
                ) {
                    editRecipe = row["recipe"]
                    editRecipeHash = row["recipe_hash"]
                }
            }

            try db.execute(
                sql: """
                    INSERT INTO virtual_copy
                        (id, file_key, number, created_at, log_override, log_profile,
                         edit_recipe, edit_recipe_hash, edit_updated_at)
                    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                arguments: [id, fileKey, number, now.timeIntervalSince1970, logOverride, logProfile,
                            editRecipe, editRecipeHash, editRecipe == nil ? nil : now.timeIntervalSince1970]
            )
            return VirtualCopy(id: id, fileID: source.fileID, number: number, createdAt: now)
        }
    }

    /// A file's virtual copies, in the order they were made.
    public func virtualCopies(of fileID: FileID) async throws -> [VirtualCopy] {
        try await pool.read { db in
            try Row.fetchAll(
                db,
                sql: """
                    SELECT id, number, created_at FROM virtual_copy
                    WHERE file_key = (SELECT key FROM file WHERE id = ?) ORDER BY number
                    """,
                arguments: [fileID]
            ).compactMap { row in
                guard let id: VirtualCopyID = row["id"] else { return nil }
                return VirtualCopy(
                    id: id,
                    fileID: fileID,
                    number: row["number"] ?? 0,
                    createdAt: Date(timeIntervalSince1970: row["created_at"] ?? 0)
                )
            }
        }
    }

    /// Deletes virtual copies. Only ever our own rows — the file each was a
    /// version of is untouched, on disk and in the library.
    ///
    /// - Returns: what went, for `restore(_:)` to put back.
    @discardableResult
    public func removeVirtualCopies(_ ids: [VirtualCopyID]) async throws -> RemovedRecords {
        guard !ids.isEmpty else { return RemovedRecords() }
        return try await pool.write { db in
            var records = RemovedRecords()
            for start in stride(from: 0, to: ids.count, by: 400) {
                let chunk = Array(ids[start..<min(start + 400, ids.count)])
                let placeholders = databaseQuestionMarks(count: chunk.count)
                let arguments = StatementArguments(chunk.map { $0.databaseValue })
                let rows = try Row.fetchAll(
                    db, sql: "SELECT * FROM virtual_copy WHERE id IN (\(placeholders))", arguments: arguments
                )
                records.copyIDs += rows.compactMap { $0["id"] as VirtualCopyID? }
                Self.append(&records, table: "virtual_copy", rows: rows)
                // The copies' snapshots go with them by cascade; read out
                // first, so the undo brings them back too.
                if try db.tableExists("edit_snapshot") {
                    Self.append(&records, table: "edit_snapshot", rows: try Row.fetchAll(
                        db, sql: "SELECT * FROM edit_snapshot WHERE copy_id IN (\(placeholders))",
                        arguments: arguments))
                }
                try db.execute(sql: "DELETE FROM virtual_copy WHERE id IN (\(placeholders))", arguments: arguments)
            }
            return records
        }
    }
}

// MARK: - What each version owns

extension LibraryDatabase {
    /// The rating of one version. An original's goes to `rating`, where the
    /// sidecar reader and writer see it; a copy's stays on the copy.
    public func setRating(_ rating: Rating, for asset: AssetID) async throws {
        guard let copy = asset.copyID else {
            try await setRating(rating, for: asset.fileID)
            return
        }
        let now = clock().timeIntervalSince1970
        try await pool.write { db in
            try db.execute(
                sql: """
                    UPDATE virtual_copy
                    SET stars = ?, is_rejected = ?, label = ?, rating_updated_at = ?
                    WHERE id = ?
                    """,
                arguments: [rating.stars, rating.isRejected, rating.label, now, copy]
            )
        }
    }

    /// One rating on many versions, in one transaction.
    ///
    /// One commit rather than one per item, because every commit re-runs the
    /// grid's query: a number key on a selection of a few thousand must not
    /// mean a few thousand refetches, and it should land whole or not at all.
    public func setRating(_ rating: Rating, for assets: [AssetID]) async throws {
        guard !assets.isEmpty else { return }
        let now = clock().timeIntervalSince1970
        try await pool.write { db in
            let original = try db.cachedStatement(sql: """
                INSERT INTO rating (file_key, stars, is_rejected, label, updated_at,
                                    sidecar_modification_date, sidecar_written_at)
                VALUES (?, ?, ?, ?, ?, NULL, NULL)
                ON CONFLICT(file_key) DO UPDATE SET
                    stars = excluded.stars,
                    is_rejected = excluded.is_rejected,
                    label = excluded.label,
                    updated_at = excluded.updated_at
                """)
            let copy = try db.cachedStatement(sql: """
                UPDATE virtual_copy
                SET stars = ?, is_rejected = ?, label = ?, rating_updated_at = ?
                WHERE id = ?
                """)
            for asset in assets {
                if let copyID = asset.copyID {
                    try copy.execute(arguments: [rating.stars, rating.isRejected, rating.label, now, copyID])
                } else {
                    let fileKey = try Self.requireFileKey(asset.fileID, in: db)
                    try original.execute(arguments: [fileKey, rating.stars, rating.isRejected, rating.label, now])
                }
            }
        }
    }

    /// Writes, or clears, the note on one version. Same rules as the file
    /// form: nil or whitespace removes it, interior blank lines are kept.
    public func setNote(_ body: String?, for asset: AssetID) async throws {
        guard let copy = asset.copyID else {
            try await setNote(body, for: asset.fileID)
            return
        }
        let trimmed = body?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let note: String? = trimmed.isEmpty ? nil : trimmed
        let now = clock().timeIntervalSince1970
        try await pool.write { db in
            try db.execute(
                sql: "UPDATE virtual_copy SET note = ?, note_updated_at = ? WHERE id = ?",
                arguments: [note, note == nil ? nil : now, copy]
            )
        }
    }

    public func note(for asset: AssetID) async throws -> FileNote? {
        guard let copy = asset.copyID else { return try await note(for: asset.fileID) }
        return try await pool.read { db in try Self.copyNote(copy, in: db) }
    }

    /// The note on one version, and every later version of it. See
    /// `observeNote(for: FileID)` for why this is observed rather than read.
    public func observeNote(for asset: AssetID) -> AsyncValueObservation<FileNote?> {
        guard let copy = asset.copyID else { return observeNote(for: asset.fileID) }
        return ValueObservation
            .trackingConstantRegion { db in try Self.copyNote(copy, in: db) }
            .values(in: pool)
    }

    /// Every version that has a note: originals from `file_note`, copies from
    /// their own rows. The grid's badge source.
    public func observeAssetsWithNotes() -> AsyncValueObservation<Set<AssetID>> {
        ValueObservation
            .trackingConstantRegion { db in
                var result = Set(try FileID.fetchAll(db, sql: Self.filesWithNotesSQL).map { AssetID($0) })
                for row in try Row.fetchAll(
                    db,
                    sql: """
                        SELECT c.id, f.id AS file_id FROM virtual_copy c JOIN file f ON f.key = c.file_key
                        WHERE c.note IS NOT NULL
                        """
                ) {
                    guard let fileID: FileID = row["file_id"], let id: VirtualCopyID = row["id"] else { continue }
                    result.insert(AssetID(fileID, copy: id))
                }
                return result
            }
            .values(in: pool)
    }

    private static func copyNote(_ copy: VirtualCopyID, in db: Database) throws -> FileNote? {
        guard
            let row = try Row.fetchOne(
                db, sql: "SELECT note, note_updated_at FROM virtual_copy WHERE id = ?", arguments: [copy]
            ),
            let body: String = row["note"]
        else { return nil }
        return FileNote(body: body, updatedAt: Date(timeIntervalSince1970: row["note_updated_at"] ?? 0))
    }

    // MARK: Colour interpretation

    /// A copy's own colour interpretation.
    ///
    /// - Returns: `.none` when the copy follows its file — detection, the
    ///   camera override, and the original's automatic answer all apply to it as
    ///   they do to the original. `.some(answer)` when the user gave this copy
    ///   an answer of its own, which outranks every one of those.
    public func copyLogAssessment(for copy: VirtualCopyID) async throws -> LogAssessment?? {
        try await pool.read { db in
            guard let row = try Row.fetchOne(
                db, sql: "SELECT log_override, log_profile FROM virtual_copy WHERE id = ?", arguments: [copy]
            ), (row["log_override"] as Bool?) == true else { return .none }
            let profile: LogProfile? = row["log_profile"]
            return .some(Self.userAssessment(profile))
        }
    }

    /// The user's choice for one version. An original's is the per-clip answer
    /// in `log_detection`; a copy's is its own, and leaves the file's alone.
    public func setLogAssessment(_ assessment: LogAssessment, for asset: AssetID) async throws {
        guard let copy = asset.copyID else {
            try await setLogAssessment(assessment, for: asset.fileID)
            return
        }
        try await pool.write { db in
            try db.execute(
                sql: "UPDATE virtual_copy SET log_override = 1, log_profile = ? WHERE id = ?",
                arguments: [assessment.profile, copy]
            )
        }
    }

    /// Drops one version's own answer. A copy goes back to following its file.
    public func clearLogAssessment(for asset: AssetID) async throws {
        guard let copy = asset.copyID else {
            try await clearLogAssessment(for: asset.fileID)
            return
        }
        try await pool.write { db in
            try db.execute(
                sql: "UPDATE virtual_copy SET log_override = 0, log_profile = NULL WHERE id = ?",
                arguments: [copy]
            )
        }
    }

    /// A copy's stored answer, in the shape the rest of the log code speaks.
    /// The user gave it, so it carries the per-clip origin that outranks
    /// everything automatic.
    private static func userAssessment(_ profile: LogProfile?) -> LogAssessment {
        guard let profile else { return .notLog(origin: .userPerClip, confidence: .high) }
        return .log(LogDetection(profile: profile, confidence: .high, origin: .userPerClip))
    }
}

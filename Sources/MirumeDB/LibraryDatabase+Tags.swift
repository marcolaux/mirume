import Foundation
import GRDB
import MirumeCore

/// Flat tags — `dc:subject`, a keyword bag — held in `tag` (one row per tag,
/// spelling-agnostically keyed) and `file_tag` (one row per tag on a file,
/// with its provenance).
///
/// Provenance decides what rewrites what: a `.sidecar` row is the scan's
/// reading of what the sidecar currently says, and is deleted by the next
/// reconciliation that no longer sees the keyword; a `.user` row is typed
/// here, survives every scan (DB is the source of truth) and feeds the
/// sidecar write-back. The symmetric edge is deliberate: a user deleting a
/// `.sidecar`-sourced tag deletes its row, and if the sidecar still carries
/// the keyword when it is rewritten, the scan re-imports it as `.sidecar` —
/// the sidecar freshly says so, and that is honest. No tombstones.
/// A tag across a multi-file selection, with how many distinct selected files
/// carry it. `count == totalFiles` means shared by all; `0 < count < totalFiles`
/// means partial.
public struct TagSummary: Sendable, Hashable, Identifiable {
    public var tag: LibraryTag
    public var count: Int

    public var id: TagID { tag.id }

    public init(tag: LibraryTag, count: Int) {
        self.tag = tag
        self.count = count
    }
}

extension LibraryDatabase {

    // MARK: - Reading

    /// The tags on one file, joined to their display spellings, alphabetical.
    public func observeTags(for fileID: FileID) -> AsyncValueObservation<[FileTag]> {
        ValueObservation
            .trackingConstantRegion { db in try Self.tags(for: fileID, in: db) }
            .values(in: pool)
    }

    public func tags(for fileID: FileID) async throws -> [FileTag] {
        try await pool.read { db in try Self.tags(for: fileID, in: db) }
    }

    /// Live tag counts across a set of files, for the multi-selection inspector.
    /// Deduplicates `fileIDs` so virtual copies of one file count once.
    public func observeTagSummary(for fileIDs: [FileID]) -> AsyncValueObservation<[TagSummary]> {
        let unique = Array(Set(fileIDs))
        return ValueObservation
            .trackingConstantRegion { db in try Self.tagSummary(for: unique, in: db) }
            .values(in: pool)
    }

    public func tagSummary(for fileIDs: [FileID]) async throws -> [TagSummary] {
        let unique = Array(Set(fileIDs))
        return try await pool.read { db in try Self.tagSummary(for: unique, in: db) }
    }

    private static func tagSummary(for uniqueFileIDs: [FileID], in db: Database) throws -> [TagSummary] {
        guard !uniqueFileIDs.isEmpty else { return [] }
        var counts: [TagID: (tag: LibraryTag, nameKey: String, count: Int)] = [:]
        for chunk in stride(from: 0, to: uniqueFileIDs.count, by: 400)
            .map({ uniqueFileIDs[$0..<min($0 + 400, uniqueFileIDs.count)] })
        {
            let rows = try Row.fetchAll(
                db,
                sql: """
                    SELECT t.id, t.name, t.name_key, COUNT(DISTINCT ft.file_key) AS file_count
                    FROM file_tag ft
                    JOIN file f ON f.key = ft.file_key
                    JOIN tag t ON t.key = ft.tag_key
                    WHERE f.id IN (\(databaseQuestionMarks(count: chunk.count)))
                    GROUP BY t.key
                    """,
                arguments: StatementArguments(chunk.map { $0.databaseValue })
            )
            for row in rows {
                guard
                    let id: TagID = row["id"],
                    let name: String = row["name"],
                    let nameKey: String = row["name_key"],
                    let count: Int = row["file_count"]
                else { continue }
                if var existing = counts[id] {
                    existing.count += count
                    counts[id] = existing
                } else {
                    counts[id] = (LibraryTag(id: id, name: name), nameKey, count)
                }
            }
        }
        return counts.values
            .sorted { lhs, rhs in
                if lhs.nameKey != rhs.nameKey { return lhs.nameKey < rhs.nameKey }
                return lhs.tag.name < rhs.tag.name
            }
            .map { TagSummary(tag: $0.tag, count: $0.count) }
    }

    /// Read with the `name_key` alongside: identity checks key on the stored
    /// key, not on re-normalizing the display spelling.
    static func tagRows(
        for fileID: FileID, in db: Database
    ) throws -> [(fileTag: FileTag, key: String)] {
        let rows = try Row.fetchAll(
            db,
            sql: """
                SELECT t.id, t.name, t.name_key, ft.source
                FROM file_tag ft
                JOIN tag t ON t.key = ft.tag_key
                WHERE ft.file_key = (SELECT key FROM file WHERE id = ?)
                ORDER BY t.name_key, t.name
                """,
            arguments: [fileID]
        )
        return rows.compactMap { row in
            guard
                let id: TagID = row["id"],
                let name: String = row["name"],
                let key: String = row["name_key"],
                let source: Int = row["source"],
                let tagSource = TagSource(rawValue: source)
            else { return nil }
            return (FileTag(tag: LibraryTag(id: id, name: name), source: tagSource), key)
        }
    }

    fileprivate static func tags(for fileID: FileID, in db: Database) throws -> [FileTag] {
        try Self.tagRows(for: fileID, in: db).map(\.fileTag)
    }

    /// Every tag the library knows, alphabetical, for the filter menu and the
    /// inspector's suggestions.
    public func observeAllTags() -> AsyncValueObservation<[LibraryTag]> {
        ValueObservation
            .trackingConstantRegion { db in try Self.allTags(in: db) }
            .values(in: pool)
    }

    public func allTags() async throws -> [LibraryTag] {
        try await pool.read { db in try Self.allTags(in: db) }
    }

    private static func allTags(in db: Database) throws -> [LibraryTag] {
        let rows = try Row.fetchAll(
            db,
            sql: "SELECT id, name FROM tag ORDER BY name_key, name"
        )
        return rows.compactMap { row in
            guard
                let id: TagID = row["id"],
                let name: String = row["name"]
            else { return nil }
            return LibraryTag(id: id, name: name)
        }
    }

    // MARK: - Keys

    /// The tag a keyword names is found by `name_key` — trimmed, lowercased
    /// app-side (SQLite's `lower()` is ASCII-only), so "Hawaii" and "hawaii"
    /// are the one tag. A row's `name` is only ever its last-written display
    /// spelling: Lightroom, Bridge and Immich all own spellings, and none of
    /// them is this table's.
    static func nameKey(_ name: String) -> String {
        name.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    }

    /// Maps name_keys to the keys of rows that carry them, creating absent
    /// rows. Shared by the user edit and the scan: in both, "the tag exists"
    /// must be settled against the whole `tag` table — not just one file's
    /// rows, where a tag that lives on other files would be re-minted and the
    /// links would name a row that does not exist.
    private static func resolveTags(
        _ spellings: [String: String], in db: Database, createdAt: Date
    ) throws -> [String: Int64] {
        guard !spellings.isEmpty else { return [:] }
        let upsert = try db.cachedStatement(
            sql: """
                INSERT OR IGNORE INTO tag (id, name, name_key, created_at)
                VALUES (?, ?, ?, ?)
                """
        )
        for key in spellings.keys.sorted() {
            // OR IGNORE: a row with this name_key already exists keeps both
            // its id and its spelling; the minted id is then discarded.
            try upsert.execute(
                arguments: [TagID(), spellings[key] ?? key, key, createdAt]
            )
        }
        let keys = Array(spellings.keys)
        var tagKeys: [String: Int64] = [:]
        for chunk in stride(from: 0, to: keys.count, by: 400).map({ keys[$0..<min($0 + 400, keys.count)] }) {
            let rows = try Row.fetchAll(
                db,
                sql: "SELECT key, name_key FROM tag WHERE name_key IN (\(databaseQuestionMarks(count: chunk.count)))",
                arguments: StatementArguments(chunk.map { $0.databaseValue })
            )
            for row in rows {
                guard
                    let tagKey: Int64 = row["key"],
                    let key: String = row["name_key"]
                else { continue }
                tagKeys[key] = tagKey
            }
        }
        return tagKeys
    }

    // MARK: - Tag commands

    /// User edit: replaces the file's set and returns the stored set, in
    /// alphabetical order, for the write-back driver.
    ///
    /// Added keywords become `.user` rows; a keyword whose tag already exists
    /// case-insensitively links to that row and keeps its spelling, and a row
    /// already on the file keeps its source — typing "beach" over the scan's
    /// "Beach" is not a demotion. Removed keywords are deleted regardless of
    /// source: the user outranks the sidecar here, since this very edit drives
    /// the sidecar write-back. Blank keywords are skipped.
    @discardableResult
    public func setTags(_ names: [String], for fileID: FileID) async throws -> [FileTag] {
        try await pool.write { db in
            let now = clock()
            var spellings: [String: String] = [:]
            for name in names {
                let key = Self.nameKey(name)
                if !key.isEmpty, spellings[key] == nil { spellings[key] = name }
            }
            let fileKey = try Self.requireFileKey(fileID, in: db)
            let tagKeys = try Self.resolveTags(spellings, in: db, createdAt: now)

            let existing = try Self.tagRows(for: fileID, in: db)
            let existingKeys = Set(existing.map(\.key))
            let requestedKeys = Set(spellings.keys)

            // Added: link. New rows are `.user`; where the row was already
            // there (possibly `.sidecar` from the scan), OR IGNORE keeps it.
            for key in requestedKeys.subtracting(existingKeys).sorted() {
                try db.execute(
                    sql: "INSERT OR IGNORE INTO file_tag (file_key, tag_key, source, updated_at) VALUES (?, ?, ?, ?)",
                    arguments: [fileKey, tagKeys[key], TagSource.user.rawValue, now]
                )
            }

            // Removed: deleted whatever their provenance was; this edit is the
            // source of truth right now, and its write-back follows. Keyed on
            // name_key — a removed key is by definition not a requested key,
            // so the ids resolved above do not carry it.
            let removedKeys = existingKeys.subtracting(requestedKeys)
            if !removedKeys.isEmpty {
                let keys = Array(removedKeys)
                for chunk in stride(from: 0, to: keys.count, by: 400).map({ keys[$0..<min($0 + 400, keys.count)] }) {
                    try db.execute(
                        sql: """
                            DELETE FROM file_tag
                            WHERE file_key = ?
                              AND tag_key IN (SELECT key FROM tag WHERE name_key IN (\(databaseQuestionMarks(count: chunk.count))))
                            """,
                        arguments: StatementArguments(
                            [fileKey.databaseValue] + chunk.map { $0.databaseValue }
                        )
                    )
                }
            }

            try Self.deleteOrphanTags(in: db)
            return try Self.tags(for: fileID, in: db)
        }
    }

    /// Adds tags to every file in `fileIDs` without disturbing each file's other
    /// tags. Existing rows keep their provenance (`INSERT OR IGNORE`). Returns
    /// the distinct `FileID`s that gained at least one tag, for sidecar
    /// write-back scheduling.
    @discardableResult
    public func addTags(_ names: [String], to fileIDs: [FileID]) async throws -> [FileID] {
        let uniqueFiles = Array(Set(fileIDs))
        guard !uniqueFiles.isEmpty else { return [] }
        var spellings: [String: String] = [:]
        for name in names {
            let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
            let key = Self.nameKey(trimmed)
            if !key.isEmpty, spellings[key] == nil { spellings[key] = trimmed }
        }
        guard !spellings.isEmpty else { return [] }
        let resolvedSpellings = spellings

        return try await pool.write { db in
            let now = clock()
            let tagKeys = try Self.resolveTags(resolvedSpellings, in: db, createdAt: now)
            let orderedTagKeys = resolvedSpellings.keys.sorted().compactMap { tagKeys[$0] }
            guard !orderedTagKeys.isEmpty else { return [] }

            var affected: [FileID] = []
            let insert = try db.cachedStatement(
                sql: "INSERT OR IGNORE INTO file_tag (file_key, tag_key, source, updated_at) VALUES (?, ?, ?, ?)"
            )
            for fileID in uniqueFiles {
                guard let fileKey = try Self.fileKey(fileID, in: db) else { continue }
                var changed = false
                for tagKey in orderedTagKeys {
                    try insert.execute(arguments: [fileKey, tagKey, TagSource.user.rawValue, now])
                    if db.changesCount > 0 { changed = true }
                }
                if changed { affected.append(fileID) }
            }
            return affected
        }
    }

    /// Removes one tag (matched case-insensitively on `name_key`) from every
    /// file in `fileIDs`, cleaning up orphan tags afterwards. Returns the
    /// distinct `FileID`s from which the tag was actually removed.
    @discardableResult
    public func removeTag(_ name: String, from fileIDs: [FileID]) async throws -> [FileID] {
        let key = Self.nameKey(name)
        let uniqueFiles = Array(Set(fileIDs))
        guard !key.isEmpty, !uniqueFiles.isEmpty else { return [] }

        return try await pool.write { db in
            guard let tagKey = try Int64.fetchOne(
                db,
                sql: "SELECT key FROM tag WHERE name_key = ?",
                arguments: [key]
            ) else { return [] }

            var affected: [FileID] = []
            for chunk in stride(from: 0, to: uniqueFiles.count, by: 400)
                .map({ uniqueFiles[$0..<min($0 + 400, uniqueFiles.count)] })
            {
                let matchingRows = try Row.fetchAll(
                    db,
                    sql: """
                        SELECT f.id, f.key
                        FROM file f
                        JOIN file_tag ft ON ft.file_key = f.key
                        WHERE ft.tag_key = ?
                          AND f.id IN (\(databaseQuestionMarks(count: chunk.count)))
                        """,
                    arguments: StatementArguments([tagKey.databaseValue] + chunk.map { $0.databaseValue })
                )
                guard !matchingRows.isEmpty else { continue }
                var fileKeys: [Int64] = []
                fileKeys.reserveCapacity(matchingRows.count)
                for row in matchingRows {
                    if let id: FileID = row["id"], let fileKey: Int64 = row["key"] {
                        affected.append(id)
                        fileKeys.append(fileKey)
                    }
                }
                try db.execute(
                    sql: """
                        DELETE FROM file_tag
                        WHERE tag_key = ?
                          AND file_key IN (\(databaseQuestionMarks(count: fileKeys.count)))
                        """,
                    arguments: StatementArguments([tagKey.databaseValue] + fileKeys.map { $0.databaseValue })
                )
            }
            if !affected.isEmpty {
                try Self.deleteOrphanTags(in: db)
            }
            return affected
        }
    }

    /// The scanner's reconciliation of one batch of sidecar reads — the plan's
    /// rules, in one transaction per batch:
    ///
    /// 1. Every keyword is inserted as a `.sidecar` row, never touching a row
    ///    already there — an existing `.user` row keeps its source.
    /// 2. Rows the sidecar no longer names are deleted, but only
    ///    `.sidecar`-sourced ones: Lightroom removing a keyword the user also
    ///    tagged here keeps the tag, and the next write-back re-adds it to the
    ///    sidecar.
    /// 3. (The rule 2 edge, folded in.) A user deleting a sidecar-sourced tag
    ///    deletes the row; a sidecar later rewritten still carrying the
    ///    keyword re-imports it as `.sidecar` — the file's comment has the
    ///    full shape. No tombstones.
    /// 4. Tags nothing points at anymore go once per batch, not per file.
    ///
    /// An empty keyword list is a real answer: the sidecar exists and names
    /// none, so the file's sidecar-sourced rows go.
    public func reconcileTags(_ batch: [(fileID: FileID, keywords: [String])]) async throws {
        guard !batch.isEmpty else { return }
        try await pool.write { db in
            let now = clock()
            var spellings: [String: String] = [:]
            for entry in batch {
                for keyword in entry.keywords {
                    let key = Self.nameKey(keyword)
                    if !key.isEmpty, spellings[key] == nil { spellings[key] = keyword }
                }
            }
            let tagKeys = try Self.resolveTags(spellings, in: db, createdAt: now)

            for entry in batch {
                let fileKey = try Self.requireFileKey(entry.fileID, in: db)
                var kept: Set<Int64> = []
                for keyword in entry.keywords {
                    let key = Self.nameKey(keyword)
                    guard !key.isEmpty, let tagKey = tagKeys[key] else { continue }
                    kept.insert(tagKey)
                    // OR IGNORE: a row already there keeps its source — the
                    // one thing this insert must never do is demote .user.
                    try db.execute(
                        sql: "INSERT OR IGNORE INTO file_tag (file_key, tag_key, source, updated_at) VALUES (?, ?, ?, ?)",
                        arguments: [fileKey, tagKey, TagSource.sidecar.rawValue, now]
                    )
                }
                try Self.deleteSidecarRows(fileKey: fileKey, keeping: kept, in: db)
            }

            try Self.deleteOrphanTags(in: db)
        }
    }

    /// Deletes the file's `.sidecar` rows that the sidecar no longer names,
    /// chunked so a pathologically keyword-heavy file is still one honest
    /// condition per chunk, not a statement over the variable limit.
    private static func deleteSidecarRows(
        fileKey: Int64, keeping kept: Set<Int64>, in db: Database
    ) throws {
        let kept = Array(kept)
        guard !kept.isEmpty else {
            try db.execute(
                sql: "DELETE FROM file_tag WHERE file_key = ? AND source = ?",
                arguments: [fileKey, TagSource.sidecar.rawValue]
            )
            return
        }
        for chunk in stride(from: 0, to: kept.count, by: 400).map({ kept[$0..<min($0 + 400, kept.count)] }) {
            try db.execute(
                sql: """
                    DELETE FROM file_tag
                    WHERE file_key = ? AND source = ?
                      AND tag_key NOT IN (\(databaseQuestionMarks(count: chunk.count)))
                    """,
                arguments: StatementArguments(
                    [fileKey.databaseValue, TagSource.sidecar.rawValue.databaseValue] + chunk.map(\.databaseValue)
                )
            )
        }
    }

    /// Tags nothing points at anymore go. Once per command, not per file —
    /// the batch is the cleanup's unit.
    private static func deleteOrphanTags(in db: Database) throws {
        try db.execute(
            sql: "DELETE FROM tag WHERE NOT EXISTS (SELECT 1 FROM file_tag WHERE tag_key = tag.key)"
        )
    }

    /// Bulk-merges imported keywords (e.g. from a Capture One catalog) as
    /// `.user` tags so subsequent folder scans never strip them when `.xmp`
    /// sidecars are absent. Existing tags on each file are kept untouched.
    /// Returns the number of newly added file-tag links.
    @discardableResult
    public func mergeUserTags(
        _ batch: [(fileID: FileID, keywords: [String])]
    ) async throws -> Int {
        guard !batch.isEmpty else { return 0 }
        return try await pool.write { db in
            let now = clock()
            var spellings: [String: String] = [:]
            var perFile: [(FileID, [String])] = []
            perFile.reserveCapacity(batch.count)
            for item in batch {
                var keys: [String] = []
                var seen: Set<String> = []
                for kw in item.keywords {
                    let trimmed = kw.trimmingCharacters(in: .whitespacesAndNewlines)
                    let key = Self.nameKey(trimmed)
                    guard !key.isEmpty, seen.insert(key).inserted else { continue }
                    if spellings[key] == nil { spellings[key] = trimmed }
                    keys.append(key)
                }
                if !keys.isEmpty { perFile.append((item.fileID, keys)) }
            }
            guard !perFile.isEmpty else { return 0 }
            let tagKeys = try Self.resolveTags(spellings, in: db, createdAt: now)
            var inserted = 0
            for (fileID, keys) in perFile {
                guard let fileKey = try Self.fileKey(fileID, in: db) else { continue }
                for key in keys {
                    guard let tagKey = tagKeys[key] else { continue }
                    try db.execute(
                        sql: "INSERT OR IGNORE INTO file_tag (file_key, tag_key, source, updated_at) VALUES (?, ?, ?, ?)",
                        arguments: [fileKey, tagKey, TagSource.user.rawValue, now]
                    )
                    inserted += db.changesCount
                }
            }
            return inserted
        }
    }

    // MARK: - Sidecar mapping

    /// A file's root and on-disk location, for the sidecar writers — the
    /// write-back driver resolves a pending `FileID` without the grid's
    /// in-memory contents, which may have changed scope by the time its rest
    /// fires. Nil when the file (or its root) is gone.
    public func fileLocation(_ id: FileID) async throws -> (rootID: RootID, url: URL, relativePath: String)? {
        try await pool.read { db in
            guard
                let row = try Row.fetchOne(
                    db,
                    sql: """
                        SELECT rt.id AS root_id, rt.path, f.relative_path
                        FROM file f
                        JOIN root rt ON rt.key = f.root_key
                        WHERE f.id = ?
                        """,
                    arguments: [id]
                ),
                let rootID: RootID = row["root_id"],
                let rootPath: String = row["path"],
                let relativePath: String = row["relative_path"]
            else { return nil }
            let url = URL(filePath: rootPath, directoryHint: .isDirectory)
                .appending(path: relativePath, directoryHint: .notDirectory)
            return (rootID: rootID, url: url, relativePath: relativePath)
        }
    }

    /// The files a changed sidecar belongs to: `IMG_1234.xmp` answers for
    /// `IMG_1234.CR3` and would answer for a bare `IMG_1234`. The prefix match
    /// insists on exactly one more extension — `IMG_1234.CR2` and
    /// `IMG_1234.jpg` both answer, as a RAW+JPEG pair sharing one sidecar
    /// should — while `IMG_1234.CR3.xmp` does not answer for
    /// `IMG_1234.xmp`'s parent: its remainder carries a second extension, and
    /// `IMG_1234.CR3.xmp` is nobody's media file.
    public func fileIDs(forSidecarAt rootID: RootID, relativePath: String) async throws -> [FileID] {
        let lowered = relativePath.lowercased()
        let stem = lowered.hasSuffix(".xmp") ? String(relativePath.dropLast(4)) : relativePath
        return try await pool.read { db in
            try FileID.fetchAll(
                db,
                sql: """
                    SELECT id FROM file
                    WHERE root_key = (SELECT key FROM root WHERE id = ?)
                      AND (
                        relative_path = ?
                        OR (
                          length(relative_path) > length(?)
                          AND substr(relative_path, 1, length(?) + 1) = ? || '.'
                          AND instr(substr(relative_path, length(?) + 2), '.') = 0
                        )
                      )
                    ORDER BY relative_path
                    """,
                arguments: [
                    rootID, stem,
                    stem, stem, stem,
                    stem,
                ]
            )
        }
    }

    /// Immich mediaRoot paths, for the sidecar write-back gate: the write-back
    /// never reaches under Immich's roots, where the server owns the file.
    public func immichMediaRootPaths() async throws -> [String] {
        try await pool.read { db in
            try String.fetchAll(
                db,
                sql: "SELECT local_prefix FROM immich_path_mapping WHERE kind = 'mediaRoot'"
            )
        }
    }
}
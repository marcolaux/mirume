import Foundation
import GRDB
import MirumeCore

extension LibraryDatabase {

    // MARK: - Album Groups

    public func observeAlbumGroups() -> AsyncValueObservation<[AlbumGroup]> {
        ValueObservation
            .trackingConstantRegion { db in try Self.albumGroups(in: db) }
            .values(in: pool)
    }

    public func albumGroups() async throws -> [AlbumGroup] {
        try await pool.read { db in try Self.albumGroups(in: db) }
    }

    static func albumGroups(in db: Database) throws -> [AlbumGroup] {
        let rows = try Row.fetchAll(
            db,
            sql: """
                SELECT g.id, g.name, g.external_id, g.created_at, p.id AS parent_id
                FROM album_group g
                LEFT JOIN album_group p ON p.key = g.parent_key
                ORDER BY g.created_at, g.name, g.id
                """
        )
        return rows.compactMap { row in
            guard
                let id: AlbumGroupID = row["id"],
                let name: String = row["name"],
                let createdAt: Double = row["created_at"]
            else { return nil }
            return AlbumGroup(
                id: id,
                name: name,
                parentID: row["parent_id"],
                externalID: row["external_id"],
                createdAt: Date(timeIntervalSince1970: createdAt)
            )
        }
    }

    static func albumGroupKey(for id: AlbumGroupID, in db: Database) throws -> Int64? {
        try Int64.fetchOne(db, sql: "SELECT key FROM album_group WHERE id = ?", arguments: [id])
    }

    @discardableResult
    public func createAlbumGroup(name: String, parentID: AlbumGroupID? = nil) async throws -> AlbumGroup {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw AlbumError.emptyName }
        let now = clock()
        let id = AlbumGroupID()
        try await pool.write { db in
            let parentKey = try parentID.flatMap { try Self.albumGroupKey(for: $0, in: db) }
            try db.execute(
                sql: """
                    INSERT INTO album_group (id, name, parent_key, external_id, created_at)
                    VALUES (?, ?, ?, NULL, ?)
                    """,
                arguments: [id, trimmed, parentKey, now.timeIntervalSince1970]
            )
        }
        return AlbumGroup(id: id, name: trimmed, parentID: parentID, externalID: nil, createdAt: now)
    }

    @discardableResult
    public func upsertAlbumGroup(
        externalID: String,
        name: String,
        parentID: AlbumGroupID? = nil
    ) async throws -> (id: AlbumGroupID, created: Bool) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw AlbumError.emptyName }
        let now = clock()
        return try await pool.write { db in
            let parentKey = try parentID.flatMap { try Self.albumGroupKey(for: $0, in: db) }
            if let existingID = try AlbumGroupID.fetchOne(
                db,
                sql: "SELECT id FROM album_group WHERE external_id = ?",
                arguments: [externalID]
            ) {
                try db.execute(
                    sql: "UPDATE album_group SET name = ?, parent_key = ? WHERE id = ?",
                    arguments: [trimmed, parentKey, existingID]
                )
                return (existingID, false)
            }
            let id = AlbumGroupID()
            try db.execute(
                sql: """
                    INSERT INTO album_group (id, name, parent_key, external_id, created_at)
                    VALUES (?, ?, ?, ?, ?)
                    """,
                arguments: [id, trimmed, parentKey, externalID, now.timeIntervalSince1970]
            )
            return (id, true)
        }
    }

    public func renameAlbumGroup(_ id: AlbumGroupID, to name: String) async throws {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw AlbumError.emptyName }
        try await pool.write { db in
            try db.execute(sql: "UPDATE album_group SET name = ? WHERE id = ?", arguments: [trimmed, id])
        }
    }

    public func deleteAlbumGroup(_ id: AlbumGroupID) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM album_group WHERE id = ?", arguments: [id])
        }
    }

    // MARK: - Smart Albums (Smart Views)

    public func observeSmartAlbums() -> AsyncValueObservation<[SmartAlbum]> {
        ValueObservation
            .trackingConstantRegion { db in try Self.smartAlbums(in: db) }
            .values(in: pool)
    }

    public func smartAlbums() async throws -> [SmartAlbum] {
        try await pool.read { db in try Self.smartAlbums(in: db) }
    }

    public func smartAlbum(_ id: SmartAlbumID) async throws -> SmartAlbum? {
        try await pool.read { db in
            try Self.smartAlbums(in: db).first { $0.id == id }
        }
    }

    static func smartAlbums(in db: Database) throws -> [SmartAlbum] {
        let rows = try Row.fetchAll(
            db,
            sql: """
                SELECT s.id, s.name, s.external_id, s.predicate_json, s.created_at, s.updated_at,
                       g.id AS parent_id
                FROM smart_album s
                LEFT JOIN album_group g ON g.key = s.parent_key
                ORDER BY s.created_at, s.name, s.id
                """
        )
        let decoder = JSONDecoder()
        return rows.compactMap { row in
            guard
                let id: SmartAlbumID = row["id"],
                let name: String = row["name"],
                let json: String = row["predicate_json"],
                let data = json.data(using: .utf8),
                let predicate = try? decoder.decode(SmartAlbumPredicate.self, from: data),
                let createdAt: Double = row["created_at"],
                let updatedAt: Double = row["updated_at"]
            else { return nil }
            return SmartAlbum(
                id: id,
                name: name,
                parentID: row["parent_id"],
                externalID: row["external_id"],
                predicate: predicate,
                createdAt: Date(timeIntervalSince1970: createdAt),
                updatedAt: Date(timeIntervalSince1970: updatedAt)
            )
        }
    }

    static func smartAlbumPredicates(for ids: Set<SmartAlbumID>, in db: Database) throws -> [SmartAlbumPredicate] {
        guard !ids.isEmpty else { return [] }
        let placeholders = databaseQuestionMarks(count: ids.count)
        let jsons = try String.fetchAll(
            db,
            sql: "SELECT predicate_json FROM smart_album WHERE id IN (\(placeholders))",
            arguments: StatementArguments(ids.map(\.databaseValue))
        )
        let decoder = JSONDecoder()
        return jsons.compactMap { json in
            guard let data = json.data(using: .utf8) else { return nil }
            return try? decoder.decode(SmartAlbumPredicate.self, from: data)
        }
    }

    @discardableResult
    public func createSmartAlbum(
        name: String,
        predicate: SmartAlbumPredicate,
        parentID: AlbumGroupID? = nil
    ) async throws -> SmartAlbum {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw AlbumError.emptyName }
        let now = clock()
        let id = SmartAlbumID()
        let json = try encodePredicate(predicate)
        try await pool.write { db in
            let parentKey = try parentID.flatMap { try Self.albumGroupKey(for: $0, in: db) }
            try db.execute(
                sql: """
                    INSERT INTO smart_album (id, name, parent_key, external_id, predicate_json, created_at, updated_at)
                    VALUES (?, ?, ?, NULL, ?, ?, ?)
                    """,
                arguments: [id, trimmed, parentKey, json, now.timeIntervalSince1970, now.timeIntervalSince1970]
            )
        }
        return SmartAlbum(
            id: id, name: trimmed, parentID: parentID, externalID: nil,
            predicate: predicate, createdAt: now, updatedAt: now
        )
    }

    @discardableResult
    public func upsertSmartAlbum(
        externalID: String,
        name: String,
        predicate: SmartAlbumPredicate,
        parentID: AlbumGroupID? = nil
    ) async throws -> (id: SmartAlbumID, created: Bool) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw AlbumError.emptyName }
        let now = clock()
        let json = try encodePredicate(predicate)
        return try await pool.write { db in
            let parentKey = try parentID.flatMap { try Self.albumGroupKey(for: $0, in: db) }
            if let existingID = try SmartAlbumID.fetchOne(
                db,
                sql: "SELECT id FROM smart_album WHERE external_id = ?",
                arguments: [externalID]
            ) {
                try db.execute(
                    sql: """
                        UPDATE smart_album
                        SET name = ?, parent_key = ?, predicate_json = ?, updated_at = ?
                        WHERE id = ?
                        """,
                    arguments: [trimmed, parentKey, json, now.timeIntervalSince1970, existingID]
                )
                return (existingID, false)
            }
            let id = SmartAlbumID()
            try db.execute(
                sql: """
                    INSERT INTO smart_album (id, name, parent_key, external_id, predicate_json, created_at, updated_at)
                    VALUES (?, ?, ?, ?, ?, ?, ?)
                    """,
                arguments: [id, trimmed, parentKey, externalID, json, now.timeIntervalSince1970, now.timeIntervalSince1970]
            )
            return (id, true)
        }
    }

    public func updateSmartAlbum(
        _ id: SmartAlbumID,
        name: String,
        predicate: SmartAlbumPredicate,
        parentID: AlbumGroupID? = nil
    ) async throws {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw AlbumError.emptyName }
        let now = clock()
        let json = try encodePredicate(predicate)
        try await pool.write { db in
            let parentKey = try parentID.flatMap { try Self.albumGroupKey(for: $0, in: db) }
            try db.execute(
                sql: """
                    UPDATE smart_album
                    SET name = ?, parent_key = ?, predicate_json = ?, updated_at = ?
                    WHERE id = ?
                    """,
                arguments: [trimmed, parentKey, json, now.timeIntervalSince1970, id]
            )
        }
    }

    public func renameSmartAlbum(_ id: SmartAlbumID, to name: String) async throws {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw AlbumError.emptyName }
        let now = clock()
        try await pool.write { db in
            try db.execute(
                sql: "UPDATE smart_album SET name = ?, updated_at = ? WHERE id = ?",
                arguments: [trimmed, now.timeIntervalSince1970, id]
            )
        }
    }

    public func deleteSmartAlbum(_ id: SmartAlbumID) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM smart_album WHERE id = ?", arguments: [id])
        }
    }

    /// Evaluates the live item count for a single predicate (e.g. live preview
    /// inside the Smart View editor sheet).
    public func countMatching(
        _ predicate: SmartAlbumPredicate,
        in projectMembership: MembershipScope? = nil
    ) async throws -> Int {
        let now = clock()
        return try await pool.read { db in
            var scope = GridScope.all
            scope.projectMembership = projectMembership
            scope.excludesCardVolumes = true
            let base = Self.predicate(for: scope, filter: .none, versions: .originals, in: db)
            let compiled = SmartAlbumSQLCompiler.compile(predicate, versions: .originals, now: now)
            let sql = "SELECT COUNT(*) FROM \(Self.fromClause(.originals)) WHERE (\(base.sql)) AND (\(compiled.sql))"
            var args = base.arguments
            args += compiled.arguments
            return try Int.fetchOne(db, sql: sql, arguments: args) ?? 0
        }
    }

    /// Evaluates sidebar badge counts for every smart album on a reader lane.
    public func smartAlbumCounts(
        in projectMembership: MembershipScope? = nil
    ) async throws -> [SmartAlbumID: Int] {
        let now = clock()
        return try await pool.read { db in
            let albums = try Self.smartAlbums(in: db)
            guard !albums.isEmpty else { return [:] }
            var scope = GridScope.all
            scope.projectMembership = projectMembership
            scope.excludesCardVolumes = true
            let base = Self.predicate(for: scope, filter: .none, versions: .originals, in: db)
            var result: [SmartAlbumID: Int] = [:]
            for album in albums {
                let compiled = SmartAlbumSQLCompiler.compile(album.predicate, versions: .originals, now: now)
                let sql = "SELECT COUNT(*) FROM \(Self.fromClause(.originals)) WHERE (\(base.sql)) AND (\(compiled.sql))"
                var args = base.arguments
                args += compiled.arguments
                result[album.id] = try Int.fetchOne(db, sql: sql, arguments: args) ?? 0
            }
            return result
        }
    }

    private func encodePredicate(_ predicate: SmartAlbumPredicate) throws -> String {
        let data = try JSONEncoder().encode(predicate)
        return String(decoding: data, as: UTF8.self)
    }
}

// MARK: - SQL Compiler

enum SmartAlbumSQLCompiler {
    typealias SQLPredicate = LibraryDatabase.SQLPredicate

    static func compile(
        _ predicate: SmartAlbumPredicate,
        versions: LibraryDatabase.Versions,
        now: Date = Date()
    ) -> SQLPredicate {
        switch predicate {
        case let .group(match, children):
            let parts = children.compactMap { child -> SQLPredicate? in
                guard !child.isEmpty else { return nil }
                return compile(child, versions: versions, now: now)
            }
            guard !parts.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }
            let joiner = match == .all ? " AND " : " OR "
            let sql = "(" + parts.map { "(\($0.sql))" }.joined(separator: joiner) + ")"
            var args = StatementArguments()
            for part in parts { args += part.arguments }
            return SQLPredicate(sql: sql, arguments: args)

        case let .rule(rule):
            return compileRule(rule, versions: versions, now: now)
        }
    }

    private static func compileRule(
        _ rule: SmartAlbumRule,
        versions: LibraryDatabase.Versions,
        now: Date
    ) -> SQLPredicate {
        switch rule.field {
        case .tag:
            return compileTag(rule.op, value: rule.value)
        case .rating:
            return compileRating(rule.op, value: rule.value, versions: versions)
        case .colorLabel:
            return compileColorLabel(rule.op, value: rule.value, versions: versions)
        case .mediaKind:
            return compileMediaKind(rule.op, value: rule.value)
        case .fileExtension:
            return compileExtension(rule.op, value: rule.value)
        case .filename:
            return compileTextColumn("f.filename_lower", op: rule.op, value: rule.value)
        case .cameraModel:
            return compileTextColumn("lower(COALESCE(m.camera_model, ''))", op: rule.op, value: rule.value)
        case .lensModel:
            return compileTextColumn("lower(COALESCE(m.lens_model, ''))", op: rule.op, value: rule.value)
        case .captureDate:
            return compileCaptureDate(rule.op, value: rule.value, now: now)
        case .iso:
            return compileNumericColumn("m.iso", op: rule.op, value: rule.value)
        case .fNumber:
            return compileNumericColumn("m.f_number", op: rule.op, value: rule.value)
        case .focalLengthMM:
            return compileNumericColumn("m.focal_length_mm", op: rule.op, value: rule.value)
        case .isEdited:
            return compileIsEdited(rule.op, value: rule.value, versions: versions)
        case .anyText:
            return compileAnyText(rule.op, value: rule.value)
        }
    }

    private static func compileTag(_ op: SmartAlbumRule.Operator, value: SmartAlbumRule.Value) -> SQLPredicate {
        let needle = value.textValue.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        switch op {
        case .isEmpty:
            return SQLPredicate(sql: "NOT EXISTS (SELECT 1 FROM file_tag ft WHERE ft.file_key = f.key)", arguments: [])
        case .isNotEmpty:
            return SQLPredicate(sql: "EXISTS (SELECT 1 FROM file_tag ft WHERE ft.file_key = f.key)", arguments: [])
        case .equals:
            guard !needle.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }
            return SQLPredicate(
                sql: "EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key WHERE ft.file_key = f.key AND t.name_key = ?)",
                arguments: [needle]
            )
        case .notEquals:
            guard !needle.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }
            return SQLPredicate(
                sql: "NOT EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key WHERE ft.file_key = f.key AND t.name_key = ?)",
                arguments: [needle]
            )
        case .contains:
            guard !needle.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }
            return SQLPredicate(
                sql: "EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key WHERE ft.file_key = f.key AND instr(t.name_key, ?) > 0)",
                arguments: [needle]
            )
        case .notContains:
            guard !needle.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }
            return SQLPredicate(
                sql: "NOT EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key WHERE ft.file_key = f.key AND instr(t.name_key, ?) > 0)",
                arguments: [needle]
            )
        case .startsWith:
            guard !needle.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }
            return SQLPredicate(
                sql: "EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key WHERE ft.file_key = f.key AND instr(t.name_key, ?) = 1)",
                arguments: [needle]
            )
        default:
            return SQLPredicate(sql: "1", arguments: [])
        }
    }

    private static func compileRating(
        _ op: SmartAlbumRule.Operator,
        value: SmartAlbumRule.Value,
        versions: LibraryDatabase.Versions
    ) -> SQLPredicate {
        let starsExpr = LibraryDatabase.effectiveStarsExpr(versions)
        let rejectedExpr = LibraryDatabase.effectiveRejectedExpr(versions)
        let target: Int = switch value {
        case .int(let n): n
        case .double(let d): Int(d.rounded())
        case .text(let s): Int(s.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
        default: 0
        }

        if target == -1 {
            switch op {
            case .equals:
                return SQLPredicate(sql: "\(rejectedExpr) = 1", arguments: [])
            case .notEquals:
                return SQLPredicate(sql: "\(rejectedExpr) = 0", arguments: [])
            default:
                return SQLPredicate(sql: "1", arguments: [])
            }
        }

        let eff = "COALESCE(\(starsExpr), 0)"
        switch op {
        case .equals:
            if target == 0 {
                return SQLPredicate(sql: "\(eff) = 0 AND \(rejectedExpr) = 0", arguments: [])
            }
            return SQLPredicate(sql: "\(eff) = ? AND \(rejectedExpr) = 0", arguments: [target])
        case .notEquals:
            if target == 0 {
                return SQLPredicate(sql: "\(eff) > 0 AND \(rejectedExpr) = 0", arguments: [])
            }
            return SQLPredicate(sql: "(\(eff) != ? OR \(rejectedExpr) = 1)", arguments: [target])
        case .greaterThan:
            return SQLPredicate(sql: "\(eff) > ? AND \(rejectedExpr) = 0", arguments: [target])
        case .greaterThanOrEqual:
            return SQLPredicate(sql: "\(eff) >= ? AND \(rejectedExpr) = 0", arguments: [target])
        case .lessThan:
            return SQLPredicate(sql: "\(eff) < ? AND \(rejectedExpr) = 0", arguments: [target])
        case .lessThanOrEqual:
            return SQLPredicate(sql: "\(eff) <= ? AND \(rejectedExpr) = 0", arguments: [target])
        case .isEmpty:
            return SQLPredicate(sql: "\(starsExpr) IS NULL AND \(rejectedExpr) = 0", arguments: [])
        case .isNotEmpty:
            return SQLPredicate(sql: "(\(eff) > 0 OR \(rejectedExpr) = 1)", arguments: [])
        default:
            return SQLPredicate(sql: "1", arguments: [])
        }
    }

    private static func compileColorLabel(
        _ op: SmartAlbumRule.Operator,
        value: SmartAlbumRule.Value,
        versions: LibraryDatabase.Versions
    ) -> SQLPredicate {
        let labelExpr = LibraryDatabase.effectiveLabelExpr(versions)
        let normalized = (ColorLabel(xmpLabel: value.textValue)?.xmpName ?? value.textValue)
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
        switch op {
        case .isEmpty:
            return SQLPredicate(sql: "(\(labelExpr) IS NULL OR \(labelExpr) = '')", arguments: [])
        case .isNotEmpty:
            return SQLPredicate(sql: "(\(labelExpr) IS NOT NULL AND \(labelExpr) != '')", arguments: [])
        case .equals:
            guard !normalized.isEmpty else { return SQLPredicate(sql: "(\(labelExpr) IS NULL OR \(labelExpr) = '')", arguments: []) }
            return SQLPredicate(sql: "lower(COALESCE(\(labelExpr), '')) = ?", arguments: [normalized])
        case .notEquals:
            guard !normalized.isEmpty else { return SQLPredicate(sql: "(\(labelExpr) IS NOT NULL AND \(labelExpr) != '')", arguments: []) }
            return SQLPredicate(sql: "lower(COALESCE(\(labelExpr), '')) != ?", arguments: [normalized])
        default:
            return SQLPredicate(sql: "1", arguments: [])
        }
    }

    private static func compileMediaKind(_ op: SmartAlbumRule.Operator, value: SmartAlbumRule.Value) -> SQLPredicate {
        let raw = value.textValue.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard let kind = MediaKind(rawValue: raw) else { return SQLPredicate(sql: "1", arguments: []) }
        switch op {
        case .equals:
            return SQLPredicate(sql: "f.kind = ?", arguments: [kind.databaseValue])
        case .notEquals:
            return SQLPredicate(sql: "f.kind != ?", arguments: [kind.databaseValue])
        default:
            return SQLPredicate(sql: "1", arguments: [])
        }
    }

    private static func compileExtension(_ op: SmartAlbumRule.Operator, value: SmartAlbumRule.Value) -> SQLPredicate {
        var ext = value.textValue.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if ext.hasPrefix(".") { ext.removeFirst() }
        guard !ext.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }

        // Treat jpg/jpeg and tif/tiff as equivalent format aliases.
        let aliases: [String] = switch ext {
        case "jpg", "jpeg": ["jpg", "jpeg"]
        case "tif", "tiff": ["tif", "tiff"]
        default: [ext]
        }

        switch op {
        case .equals:
            if aliases.count == 1 {
                return SQLPredicate(sql: "lower(f.file_extension) = ?", arguments: [aliases[0]])
            }
            return SQLPredicate(
                sql: "lower(f.file_extension) IN (\(databaseQuestionMarks(count: aliases.count)))",
                arguments: StatementArguments(aliases)
            )
        case .notEquals:
            if aliases.count == 1 {
                return SQLPredicate(sql: "lower(f.file_extension) != ?", arguments: [aliases[0]])
            }
            return SQLPredicate(
                sql: "lower(f.file_extension) NOT IN (\(databaseQuestionMarks(count: aliases.count)))",
                arguments: StatementArguments(aliases)
            )
        case .contains:
            return SQLPredicate(sql: "instr(lower(f.file_extension), ?) > 0", arguments: [ext])
        case .notContains:
            return SQLPredicate(sql: "instr(lower(f.file_extension), ?) = 0", arguments: [ext])
        default:
            return SQLPredicate(sql: "1", arguments: [])
        }
    }

    private static func compileTextColumn(
        _ column: String,
        op: SmartAlbumRule.Operator,
        value: SmartAlbumRule.Value
    ) -> SQLPredicate {
        let needle = value.textValue.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        switch op {
        case .isEmpty:
            return SQLPredicate(sql: "\(column) = ''", arguments: [])
        case .isNotEmpty:
            return SQLPredicate(sql: "\(column) != ''", arguments: [])
        case .equals:
            return SQLPredicate(sql: "\(column) = ?", arguments: [needle])
        case .notEquals:
            return SQLPredicate(sql: "\(column) != ?", arguments: [needle])
        case .contains:
            guard !needle.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }
            return SQLPredicate(sql: "instr(\(column), ?) > 0", arguments: [needle])
        case .notContains:
            guard !needle.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }
            return SQLPredicate(sql: "instr(\(column), ?) = 0", arguments: [needle])
        case .startsWith:
            guard !needle.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }
            return SQLPredicate(sql: "instr(\(column), ?) = 1", arguments: [needle])
        default:
            return SQLPredicate(sql: "1", arguments: [])
        }
    }

    private static func compileCaptureDate(
        _ op: SmartAlbumRule.Operator,
        value: SmartAlbumRule.Value,
        now: Date
    ) -> SQLPredicate {
        let col = "COALESCE(m.capture_date, f.modification_date)"
        if op == .inLastDays {
            let days: Double = switch value {
            case .int(let n): Double(n)
            case .double(let d): d
            case .text(let s): Double(s.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 30
            default: 30
            }
            let cutoff = now.timeIntervalSince1970 - max(0, days) * 86_400
            return SQLPredicate(sql: "\(col) >= ?", arguments: [cutoff])
        }
        let timestamp: Double? = switch value {
        case .date(let date): date.timeIntervalSince1970
        case .double(let d): d
        case .text(let s): ISO8601DateFormatter().date(from: s)?.timeIntervalSince1970
        default: nil
        }
        guard let timestamp else { return SQLPredicate(sql: "1", arguments: []) }
        switch op {
        case .greaterThan:
            return SQLPredicate(sql: "\(col) > ?", arguments: [timestamp])
        case .greaterThanOrEqual:
            return SQLPredicate(sql: "\(col) >= ?", arguments: [timestamp])
        case .lessThan:
            return SQLPredicate(sql: "\(col) < ?", arguments: [timestamp])
        case .lessThanOrEqual:
            return SQLPredicate(sql: "\(col) <= ?", arguments: [timestamp])
        default:
            return SQLPredicate(sql: "1", arguments: [])
        }
    }

    private static func compileNumericColumn(
        _ column: String,
        op: SmartAlbumRule.Operator,
        value: SmartAlbumRule.Value
    ) -> SQLPredicate {
        let num: Double? = switch value {
        case .double(let d): d
        case .int(let i): Double(i)
        case .text(let s): Double(s.trimmingCharacters(in: .whitespacesAndNewlines))
        default: nil
        }
        guard let num else { return SQLPredicate(sql: "1", arguments: []) }
        switch op {
        case .equals:
            return SQLPredicate(sql: "\(column) = ?", arguments: [num])
        case .notEquals:
            return SQLPredicate(sql: "(\(column) IS NULL OR \(column) != ?)", arguments: [num])
        case .greaterThan:
            return SQLPredicate(sql: "\(column) > ?", arguments: [num])
        case .greaterThanOrEqual:
            return SQLPredicate(sql: "\(column) >= ?", arguments: [num])
        case .lessThan:
            return SQLPredicate(sql: "\(column) < ?", arguments: [num])
        case .lessThanOrEqual:
            return SQLPredicate(sql: "\(column) <= ?", arguments: [num])
        default:
            return SQLPredicate(sql: "1", arguments: [])
        }
    }

    private static func compileIsEdited(
        _ op: SmartAlbumRule.Operator,
        value: SmartAlbumRule.Value,
        versions: LibraryDatabase.Versions
    ) -> SQLPredicate {
        let wanted: Bool = switch value {
        case .bool(let b): b
        case .int(let i): i != 0
        case .text(let s): s.lowercased() != "false" && s != "0"
        default: true
        }
        let positive = (op == .notEquals) ? !wanted : wanted
        switch versions {
        case .originals:
            return SQLPredicate(
                sql: positive
                    ? "EXISTS (SELECT 1 FROM file_edit fe WHERE fe.file_key = f.key)"
                    : "NOT EXISTS (SELECT 1 FROM file_edit fe WHERE fe.file_key = f.key)",
                arguments: []
            )
        case .copies:
            return SQLPredicate(
                sql: positive ? "r.edit_recipe IS NOT NULL" : "r.edit_recipe IS NULL",
                arguments: []
            )
        }
    }

    private static func compileAnyText(_ op: SmartAlbumRule.Operator, value: SmartAlbumRule.Value) -> SQLPredicate {
        let needle = value.textValue.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !needle.isEmpty else { return SQLPredicate(sql: "1", arguments: []) }
        let matchSQL = """
            (instr(f.filename_lower, ?) > 0
             OR instr(lower(COALESCE(m.camera_model, '')), ?) > 0
             OR instr(lower(COALESCE(m.lens_model, '')), ?) > 0
             OR EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key
                        WHERE ft.file_key = f.key AND instr(t.name_key, ?) > 0))
            """
        let args: StatementArguments = [needle, needle, needle, needle]
        switch op {
        case .notContains, .notEquals:
            return SQLPredicate(sql: "NOT \(matchSQL)", arguments: args)
        default:
            return SQLPredicate(sql: matchSQL, arguments: args)
        }
    }
}

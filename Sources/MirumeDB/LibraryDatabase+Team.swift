import CryptoKit
import Foundation
import GRDB
import MirumeCore

// Team sync's half in the library (docs/TEAM-SYNC.md).
//
// Three directions meet here:
// - **Out.** Triggers on every table a team shares mark what changed
//   (`team_dirty_file`, `team_dirty_entity`) in the same transaction as the
//   change, whoever made it — no mutator has to remember the team. A
//   converter (`publishTeamChanges`) later compares what is there now with
//   what was last shared (`team_field_clock`, `team_entity_clock`) and
//   queues one operation per field that differs into `team_outbox`, which
//   `TeamSync` moves to the shared folder whenever the NAS is there.
// - **In.** Colleagues' operations are applied last-writer-wins per field;
//   one for a file this library does not have yet waits in `team_parked`.
// - **Joining.** A field shared for the first time is stamped with its own
//   time (`updated_at`, `created_at`), never "now", so an old rating does not
//   beat a colleague's newer one by being published later.
//
// Nothing here runs when the library is in no team: each trigger's first
// test is the one-row membership table.

// MARK: - Schema

extension LibrarySchema {
    static func registerV22(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v22.team") { db in
            // This library's membership: at most one team. The clock is here
            // so a stamp is taken in the same transaction as the change.
            try db.execute(sql: """
                CREATE TABLE team_membership (
                    id              INTEGER PRIMARY KEY CHECK (id = 1),
                    team_id         TEXT    NOT NULL,
                    team_name       TEXT    NOT NULL,
                    folder_path     TEXT    NOT NULL,
                    folder_bookmark BLOB,
                    device_id       TEXT    NOT NULL,
                    author          TEXT    NOT NULL,
                    joined_at       DOUBLE  NOT NULL,
                    clock_wall      INTEGER NOT NULL DEFAULT 0,
                    clock_counter   INTEGER NOT NULL DEFAULT 0
                )
                """)
            // The team's shared folders, mirrored from `roots/`, and where each
            // is on this device — a local fact the shared folder never holds.
            try db.execute(sql: """
                CREATE TABLE team_root (
                    id                 TEXT   PRIMARY KEY NOT NULL,
                    name               TEXT   NOT NULL,
                    anchor             TEXT,
                    immich_server_path TEXT,
                    local_path         TEXT,
                    mapped_by          TEXT   CHECK (mapped_by IN ('anchor', 'immich', 'user')),
                    seeded_at          DOUBLE,
                    CHECK ((local_path IS NULL) = (mapped_by IS NULL))
                )
                """)
            // Per file and field: the stamp of the value held here, and a
            // digest of that value as this library stores it ('' for none),
            // so the converter can tell a local change from a known value.
            // Stamps compare as text (`TeamStamp.description`).
            try db.execute(sql: """
                CREATE TABLE team_field_clock (
                    file_key INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
                    field    TEXT    NOT NULL,
                    stamp    TEXT    NOT NULL,
                    digest   TEXT    NOT NULL,
                    PRIMARY KEY (file_key, field)
                ) WITHOUT ROWID
                """)
            // The same for the library's own things (albums, styles…). These
            // are few, so the value itself is kept: an album naming a group
            // that has not arrived yet finds it when it does.
            try db.execute(sql: """
                CREATE TABLE team_entity_clock (
                    field TEXT PRIMARY KEY NOT NULL,
                    stamp TEXT NOT NULL,
                    value BLOB
                ) WITHOUT ROWID
                """)
            try db.execute(sql: """
                CREATE TABLE team_outbox (
                    seq       INTEGER PRIMARY KEY AUTOINCREMENT,
                    operation BLOB    NOT NULL
                )
                """)
            // The last segment read from each colleague's journal.
            try db.execute(sql: """
                CREATE TABLE team_cursor (
                    device_id TEXT    PRIMARY KEY NOT NULL,
                    segment   INTEGER NOT NULL
                )
                """)
            // Operations for files not in this library (yet): the newest per
            // file and field, retried after scans and mapping changes.
            try db.execute(sql: """
                CREATE TABLE team_parked (
                    root_id   TEXT NOT NULL,
                    path_key  TEXT NOT NULL,
                    field     TEXT NOT NULL,
                    stamp     TEXT NOT NULL,
                    operation BLOB NOT NULL,
                    PRIMARY KEY (root_id, path_key, field)
                ) WITHOUT ROWID
                """)
            // What changed since the converter last looked. No foreign key: a
            // removed file's mark is simply dropped when its turn comes.
            try db.execute(sql: "CREATE TABLE team_dirty_file (file_key INTEGER PRIMARY KEY)")
            try db.execute(sql: "CREATE TABLE team_dirty_entity (field TEXT PRIMARY KEY NOT NULL) WITHOUT ROWID")
            for statement in teamTriggers { try db.execute(sql: statement) }
        }
    }

    /// One trigger per table and event a team shares. Each starts by asking
    /// whether the library is in a team, so outside one they cost a lookup.
    /// `WHERE NOT EXISTS`, not `INSERT OR IGNORE`: an outer upsert's conflict
    /// policy overrides a trigger's own.
    static var teamTriggers: [String] {
        let inTeam = "EXISTS (SELECT 1 FROM team_membership)"
        func file(_ table: String, _ event: String, when: String? = nil) -> String {
            let row = event == "DELETE" ? "OLD" : "NEW"
            let name = "team_\(table)_\(event.split(separator: " ")[0].lowercased())"
            return """
                CREATE TRIGGER \(name) AFTER \(event) ON \(table)
                WHEN \(inTeam)\(when.map { " AND (\($0))" } ?? "")
                BEGIN
                    INSERT INTO team_dirty_file (file_key) SELECT \(row).file_key
                    WHERE NOT EXISTS (SELECT 1 FROM team_dirty_file WHERE file_key = \(row).file_key);
                END
                """
        }
        func entity(_ table: String, _ event: String, key: (String) -> String) -> String {
            let row = event == "DELETE" ? "OLD" : "NEW"
            let name = "team_\(table)_\(event.split(separator: " ")[0].lowercased())"
            return """
                CREATE TRIGGER \(name) AFTER \(event) ON \(table)
                WHEN \(inTeam)
                BEGIN
                    INSERT INTO team_dirty_entity (field) SELECT \(key(row))
                    WHERE NOT EXISTS (SELECT 1 FROM team_dirty_entity WHERE field = \(key(row)));
                END
                """
        }
        var all: [String] = []
        // Files: a change of anything a colleague sees.
        all.append(file("rating", "INSERT"))
        all.append(file("rating", "DELETE"))
        all.append(file("rating", "UPDATE", when: """
            NEW.stars IS NOT OLD.stars OR NEW.is_rejected IS NOT OLD.is_rejected OR NEW.label IS NOT OLD.label
            """))
        for table in ["file_note", "file_edit", "file_bin", "virtual_copy", "edit_snapshot"] {
            all.append(file(table, "INSERT"))
            all.append(file(table, "DELETE"))
            all.append(file(table, "UPDATE"))
        }
        all.append(file("album_member", "INSERT"))
        all.append(file("album_member", "DELETE"))
        // Only the user's own tags: a sidecar's keywords are the sidecar's,
        // and every device reads the same sidecar.
        all.append(file("file_tag", "INSERT", when: "NEW.source = 1"))
        all.append(file("file_tag", "DELETE", when: "OLD.source = 1"))
        all.append(file("file_tag", "UPDATE", when: "NEW.source = 1 OR OLD.source = 1"))
        // Only the user's own answer: automatic detection runs on every
        // device by itself.
        all.append(file("log_detection", "INSERT", when: "NEW.origin = 'userPerClip'"))
        all.append(file("log_detection", "DELETE", when: "OLD.origin = 'userPerClip'"))
        all.append(file("log_detection", "UPDATE", when: "NEW.origin = 'userPerClip' OR OLD.origin = 'userPerClip'"))
        // The library's own things.
        for (table, prefix) in [("album", "album:"), ("album_group", "group:"), ("smart_album", "smart:"), ("edit_style", "style:")] {
            for event in ["INSERT", "UPDATE", "DELETE"] {
                all.append(entity(table, event) { "'\(prefix)' || \($0).id" })
            }
        }
        for event in ["INSERT", "UPDATE", "DELETE"] {
            all.append(entity("camera_log_override", event) { "'cameraLog:' || \($0).camera_model" })
            // A library-local key; the converter finds the team root.
            all.append(entity("export_folder", event) { "'x:' || \($0).root_key || ':' || \($0).relative_path" })
        }
        return all
    }
}

// MARK: - Public vocabulary

/// This library's team, as the settings show it.
public struct TeamMembership: Sendable, Hashable {
    public var teamID: String
    public var teamName: String
    /// The `.mirume-team` folder on this device.
    public var folderPath: String
    public var folderBookmark: Data?
    public var device: TeamDeviceID
    /// The name colleagues see on this device's changes.
    public var author: String
    public var joinedAt: Date

    public init(teamID: String, teamName: String, folderPath: String, folderBookmark: Data? = nil,
                device: TeamDeviceID, author: String, joinedAt: Date) {
        self.teamID = teamID
        self.teamName = teamName
        self.folderPath = folderPath
        self.folderBookmark = folderBookmark
        self.device = device
        self.author = author
        self.joinedAt = joinedAt
    }
}

/// One shared folder and where it is here.
public struct TeamRootState: Sendable, Hashable, Identifiable {
    public enum MappedBy: String, Sendable { case anchor, immich, user }

    public var id: TeamRootID
    public var name: String
    public var anchor: String?
    public var immichServerPath: String?
    /// Nil until it is placed on this device.
    public var localPath: String?
    public var mappedBy: MappedBy?
    /// When this library's own values under it were published.
    public var seededAt: Date?
}

/// What applying a batch did.
public struct TeamApplyReport: Sendable, Hashable {
    public var applied = 0
    /// Older than the value already here, or not readable by this version.
    public var stale = 0
    /// For a file this library does not have, or a root not placed here.
    public var parked = 0
    public var changedFiles: Set<FileID> = []

    public init() {}

    public mutating func add(_ other: TeamApplyReport) {
        applied += other.applied
        stale += other.stale
        parked += other.parked
        changedFiles.formUnion(other.changedFiles)
    }
}

// MARK: - What a file and the library hold, as the team names it

/// One field's value here, and the time this library gave it, when it knows
/// one — the stamp of a field shared for the first time.
struct TeamEntry {
    var value: TeamValue
    var at: Double?
}

extension LibraryDatabase {
    static func milliseconds(_ seconds: Double) -> TeamValue { .int(Int64((seconds * 1000).rounded())) }
    static func seconds(_ value: TeamValue?) -> Double? { value?.double.map { $0 / 1000 } }

    /// A recipe's tools, keyed by the recipe's top-level JSON keys — the
    /// unit two people's edits of one picture merge in.
    static func teamRecipeParts(_ data: Data?) -> [String: TeamValue] {
        guard let data, let recipe = try? EditRecipe.decode(data),
              case .object(let object)? = try? TeamValue(encoding: recipe.normalized) else { return [:] }
        return object.filter { $0.key != "schema" }
    }

    /// `data`'s recipe with one tool replaced (nil removes it). Nil when the
    /// result is no edit at all.
    static func teamMergeRecipe(_ data: Data?, part: String, value: TeamValue?) throws -> EditRecipe? {
        var object: [String: TeamValue] = [:]
        if let data, let recipe = try? EditRecipe.decode(data),
           case .object(let current)? = try? TeamValue(encoding: recipe.normalized) {
            object = current
        }
        object["schema"] = object["schema"] ?? .int(Int64(EditRecipe.currentSchema))
        object[part] = value
        let merged = try TeamValue.object(object).decode(EditRecipe.self)
        return merged.isIdentity ? nil : merged.normalized
    }

    static func teamRecipeValue(_ data: Data?) -> TeamValue? {
        guard let data, let recipe = try? EditRecipe.decode(data), !recipe.isIdentity else { return nil }
        return try? TeamValue(encoding: recipe.normalized)
    }

    /// Every field a team shares on one file, as this library holds it now.
    static func teamFileFields(_ fileKey: Int64, in db: Database) throws -> [String: TeamEntry] {
        var fields: [String: TeamEntry] = [:]
        if let row = try Row.fetchOne(db.cachedStatement(sql: "SELECT stars, is_rejected, label, updated_at FROM rating WHERE file_key = ?"),
                                      arguments: [fileKey]) {
            let stars: Int? = row["stars"], rejected: Bool = row["is_rejected"] ?? false, label: String? = row["label"]
            let at: Double = row["updated_at"]
            if stars != nil || rejected {
                var object: [String: TeamValue] = ["rejected": .bool(rejected)]
                if let stars { object["stars"] = .int(Int64(stars)) }
                fields[TeamField.rating] = TeamEntry(value: .object(object), at: at)
            }
            if let label { fields[TeamField.label] = TeamEntry(value: .string(label), at: at) }
        }
        if let row = try Row.fetchOne(db.cachedStatement(sql: "SELECT body, updated_at FROM file_note WHERE file_key = ?"),
                                      arguments: [fileKey]) {
            fields[TeamField.note] = TeamEntry(value: .string(row["body"]), at: row["updated_at"])
        }
        for row in try Row.fetchAll(db.cachedStatement(sql: """
            SELECT t.name, ft.updated_at FROM file_tag ft JOIN tag t ON t.key = ft.tag_key
            WHERE ft.file_key = ? AND ft.source = ?
            """), arguments: [fileKey, TagSource.user.rawValue]) {
            let name: String = row["name"]
            // `file_tag.updated_at` is a GRDB date (text), unlike the others.
            let at: Date = row["updated_at"]
            fields[TeamField.tag(name)] = TeamEntry(value: .string(name), at: at.timeIntervalSince1970)
        }
        if let row = try Row.fetchOne(db.cachedStatement(sql: "SELECT recipe, updated_at FROM file_edit WHERE file_key = ?"),
                                      arguments: [fileKey]) {
            let at: Double = row["updated_at"]
            for (part, value) in teamRecipeParts(row["recipe"]) {
                fields[TeamField.recipe(part)] = TeamEntry(value: value, at: at)
            }
        }
        if let at = try Double.fetchOne(db.cachedStatement(sql: "SELECT binned_at FROM file_bin WHERE file_key = ?"),
                                        arguments: [fileKey]) {
            fields[TeamField.bin] = TeamEntry(value: milliseconds(at), at: at)
        }
        if let row = try Row.fetchOne(db.cachedStatement(sql: """
            SELECT profile, detected_at FROM log_detection WHERE file_key = ? AND origin = 'userPerClip'
            """), arguments: [fileKey]) {
            let profile: String? = row["profile"]
            fields[TeamField.log] = TeamEntry(value: .object(profile.map { ["profile": .string($0)] } ?? [:]),
                                              at: row["detected_at"])
        }
        for id in try String.fetchAll(db.cachedStatement(sql: """
            SELECT a.id FROM album_member m JOIN album a ON a.key = m.album_key WHERE m.file_key = ?
            """), arguments: [fileKey]) {
            fields[TeamField.member(album: id)] = TeamEntry(value: .bool(true), at: nil)
        }
        for row in try Row.fetchAll(db.cachedStatement(sql: """
            SELECT id, copy_id, name, recipe, created_at FROM edit_snapshot WHERE file_key = ?
            """), arguments: [fileKey]) {
            let at: Double = row["created_at"]
            var object: [String: TeamValue] = ["name": .string(row["name"]), "at": milliseconds(at)]
            if let copy: String = row["copy_id"] { object["copy"] = .string(copy) }
            if let recipe = teamRecipeValue(row["recipe"]) { object["recipe"] = recipe }
            fields[TeamField.snapshot(row["id"])] = TeamEntry(value: .object(object), at: at)
        }
        for row in try Row.fetchAll(db.cachedStatement(sql: "SELECT * FROM virtual_copy WHERE file_key = ?"),
                                    arguments: [fileKey]) {
            let id: String = row["id"]
            let created: Double = row["created_at"]
            fields[TeamField.copy(id)] = TeamEntry(
                value: .object(["n": .int(row["number"]), "at": milliseconds(created)]), at: created
            )
            let stars: Int? = row["stars"], rejected: Bool = row["is_rejected"] ?? false
            let ratedAt: Double? = row["rating_updated_at"]
            if stars != nil || rejected {
                var object: [String: TeamValue] = ["rejected": .bool(rejected)]
                if let stars { object["stars"] = .int(Int64(stars)) }
                fields[TeamField.copy(id, TeamField.rating)] = TeamEntry(value: .object(object), at: ratedAt)
            }
            if let label: String = row["label"] {
                fields[TeamField.copy(id, TeamField.label)] = TeamEntry(value: .string(label), at: ratedAt)
            }
            if let note: String = row["note"] {
                fields[TeamField.copy(id, TeamField.note)] = TeamEntry(value: .string(note), at: row["note_updated_at"])
            }
            if let binned: Double = row["binned_at"] {
                fields[TeamField.copy(id, TeamField.bin)] = TeamEntry(value: milliseconds(binned), at: binned)
            }
            if (row["log_override"] as Bool?) == true {
                let profile: String? = row["log_profile"]
                fields[TeamField.copy(id, TeamField.log)] = TeamEntry(
                    value: .object(profile.map { ["profile": .string($0)] } ?? [:]), at: nil
                )
            }
            let editedAt: Double? = row["edit_updated_at"]
            for (part, value) in teamRecipeParts(row["edit_recipe"]) {
                fields[TeamField.copy(id, TeamField.recipe(part))] = TeamEntry(value: value, at: editedAt)
            }
        }
        return fields
    }

    /// One of the library's own things, as held now; nil when it is not
    /// here. `field` is a `TeamField` library field.
    static func teamEntity(_ field: String, in db: Database) throws -> TeamEntry? {
        guard let colon = field.firstIndex(of: ":") else { return nil }
        let kind = field[..<colon], id = String(field[field.index(after: colon)...])
        switch kind {
        case "album":
            guard let row = try Row.fetchOne(db, sql: """
                SELECT a.name, a.created_at, g.id AS parent FROM album a
                LEFT JOIN album_group g ON g.key = a.parent_key WHERE a.id = ?
                """, arguments: [id]) else { return nil }
            return entry(name: row["name"], parent: row["parent"], at: row["created_at"])
        case "group":
            guard let row = try Row.fetchOne(db, sql: """
                SELECT g.name, g.created_at, p.id AS parent FROM album_group g
                LEFT JOIN album_group p ON p.key = g.parent_key WHERE g.id = ?
                """, arguments: [id]) else { return nil }
            return entry(name: row["name"], parent: row["parent"], at: row["created_at"])
        case "smart":
            guard let row = try Row.fetchOne(db, sql: """
                SELECT s.name, s.created_at, s.updated_at, s.predicate_json, g.id AS parent FROM smart_album s
                LEFT JOIN album_group g ON g.key = s.parent_key WHERE s.id = ?
                """, arguments: [id]) else { return nil }
            var result = entry(name: row["name"], parent: row["parent"], at: row["created_at"])
            let json: String = row["predicate_json"]
            if case .object(var object) = result.value,
               let predicate = try? JSONDecoder().decode(TeamValue.self, from: Data(json.utf8)) {
                object["predicate"] = predicate
                result.value = .object(object)
            }
            result.at = row["updated_at"]
            return result
        case "style":
            guard let row = try Row.fetchOne(db, sql: "SELECT * FROM edit_style WHERE id = ?", arguments: [id]) else { return nil }
            let at: Double = row["created_at"]
            var object: [String: TeamValue] = [
                "name": .string(row["name"]), "kind": .string(row["kind"]),
                "sort": .int(row["sort_index"]), "at": milliseconds(at),
            ]
            object["recipe"] = teamRecipeValue(row["recipe"]) ?? .object([:])
            return TeamEntry(value: .object(object), at: at)
        case "cameraLog":
            guard let row = try Row.fetchOne(db, sql: "SELECT * FROM camera_log_override WHERE camera_model = ?",
                                             arguments: [id]) else { return nil }
            var object: [String: TeamValue] = [:]
            if let make: String = row["camera_make"] { object["make"] = .string(make) }
            if let profile: String = row["profile"] { object["profile"] = .string(profile) }
            return TeamEntry(value: .object(object), at: row["updated_at"])
        default:
            return nil
        }
    }

    private static func entry(name: String, parent: String?, at: Double) -> TeamEntry {
        var object: [String: TeamValue] = ["name": .string(name), "at": milliseconds(at)]
        if let parent { object["parent"] = .string(parent) }
        return TeamEntry(value: .object(object), at: at)
    }

    static func teamDigest(_ value: TeamValue?) throws -> String {
        guard let value else { return "" }
        return SHA256.hash(data: try value.canonicalData()).prefix(12).map { String(format: "%02x", $0) }.joined()
    }
}

// MARK: - Publishing (the converter)

/// The outgoing half, loaded once per write transaction. Nil when this
/// library is in no team.
struct TeamPublisher {
    var clock: TeamClock
    let author: String
    /// Mapped roots only, longest path first so a nested root wins.
    let roots: [(id: TeamRootID, localPath: String)]
    let now: Date
    private(set) var queued = 0

    static func load(_ db: Database, now: Date) throws -> TeamPublisher? {
        guard let row = try Row.fetchOne(
            db.cachedStatement(sql: "SELECT device_id, author, clock_wall, clock_counter FROM team_membership WHERE id = 1")
        ) else { return nil }
        let roots = try Row.fetchAll(
            db.cachedStatement(sql: "SELECT id, local_path FROM team_root WHERE local_path IS NOT NULL")
        ).compactMap { row -> (TeamRootID, String)? in
            guard let id: String = row["id"], let path: String = row["local_path"] else { return nil }
            return (TeamRootID(rawValue: id), path)
        }.sorted { $0.1.count > $1.1.count }
        return TeamPublisher(
            clock: TeamClock(device: TeamDeviceID(rawValue: row["device_id"]),
                             wallMilliseconds: row["clock_wall"], counter: row["clock_counter"]),
            author: row["author"], roots: roots, now: now
        )
    }

    func saveClock(in db: Database) throws {
        try db.execute(sql: "UPDATE team_membership SET clock_wall = ?, clock_counter = ? WHERE id = 1",
                       arguments: [clock.wallMilliseconds, clock.counter])
    }

    /// The journal's name for a file, or nil for a file outside every shared
    /// root (it stays this library's own) or no longer in the library.
    static func reference(fileKey: Int64, roots: [(id: TeamRootID, localPath: String)], in db: Database) throws -> TeamFileRef? {
        guard let row = try Row.fetchOne(
            db.cachedStatement(sql: """
                SELECT r.path AS root_path, f.relative_path, f.size, f.content_hash, f.hash_algo_version
                FROM file f JOIN root r ON r.key = f.root_key WHERE f.key = ?
                """),
            arguments: [fileKey]
        ) else { return nil }
        let rootPath: String = row["root_path"]
        let relative: String = row["relative_path"]
        let absolute = rootPath.hasSuffix("/") ? rootPath + relative : rootPath + "/" + relative
        for root in roots {
            guard let path = TeamPath.relative(absolute, under: root.localPath) else { continue }
            var key: ContentKey?
            if let digest: Data = row["content_hash"], let version: Int = row["hash_algo_version"],
               let algorithm = ContentKey.Algorithm(rawValue: version) {
                key = ContentKey(algorithm: algorithm, digest: digest)
            }
            return TeamFileRef(root: root.id, path: path, size: row["size"], hash: TeamFileRef.hashText(key))
        }
        return nil
    }

    /// A stamp for a change found now. A value that knows when it was made
    /// (`updated_at`) carries that time — the converter runs a while after
    /// the edit, and a field shared for the first time may be months old —
    /// as long as that is later than the stamp it replaces; otherwise (no
    /// time, or an older one, as from an imported sidecar) it is stamped now,
    /// so it still wins where it was made and everywhere else alike.
    private mutating func stamp(replacing held: String?, at: Double?) -> TeamStamp {
        if let at {
            let own = TeamStamp(date: Date(timeIntervalSince1970: min(at, now.timeIntervalSince1970)), device: clock.device)
            if held.flatMap(TeamStamp.init).map({ own.wallMilliseconds > $0.wallMilliseconds }) ?? true {
                clock.receive(own, now: now)
                return own
            }
        }
        return clock.tick(now: now)
    }

    /// Queues an operation for every field of `fileKey` that differs from
    /// what was last shared.
    mutating func publishFile(_ fileKey: Int64, in db: Database) throws {
        guard let ref = try Self.reference(fileKey: fileKey, roots: roots, in: db) else { return }
        let current = try LibraryDatabase.teamFileFields(fileKey, in: db)
        var held: [String: String] = [:], stamps: [String: String] = [:]
        for row in try Row.fetchAll(db.cachedStatement(sql: "SELECT field, digest, stamp FROM team_field_clock WHERE file_key = ?"),
                                    arguments: [fileKey]) {
            held[row["field"]] = row["digest"]
            stamps[row["field"]] = row["stamp"]
        }
        // A copy before its own fields, so a reader meets it first.
        for field in Set(current.keys).union(held.keys).sorted(by: { ($0.hasPrefix("copy:") ? 0 : 1, $0) < ($1.hasPrefix("copy:") ? 0 : 1, $1) }) {
            let entry = current[field]
            let digest = try LibraryDatabase.teamDigest(entry?.value)
            if held[field] == digest { continue }
            if held[field] == nil, entry == nil { continue }
            // A removed copy's own fields: its removal says it all.
            if entry == nil, let split = TeamField.splitCopyField(field), current[TeamField.copy(split.copy)] == nil {
                try db.execute(sql: "DELETE FROM team_field_clock WHERE file_key = ? AND field = ?", arguments: [fileKey, field])
                continue
            }
            let operation = TeamOperation(stamp: stamp(replacing: stamps[field], at: entry?.at), author: author,
                                          file: ref, field: field, value: entry?.value)
            try Self.enqueue(operation, in: db)
            try db.execute(
                sql: """
                    INSERT INTO team_field_clock (file_key, field, stamp, digest) VALUES (?, ?, ?, ?)
                    ON CONFLICT(file_key, field) DO UPDATE SET stamp = excluded.stamp, digest = excluded.digest
                    """,
                arguments: [fileKey, field, operation.stamp.description, digest]
            )
            queued += 1
        }
    }

    /// The same for one of the library's own things. `key` is a library
    /// field, or an export folder's library-local key (`x:<root>:<path>`).
    mutating func publishEntity(_ key: String, in db: Database) throws {
        let field: String
        let entry: TeamEntry?
        if key.hasPrefix("x:") {
            guard let export = try exportFolder(localKey: key, in: db) else { return }
            field = export.field
            entry = export.present ? TeamEntry(value: export.value, at: nil) : nil
        } else {
            field = key
            entry = try LibraryDatabase.teamEntity(key, in: db)
        }
        let data = try entry?.value.canonicalData()
        let held = try Row.fetchOne(db.cachedStatement(sql: "SELECT value, stamp FROM team_entity_clock WHERE field = ?"),
                                    arguments: [field])
        if let held, (held["value"] as Data?) == data { return }
        if held == nil, entry == nil { return }
        let operation = TeamOperation(stamp: stamp(replacing: held?["stamp"], at: entry?.at), author: author,
                                      file: nil, field: field, value: entry?.value)
        try Self.enqueue(operation, in: db)
        try LibraryDatabase.storeEntityClock(field: field, stamp: operation.stamp, value: data, in: db)
        queued += 1
    }

    /// An export folder in team terms: which root, which path, and whether
    /// the library holds it now. Nil outside every shared root.
    private func exportFolder(localKey key: String, in db: Database) throws
        -> (field: String, value: TeamValue, present: Bool)? {
        let rest = key.dropFirst(2)
        guard let colon = rest.firstIndex(of: ":"), let rootKey = Int64(rest[..<colon]) else { return nil }
        let relative = String(rest[rest.index(after: colon)...])
        guard let rootPath = try String.fetchOne(db, sql: "SELECT path FROM root WHERE key = ?", arguments: [rootKey]) else {
            return nil
        }
        let absolute = rootPath.hasSuffix("/") ? rootPath + relative : rootPath + "/" + relative
        for root in roots {
            guard let path = TeamPath.relative(absolute, under: root.localPath) else { continue }
            let present = try Row.fetchOne(db, sql: "SELECT 1 FROM export_folder WHERE root_key = ? AND relative_path = ?",
                                           arguments: [rootKey, relative]) != nil
            return (TeamField.exportFolder(root: root.id, path: path),
                    .object(["root": .string(root.id.rawValue), "path": .string(path)]), present)
        }
        return nil
    }

    static func enqueue(_ operation: TeamOperation, in db: Database) throws {
        try db.execute(sql: "INSERT INTO team_outbox (operation) VALUES (?)", arguments: [try operation.encodedLine()])
    }

    /// Converts up to `limit` marked files, and every marked library thing.
    mutating func publishDirty(limit: Int, in db: Database) throws -> Int {
        let files = try Int64.fetchAll(db, sql: "SELECT file_key FROM team_dirty_file LIMIT ?", arguments: [limit])
        for fileKey in files {
            try publishFile(fileKey, in: db)
            try db.execute(sql: "DELETE FROM team_dirty_file WHERE file_key = ?", arguments: [fileKey])
        }
        // Groups before what they hold.
        let entities = try String.fetchAll(db, sql: "SELECT field FROM team_dirty_entity")
            .sorted { Self.entityOrder($0) < Self.entityOrder($1) }
        for key in entities {
            try publishEntity(key, in: db)
            try db.execute(sql: "DELETE FROM team_dirty_entity WHERE field = ?", arguments: [key])
        }
        return files.count
    }

    static func entityOrder(_ field: String) -> Int {
        field.hasPrefix("group:") ? 0 : field.hasPrefix("album:") || field.hasPrefix("smart:") ? 1 : 2
    }
}

extension LibraryDatabase {
    static func storeEntityClock(field: String, stamp: TeamStamp, value: Data?, in db: Database) throws {
        try db.execute(
            sql: """
                INSERT INTO team_entity_clock (field, stamp, value) VALUES (?, ?, ?)
                ON CONFLICT(field) DO UPDATE SET stamp = excluded.stamp, value = excluded.value
                """,
            arguments: [field, stamp.description, value]
        )
    }

    /// Turns what changed since the last call into journal operations: the
    /// marks the triggers left, in small transactions. Returns how many
    /// operations were queued.
    @discardableResult
    public func publishTeamChanges() async throws -> Int {
        var total = 0
        while true {
            let now = clock()
            let (converted, queued) = try await pool.write { db -> (Int, Int) in
                guard var publisher = try TeamPublisher.load(db, now: now) else {
                    try db.execute(sql: "DELETE FROM team_dirty_file")
                    try db.execute(sql: "DELETE FROM team_dirty_entity")
                    return (0, 0)
                }
                let converted = try publisher.publishDirty(limit: 500, in: db)
                try publisher.saveClock(in: db)
                return (converted, publisher.queued)
            }
            total += queued
            if converted < 500 { return total }
        }
    }

    /// Whether the newest change to this original's edit came from another
    /// device of the team — then that device writes the `.xmp` develop
    /// settings, and this one leaves the file alone (docs/TEAM-SYNC.md,
    /// "Sidecars"). False outside a team. An edit made here and not converted
    /// yet is converted first: it is the newest, and this Mac's to write.
    public func teamEditWrittenElsewhere(_ fileID: FileID) async throws -> Bool {
        let now = clock()
        return try await pool.write { db in
            guard let device = try String.fetchOne(db, sql: "SELECT device_id FROM team_membership WHERE id = 1"),
                  let fileKey = try Int64.fetchOne(db, sql: "SELECT key FROM file WHERE id = ?", arguments: [fileID])
            else { return false }
            if try Row.fetchOne(db, sql: "SELECT 1 FROM team_dirty_file WHERE file_key = ?", arguments: [fileKey]) != nil,
               var publisher = try TeamPublisher.load(db, now: now) {
                try publisher.publishFile(fileKey, in: db)
                try db.execute(sql: "DELETE FROM team_dirty_file WHERE file_key = ?", arguments: [fileKey])
                try publisher.saveClock(in: db)
            }
            guard let stamp = try String.fetchOne(db, sql: """
                    SELECT stamp FROM team_field_clock
                    WHERE file_key = ? AND field LIKE 'recipe:%' ORDER BY stamp DESC LIMIT 1
                    """, arguments: [fileKey]),
                  let parsed = TeamStamp(stamp) else { return false }
            return parsed.device.rawValue != device
        }
    }
}

// MARK: - Membership and roots

extension LibraryDatabase {
    public func teamMembership() async throws -> TeamMembership? {
        try await pool.read { db in
            guard let row = try Row.fetchOne(db, sql: "SELECT * FROM team_membership WHERE id = 1") else { return nil }
            return TeamMembership(
                teamID: row["team_id"], teamName: row["team_name"], folderPath: row["folder_path"],
                folderBookmark: row["folder_bookmark"], device: TeamDeviceID(rawValue: row["device_id"]),
                author: row["author"], joinedAt: Date(timeIntervalSince1970: row["joined_at"])
            )
        }
    }

    /// Joins `membership`'s team. Joining another team first forgets the old
    /// one's roots, cursors and stamps; the library's own values stay.
    public func joinTeam(_ membership: TeamMembership) async throws {
        try await pool.write { db in
            let current = try String.fetchOne(db, sql: "SELECT team_id FROM team_membership WHERE id = 1")
            if let current, current != membership.teamID {
                try Self.forgetTeam(in: db)
            }
            try db.execute(
                sql: """
                    INSERT INTO team_membership (id, team_id, team_name, folder_path, folder_bookmark, device_id, author, joined_at)
                    VALUES (1, ?, ?, ?, ?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        team_name = excluded.team_name, folder_path = excluded.folder_path,
                        folder_bookmark = excluded.folder_bookmark, author = excluded.author
                    """,
                arguments: [membership.teamID, membership.teamName, membership.folderPath, membership.folderBookmark,
                            membership.device.rawValue, membership.author, membership.joinedAt.timeIntervalSince1970]
            )
            // The library's albums, styles and the like go out with the first
            // sync; its pictures' values once a shared folder is placed here.
            try Self.markTeamEntities(in: db)
        }
    }

    /// Where the team folder is now (a relinked or renamed mount).
    public func setTeamFolder(path: String, bookmark: Data?) async throws {
        try await pool.write { db in
            try db.execute(sql: "UPDATE team_membership SET folder_path = ?, folder_bookmark = ? WHERE id = 1",
                           arguments: [path, bookmark])
        }
    }

    public func setTeamAuthor(_ author: String) async throws {
        try await pool.write { db in
            try db.execute(sql: "UPDATE team_membership SET author = ? WHERE id = 1", arguments: [author])
        }
    }

    /// Leaves the team: this library's ratings, tags, notes and edits stay as
    /// they are; what it knew about the team goes. Unsent changes are dropped.
    public func leaveTeam() async throws {
        try await pool.write { db in
            try Self.forgetTeam(in: db)
            try db.execute(sql: "DELETE FROM team_membership")
        }
    }

    private static func forgetTeam(in db: Database) throws {
        for table in ["team_root", "team_field_clock", "team_entity_clock", "team_outbox", "team_cursor",
                      "team_parked", "team_dirty_file", "team_dirty_entity"] {
            try db.execute(sql: "DELETE FROM \(table)")
        }
    }

    public func teamRoots() async throws -> [TeamRootState] {
        try await pool.read { db in
            try Row.fetchAll(db, sql: "SELECT * FROM team_root ORDER BY name COLLATE NOCASE").map { row in
                TeamRootState(
                    id: TeamRootID(rawValue: row["id"]), name: row["name"], anchor: row["anchor"],
                    immichServerPath: row["immich_server_path"], localPath: row["local_path"],
                    mappedBy: (row["mapped_by"] as String?).flatMap(TeamRootState.MappedBy.init(rawValue:)),
                    seededAt: (row["seeded_at"] as Double?).map(Date.init(timeIntervalSince1970:))
                )
            }
        }
    }

    /// Mirrors the team folder's roots. Names and anchors follow the folder;
    /// a mapping made here is kept.
    public func updateTeamRoots(_ roots: [(id: TeamRootID, name: String, anchor: String?, immichServerPath: String?)]) async throws {
        try await pool.write { db in
            for root in roots {
                try db.execute(
                    sql: """
                        INSERT INTO team_root (id, name, anchor, immich_server_path) VALUES (?, ?, ?, ?)
                        ON CONFLICT(id) DO UPDATE SET
                            name = excluded.name, anchor = excluded.anchor,
                            immich_server_path = excluded.immich_server_path
                        """,
                    arguments: [root.id.rawValue, root.name, root.anchor, root.immichServerPath]
                )
            }
        }
    }

    /// Places a root on this device, or (nil) un-places it. A new place means
    /// the root has to be published again, so `seeded_at` is cleared.
    public func mapTeamRoot(_ id: TeamRootID, to localPath: String?, by: TeamRootState.MappedBy) async throws {
        try await pool.write { db in
            let path = localPath.map { $0.count > 1 && $0.hasSuffix("/") ? String($0.dropLast()) : $0 }
            try db.execute(
                sql: """
                    UPDATE team_root SET local_path = ?, mapped_by = ?,
                        seeded_at = CASE WHEN local_path IS ? THEN seeded_at ELSE NULL END
                    WHERE id = ?
                    """,
                arguments: [path, path == nil ? nil : by.rawValue, path, id.rawValue]
            )
        }
    }

    /// The paths of the library's own folders, spelled as the library reads
    /// them — what a team root's place has to be spelled like to match.
    public func libraryRootPaths() async throws -> [String] {
        try await pool.read { db in try String.fetchAll(db, sql: "SELECT path FROM root") }
    }

    /// The local side of an Immich path mapping for a server prefix, for
    /// placing an Immich root without asking.
    public func immichLocalPrefix(forServerPath serverPath: String) async throws -> String? {
        try await pool.read { db in
            try String.fetchOne(db, sql: "SELECT local_prefix FROM immich_path_mapping WHERE server_prefix = ? LIMIT 1",
                                arguments: [serverPath])
        }
    }

    /// The server prefix of the Immich path mapping whose local side holds
    /// `localPath`, and the server path it names — for creating an Immich root.
    public func immichServerPath(forLocalPath localPath: String) async throws -> String? {
        try await pool.read { db in
            for row in try Row.fetchAll(db, sql: "SELECT server_prefix, local_prefix FROM immich_path_mapping") {
                let server: String = row["server_prefix"], local: String = row["local_prefix"]
                if TeamPath.foldKey(local) == TeamPath.foldKey(localPath) { return server }
                if let rest = TeamPath.relative(localPath, under: local) {
                    return (server.hasSuffix("/") ? server : server + "/") + rest
                }
            }
            return nil
        }
    }
}

// MARK: - The outbox and the cursors

extension LibraryDatabase {
    /// The oldest unsent operations, in order.
    public func pendingTeamOperations(limit: Int = 10_000) async throws -> [(seq: Int64, operation: TeamOperation)] {
        try await pool.read { db in
            try Row.fetchAll(db, sql: "SELECT seq, operation FROM team_outbox ORDER BY seq LIMIT ?", arguments: [limit])
                .compactMap { row in
                    guard let data: Data = row["operation"],
                          let operation = try? TeamOperation.decode(line: data) else { return nil }
                    return (seq: row["seq"], operation: operation)
                }
        }
    }

    /// Drops operations once they are in the shared folder.
    public func removeSentTeamOperations(through seq: Int64) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM team_outbox WHERE seq <= ?", arguments: [seq])
        }
    }

    public func teamOutboxCount() async throws -> Int {
        try await pool.read { db in try Int.fetchOne(db, sql: "SELECT count(*) FROM team_outbox") ?? 0 }
    }

    public func teamCursors() async throws -> [TeamDeviceID: Int] {
        try await pool.read { db in
            var result: [TeamDeviceID: Int] = [:]
            for row in try Row.fetchAll(db, sql: "SELECT device_id, segment FROM team_cursor") {
                result[TeamDeviceID(rawValue: row["device_id"])] = row["segment"]
            }
            return result
        }
    }

    public func setTeamCursor(_ segment: Int, for device: TeamDeviceID) async throws {
        try await pool.write { db in
            try db.execute(
                sql: """
                    INSERT INTO team_cursor (device_id, segment) VALUES (?, ?)
                    ON CONFLICT(device_id) DO UPDATE SET segment = excluded.segment
                    """,
                arguments: [device.rawValue, segment]
            )
        }
    }

    /// Reads every colleague's journal again from the start on the next sync.
    /// Safe at any time: an operation older than what is here is ignored.
    public func resetTeamCursors() async throws {
        try await pool.write { db in try db.execute(sql: "DELETE FROM team_cursor") }
    }

    public func teamParkedCount() async throws -> [TeamRootID: Int] {
        try await pool.read { db in
            var result: [TeamRootID: Int] = [:]
            for row in try Row.fetchAll(db, sql: "SELECT root_id, count(*) AS n FROM team_parked GROUP BY root_id") {
                result[TeamRootID(rawValue: row["root_id"])] = row["n"]
            }
            return result
        }
    }

    /// Paths the team named under a root that this library has not placed,
    /// for checking a folder the user offers as that root.
    public func parkedTeamPaths(root: TeamRootID, limit: Int = 50) async throws -> [String] {
        try await pool.read { db in
            try Data.fetchAll(db, sql: "SELECT operation FROM team_parked WHERE root_id = ? ORDER BY stamp DESC LIMIT ?",
                              arguments: [root.rawValue, limit])
                .compactMap { try? TeamOperation.decode(line: $0).file?.path }
        }
    }
}

// MARK: - Applying colleagues' operations

extension LibraryDatabase {
    /// Applies operations heard from colleagues: last writer wins per field;
    /// one for a file not here is parked. Queues nothing — an applied change
    /// is not this device's to republish.
    public func applyTeamOperations(_ operations: [TeamOperation]) async throws -> TeamApplyReport {
        guard !operations.isEmpty else { return TeamApplyReport() }
        var report = TeamApplyReport()
        for start in stride(from: 0, to: operations.count, by: 1000) {
            // What others depend on first — groups, albums, copies — and
            // otherwise the journal's order.
            let chunk = operations[start..<min(start + 1000, operations.count)].enumerated()
                .sorted { (Self.applyOrder($0.element), $0.offset) < (Self.applyOrder($1.element), $1.offset) }
                .map(\.element)
            let now = clock()
            let partial = try await pool.write { db -> TeamApplyReport in
                var context = try TeamApplyContext(db: db, now: now)
                var report = TeamApplyReport()
                for operation in chunk {
                    try Self.applyTeam(operation, context: &context, report: &report, parkIfMissing: true, now: now, in: db)
                }
                try context.publisher?.saveClock(in: db)
                return report
            }
            report.add(partial)
        }
        return report
    }

    static func applyOrder(_ operation: TeamOperation) -> Int {
        if operation.file == nil { return TeamPublisher.entityOrder(operation.field) }
        return operation.field.hasPrefix("copy:") ? 3 : 4
    }

    /// Tries the parked operations again — after a scan brought new files
    /// in, or a root was placed — and places export folders that had no
    /// place here before. Small transactions, as for applying.
    ///
    /// - Parameter waitingOnly: only those waiting for a copy, an album or a
    ///   snapshot's copy — worth retrying whenever colleagues' changes came in.
    public func retryParkedTeamOperations(waitingOnly: Bool = false) async throws -> TeamApplyReport {
        let filter = waitingOnly ? "AND (field LIKE 'c:%' OR field LIKE 'snap:%' OR field LIKE 'member:%')" : ""
        let parked: [(root: String, pathKey: String, field: String, operation: TeamOperation)] = try await pool.read { db in
            try Row.fetchAll(db, sql: """
                SELECT root_id, path_key, field, operation FROM team_parked
                WHERE root_id IN (SELECT id FROM team_root WHERE local_path IS NOT NULL) \(filter)
                ORDER BY stamp
                """).compactMap { row in
                guard let data: Data = row["operation"], let operation = try? TeamOperation.decode(line: data) else { return nil }
                return (root: row["root_id"], pathKey: row["path_key"], field: row["field"], operation: operation)
            }
        }
        var report = TeamApplyReport()
        for start in stride(from: 0, to: parked.count, by: 500) {
            let chunk = Array(parked[start..<min(start + 500, parked.count)])
            let now = clock()
            report.add(try await pool.write { db in
                var context = try TeamApplyContext(db: db, now: now)
                var report = TeamApplyReport()
                for entry in chunk {
                    var single = TeamApplyReport()
                    try Self.applyTeam(entry.operation, context: &context, report: &single, parkIfMissing: false, now: now, in: db)
                    if single.parked == 0 {
                        try db.execute(sql: "DELETE FROM team_parked WHERE root_id = ? AND path_key = ? AND field = ?",
                                       arguments: [entry.root, entry.pathKey, entry.field])
                        report.add(single)
                    } else {
                        report.parked += 1
                    }
                }
                try context.publisher?.saveClock(in: db)
                return report
            })
        }
        let now = clock()
        try await pool.write { db in
            let context = try TeamApplyContext(db: db, now: now)
            try Self.realizeTeamExportFolders(context: context, in: db)
        }
        return report
    }

    /// Grows whenever a file enters the library (keys are never reused), so
    /// the sync knows when parked operations might find their file.
    public func fileKeyWatermark() async throws -> Int64 {
        try await pool.read { db in try Int64.fetchOne(db, sql: "SELECT IFNULL(MAX(key), 0) FROM file") ?? 0 }
    }

    private static func applyTeam(_ operation: TeamOperation, context: inout TeamApplyContext,
                                  report: inout TeamApplyReport, parkIfMissing: Bool, now: Date,
                                  in db: Database) throws {
        context.publisher?.clock.receive(operation.stamp, now: now)
        guard let ref = operation.file else {
            try applyTeamEntity(operation, context: &context, report: &report, in: db)
            return
        }
        guard let (fileKey, fileID) = try context.locate(ref, in: db) else {
            if parkIfMissing { try park(operation, file: ref, in: db) }
            report.parked += 1
            return
        }
        let field = operation.field
        // A change made here and not converted yet goes out first, stamped
        // now: it was made after anything this device had heard.
        if try Row.fetchOne(db.cachedStatement(sql: "SELECT 1 FROM team_dirty_file WHERE file_key = ?"), arguments: [fileKey]) != nil {
            try context.publisher?.publishFile(fileKey, in: db)
        }
        if let held = try String.fetchOne(
            db.cachedStatement(sql: "SELECT stamp FROM team_field_clock WHERE file_key = ? AND field = ?"),
            arguments: [fileKey, field]
        ), held >= operation.stamp.description {
            report.stale += 1
            return
        }
        let at = Double(operation.stamp.wallMilliseconds) / 1000
        switch try writeTeamField(field, operation.value, fileKey: fileKey, fileID: fileID, at: at, in: db) {
        case .written:
            break
        case .unreadable:
            // A field or value this version does not know: a newer Mirume's.
            report.stale += 1
            return
        case .waiting:
            // A copy, album or the like that has not arrived yet.
            if parkIfMissing { try park(operation, file: ref, in: db) }
            report.parked += 1
            return
        }
        // The digest of what this library holds now, which is not always the
        // value sent (a copy renumbered, an album not here).
        let held = try teamFileFields(fileKey, in: db)[field]
        try db.execute(
            sql: """
                INSERT INTO team_field_clock (file_key, field, stamp, digest) VALUES (?, ?, ?, ?)
                ON CONFLICT(file_key, field) DO UPDATE SET stamp = excluded.stamp, digest = excluded.digest
                """,
            arguments: [fileKey, field, operation.stamp.description, try teamDigest(held?.value)]
        )
        if field.hasPrefix("copy:"), operation.value == nil {
            try db.execute(sql: "DELETE FROM team_field_clock WHERE file_key = ? AND field LIKE ?",
                           arguments: [fileKey, "c:" + field.dropFirst(5) + ":%"])
        }
        // The triggers marked this write; it is not a change of ours.
        try db.execute(sql: "DELETE FROM team_dirty_file WHERE file_key = ?", arguments: [fileKey])
        report.applied += 1
        report.changedFiles.insert(fileID)
    }

    enum TeamWrite {
        case written
        /// A field or value this version cannot read.
        case unreadable
        /// It belongs to something not here yet: a copy, an album.
        case waiting
    }

    /// Writes one field of one file.
    private static func writeTeamField(_ field: String, _ value: TeamValue?, fileKey: Int64, fileID: FileID,
                                       at: Double, in db: Database) throws -> TeamWrite {
        if let split = TeamField.splitCopyField(field) {
            return try writeTeamCopyField(split.field, value, copy: split.copy, fileKey: fileKey, at: at, in: db)
        }
        switch field {
        case TeamField.rating:
            let stars = value?["stars"]?.int.map { Int(min(max($0, 0), 5)) }
            let rejected = value?["rejected"]?.bool ?? false
            try db.execute(
                sql: """
                    INSERT INTO rating (file_key, stars, is_rejected, label, updated_at) VALUES (?, ?, ?, NULL, ?)
                    ON CONFLICT(file_key) DO UPDATE SET
                        stars = excluded.stars, is_rejected = excluded.is_rejected, updated_at = excluded.updated_at
                    """,
                arguments: [fileKey, stars, rejected, at]
            )
        case TeamField.label:
            try db.execute(
                sql: """
                    INSERT INTO rating (file_key, stars, is_rejected, label, updated_at) VALUES (?, NULL, 0, ?, ?)
                    ON CONFLICT(file_key) DO UPDATE SET label = excluded.label, updated_at = excluded.updated_at
                    """,
                arguments: [fileKey, value?.string, at]
            )
        case TeamField.note:
            let trimmed = value?.string?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            if trimmed.isEmpty {
                try db.execute(sql: "DELETE FROM file_note WHERE file_key = ?", arguments: [fileKey])
            } else {
                try db.execute(
                    sql: """
                        INSERT INTO file_note (file_key, body, updated_at) VALUES (?, ?, ?)
                        ON CONFLICT(file_key) DO UPDATE SET body = excluded.body, updated_at = excluded.updated_at
                        """,
                    arguments: [fileKey, trimmed, at]
                )
            }
        case TeamField.bin:
            if let binned = seconds(value) {
                try db.execute(
                    sql: """
                        INSERT INTO file_bin (file_key, binned_at) VALUES (?, ?)
                        ON CONFLICT(file_key) DO UPDATE SET binned_at = excluded.binned_at
                        """,
                    arguments: [fileKey, binned]
                )
            } else {
                try db.execute(sql: "DELETE FROM file_bin WHERE file_key = ?", arguments: [fileKey])
            }
        case TeamField.log:
            if let value {
                let profile = value["profile"]?.string
                if let profile, LogProfile(rawValue: profile) == nil { return .unreadable }
                try db.execute(
                    sql: """
                        INSERT INTO log_detection (file_key, profile, confidence, origin, detected_at)
                        VALUES (?, ?, ?, ?, ?)
                        ON CONFLICT(file_key) DO UPDATE SET
                            profile = excluded.profile, confidence = excluded.confidence,
                            origin = excluded.origin, detected_at = excluded.detected_at
                        """,
                    arguments: [fileKey, profile, LogConfidence.high.rawValue, LogProfileOrigin.userPerClip.rawValue, at]
                )
            } else {
                try db.execute(sql: "DELETE FROM log_detection WHERE file_key = ? AND origin = ?",
                               arguments: [fileKey, LogProfileOrigin.userPerClip.rawValue])
            }
        case _ where field.hasPrefix("tag:"):
            let key = String(field.dropFirst(4))
            guard !key.isEmpty else { return .unreadable }
            if let name = value?.string?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty {
                let tagKeys = try resolveTags([key: name], in: db, createdAt: Date(timeIntervalSince1970: at))
                if let tagKey = tagKeys[key] {
                    try db.execute(
                        sql: "INSERT OR IGNORE INTO file_tag (file_key, tag_key, source, updated_at) VALUES (?, ?, ?, ?)",
                        arguments: [fileKey, tagKey, TagSource.user.rawValue, Date(timeIntervalSince1970: at)]
                    )
                }
            } else {
                try db.execute(
                    sql: "DELETE FROM file_tag WHERE file_key = ? AND source = ? AND tag_key IN (SELECT key FROM tag WHERE name_key = ?)",
                    arguments: [fileKey, TagSource.user.rawValue, key]
                )
                try deleteOrphanTags(in: db)
            }
        case _ where field.hasPrefix("recipe:"):
            let data = try Data.fetchOne(db, sql: "SELECT recipe FROM file_edit WHERE file_key = ?", arguments: [fileKey])
            let merged: EditRecipe?
            do {
                merged = try teamMergeRecipe(data, part: String(field.dropFirst(7)), value: value)
            } catch {
                return .unreadable
            }
            guard let merged else {
                try db.execute(sql: "DELETE FROM file_edit WHERE file_key = ?", arguments: [fileKey])
                return .written
            }
            try db.execute(
                sql: """
                    INSERT INTO file_edit (file_key, recipe, recipe_hash, updated_at) VALUES (?, ?, ?, ?)
                    ON CONFLICT(file_key) DO UPDATE SET
                        recipe = excluded.recipe, recipe_hash = excluded.recipe_hash, updated_at = excluded.updated_at
                    """,
                arguments: [fileKey, try merged.encoded(), merged.contentHash, at]
            )
        case _ where field.hasPrefix("member:"):
            let album = String(field.dropFirst(7))
            // An album not here (not arrived, or deleted): it waits.
            guard let albumKey = try Int64.fetchOne(db, sql: "SELECT key FROM album WHERE id = ?", arguments: [album]) else {
                return .waiting
            }
            if value != nil {
                try db.execute(sql: "INSERT OR IGNORE INTO album_member (album_key, file_key) VALUES (?, ?)",
                               arguments: [albumKey, fileKey])
            } else {
                try db.execute(sql: "DELETE FROM album_member WHERE album_key = ? AND file_key = ?",
                               arguments: [albumKey, fileKey])
            }
        case _ where field.hasPrefix("snap:"):
            let id = String(field.dropFirst(5))
            guard let value else {
                try db.execute(sql: "DELETE FROM edit_snapshot WHERE id = ? AND file_key = ?", arguments: [id, fileKey])
                return .written
            }
            guard let name = value["name"]?.string, !name.isEmpty else { return .unreadable }
            let copy = value["copy"]?.string
            if let copy, try Row.fetchOne(db, sql: "SELECT 1 FROM virtual_copy WHERE id = ? AND file_key = ?",
                                          arguments: [copy, fileKey]) == nil {
                return .waiting
            }
            var stored: Data?
            if let recipe = value["recipe"] {
                guard let decoded = try? recipe.decode(EditRecipe.self) else { return .unreadable }
                stored = decoded.isIdentity ? nil : try decoded.encoded()
            }
            try db.execute(
                sql: """
                    INSERT INTO edit_snapshot (id, file_key, copy_id, name, recipe, created_at) VALUES (?, ?, ?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET name = excluded.name, recipe = excluded.recipe
                    """,
                arguments: [id, fileKey, copy, name, stored, seconds(value["at"]) ?? at]
            )
        case _ where field.hasPrefix("copy:"):
            let id = String(field.dropFirst(5))
            guard value != nil else {
                try db.execute(sql: "DELETE FROM virtual_copy WHERE id = ? AND file_key = ?", arguments: [id, fileKey])
                return .written
            }
            if try Row.fetchOne(db, sql: "SELECT 1 FROM virtual_copy WHERE id = ?", arguments: [id]) != nil { return .written }
            // Two people made "copy 2" at once: the later one here becomes 3.
            let wanted = Int(value?["n"]?.int ?? 1)
            let taken = try Row.fetchOne(db, sql: "SELECT 1 FROM virtual_copy WHERE file_key = ? AND number = ?",
                                         arguments: [fileKey, wanted]) != nil
            let number = taken
                ? (try Int.fetchOne(db, sql: "SELECT IFNULL(MAX(number), 0) + 1 FROM virtual_copy WHERE file_key = ?",
                                    arguments: [fileKey]) ?? wanted + 1)
                : wanted
            try db.execute(
                sql: "INSERT INTO virtual_copy (id, file_key, number, created_at) VALUES (?, ?, ?, ?)",
                arguments: [id, fileKey, number, seconds(value?["at"]) ?? at]
            )
        default:
            return .unreadable
        }
        return .written
    }

    /// One of a virtual copy's own fields. A copy not here (its creation not
    /// arrived, or removed) has it wait.
    private static func writeTeamCopyField(_ field: String, _ value: TeamValue?, copy: String, fileKey: Int64,
                                           at: Double, in db: Database) throws -> TeamWrite {
        guard let row = try Row.fetchOne(db, sql: "SELECT edit_recipe FROM virtual_copy WHERE id = ? AND file_key = ?",
                                         arguments: [copy, fileKey]) else { return .waiting }
        switch field {
        case TeamField.rating:
            let stars = value?["stars"]?.int.map { Int(min(max($0, 0), 5)) }
            try db.execute(sql: "UPDATE virtual_copy SET stars = ?, is_rejected = ?, rating_updated_at = ? WHERE id = ?",
                           arguments: [stars, value?["rejected"]?.bool ?? false, at, copy])
        case TeamField.label:
            try db.execute(sql: "UPDATE virtual_copy SET label = ?, rating_updated_at = ? WHERE id = ?",
                           arguments: [value?.string, at, copy])
        case TeamField.note:
            let trimmed = value?.string?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            try db.execute(sql: "UPDATE virtual_copy SET note = ?, note_updated_at = ? WHERE id = ?",
                           arguments: [trimmed.isEmpty ? nil : trimmed, trimmed.isEmpty ? nil : at, copy])
        case TeamField.bin:
            try db.execute(sql: "UPDATE virtual_copy SET binned_at = ? WHERE id = ?", arguments: [seconds(value), copy])
        case TeamField.log:
            let profile = value?["profile"]?.string
            if let profile, LogProfile(rawValue: profile) == nil { return .unreadable }
            try db.execute(sql: "UPDATE virtual_copy SET log_override = ?, log_profile = ? WHERE id = ?",
                           arguments: [value != nil, value == nil ? nil : profile, copy])
        case _ where field.hasPrefix("recipe:"):
            let data: Data? = row["edit_recipe"]
            let merged: EditRecipe?
            do {
                merged = try teamMergeRecipe(data, part: String(field.dropFirst(7)), value: value)
            } catch {
                return .unreadable
            }
            try db.execute(
                sql: "UPDATE virtual_copy SET edit_recipe = ?, edit_recipe_hash = ?, edit_updated_at = ? WHERE id = ?",
                arguments: [try merged?.encoded(), merged?.contentHash, merged == nil ? nil : at, copy]
            )
        default:
            return .unreadable
        }
        return .written
    }

    /// One of the library's own things: an album, a group, a smart album, a
    /// style, a camera's log answer, an export folder.
    private static func applyTeamEntity(_ operation: TeamOperation, context: inout TeamApplyContext,
                                        report: inout TeamApplyReport, in db: Database) throws {
        let field = operation.field
        let isExport = field.hasPrefix("export:")
        // Changes made here and not converted yet go out first.
        if isExport {
            for key in try String.fetchAll(db, sql: "SELECT field FROM team_dirty_entity WHERE field LIKE 'x:%'") {
                try context.publisher?.publishEntity(key, in: db)
            }
        } else if try Row.fetchOne(db, sql: "SELECT 1 FROM team_dirty_entity WHERE field = ?", arguments: [field]) != nil {
            try context.publisher?.publishEntity(field, in: db)
        }
        if let held = try String.fetchOne(db, sql: "SELECT stamp FROM team_entity_clock WHERE field = ?", arguments: [field]),
           held >= operation.stamp.description {
            report.stale += 1
            return
        }
        let at = Double(operation.stamp.wallMilliseconds) / 1000
        guard try writeTeamEntity(field, operation.value, at: at, context: context, in: db) else {
            report.stale += 1
            return
        }
        try storeEntityClock(field: field, stamp: operation.stamp, value: try operation.value?.canonicalData(), in: db)
        // The triggers marked these writes; they are not changes of ours.
        if isExport {
            try db.execute(sql: "DELETE FROM team_dirty_entity WHERE field LIKE 'x:%'")
        } else {
            try db.execute(sql: "DELETE FROM team_dirty_entity WHERE field = ?", arguments: [field])
        }
        report.applied += 1
    }

    private static func writeTeamEntity(_ field: String, _ value: TeamValue?, at: Double,
                                        context: TeamApplyContext, in db: Database) throws -> Bool {
        guard let colon = field.firstIndex(of: ":") else { return false }
        let kind = String(field[..<colon]), id = String(field[field.index(after: colon)...])
        let name = value?["name"]?.string?.trimmingCharacters(in: .whitespacesAndNewlines)
        let created = seconds(value?["at"]) ?? at
        func groupKey(_ value: TeamValue?) throws -> Int64? {
            guard let parent = value?["parent"]?.string else { return nil }
            return try Int64.fetchOne(db, sql: "SELECT key FROM album_group WHERE id = ?", arguments: [parent])
        }
        switch kind {
        case "album":
            guard let value else {
                try db.execute(sql: "DELETE FROM album WHERE id = ?", arguments: [id])
                return true
            }
            guard let name, !name.isEmpty else { return false }
            try db.execute(
                sql: """
                    INSERT INTO album (id, name, created_at, parent_key) VALUES (?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET name = excluded.name, parent_key = excluded.parent_key
                    """,
                arguments: [id, name, created, try groupKey(value)]
            )
        case "group":
            guard let value else {
                try db.execute(sql: "DELETE FROM album_group WHERE id = ?", arguments: [id])
                return true
            }
            guard let name, !name.isEmpty else { return false }
            try db.execute(
                sql: """
                    INSERT INTO album_group (id, name, parent_key, created_at) VALUES (?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET name = excluded.name, parent_key = excluded.parent_key
                    """,
                arguments: [id, name, try groupKey(value), created]
            )
            // What the team put in this group before it arrived here.
            for (table, prefix) in [("album", "album:"), ("album_group", "group:"), ("smart_album", "smart:")] {
                try db.execute(
                    sql: """
                        UPDATE \(table) SET parent_key = (SELECT key FROM album_group WHERE id = ?)
                        WHERE parent_key IS NULL AND ? || id IN (
                            SELECT field FROM team_entity_clock
                            WHERE field LIKE ? AND json_extract(CAST(value AS TEXT), '$.parent') = ?)
                        """,
                    arguments: [id, prefix, prefix + "%", id]
                )
            }
        case "smart":
            guard let value else {
                try db.execute(sql: "DELETE FROM smart_album WHERE id = ?", arguments: [id])
                return true
            }
            guard let name, !name.isEmpty, let predicate = value["predicate"] else { return false }
            let json = String(decoding: try predicate.canonicalData(), as: UTF8.self)
            try db.execute(
                sql: """
                    INSERT INTO smart_album (id, name, parent_key, predicate_json, created_at, updated_at)
                    VALUES (?, ?, ?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        name = excluded.name, parent_key = excluded.parent_key,
                        predicate_json = excluded.predicate_json, updated_at = excluded.updated_at
                    """,
                arguments: [id, name, try groupKey(value), json, created, at]
            )
        case "style":
            guard let value else {
                try db.execute(sql: "DELETE FROM edit_style WHERE id = ?", arguments: [id])
                return true
            }
            guard let name, !name.isEmpty, let styleKind = value["kind"]?.string, ["style", "preset"].contains(styleKind),
                  let recipe = try? (value["recipe"] ?? .object([:])).merging(schema: EditRecipe.currentSchema)
                    .decode(EditRecipe.self)
            else { return false }
            try db.execute(
                sql: """
                    INSERT INTO edit_style (id, name, kind, recipe, sort_index, created_at) VALUES (?, ?, ?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        name = excluded.name, kind = excluded.kind,
                        recipe = excluded.recipe, sort_index = excluded.sort_index
                    """,
                arguments: [id, name, styleKind, try recipe.encoded(), Int(value["sort"]?.int ?? 0), created]
            )
        case "cameraLog":
            guard let value else {
                try db.execute(sql: "DELETE FROM camera_log_override WHERE camera_model = ?", arguments: [id])
                return true
            }
            let profile = value["profile"]?.string
            if let profile, LogProfile(rawValue: profile) == nil { return false }
            try db.execute(
                sql: """
                    INSERT INTO camera_log_override (camera_model, camera_make, profile, updated_at) VALUES (?, ?, ?, ?)
                    ON CONFLICT(camera_model) DO UPDATE SET
                        camera_make = excluded.camera_make, profile = excluded.profile, updated_at = excluded.updated_at
                    """,
                arguments: [id, value["make"]?.string, profile, at]
            )
        case "export":
            // Placed now if this device has the root and the folder lies in
            // one of the library's roots; otherwise when it does
            // (`realizeTeamExportFolders`).
            if let value {
                guard let root = value["root"]?.string, let path = value["path"]?.string else { return false }
                if let place = context.place(root: TeamRootID(rawValue: root), path: path) {
                    try db.execute(
                        sql: "INSERT OR IGNORE INTO export_folder (root_key, relative_path, created_at) VALUES (?, ?, ?)",
                        arguments: [place.rootKey, place.relative, at]
                    )
                }
            } else if let old = try Data.fetchOne(db, sql: "SELECT value FROM team_entity_clock WHERE field = ?", arguments: [field]),
                      let previous = try? JSONDecoder().decode(TeamValue.self, from: old),
                      let root = previous["root"]?.string, let path = previous["path"]?.string,
                      let place = context.place(root: TeamRootID(rawValue: root), path: path) {
                try db.execute(sql: "DELETE FROM export_folder WHERE root_key = ? AND relative_path = ?",
                               arguments: [place.rootKey, place.relative])
            }
        default:
            return false
        }
        return true
    }

    /// The team's export folders this library can place now.
    static func realizeTeamExportFolders(context: TeamApplyContext, in db: Database) throws {
        for row in try Row.fetchAll(db, sql: "SELECT value FROM team_entity_clock WHERE field LIKE 'export:%' AND value IS NOT NULL") {
            guard let data: Data = row["value"], let value = try? JSONDecoder().decode(TeamValue.self, from: data),
                  let root = value["root"]?.string, let path = value["path"]?.string,
                  let place = context.place(root: TeamRootID(rawValue: root), path: path) else { continue }
            try db.execute(sql: "INSERT OR IGNORE INTO export_folder (root_key, relative_path, created_at) VALUES (?, ?, ?)",
                           arguments: [place.rootKey, place.relative, Date().timeIntervalSince1970])
        }
        // Placing them is not a change of ours.
        try db.execute(sql: "DELETE FROM team_dirty_entity WHERE field LIKE 'x:%'")
    }

    /// Keeps the newest operation per file and field.
    private static func park(_ operation: TeamOperation, file: TeamFileRef, in db: Database) throws {
        try db.execute(
            sql: """
                INSERT INTO team_parked (root_id, path_key, field, stamp, operation) VALUES (?, ?, ?, ?, ?)
                ON CONFLICT(root_id, path_key, field) DO UPDATE SET
                    stamp = excluded.stamp, operation = excluded.operation
                WHERE excluded.stamp > team_parked.stamp
                """,
            arguments: [file.root.rawValue, TeamPath.foldKey(file.path),
                        operation.field, operation.stamp.description, try operation.encodedLine()]
        )
    }
}

extension TeamValue {
    /// A recipe object with the schema key a decoder requires.
    func merging(schema: Int) -> TeamValue {
        guard case .object(var object) = self else { return self }
        object["schema"] = object["schema"] ?? .int(Int64(schema))
        return .object(object)
    }
}

/// What one apply transaction needs: the converter (for changes made here
/// first) and its clock, the placed roots, and the library's own roots.
struct TeamApplyContext {
    var publisher: TeamPublisher?
    let teamRoots: [TeamRootID: String]
    let libraryRoots: [(key: Int64, path: String)]

    init(db: Database, now: Date) throws {
        publisher = try TeamPublisher.load(db, now: now)
        var roots: [TeamRootID: String] = [:]
        for row in try Row.fetchAll(db, sql: "SELECT id, local_path FROM team_root WHERE local_path IS NOT NULL") {
            roots[TeamRootID(rawValue: row["id"])] = row["local_path"]
        }
        teamRoots = roots
        libraryRoots = try Row.fetchAll(db, sql: "SELECT key, path FROM root").map { (key: $0["key"], path: $0["path"]) }
            .sorted { $0.path.count > $1.path.count }
    }

    /// A team path as a library root and a path inside it.
    func place(root: TeamRootID, path: String) -> (rootKey: Int64, relative: String)? {
        guard let base = teamRoots[root] else { return nil }
        let absolute = path.isEmpty ? base : (base.hasSuffix("/") ? base : base + "/") + path
        for library in libraryRoots {
            if let relative = TeamPath.relative(absolute, under: library.path) { return (library.key, relative) }
        }
        return nil
    }

    /// Root + path first (exact, then as decomposed Unicode, then ignoring
    /// case), then the content hash.
    func locate(_ ref: TeamFileRef, in db: Database) throws -> (Int64, FileID)? {
        guard let base = teamRoots[ref.root] else { return nil }
        let absolute = (base.hasSuffix("/") ? base : base + "/") + ref.path
        for root in libraryRoots {
            guard let relative = TeamPath.relative(absolute, under: root.path) else { continue }
            for candidate in [relative, relative.decomposedStringWithCanonicalMapping] {
                if let row = try Row.fetchOne(
                    db.cachedStatement(sql: "SELECT key, id FROM file WHERE root_key = ? AND relative_path = ?"),
                    arguments: [root.key, candidate]
                ) {
                    return (row["key"], row["id"])
                }
            }
            // Case, or a normalisation the two lookups above did not try.
            let name = (relative.split(separator: "/").last.map(String.init) ?? relative)
            let fold = TeamPath.foldKey(relative)
            let names = Set([name.lowercased(), name.decomposedStringWithCanonicalMapping.lowercased()])
            for lowered in names {
                for row in try Row.fetchAll(
                    db.cachedStatement(sql: "SELECT key, id, relative_path FROM file WHERE root_key = ? AND filename_lower = ?"),
                    arguments: [root.key, lowered]
                ) {
                    let path: String = row["relative_path"]
                    if let canonical = TeamPath.canonical(posixRelative: path), TeamPath.foldKey(canonical) == fold {
                        return (row["key"], row["id"])
                    }
                }
            }
            break
        }
        // Renamed or moved: the content hash, when exactly one present file
        // has it.
        if let key = ref.contentKey {
            let rows = try Row.fetchAll(
                db.cachedStatement(sql: """
                    SELECT key, id, size FROM file
                    WHERE content_hash = ? AND hash_algo_version = ? AND missing_since IS NULL LIMIT 2
                    """),
                arguments: [key.digest, key.algorithm.rawValue]
            )
            if rows.count == 1, let row = rows.first {
                let size: Int64? = row["size"]
                if ref.size == nil || size == ref.size { return (row["key"], row["id"]) }
            }
        }
        return nil
    }
}

// MARK: - Publishing what this library already holds

extension LibraryDatabase {
    /// Publishes this library's own values for files under a placed root,
    /// and the library's albums, groups, smart albums, styles and export
    /// folders — each stamped with its own time, so an old rating does not
    /// beat a colleague's newer one by joining later. A field whose value the
    /// team already has is skipped. Returns the number queued.
    @discardableResult
    public func seedTeamRoot(_ id: TeamRootID) async throws -> Int {
        let now = clock()
        let candidates: [Int64]? = try await pool.read { db in
            guard try Row.fetchOne(db, sql: "SELECT 1 FROM team_membership WHERE id = 1") != nil,
                  let base = try String.fetchOne(db, sql: "SELECT local_path FROM team_root WHERE id = ?",
                                                 arguments: [id.rawValue])
            else { return nil }
            let holding = Set(try Int64.fetchAll(db, sql: """
                SELECT file_key FROM rating
                UNION SELECT file_key FROM file_note
                UNION SELECT file_key FROM file_edit
                UNION SELECT file_key FROM file_tag WHERE source = ?
                UNION SELECT file_key FROM file_bin
                UNION SELECT file_key FROM virtual_copy
                UNION SELECT file_key FROM edit_snapshot
                UNION SELECT file_key FROM album_member
                UNION SELECT file_key FROM log_detection WHERE origin = 'userPerClip'
                """, arguments: [TagSource.user.rawValue]))
            return try Self.fileKeys(under: base, in: db).filter(holding.contains)
        }
        guard let candidates else { return 0 }
        for start in stride(from: 0, to: candidates.count, by: 5000) {
            let chunk = Array(candidates[start..<min(start + 5000, candidates.count)])
            try await pool.write { db in
                let statement = try db.cachedStatement(sql: "INSERT OR IGNORE INTO team_dirty_file (file_key) VALUES (?)")
                for key in chunk { try statement.execute(arguments: [key]) }
            }
        }
        try await pool.write { db in try Self.markTeamEntities(in: db) }
        let queued = try await publishTeamChanges()
        try await pool.write { db in
            try db.execute(sql: "UPDATE team_root SET seeded_at = ? WHERE id = ?",
                           arguments: [now.timeIntervalSince1970, id.rawValue])
        }
        return queued
    }

    /// Marks every one of the library's own things for the converter: what
    /// the team already has is skipped there.
    static func markTeamEntities(in db: Database) throws {
        try db.execute(sql: """
            INSERT OR IGNORE INTO team_dirty_entity (field)
            SELECT 'group:' || id FROM album_group
            UNION ALL SELECT 'album:' || id FROM album
            UNION ALL SELECT 'smart:' || id FROM smart_album
            UNION ALL SELECT 'style:' || id FROM edit_style
            UNION ALL SELECT 'cameraLog:' || camera_model FROM camera_log_override
            UNION ALL SELECT 'x:' || root_key || ':' || relative_path FROM export_folder
            """)
    }

    /// The team's names for these pictures (root, path, copy), for telling
    /// colleagues what is open here. Pictures outside every shared root are
    /// left out.
    public func teamPresenceItems(for assets: [AssetID]) async throws -> [AssetID: TeamPresence.Item] {
        guard !assets.isEmpty else { return [:] }
        return try await pool.read { db in
            guard let publisher = try TeamPublisher.load(db, now: Date()) else { return [:] }
            var result: [AssetID: TeamPresence.Item] = [:]
            for asset in assets {
                guard let fileKey = try Int64.fetchOne(db, sql: "SELECT key FROM file WHERE id = ?", arguments: [asset.fileID]),
                      let ref = try TeamPublisher.reference(fileKey: fileKey, roots: publisher.roots, in: db) else { continue }
                result[asset] = TeamPresence.Item(root: ref.root, path: ref.path, copy: asset.copyID?.rawValue.uuidString)
            }
            return result
        }
    }

    /// The pictures here that colleagues' presence items name.
    public func teamAssets(for items: [TeamPresence.Item]) async throws -> [TeamPresence.Item: AssetID] {
        guard !items.isEmpty else { return [:] }
        return try await pool.read { db in
            let context = try TeamApplyContext(db: db, now: Date())
            var result: [TeamPresence.Item: AssetID] = [:]
            for item in items {
                guard let (_, fileID) = try context.locate(TeamFileRef(root: item.root, path: item.path), in: db) else { continue }
                let copy = item.copy.flatMap(UUID.init(uuidString:)).map(VirtualCopyID.init)
                if item.copy != nil, copy == nil { continue }
                result[item] = AssetID(fileID, copy: copy)
            }
            return result
        }
    }

    /// Keys of the library's files whose path lies under `base`, whichever
    /// way the library's own roots and `base` nest.
    static func fileKeys(under base: String, in db: Database) throws -> [Int64] {
        var keys: [Int64] = []
        for row in try Row.fetchAll(db, sql: "SELECT key, path FROM root") {
            let rootKey: Int64 = row["key"], rootPath: String = row["path"]
            if TeamPath.foldKey(TeamPath.canonical(posixRelative: rootPath) ?? rootPath)
                == TeamPath.foldKey(TeamPath.canonical(posixRelative: base) ?? base)
                || TeamPath.relative(rootPath, under: base) != nil {
                keys += try Int64.fetchAll(db, sql: "SELECT key FROM file WHERE root_key = ?", arguments: [rootKey])
            } else if let inside = TeamPath.relative(base, under: rootPath) {
                for row in try Row.fetchAll(db, sql: "SELECT key, relative_path FROM file WHERE root_key = ?", arguments: [rootKey]) {
                    let path: String = row["relative_path"]
                    if let canonical = TeamPath.canonical(posixRelative: path),
                       canonical.hasPrefix(inside + "/") {
                        keys.append(row["key"])
                    }
                }
            }
        }
        return keys
    }

    /// Where a library folder (absolute path) is in the team, for claims:
    /// the placed root holding it and the canonical folder path inside.
    public func teamLocation(ofFolder path: String) async throws -> (root: TeamRootID, folder: String)? {
        try await pool.read { db in
            let rows = try Row.fetchAll(db, sql: "SELECT id, local_path FROM team_root WHERE local_path IS NOT NULL")
                .map { (id: TeamRootID(rawValue: $0["id"]), path: $0["local_path"] as String) }
                .sorted { $0.path.count > $1.path.count }
            for root in rows {
                if TeamPath.foldKey(root.path) == TeamPath.foldKey(path) { return (root.id, "") }
                if let folder = TeamPath.relative(path, under: root.path) { return (root.id, folder) }
            }
            return nil
        }
    }
}

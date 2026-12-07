import Foundation
import GRDB
import Testing
import MirumeCore
@testable import MirumeDB

/// A library at the schema just before the rebuild, seeded through SQL with
/// every table and every edge the migration has to carry.
private struct OldLibrary {
    let directory: URL
    let location: DatabaseLocation
    let photo = "11111111-1111-4111-8111-111111111111"
    let clip = "22222222-2222-4222-8222-222222222222"
    let gone = "33333333-3333-4333-8333-333333333333"
    let other = "44444444-4444-4444-8444-444444444444"
    let rootA = "AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA"
    let rootB = "BBBBBBBB-BBBB-4BBB-8BBB-BBBBBBBBBBBB"

    var path: String { location.libraryDatabaseURL.path(percentEncoded: false) }

    init(upTo migration: String = LibrarySchema.lastMigrationBeforeIntegerKeys) throws {
        directory = FileManager.default.temporaryDirectory
            .appending(path: "mirume-v13-\(UUID().uuidString)", directoryHint: .isDirectory)
        location = DatabaseLocation(directory: directory)
        try location.prepare()
        let queue = try DatabaseQueue(path: path, configuration: MirumeDatabaseConfiguration.make(label: "seed"))
        try LibrarySchema.migrator().migrate(queue, upTo: migration)
        let seed = seedSQL
        try queue.write { db in try db.execute(sql: seed) }
    }

    func cleanUp() { try? FileManager.default.removeItem(at: directory) }

    /// Rowids are deliberately not 1, 2, 3: the root and file order differs
    /// from anything a fresh insert would give, so "keys equal the old rowids"
    /// means something.
    private var seedSQL: String {
        """
        INSERT INTO volume (id, mount_point, name, is_local, supports_persistent_ids, first_seen_at, last_seen_at, is_card)
        VALUES ('v', '/', 'Disk', 1, 1, 0, 0, 0), ('card', '/Volumes/LUMIX', 'LUMIX', 1, 0, 0, 0, 1);
        INSERT INTO root (rowid, id, volume_id, path, display_name, bookmark, added_at, last_scanned_at) VALUES
            (7, '\(rootA)', 'v', '/A', 'Alpha', x'0102', 1.5, 2.5),
            (3, '\(rootB)', 'card', '/Volumes/LUMIX', NULL, NULL, 3.5, NULL);
        INSERT INTO file (rowid, id, root_id, relative_path, filename, filename_lower, file_extension, kind, volume_id, size,
                          modification_date, creation_date, inode, document_id, generation_id, content_hash, hash_algo_version,
                          first_seen_at, last_seen_at, missing_since) VALUES
            (41, '\(photo)', '\(rootA)', 'a/1.jpg', '1.jpg', '1.jpg', 'jpg', 'photo', 'v', 100, 10.0, 9.0, 5, 6, x'AA', x'BB', 2, 1, 2, NULL),
            (17, '\(clip)', '\(rootB)', 'c.mov', 'c.mov', 'c.mov', 'mov', 'video', 'card', 200, 20.0, NULL, NULL, NULL, NULL, NULL, NULL, 1, 2, NULL),
            (99, '\(gone)', '\(rootA)', 'gone.raw', 'gone.raw', 'gone.raw', 'raw', 'raw', 'v', 300, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 1, 2, 77.0),
            (5, '\(other)', '\(rootA)', 'o.jpg', 'o.jpg', 'o.jpg', 'jpg', 'photo', 'v', 400, 40.0, NULL, NULL, NULL, NULL, NULL, NULL, 1, 2, NULL);
        INSERT INTO file_metadata (file_id, capture_date, capture_date_source, camera_model, source_size, source_modification_date, extracted_at, origin) VALUES
            ('\(photo)', 11.0, 0, 'S9', 100, 10.0, 1.0, 0),
            ('\(clip)', NULL, NULL, NULL, 999, 20.0, 1.0, 1);
        INSERT INTO rating (file_id, stars, is_rejected, label, updated_at, sidecar_modification_date, sidecar_written_at) VALUES
            ('\(photo)', 4, 0, 'Red', 1.0, 2.0, 3.0), ('\(gone)', NULL, 1, NULL, 1.0, NULL, NULL);
        INSERT INTO log_detection (file_id, profile, confidence, origin, detected_at) VALUES
            ('\(clip)', 'slog3', 2, 'metadata', 1.0), ('\(photo)', NULL, 2, 'userPerClip', 1.0);
        INSERT INTO file_note (file_id, body, updated_at) VALUES ('\(photo)', 'keep this', 1.0), ('\(gone)', 'and this', 2.0);
        INSERT INTO file_edit (file_id, recipe, recipe_hash, updated_at) VALUES ('\(photo)', x'0011', 'h1', 1.0);
        INSERT INTO virtual_copy (id, file_id, number, created_at, stars, is_rejected, label, rating_updated_at, note,
                                  note_updated_at, log_override, log_profile, edit_recipe, edit_recipe_hash, edit_updated_at) VALUES
            ('F1F1F1F1-0000-4000-8000-000000000001', '\(photo)', 1, 1.0, 3, 0, NULL, 1.0, 'copy note', 1.0, 1, 'slog3', x'22', 'h2', 1.0),
            ('F1F1F1F1-0000-4000-8000-000000000002', '\(photo)', 2, 1.0, NULL, 1, NULL, NULL, NULL, NULL, 0, NULL, NULL, NULL, NULL);
        INSERT INTO immich_account (id, server_url, user_id, display_name) VALUES ('acc', 'https://x', 'u', 'M');
        INSERT INTO immich_source (root_id, account_id, owner_id, kind) VALUES ('\(rootA)', 'acc', 'u', 'external');
        INSERT INTO immich_asset (asset_id, account_id, owner_id, original_path, local_path, type, is_trashed, is_favorite,
                                  file_created_at, file_modified_at, updated_at, file_id, visibility) VALUES
            ('linked', 'acc', 'u', '/s/1', '/A/a/1.jpg', 'IMAGE', 0, 1, 0, 0, 5.0, '\(photo)', 'archive'),
            ('trashed', 'acc', 'u', '/s/2', '/A/o.jpg', 'IMAGE', 1, 0, 0, 0, 5.0, '\(other)', NULL),
            ('unlinked', 'acc', 'u', '/s/3', NULL, 'IMAGE', 0, 0, 0, 0, 5.0, NULL, 'hidden');
        INSERT INTO immich_album (id, account_id, name, owner_user_id, owner_name, role, is_shared, asset_count, updated_at)
            VALUES ('alb', 'acc', 'Trip', 'u', 'M', 'owner', 0, 2, 0);
        INSERT INTO immich_album_asset (album_id, asset_id) VALUES ('alb', 'linked'), ('alb', 'trashed');
        INSERT INTO album (rowid, id, name, created_at) VALUES (12, 'E1E1E1E1-0000-4000-8000-000000000001', 'Local', 1.0);
        INSERT INTO album_member (album_id, file_id) VALUES ('E1E1E1E1-0000-4000-8000-000000000001', '\(photo)'), ('E1E1E1E1-0000-4000-8000-000000000001', '\(gone)');
        INSERT INTO tag (rowid, id, name, name_key, created_at) VALUES (21, 'D1D1D1D1-0000-4000-8000-000000000001', 'Beach', 'beach', 1.0), (8, 'D1D1D1D1-0000-4000-8000-000000000002', 'Sea', 'sea', 1.0);
        INSERT INTO file_tag (file_id, tag_id, source, updated_at) VALUES ('\(photo)', 'D1D1D1D1-0000-4000-8000-000000000001', 1, 1.0), ('\(photo)', 'D1D1D1D1-0000-4000-8000-000000000002', 0, 1.0), ('\(gone)', 'D1D1D1D1-0000-4000-8000-000000000001', 0, 1.0);
        INSERT INTO camera_log_override (camera_model, camera_make, profile, updated_at) VALUES ('A7', 'SONY', NULL, 1.0);
        INSERT INTO edit_style (id, name, kind, recipe, sort_index, created_at) VALUES ('S1', 'Warm', 'style', x'33', 0, 1.0);
        INSERT INTO published_render (path, account_id, file_id, copy_id, stack_state, recipe_hash, format, written_at)
            VALUES ('/edits/1.jpg', 'acc', '\(photo)', '', 'pending', 'h1', 'jpg', 1.0);
        """
    }

    /// Every row of every table, in a fixed order, as text.
    func dump() throws -> [String: [String]] {
        let queue = try DatabaseQueue(path: path)
        return try queue.read { db in
            var result: [String: [String]] = [:]
            for table in try String.fetchAll(
                db, sql: "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'"
            ) {
                result[table] = try Row.fetchAll(db, sql: "SELECT * FROM \"\(table)\"")
                    .map(\.description).sorted()
            }
            return result
        }
    }

    func applied() throws -> Set<String> {
        let queue = try DatabaseQueue(path: path)
        return try queue.read { try LibrarySchema.migrator().appliedIdentifiers($0) }
    }

    func files(_ suffix: String) throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: directory.path(percentEncoded: false))
            .filter { $0.hasPrefix("library-") && $0.hasSuffix(suffix) }.sorted()
    }
}

@Suite("v13: the integer-keys upgrade")
struct IntegerKeysMigrationTests {
    @Test("A brand new library needs no upgrade and makes no backup")
    func freshLibrary() throws {
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "mirume-fresh-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: directory) }
        let location = DatabaseLocation(directory: directory)
        #expect(try LibraryDatabase.upgradeNeeded(at: location) == false)
        _ = try LibraryDatabase(location: location)
        #expect(try LibraryDatabase.upgradeNeeded(at: location) == false)
        let names = try FileManager.default.contentsOfDirectory(atPath: directory.path(percentEncoded: false))
        #expect(!names.contains { $0.contains("backup") })
    }

    @Test("Every row survives, under keys equal to the old rowids")
    func rowsSurvive() throws {
        let library = try OldLibrary()
        defer { library.cleanUp() }
        #expect(try LibraryDatabase.upgradeNeeded(at: library.location))

        let recorded = Recorder()
        let report = try #require(try LibraryUpgrade.run(at: library.location, progress: { recorded.add($0) }))
        #expect(recorded.phases == [.backup, .rebuild, .verify, .tidy, .check])
        #expect(try LibraryDatabase.upgradeNeeded(at: library.location) == false)

        let queue = try DatabaseQueue(path: library.path)
        try queue.read { db throws -> Void in
            #expect(try Int64.fetchOne(db, sql: "SELECT key FROM file WHERE id = ?", arguments: [library.photo]) == 41)
            #expect(try Int64.fetchOne(db, sql: "SELECT key FROM file WHERE id = ?", arguments: [library.gone]) == 99)
            #expect(try Int64.fetchOne(db, sql: "SELECT key FROM root WHERE id = ?", arguments: [library.rootA]) == 7)
            #expect(try Int64.fetchOne(db, sql: "SELECT key FROM tag WHERE id = 'D1D1D1D1-0000-4000-8000-000000000001'") == 21)
            #expect(try Int64.fetchOne(db, sql: "SELECT key FROM album WHERE id = 'E1E1E1E1-0000-4000-8000-000000000001'") == 12)
            #expect(try Int64.fetchOne(db, sql: "SELECT root_key FROM file WHERE key = 41") == 7)
            #expect(try String.fetchAll(db, sql: "PRAGMA integrity_check") == ["ok"])
            #expect(try Row.fetchAll(db, sql: "PRAGMA foreign_key_check").isEmpty)
            // No half-way tables, and a card is still a card.
            #expect(try Int.fetchOne(db, sql: "SELECT count(*) FROM sqlite_master WHERE name LIKE '%\\_new' ESCAPE '\\'") == 0)
            #expect(try Bool.fetchOne(db, sql: "SELECT is_card FROM volume WHERE id = 'card'") == true)
            #expect(try Row.fetchAll(db, sql: "SELECT * FROM immich_asset WHERE asset_id = 'unlinked' AND file_key IS NULL").count == 1)
        }

        // Every row of every table, against the file a user would restore from.
        let backup = try DatabaseQueue(path: report.backup.path(percentEncoded: false))
        #expect(try backup.read { try String.fetchAll($0, sql: "PRAGMA quick_check") } == ["ok"])
        let differences = try queue.writeWithoutTransaction { db -> [String: Int] in
            try db.execute(sql: "ATTACH DATABASE ? AS old", arguments: [report.backup.path(percentEncoded: false)])
            return try LibrarySchema.mismatches(sql: LibrarySchema.integerKeysBackupCheckSQL, in: db)
        }
        #expect(differences.isEmpty)
        let log = try String(contentsOf: report.log, encoding: .utf8)
        #expect(log.contains("every table equal"))
        #expect(log.contains(report.backup.path(percentEncoded: false)))
    }

    @Test("The public API reads the migrated library's data")
    func apiReadsMigratedData() async throws {
        let library = try OldLibrary()
        defer { library.cleanUp() }
        // Through the initializer: whoever opens an old library gets the backup.
        let database = try LibraryDatabase(location: library.location)
        #expect(try library.files(".sqlite").count == 1, "its backup")
        #expect(try library.files(".log") == ["library-v13-migration.log"])

        let photo = FileID(try #require(UUID(uuidString: library.photo)))
        let gone = FileID(try #require(UUID(uuidString: library.gone)))
        #expect(try await database.ratings(for: [photo])[photo]?.stars == 4)
        #expect(try await database.note(for: gone)?.body == "and this")
        #expect(try await database.tags(for: photo).map(\.tag.name) == ["Beach", "Sea"])
        #expect(try await database.virtualCopies(of: photo).count == 2)
        #expect(try await database.immichAssetIDs(for: [photo], accountID: "acc")[photo] == "linked")
        #expect(try await database.fileIDs(inImmichAlbum: "alb").contains(photo))
        let album = try #require(try await database.albums().first)
        #expect(album.memberCount == 2)
        #expect(try await database.fileIDs(inAlbum: album.id) == [photo, gone])
        let sources = try await database.sources()
        #expect(sources.count == 2)
        #expect(sources.first { $0.displayName == "LUMIX" }?.isCard == true)
    }

    @Test("A library from long before comes up through every migration")
    func oldSchema() throws {
        // v1 cannot hold the seed, so this one carries only what v1 can.
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "mirume-v1-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: directory) }
        let location = DatabaseLocation(directory: directory)
        try location.prepare()
        let path = location.libraryDatabaseURL.path(percentEncoded: false)
        let id = UUID().uuidString
        do {
            let queue = try DatabaseQueue(path: path, configuration: MirumeDatabaseConfiguration.make(label: "v1"))
            try LibrarySchema.migrator().migrate(queue, upTo: "v1.initial")
            try queue.write { db in
                try db.execute(sql: """
                    INSERT INTO volume (id, mount_point, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
                    VALUES ('v', '/', 1, 1, 0, 0);
                    INSERT INTO root (id, volume_id, path, added_at) VALUES ('r', 'v', '/Old', 0);
                    INSERT INTO file (id, root_id, relative_path, filename, filename_lower, file_extension, kind,
                                      volume_id, size, first_seen_at, last_seen_at)
                    VALUES ('\(id)', 'r', 'a.jpg', 'a.jpg', 'a.jpg', 'jpg', 'photo', 'v', 1, 0, 0);
                    INSERT INTO rating (file_id, stars, updated_at) VALUES ('\(id)', 5, 0);
                    """)
            }
        }
        let report = try #require(try LibraryUpgrade.run(at: location))
        #expect(report.backup.lastPathComponent.hasPrefix("library-v12-backup-"))
        let queue = try DatabaseQueue(path: path)
        try queue.read { db throws -> Void in
            #expect(try Int.fetchOne(db, sql: """
                SELECT r.stars FROM rating r JOIN file f ON f.key = r.file_key WHERE f.id = ?
                """, arguments: [id]) == 5)
        }
    }

    /// The five faults the plan's bench planted: if the proof misses any of
    /// these, it proves nothing.
    @Test(
        "A fault in the rebuilt tables is caught and rolls everything back",
        arguments: [
            ("a changed rating", "UPDATE rating_new SET stars = 1 WHERE file_key = 41"),
            ("a dropped tag link", "DELETE FROM file_tag_new WHERE file_key = 41 AND tag_key = 21"),
            ("a file moved to another root", "UPDATE file_new SET root_key = 3 WHERE key = 41"),
            ("a cut Immich link", "UPDATE immich_asset_new SET file_key = NULL WHERE asset_id = 'linked'"),
            ("two notes swapped", "UPDATE file_note_new SET file_key = -file_key; UPDATE file_note_new SET file_key = 99 WHERE file_key = -41; UPDATE file_note_new SET file_key = 41 WHERE file_key = -99"),
        ]
    )
    func faultIsCaught(fault: (name: String, sql: String)) throws {
        let library = try OldLibrary()
        defer { library.cleanUp() }
        let before = try library.dump()

        #expect(throws: LibraryUpgradeError.self, "\(fault.name)") {
            try LibraryUpgrade.run(at: library.location, beforeVerify: { db in
                try db.execute(sql: fault.sql)
            })
        }

        #expect(try library.dump() == before, "rolled back: every row of every table as it was")
        #expect(try library.applied().contains(LibrarySchema.integerKeysMigration) == false)
        #expect(try library.files(".sqlite").count == 1, "the backup is kept")
        #expect(try library.files(".log") == ["library-v13-migration.log"])

        // And the next launch simply tries again, keeping the earlier backup.
        let report = try #require(try LibraryUpgrade.run(at: library.location))
        #expect(report.backup.lastPathComponent.hasSuffix("-2.sqlite"))
    }

    @Test("Too little disk space stops the upgrade before anything is written")
    func diskFull() throws {
        let library = try OldLibrary()
        defer { library.cleanUp() }
        let before = try library.dump()
        #expect(throws: LibraryUpgradeError.self) {
            try LibraryUpgrade.run(at: library.location, availableCapacity: { _ in 1 })
        }
        #expect(try library.dump() == before)
        #expect(try library.files(".sqlite").isEmpty, "no backup was started")
        #expect(try library.applied().contains(LibrarySchema.integerKeysMigration) == false)
    }

    @Test("A library from a newer build is refused, and left as it is")
    func newerLibrary() throws {
        let library = try OldLibrary()
        defer { library.cleanUp() }
        do {
            let queue = try DatabaseQueue(path: library.path)
            try queue.write { db in
                try db.execute(sql: "INSERT INTO grdb_migrations (identifier) VALUES ('v99.from-the-future')")
            }
        }
        let before = try library.dump()
        #expect(throws: DatabaseSetupError.self) { _ = try LibraryDatabase(location: library.location) }
        #expect(throws: DatabaseSetupError.self) { _ = try LibraryDatabase.upgradeNeeded(at: library.location) }
        #expect(try library.dump() == before)
    }

    private final class Recorder: @unchecked Sendable {
        private let lock = NSLock()
        private var stored: [LibraryUpgradePhase] = []
        func add(_ phase: LibraryUpgradePhase) { lock.withLock { stored.append(phase) } }
        var phases: [LibraryUpgradePhase] { lock.withLock { stored } }
    }
}

// MARK: - What keys could have broken

@Suite("Integer keys: the hazards")
struct IntegerKeysHazardTests {
    private func file(_ library: TestLibrary, _ path: String = "IMG_1.JPG", root: RootID? = nil) async throws -> FileID {
        let observed = observedFile(root: root ?? library.rootA, volume: library.local, path: path, inode: UInt64(path.hashValue.magnitude))
        return try #require(try await library.matcher.resolve([observed]).first?.fileID)
    }

    private func key(_ id: FileID, _ library: TestLibrary) async throws -> Int64? {
        try await library.database.pool.read { try LibraryDatabase.fileKey(id, in: $0) }
    }

    /// `VALUES ((SELECT key FROM file WHERE id = ?), …)` would bind NULL to the
    /// primary key, and SQLite would hand out the next rowid, which can be
    /// another file's key: the rating lands on the wrong photo with no error.
    @Test("A write for a file not in the library fails, and lands on no other file")
    func unknownFileWrites() async throws {
        try await withLibrary { library in
            let real = try await file(library)
            let stranger = FileID()
            let database = library.database

            await #expect(throws: DatabaseError.self) { try await database.setRating(Rating(stars: 5, isRejected: false, label: nil), for: stranger) }
            await #expect(throws: DatabaseError.self) { try await database.setRating(Rating(stars: 5, isRejected: false, label: nil), for: [AssetID(stranger)]) }
            await #expect(throws: DatabaseError.self) { try await database.setNote("not yours", for: stranger) }
            await #expect(throws: DatabaseError.self) {
                try await database.setLogAssessment(.notLog(origin: .userPerClip, confidence: .high), for: stranger)
            }
            await #expect(throws: DatabaseError.self) { try await database.setTags(["x"], for: stranger) }
            await #expect(throws: DatabaseError.self) { try await database.reconcileTags([(stranger, ["x"])]) }
            let album = try await database.createAlbum(name: "A")
            await #expect(throws: DatabaseError.self) { try await database.addFiles([stranger], toAlbum: album.id) }
            await #expect(throws: DatabaseError.self) { try await database.addFiles([real], toAlbum: AlbumID()) }
            await #expect(throws: DatabaseError.self) {
                try await database.markImmichSource(ImmichSourceRecord(rootID: RootID(), accountID: "a", ownerID: "u", kind: .external))
            }

            // An edit for a removed file is the one write that is quietly dropped.
            var recipe = EditRecipe()
            recipe.exposure = .init()
            recipe.exposure?.exposure = 0.5
            try await database.setRecipe(recipe, for: AssetID(stranger))

            #expect(try await database.ratings(for: [real])[real] == nil)
            #expect(try await database.note(for: real) == nil)
            #expect(try await database.tags(for: real).isEmpty)
            #expect(try await database.recipe(for: AssetID(real)) == nil)
            try await database.pool.read { db throws -> Void in
                for table in ["rating", "file_note", "log_detection", "file_edit", "file_tag", "album_member"] {
                    #expect(try Int.fetchOne(db, sql: "SELECT count(*) FROM \(table)") == 0, "\(table)")
                }
            }
        }
    }

    /// GRDB's `fetchOne(db, key: fileID)` binds the UUID against the integer
    /// key, finds nothing, and all three call sites `continue` on nil.
    @Test("Pass B's metadata is stored, not skipped")
    func storeMetadataIsNotSkipped() async throws {
        try await withLibrary { library in
            let id = try await file(library)
            var metadata = FileMetadata()
            metadata.cameraModel = "S9"
            try await library.database.storeMetadata(metadata, for: id)
            #expect(try await library.database.metadata(for: [id])[id]?.cameraModel == "S9")
        }
    }

    @Test("Immich's metadata is stored, not skipped")
    func immichMetadataIsNotSkipped() async throws {
        try await withLibrary { library in
            let id = try await file(library)
            var metadata = FileMetadata()
            metadata.cameraModel = "From Immich"
            try await library.database.storeMetadata([(id, metadata)], origin: .immich)
            #expect(try await library.database.metadata(for: [id])[id]?.cameraModel == "From Immich")
        }
    }

    @Test("A relink moves the file, not skips it")
    func relinkIsNotSkipped() async throws {
        try await withLibrary { library in
            let observed = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.JPG", inode: 7)
            let id = try #require(try await library.matcher.resolve([observed]).first?.fileID)
            try await library.database.markFilesMissing([id])

            let candidate = observedFile(root: library.rootA, volume: library.local, path: "moved/IMG_1.JPG", inode: 8)
            let assessment = try await library.database.assessRelink(
                root: library.rootA, candidatePath: "/Users/example/Elsewhere",
                candidateVolumeID: library.local, candidates: [candidate])
            let report = try await library.database.applyRelink(assessment)
            #expect(report.relinked == [id])
            let location = try #require(try await library.database.fileLocation(id))
            #expect(location.relativePath == "moved/IMG_1.JPG")
            #expect(try await library.database.missingFileIDs().isEmpty)
        }
    }

    /// Without AUTOINCREMENT the new file would take the removed file's key,
    /// and the undo's `INSERT OR IGNORE` would silently drop the restored file
    /// along with its ratings and notes.
    @Test("Remove the newest file, scan another, undo: it comes back under its own key")
    func undoKeepsTheKey() async throws {
        try await withLibrary { library in
            let database = library.database
            _ = try await file(library, "IMG_0.JPG")
            let id = try await file(library, "IMG_1.JPG")
            let oldKey = try #require(try await key(id, library))
            try await database.setRating(Rating(stars: 4, isRejected: false, label: nil), for: id)
            try await database.setNote("mine", for: id)
            let scope = try await database.bindMembership([id])

            let removed = try await database.removeFiles([id])
            let newcomer = try await file(library, "IMG_2.JPG")
            #expect(try await key(newcomer, library) != oldKey, "a key is never handed out twice")
            let query = GridQuery(scope: GridScope(projectMembership: scope))
            #expect(try await database.items(query).isEmpty, "a removed member's row is inert")

            try await database.restore(removed)
            #expect(try await key(id, library) == oldKey)
            #expect(try await database.ratings(for: [id])[id]?.stars == 4)
            #expect(try await database.note(for: id)?.body == "mine")
            #expect(try await database.items(query).map(\.fileID) == [id], "and a member again, with nothing to resolve")
        }
    }

    /// A folder removed and re-registered under its old id has a new key, and
    /// files restored under the old one would reference nothing.
    @Test("Undoing a source removal after the same folder came back under its old id")
    func undoRootReregisteredUnderSameID() async throws {
        try await withLibrary { library in
            let database = library.database
            let id = try await file(library)
            try await database.setRating(Rating(stars: 2, isRejected: false, label: nil), for: id)
            let removed = try await database.removeRoot(library.rootA)
            try await database.registerRoot(id: library.rootA, volumeID: library.local, path: "/Users/example/Trip/Renamed")

            try await database.restore(removed)
            let location = try #require(try await database.fileLocation(id))
            #expect(location.rootID == library.rootA)
            #expect(location.url.path(percentEncoded: false).hasPrefix("/Users/example/Trip/Renamed/"))
            #expect(try await database.ratings(for: [id])[id]?.stars == 2)
        }
    }

    @Test("Undoing a source removal after the folder was re-added under a new id")
    func undoRootReaddedUnderNewID() async throws {
        try await withLibrary { library in
            let database = library.database
            let id = try await file(library)
            let removed = try await database.removeRoot(library.rootA)
            let live = try await database.registerRoot(volumeID: library.local, path: "/Users/example/Trip/CamA")
            #expect(live != library.rootA)

            try await database.restore(removed)
            #expect(try await database.fileLocation(id)?.rootID == live)
            #expect(try await database.sources().filter { $0.url.path(percentEncoded: false).contains("CamA") }.count == 1)
        }
    }
}

// MARK: - Membership

@Suite("Membership scopes")
struct MembershipScopeTests {
    private func files(_ library: TestLibrary, _ count: Int) async throws -> [FileID] {
        let batch = (0..<count).map {
            observedFile(root: library.rootA, volume: library.local, path: "IMG_\($0).JPG", inode: UInt64($0 + 1))
        }
        return try await library.matcher.resolve(batch).compactMap(\.fileID)
    }

    @Test("A scope restricts every query to its members, counts included")
    func restricts() async throws {
        try await withLibrary { library in
            let ids = try await files(library, 3)
            let scope = try await library.database.bindMembership(Array(ids[0...1]))
            let query = GridQuery(scope: GridScope(projectMembership: scope))
            #expect(try await Set(library.database.items(query).map(\.fileID)) == Set(ids[0...1]))
            #expect(try await library.database.itemCount(query) == 2)
            let counts = try await library.database.counts(for: query)
            #expect(counts.total == 2)
            #expect(counts.unscoped == 2, "membership is the universe, not a selection")
            #expect(counts.byRoot[library.rootA] == 2)
        }
    }

    @Test("An empty scope shows nothing, not everything")
    func empty() async throws {
        try await withLibrary { library in
            _ = try await files(library, 2)
            let scope = try await library.database.bindMembership([FileID]())
            let query = GridQuery(scope: GridScope(projectMembership: scope))
            #expect(try await library.database.items(query).isEmpty)
        }
    }

    @Test("Adding and removing members changes what the scope shows")
    func addRemove() async throws {
        try await withLibrary { library in
            let ids = try await files(library, 3)
            let scope = try await library.database.bindMembership([ids[0]])
            try await library.database.addMembers([ids[1], ids[2], ids[0]], to: scope)
            let query = GridQuery(scope: GridScope(projectMembership: scope))
            #expect(try await library.database.itemCount(query) == 3)
            try await library.database.removeMembers([ids[1]], from: scope)
            #expect(try await Set(library.database.items(query).map(\.fileID)) == [ids[0], ids[2]])
        }
    }

    /// `scope_member` is `WITHOUT ROWID`, so SQLite's update hook is silent and
    /// the write has to announce itself. Time-limited: without the announcement
    /// the second `next()` waits forever rather than failing.
    @Test("A live grid sees membership change", .timeLimit(.minutes(1)))
    func observationFollowsMembership() async throws {
        try await withLibrary { library in
            let ids = try await files(library, 2)
            let scope = try await library.database.bindMembership([ids[0]])
            let query = GridQuery(scope: GridScope(projectMembership: scope))
            var values = library.database.observeItems(query).makeAsyncIterator()
            #expect(try await values.next()?.count == 1)
            try await library.database.addMembers([ids[1]], to: scope)
            #expect(try await values.next()?.count == 2)
            try await library.database.removeMembers([ids[0]], from: scope)
            #expect(try await values.next()?.map(\.fileID) == [ids[1]])
        }
    }

    @Test("A live grid browsing an album sees the album change", .timeLimit(.minutes(1)))
    func observationFollowsAlbum() async throws {
        try await withLibrary { library in
            let ids = try await files(library, 2)
            let album = try await library.database.createAlbum(name: "A")
            try await library.database.addFiles([ids[0]], toAlbum: album.id)
            let query = GridQuery(scope: GridScope(albums: [album.id]))
            var values = library.database.observeItems(query).makeAsyncIterator()
            #expect(try await values.next()?.count == 1)
            try await library.database.addFiles([ids[1]], toAlbum: album.id)
            #expect(try await values.next()?.count == 2)
            try await library.database.removeFiles([ids[0]], fromAlbum: album.id)
            #expect(try await values.next()?.map(\.fileID) == [ids[1]])
            try await library.database.deleteAlbum(album.id)
            #expect(try await values.next()?.isEmpty == true)
        }
    }

    @Test("Scopes are gone when the library next opens")
    func clearedOnOpen() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "mirume-scope-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: directory) }
        let location = DatabaseLocation(directory: directory)
        do {
            let database = try LibraryDatabase(location: location)
            _ = try await database.bindMembership([FileID]())
            #expect(try await database.pool.read { try Int.fetchOne($0, sql: "SELECT count(*) FROM scope") } == 1)
        }
        let reopened = try LibraryDatabase(location: location)
        #expect(try await reopened.pool.read { try Int.fetchOne($0, sql: "SELECT count(*) FROM scope") } == 0)
    }

    @Test("Releasing a scope takes its members with it")
    func release() async throws {
        try await withLibrary { library in
            let ids = try await files(library, 2)
            let scope = try await library.database.bindMembership(ids)
            try await library.database.releaseMembership(scope)
            let left = try await library.database.pool.read { try Int.fetchOne($0, sql: "SELECT count(*) FROM scope_member") }
            #expect(left == 0)
        }
    }

    @Test("Browsing an album needs nothing resolved above the database")
    func albumScope() async throws {
        try await withLibrary { library in
            let ids = try await files(library, 3)
            let first = try await library.database.createAlbum(name: "One")
            let second = try await library.database.createAlbum(name: "Two")
            try await library.database.addFiles([ids[0]], toAlbum: first.id)
            try await library.database.addFiles([ids[1]], toAlbum: second.id)
            let both = GridQuery(scope: GridScope(albums: [first.id, second.id]))
            #expect(try await Set(library.database.items(both).map(\.fileID)) == [ids[0], ids[1]], "union within the section")
            // The facet rule: a source badge ignores sources but not the album.
            let counts = try await library.database.counts(for: GridQuery(scope: GridScope(albums: [first.id])))
            #expect(counts.total == 1)
            #expect(counts.unscoped == 3, "All Media is the way out of the album")
        }
    }
}

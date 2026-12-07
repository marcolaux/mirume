import Foundation
import GRDB

// `v13.integer-keys`: docs/DB-INTEGER-KEYS-PLAN.md. The SQL below is the draft
// that plan measured at 100k, 300k and 1M files (docs/bench/integer-keys, where
// it is still called v12: the card importer took that number first).
//
// Three phases in one transaction, foreign keys off (GRDB's `.deferred`):
// build every table beside the old one, prove every row of every table equal,
// and only then drop the old ones. A failure anywhere rolls back to a library
// byte-identical to before (measured), so there is no half-migrated state.

extension LibrarySchema {
    /// What a `v13` run lets the caller see, or in a test, break.
    struct IntegerKeysHooks: Sendable {
        /// Runs after the build, before the proof. A test plants a fault here
        /// to show the proof catches it; the upgrade reports its phase.
        var beforeVerify: (@Sendable (Database) throws -> Void)?
    }

    static func registerV13(in migrator: inout DatabaseMigrator, hooks: IntegerKeysHooks) {
        migrator.registerMigration(integerKeysMigration, foreignKeyChecks: .deferred) { db in
            try db.execute(sql: integerKeysBuildSQL)
            try hooks.beforeVerify?(db)
            let mismatches = try mismatches(sql: integerKeysVerifySQL, in: db)
            guard mismatches.isEmpty else {
                throw LibraryUpgradeError.verificationFailed(mismatches)
            }
            try db.execute(sql: integerKeysSwapSQL)
        }
    }

    /// Runs statements that each return `(table, mismatches)` and collects the
    /// tables whose number is not zero.
    static func mismatches(sql: String, in db: Database) throws -> [String: Int] {
        var found: [String: Int] = [:]
        let statements = try db.allStatements(sql: sql)
        while let statement = try statements.next() {
            for row in try Row.fetchAll(statement) {
                let table: String = row[0]
                let count: Int = row[1]
                if count != 0 { found[table] = count }
            }
        }
        return found
    }

    static let integerKeysMigration = "v13.integer-keys"
    /// The last migration before the rebuild, which the backup is taken at.
    static let lastMigrationBeforeIntegerKeys = "v12.card-volumes"

    /// Phase 1. Keys reuse the old rowids: the physical order matches, and a
    /// key read in a log or a test lines up with the rowid it came from.
    /// AUTOINCREMENT because `restore(_:)` reinserts a removed row with its own
    /// key, and a key handed out again would make that undo silently lose it.
    static let integerKeysBuildSQL = """
        CREATE TABLE root_new (
            key             INTEGER PRIMARY KEY AUTOINCREMENT,
            id              TEXT   NOT NULL UNIQUE,
            volume_id       TEXT   NOT NULL REFERENCES volume(id),
            path            TEXT   NOT NULL,
            display_name    TEXT,
            bookmark        BLOB,
            added_at        DOUBLE NOT NULL,
            last_scanned_at DOUBLE
        );
        INSERT INTO root_new (key, id, volume_id, path, display_name, bookmark, added_at, last_scanned_at)
        SELECT rowid, id, volume_id, path, display_name, bookmark, added_at, last_scanned_at FROM root ORDER BY rowid;

        CREATE TABLE file_new (
            key               INTEGER PRIMARY KEY AUTOINCREMENT,
            id                TEXT    NOT NULL UNIQUE,
            root_key          INTEGER NOT NULL REFERENCES root(key),
            relative_path     TEXT    NOT NULL,
            filename          TEXT    NOT NULL,
            filename_lower    TEXT    NOT NULL,
            file_extension    TEXT    NOT NULL,
            kind              TEXT    NOT NULL,
            volume_id         TEXT    NOT NULL REFERENCES volume(id),
            size              INTEGER NOT NULL,
            modification_date DOUBLE,
            creation_date     DOUBLE,
            inode             INTEGER,
            document_id       INTEGER,
            generation_id     BLOB,
            content_hash      BLOB,
            hash_algo_version INTEGER,
            first_seen_at     DOUBLE  NOT NULL,
            last_seen_at      DOUBLE  NOT NULL,
            missing_since     DOUBLE,
            CHECK ((content_hash IS NULL) = (hash_algo_version IS NULL))
        );
        INSERT INTO file_new (key, id, root_key, relative_path, filename, filename_lower, file_extension, kind, volume_id, size,
            modification_date, creation_date, inode, document_id, generation_id, content_hash, hash_algo_version,
            first_seen_at, last_seen_at, missing_since)
        SELECT f.rowid, f.id, r.key, f.relative_path, f.filename, f.filename_lower, f.file_extension, f.kind, f.volume_id, f.size,
            f.modification_date, f.creation_date, f.inode, f.document_id, f.generation_id, f.content_hash, f.hash_algo_version,
            f.first_seen_at, f.last_seen_at, f.missing_since
        FROM file f JOIN root_new r ON r.id = f.root_id ORDER BY f.rowid;

        -- One row per file: the file key is the table's own rowid, so the grid's join
        -- is a single integer seek. Children read the old `file` by its TEXT primary
        -- key and take its rowid, which is the new key by construction.
        CREATE TABLE file_metadata_new (
            file_key                 INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            capture_date             DOUBLE,
            capture_date_source      INTEGER,
            utc_offset_seconds       INTEGER,
            camera_make              TEXT,
            camera_model             TEXT,
            lens_model               TEXT,
            pixel_width              INTEGER,
            pixel_height             INTEGER,
            orientation              INTEGER,
            iso                      INTEGER,
            exposure_time_seconds    DOUBLE,
            f_number                 DOUBLE,
            focal_length_mm          DOUBLE,
            duration_seconds         DOUBLE,
            frame_rate               DOUBLE,
            codec_four_cc            TEXT,
            bits_per_component       INTEGER,
            is_playable              BOOLEAN,
            external_rating          INTEGER,
            external_label           TEXT,
            source_size              INTEGER NOT NULL,
            source_modification_date DOUBLE,
            source_generation_id     BLOB,
            extracted_at             DOUBLE  NOT NULL,
            origin                   INTEGER NOT NULL DEFAULT 0
        );
        INSERT INTO file_metadata_new
        SELECT f.rowid, m.capture_date, m.capture_date_source, m.utc_offset_seconds, m.camera_make, m.camera_model, m.lens_model,
            m.pixel_width, m.pixel_height, m.orientation, m.iso, m.exposure_time_seconds, m.f_number, m.focal_length_mm,
            m.duration_seconds, m.frame_rate, m.codec_four_cc, m.bits_per_component, m.is_playable, m.external_rating,
            m.external_label, m.source_size, m.source_modification_date, m.source_generation_id, m.extracted_at, m.origin
        FROM file_metadata m JOIN file f ON f.id = m.file_id ORDER BY f.rowid;

        CREATE TABLE rating_new (
            file_key                  INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            stars                     INTEGER,
            is_rejected               BOOLEAN NOT NULL DEFAULT 0,
            label                     TEXT,
            updated_at                DOUBLE  NOT NULL,
            sidecar_modification_date DOUBLE,
            sidecar_written_at        DOUBLE,
            CHECK (stars IS NULL OR (stars >= 0 AND stars <= 5))
        );
        INSERT INTO rating_new
        SELECT f.rowid, r.stars, r.is_rejected, r.label, r.updated_at, r.sidecar_modification_date, r.sidecar_written_at
        FROM rating r JOIN file f ON f.id = r.file_id ORDER BY f.rowid;

        CREATE TABLE log_detection_new (
            file_key    INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            profile     TEXT,
            confidence  INTEGER NOT NULL,
            origin      TEXT    NOT NULL,
            detected_at DOUBLE  NOT NULL
        );
        INSERT INTO log_detection_new
        SELECT f.rowid, l.profile, l.confidence, l.origin, l.detected_at
        FROM log_detection l JOIN file f ON f.id = l.file_id ORDER BY f.rowid;

        CREATE TABLE file_note_new (
            file_key   INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            body       TEXT   NOT NULL,
            updated_at DOUBLE NOT NULL,
            CHECK (body <> '')
        );
        INSERT INTO file_note_new
        SELECT f.rowid, n.body, n.updated_at FROM file_note n JOIN file f ON f.id = n.file_id ORDER BY f.rowid;

        CREATE TABLE file_edit_new (
            file_key    INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            recipe      BLOB   NOT NULL,
            recipe_hash TEXT   NOT NULL,
            updated_at  DOUBLE NOT NULL
        );
        INSERT INTO file_edit_new
        SELECT f.rowid, e.recipe, e.recipe_hash, e.updated_at FROM file_edit e JOIN file f ON f.id = e.file_id ORDER BY f.rowid;

        -- A copy keeps its UUID as its key: project collections and the render
        -- ledger name copies, and there are few of them.
        CREATE TABLE virtual_copy_new (
            id                TEXT    PRIMARY KEY NOT NULL,
            file_key          INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
            number            INTEGER NOT NULL,
            created_at        DOUBLE  NOT NULL,
            stars             INTEGER,
            is_rejected       BOOLEAN NOT NULL DEFAULT 0,
            label             TEXT,
            rating_updated_at DOUBLE,
            note              TEXT,
            note_updated_at   DOUBLE,
            log_override      BOOLEAN NOT NULL DEFAULT 0,
            log_profile       TEXT,
            edit_recipe       BLOB,
            edit_recipe_hash  TEXT,
            edit_updated_at   DOUBLE,
            CHECK (stars IS NULL OR (stars >= 0 AND stars <= 5)),
            CHECK (note IS NULL OR note <> ''),
            CHECK (log_override = 1 OR log_profile IS NULL),
            UNIQUE (file_key, number)
        );
        INSERT INTO virtual_copy_new
        SELECT v.id, f.rowid, v.number, v.created_at, v.stars, v.is_rejected, v.label, v.rating_updated_at, v.note,
            v.note_updated_at, v.log_override, v.log_profile, v.edit_recipe, v.edit_recipe_hash, v.edit_updated_at
        FROM virtual_copy v JOIN file f ON f.id = v.file_id ORDER BY v.rowid;

        CREATE TABLE immich_source_new (
            root_key   INTEGER PRIMARY KEY REFERENCES root(key) ON DELETE CASCADE,
            account_id TEXT NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
            owner_id   TEXT NOT NULL,
            kind       TEXT NOT NULL
        );
        INSERT INTO immich_source_new
        SELECT r.rowid, s.account_id, s.owner_id, s.kind FROM immich_source s JOIN root r ON r.id = s.root_id ORDER BY r.rowid;

        -- LEFT JOIN: an unlinked asset (file_id NULL) stays unlinked.
        CREATE TABLE immich_asset_new (
            asset_id           TEXT    PRIMARY KEY NOT NULL,
            account_id         TEXT    NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
            owner_id           TEXT    NOT NULL,
            library_id         TEXT,
            original_path      TEXT    NOT NULL,
            local_path         TEXT,
            checksum           BLOB,
            type               TEXT    NOT NULL,
            is_trashed         BOOLEAN NOT NULL DEFAULT 0,
            is_favorite        BOOLEAN NOT NULL DEFAULT 0,
            rating             INTEGER,
            description        TEXT,
            width              INTEGER,
            height             INTEGER,
            make               TEXT,
            model              TEXT,
            lens_model         TEXT,
            date_time_original DOUBLE,
            time_zone          TEXT,
            iso                INTEGER,
            f_number           DOUBLE,
            exposure_time_s    DOUBLE,
            focal_length_mm    DOUBLE,
            duration_ms        INTEGER,
            file_created_at    DOUBLE  NOT NULL,
            file_modified_at   DOUBLE  NOT NULL,
            updated_at         DOUBLE  NOT NULL,
            file_key           INTEGER REFERENCES file(key) ON DELETE SET NULL,
            visibility         TEXT
        );
        INSERT INTO immich_asset_new
        SELECT a.asset_id, a.account_id, a.owner_id, a.library_id, a.original_path, a.local_path, a.checksum, a.type,
            a.is_trashed, a.is_favorite, a.rating, a.description, a.width, a.height, a.make, a.model, a.lens_model,
            a.date_time_original, a.time_zone, a.iso, a.f_number, a.exposure_time_s, a.focal_length_mm, a.duration_ms,
            a.file_created_at, a.file_modified_at, a.updated_at, f.rowid, a.visibility
        FROM immich_asset a LEFT JOIN file f ON f.id = a.file_id ORDER BY a.rowid;

        CREATE TABLE album_new (
            key        INTEGER PRIMARY KEY AUTOINCREMENT,
            id         TEXT   NOT NULL UNIQUE,
            name       TEXT   NOT NULL,
            created_at DOUBLE NOT NULL,
            CHECK (name <> '')
        );
        INSERT INTO album_new (key, id, name, created_at) SELECT rowid, id, name, created_at FROM album ORDER BY rowid;

        CREATE TABLE album_member_new (
            album_key INTEGER NOT NULL REFERENCES album(key) ON DELETE CASCADE,
            file_key  INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
            PRIMARY KEY (album_key, file_key)
        ) WITHOUT ROWID;
        INSERT INTO album_member_new
        SELECT a.rowid, f.rowid FROM album_member m JOIN album a ON a.id = m.album_id JOIN file f ON f.id = m.file_id
        ORDER BY a.rowid, f.rowid;

        CREATE TABLE tag_new (
            key        INTEGER PRIMARY KEY AUTOINCREMENT,
            id         TEXT   NOT NULL UNIQUE,
            name       TEXT   NOT NULL,
            name_key   TEXT   NOT NULL UNIQUE,
            created_at DOUBLE NOT NULL,
            CHECK (name <> '')
        );
        INSERT INTO tag_new (key, id, name, name_key, created_at) SELECT rowid, id, name, name_key, created_at FROM tag ORDER BY rowid;

        CREATE TABLE file_tag_new (
            file_key   INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
            tag_key    INTEGER NOT NULL REFERENCES tag(key) ON DELETE CASCADE,
            source     INTEGER NOT NULL CHECK (source IN (0, 1)),
            updated_at DOUBLE  NOT NULL,
            PRIMARY KEY (file_key, tag_key)
        ) WITHOUT ROWID;
        INSERT INTO file_tag_new
        SELECT f.rowid, t.rowid, ft.source, ft.updated_at
        FROM file_tag ft JOIN file f ON f.id = ft.file_id JOIN tag t ON t.id = ft.tag_id
        ORDER BY f.rowid, t.rowid;
        """

    /// Phase 2, the join form. For every table: equal row counts, and every new
    /// row, read back through its keys to UUIDs, finds the old row with that
    /// primary key and equals it column for column. New primary keys are
    /// distinct, so with equal counts the two tables hold the same rows. Lower
    /// peak memory than the EXCEPT form, for the same proof.
    static let integerKeysVerifySQL = """
        SELECT 'root', abs((SELECT count(*) FROM root) - (SELECT count(*) FROM root_new)) + (SELECT count(*)
          FROM root_new n LEFT JOIN root o ON o.id = n.id
          WHERE o.id IS NULL OR o.volume_id IS NOT n.volume_id OR o.path IS NOT n.path OR o.display_name IS NOT n.display_name
             OR o.bookmark IS NOT n.bookmark OR o.added_at IS NOT n.added_at OR o.last_scanned_at IS NOT n.last_scanned_at);
        SELECT 'file', abs((SELECT count(*) FROM file) - (SELECT count(*) FROM file_new)) + (SELECT count(*)
          FROM file_new n JOIN root_new r ON r.key = n.root_key LEFT JOIN file o ON o.id = n.id
          WHERE o.id IS NULL OR o.root_id IS NOT r.id OR o.relative_path IS NOT n.relative_path OR o.filename IS NOT n.filename
             OR o.filename_lower IS NOT n.filename_lower OR o.file_extension IS NOT n.file_extension OR o.kind IS NOT n.kind
             OR o.volume_id IS NOT n.volume_id OR o.size IS NOT n.size OR o.modification_date IS NOT n.modification_date
             OR o.creation_date IS NOT n.creation_date OR o.inode IS NOT n.inode OR o.document_id IS NOT n.document_id
             OR o.generation_id IS NOT n.generation_id OR o.content_hash IS NOT n.content_hash OR o.hash_algo_version IS NOT n.hash_algo_version
             OR o.first_seen_at IS NOT n.first_seen_at OR o.last_seen_at IS NOT n.last_seen_at OR o.missing_since IS NOT n.missing_since)
          + (SELECT count(*) FROM file_new n LEFT JOIN root_new r ON r.key = n.root_key WHERE r.key IS NULL);
        SELECT 'file_metadata', abs((SELECT count(*) FROM file_metadata) - (SELECT count(*) FROM file_metadata_new)) + (SELECT count(*)
          FROM file_metadata_new n JOIN file_new f ON f.key = n.file_key LEFT JOIN file_metadata o ON o.file_id = f.id
          WHERE o.file_id IS NULL OR o.capture_date IS NOT n.capture_date OR o.capture_date_source IS NOT n.capture_date_source
             OR o.utc_offset_seconds IS NOT n.utc_offset_seconds OR o.camera_make IS NOT n.camera_make OR o.camera_model IS NOT n.camera_model
             OR o.lens_model IS NOT n.lens_model OR o.pixel_width IS NOT n.pixel_width OR o.pixel_height IS NOT n.pixel_height
             OR o.orientation IS NOT n.orientation OR o.iso IS NOT n.iso OR o.exposure_time_seconds IS NOT n.exposure_time_seconds
             OR o.f_number IS NOT n.f_number OR o.focal_length_mm IS NOT n.focal_length_mm OR o.duration_seconds IS NOT n.duration_seconds
             OR o.frame_rate IS NOT n.frame_rate OR o.codec_four_cc IS NOT n.codec_four_cc OR o.bits_per_component IS NOT n.bits_per_component
             OR o.is_playable IS NOT n.is_playable OR o.external_rating IS NOT n.external_rating OR o.external_label IS NOT n.external_label
             OR o.source_size IS NOT n.source_size OR o.source_modification_date IS NOT n.source_modification_date
             OR o.source_generation_id IS NOT n.source_generation_id OR o.extracted_at IS NOT n.extracted_at OR o.origin IS NOT n.origin)
          + (SELECT count(*) FROM file_metadata_new n LEFT JOIN file_new f ON f.key = n.file_key WHERE f.key IS NULL);
        SELECT 'rating', abs((SELECT count(*) FROM rating) - (SELECT count(*) FROM rating_new)) + (SELECT count(*)
          FROM rating_new n JOIN file_new f ON f.key = n.file_key LEFT JOIN rating o ON o.file_id = f.id
          WHERE o.file_id IS NULL OR o.stars IS NOT n.stars OR o.is_rejected IS NOT n.is_rejected OR o.label IS NOT n.label
             OR o.updated_at IS NOT n.updated_at OR o.sidecar_modification_date IS NOT n.sidecar_modification_date
             OR o.sidecar_written_at IS NOT n.sidecar_written_at)
          + (SELECT count(*) FROM rating_new n LEFT JOIN file_new f ON f.key = n.file_key WHERE f.key IS NULL);
        SELECT 'log_detection', abs((SELECT count(*) FROM log_detection) - (SELECT count(*) FROM log_detection_new)) + (SELECT count(*)
          FROM log_detection_new n JOIN file_new f ON f.key = n.file_key LEFT JOIN log_detection o ON o.file_id = f.id
          WHERE o.file_id IS NULL OR o.profile IS NOT n.profile OR o.confidence IS NOT n.confidence OR o.origin IS NOT n.origin
             OR o.detected_at IS NOT n.detected_at)
          + (SELECT count(*) FROM log_detection_new n LEFT JOIN file_new f ON f.key = n.file_key WHERE f.key IS NULL);
        SELECT 'file_note', abs((SELECT count(*) FROM file_note) - (SELECT count(*) FROM file_note_new)) + (SELECT count(*)
          FROM file_note_new n JOIN file_new f ON f.key = n.file_key LEFT JOIN file_note o ON o.file_id = f.id
          WHERE o.file_id IS NULL OR o.body IS NOT n.body OR o.updated_at IS NOT n.updated_at)
          + (SELECT count(*) FROM file_note_new n LEFT JOIN file_new f ON f.key = n.file_key WHERE f.key IS NULL);
        SELECT 'file_edit', abs((SELECT count(*) FROM file_edit) - (SELECT count(*) FROM file_edit_new)) + (SELECT count(*)
          FROM file_edit_new n JOIN file_new f ON f.key = n.file_key LEFT JOIN file_edit o ON o.file_id = f.id
          WHERE o.file_id IS NULL OR o.recipe IS NOT n.recipe OR o.recipe_hash IS NOT n.recipe_hash OR o.updated_at IS NOT n.updated_at)
          + (SELECT count(*) FROM file_edit_new n LEFT JOIN file_new f ON f.key = n.file_key WHERE f.key IS NULL);
        SELECT 'virtual_copy', abs((SELECT count(*) FROM virtual_copy) - (SELECT count(*) FROM virtual_copy_new)) + (SELECT count(*)
          FROM virtual_copy_new n LEFT JOIN file_new f ON f.key = n.file_key LEFT JOIN virtual_copy o ON o.id = n.id
          WHERE o.id IS NULL OR f.key IS NULL OR o.file_id IS NOT f.id OR o.number IS NOT n.number OR o.created_at IS NOT n.created_at
             OR o.stars IS NOT n.stars OR o.is_rejected IS NOT n.is_rejected OR o.label IS NOT n.label OR o.rating_updated_at IS NOT n.rating_updated_at
             OR o.note IS NOT n.note OR o.note_updated_at IS NOT n.note_updated_at OR o.log_override IS NOT n.log_override
             OR o.log_profile IS NOT n.log_profile OR o.edit_recipe IS NOT n.edit_recipe OR o.edit_recipe_hash IS NOT n.edit_recipe_hash
             OR o.edit_updated_at IS NOT n.edit_updated_at);
        SELECT 'immich_source', abs((SELECT count(*) FROM immich_source) - (SELECT count(*) FROM immich_source_new)) + (SELECT count(*)
          FROM immich_source_new n LEFT JOIN root_new r ON r.key = n.root_key LEFT JOIN immich_source o ON o.root_id = r.id
          WHERE o.root_id IS NULL OR o.account_id IS NOT n.account_id OR o.owner_id IS NOT n.owner_id OR o.kind IS NOT n.kind);
        SELECT 'immich_asset', abs((SELECT count(*) FROM immich_asset) - (SELECT count(*) FROM immich_asset_new)) + (SELECT count(*)
          FROM immich_asset_new n LEFT JOIN file_new f ON f.key = n.file_key LEFT JOIN immich_asset o ON o.asset_id = n.asset_id
          WHERE o.asset_id IS NULL OR (n.file_key IS NOT NULL AND f.key IS NULL) OR o.file_id IS NOT f.id
             OR o.account_id IS NOT n.account_id OR o.owner_id IS NOT n.owner_id OR o.library_id IS NOT n.library_id
             OR o.original_path IS NOT n.original_path OR o.local_path IS NOT n.local_path OR o.checksum IS NOT n.checksum OR o.type IS NOT n.type
             OR o.is_trashed IS NOT n.is_trashed OR o.is_favorite IS NOT n.is_favorite OR o.rating IS NOT n.rating OR o.description IS NOT n.description
             OR o.width IS NOT n.width OR o.height IS NOT n.height OR o.make IS NOT n.make OR o.model IS NOT n.model OR o.lens_model IS NOT n.lens_model
             OR o.date_time_original IS NOT n.date_time_original OR o.time_zone IS NOT n.time_zone OR o.iso IS NOT n.iso OR o.f_number IS NOT n.f_number
             OR o.exposure_time_s IS NOT n.exposure_time_s OR o.focal_length_mm IS NOT n.focal_length_mm OR o.duration_ms IS NOT n.duration_ms
             OR o.file_created_at IS NOT n.file_created_at OR o.file_modified_at IS NOT n.file_modified_at OR o.updated_at IS NOT n.updated_at
             OR o.visibility IS NOT n.visibility);
        SELECT 'album', abs((SELECT count(*) FROM album) - (SELECT count(*) FROM album_new)) + (SELECT count(*)
          FROM album_new n LEFT JOIN album o ON o.id = n.id WHERE o.id IS NULL OR o.name IS NOT n.name OR o.created_at IS NOT n.created_at);
        SELECT 'album_member', abs((SELECT count(*) FROM album_member) - (SELECT count(*) FROM album_member_new)) + (SELECT count(*)
          FROM album_member_new n LEFT JOIN album_new a ON a.key = n.album_key LEFT JOIN file_new f ON f.key = n.file_key
          LEFT JOIN album_member o ON o.album_id = a.id AND o.file_id = f.id
          WHERE o.album_id IS NULL);
        SELECT 'tag', abs((SELECT count(*) FROM tag) - (SELECT count(*) FROM tag_new)) + (SELECT count(*)
          FROM tag_new n LEFT JOIN tag o ON o.id = n.id
          WHERE o.id IS NULL OR o.name IS NOT n.name OR o.name_key IS NOT n.name_key OR o.created_at IS NOT n.created_at);
        SELECT 'file_tag', abs((SELECT count(*) FROM file_tag) - (SELECT count(*) FROM file_tag_new)) + (SELECT count(*)
          FROM file_tag_new n LEFT JOIN file_new f ON f.key = n.file_key LEFT JOIN tag_new t ON t.key = n.tag_key
          LEFT JOIN file_tag o ON o.file_id = f.id AND o.tag_id = t.id
          WHERE o.file_id IS NULL OR o.source IS NOT n.source OR o.updated_at IS NOT n.updated_at);
        """

    /// Phase 3. Secondary indexes are built once, after the bulk load.
    ///
    /// `scope_member` has no foreign key to `file`, on purpose: a removed
    /// file's row stays, inert because keys are never reused, so undo (which
    /// puts the old key back) makes it a member again with nothing to resolve.
    static let integerKeysSwapSQL = """
        DROP TABLE file_tag;
        DROP TABLE tag;
        DROP TABLE album_member;
        DROP TABLE album;
        DROP TABLE immich_asset;
        DROP TABLE immich_source;
        DROP TABLE virtual_copy;
        DROP TABLE file_edit;
        DROP TABLE file_note;
        DROP TABLE log_detection;
        DROP TABLE rating;
        DROP TABLE file_metadata;
        DROP TABLE file;
        DROP TABLE root;

        ALTER TABLE root_new RENAME TO root;
        ALTER TABLE file_new RENAME TO file;
        ALTER TABLE file_metadata_new RENAME TO file_metadata;
        ALTER TABLE rating_new RENAME TO rating;
        ALTER TABLE log_detection_new RENAME TO log_detection;
        ALTER TABLE file_note_new RENAME TO file_note;
        ALTER TABLE file_edit_new RENAME TO file_edit;
        ALTER TABLE virtual_copy_new RENAME TO virtual_copy;
        ALTER TABLE immich_source_new RENAME TO immich_source;
        ALTER TABLE immich_asset_new RENAME TO immich_asset;
        ALTER TABLE album_new RENAME TO album;
        ALTER TABLE album_member_new RENAME TO album_member;
        ALTER TABLE tag_new RENAME TO tag;
        ALTER TABLE file_tag_new RENAME TO file_tag;

        CREATE INDEX root_on_volume ON root(volume_id);
        CREATE UNIQUE INDEX file_on_location ON file(root_key, relative_path);
        CREATE INDEX file_on_volume_document ON file(volume_id, document_id) WHERE document_id IS NOT NULL;
        CREATE INDEX file_on_volume_inode ON file(volume_id, inode) WHERE inode IS NOT NULL;
        CREATE INDEX file_on_content_hash ON file(hash_algo_version, content_hash) WHERE content_hash IS NOT NULL;
        CREATE INDEX file_on_filename_size ON file(filename_lower, size);
        CREATE INDEX file_on_missing ON file(missing_since) WHERE missing_since IS NOT NULL;
        CREATE INDEX file_metadata_on_camera_model ON file_metadata(camera_model) WHERE camera_model IS NOT NULL;
        CREATE INDEX immich_asset_on_account_updated ON immich_asset(account_id, updated_at);
        CREATE INDEX immich_asset_on_local_path ON immich_asset(local_path) WHERE local_path IS NOT NULL;
        CREATE INDEX immich_asset_on_file ON immich_asset(file_key) WHERE file_key IS NOT NULL;
        CREATE INDEX immich_asset_on_account_trash ON immich_asset(account_id, owner_id) WHERE is_trashed = 1;
        CREATE INDEX album_member_on_file ON album_member(file_key);
        CREATE INDEX file_tag_on_tag ON file_tag(tag_key);

        -- Decision 1: a project's membership as keys, written when the project is
        -- bound rather than bound per fetch. No foreign key on file_key, on purpose:
        -- a removed file's row stays, inert because keys are never reused, so undo
        -- (which puts the old key back) makes it a member again with nothing to
        -- re-resolve. Cleared at launch, when no undo can reach it any more.
        CREATE TABLE scope (
            key          INTEGER PRIMARY KEY AUTOINCREMENT,
            member_count INTEGER NOT NULL,
            bound_at     DOUBLE  NOT NULL
        );
        CREATE TABLE scope_member (
            scope_key INTEGER NOT NULL REFERENCES scope(key) ON DELETE CASCADE,
            file_key  INTEGER NOT NULL,
            PRIMARY KEY (scope_key, file_key)
        ) WITHOUT ROWID;
        """

    /// Every row of every table against the backup, attached as `old`; every
    /// number must be 0. Read from the file a user would restore from, so it
    /// also proves the backup is a faithful copy of what they had. The same SQL
    /// as docs/bench/integer-keys/check_against_backup.sql.
    static let integerKeysBackupCheckSQL = """
        SELECT 'root', abs((SELECT count(*) FROM old.root) - (SELECT count(*) FROM main.root)) + (SELECT count(*) FROM (
          SELECT id, volume_id, path, display_name, bookmark, added_at, last_scanned_at FROM old.root
          EXCEPT SELECT id, volume_id, path, display_name, bookmark, added_at, last_scanned_at FROM main.root));
        SELECT 'file', abs((SELECT count(*) FROM old.file) - (SELECT count(*) FROM main.file)) + (SELECT count(*) FROM (
          SELECT id, root_id, relative_path, filename, filename_lower, file_extension, kind, volume_id, size, modification_date,
                 creation_date, inode, document_id, generation_id, content_hash, hash_algo_version, first_seen_at, last_seen_at, missing_since
          FROM old.file
          EXCEPT SELECT f.id, r.id, f.relative_path, f.filename, f.filename_lower, f.file_extension, f.kind, f.volume_id, f.size, f.modification_date,
                 f.creation_date, f.inode, f.document_id, f.generation_id, f.content_hash, f.hash_algo_version, f.first_seen_at, f.last_seen_at, f.missing_since
          FROM main.file f JOIN main.root r ON r.key = f.root_key));
        SELECT 'file_metadata', abs((SELECT count(*) FROM old.file_metadata) - (SELECT count(*) FROM main.file_metadata)) + (SELECT count(*) FROM (
          SELECT file_id, capture_date, capture_date_source, utc_offset_seconds, camera_make, camera_model, lens_model, pixel_width, pixel_height,
                 orientation, iso, exposure_time_seconds, f_number, focal_length_mm, duration_seconds, frame_rate, codec_four_cc, bits_per_component,
                 is_playable, external_rating, external_label, source_size, source_modification_date, source_generation_id, extracted_at, origin
          FROM old.file_metadata
          EXCEPT SELECT f.id, m.capture_date, m.capture_date_source, m.utc_offset_seconds, m.camera_make, m.camera_model, m.lens_model, m.pixel_width, m.pixel_height,
                 m.orientation, m.iso, m.exposure_time_seconds, m.f_number, m.focal_length_mm, m.duration_seconds, m.frame_rate, m.codec_four_cc, m.bits_per_component,
                 m.is_playable, m.external_rating, m.external_label, m.source_size, m.source_modification_date, m.source_generation_id, m.extracted_at, m.origin
          FROM main.file_metadata m JOIN main.file f ON f.key = m.file_key));
        SELECT 'rating', abs((SELECT count(*) FROM old.rating) - (SELECT count(*) FROM main.rating)) + (SELECT count(*) FROM (
          SELECT file_id, stars, is_rejected, label, updated_at, sidecar_modification_date, sidecar_written_at FROM old.rating
          EXCEPT SELECT f.id, r.stars, r.is_rejected, r.label, r.updated_at, r.sidecar_modification_date, r.sidecar_written_at
          FROM main.rating r JOIN main.file f ON f.key = r.file_key));
        SELECT 'log_detection', abs((SELECT count(*) FROM old.log_detection) - (SELECT count(*) FROM main.log_detection)) + (SELECT count(*) FROM (
          SELECT file_id, profile, confidence, origin, detected_at FROM old.log_detection
          EXCEPT SELECT f.id, l.profile, l.confidence, l.origin, l.detected_at FROM main.log_detection l JOIN main.file f ON f.key = l.file_key));
        SELECT 'file_note', abs((SELECT count(*) FROM old.file_note) - (SELECT count(*) FROM main.file_note)) + (SELECT count(*) FROM (
          SELECT file_id, body, updated_at FROM old.file_note
          EXCEPT SELECT f.id, n.body, n.updated_at FROM main.file_note n JOIN main.file f ON f.key = n.file_key));
        SELECT 'file_edit', abs((SELECT count(*) FROM old.file_edit) - (SELECT count(*) FROM main.file_edit)) + (SELECT count(*) FROM (
          SELECT file_id, recipe, recipe_hash, updated_at FROM old.file_edit
          EXCEPT SELECT f.id, e.recipe, e.recipe_hash, e.updated_at FROM main.file_edit e JOIN main.file f ON f.key = e.file_key));
        SELECT 'virtual_copy', abs((SELECT count(*) FROM old.virtual_copy) - (SELECT count(*) FROM main.virtual_copy)) + (SELECT count(*) FROM (
          SELECT id, file_id, number, created_at, stars, is_rejected, label, rating_updated_at, note, note_updated_at, log_override, log_profile,
                 edit_recipe, edit_recipe_hash, edit_updated_at FROM old.virtual_copy
          EXCEPT SELECT v.id, f.id, v.number, v.created_at, v.stars, v.is_rejected, v.label, v.rating_updated_at, v.note, v.note_updated_at, v.log_override,
                 v.log_profile, v.edit_recipe, v.edit_recipe_hash, v.edit_updated_at FROM main.virtual_copy v JOIN main.file f ON f.key = v.file_key));
        SELECT 'immich_source', abs((SELECT count(*) FROM old.immich_source) - (SELECT count(*) FROM main.immich_source)) + (SELECT count(*) FROM (
          SELECT root_id, account_id, owner_id, kind FROM old.immich_source
          EXCEPT SELECT r.id, s.account_id, s.owner_id, s.kind FROM main.immich_source s JOIN main.root r ON r.key = s.root_key));
        SELECT 'immich_asset', abs((SELECT count(*) FROM old.immich_asset) - (SELECT count(*) FROM main.immich_asset)) + (SELECT count(*) FROM (
          SELECT asset_id, account_id, owner_id, library_id, original_path, local_path, checksum, type, is_trashed, is_favorite, rating, description,
                 width, height, make, model, lens_model, date_time_original, time_zone, iso, f_number, exposure_time_s, focal_length_mm, duration_ms,
                 file_created_at, file_modified_at, updated_at, file_id, visibility FROM old.immich_asset
          EXCEPT SELECT a.asset_id, a.account_id, a.owner_id, a.library_id, a.original_path, a.local_path, a.checksum, a.type, a.is_trashed, a.is_favorite,
                 a.rating, a.description, a.width, a.height, a.make, a.model, a.lens_model, a.date_time_original, a.time_zone, a.iso, a.f_number,
                 a.exposure_time_s, a.focal_length_mm, a.duration_ms, a.file_created_at, a.file_modified_at, a.updated_at, f.id, a.visibility
          FROM main.immich_asset a LEFT JOIN main.file f ON f.key = a.file_key));
        SELECT 'album', abs((SELECT count(*) FROM old.album) - (SELECT count(*) FROM main.album)) + (SELECT count(*) FROM (
          SELECT id, name, created_at FROM old.album EXCEPT SELECT id, name, created_at FROM main.album));
        SELECT 'album_member', abs((SELECT count(*) FROM old.album_member) - (SELECT count(*) FROM main.album_member)) + (SELECT count(*) FROM (
          SELECT album_id, file_id FROM old.album_member
          EXCEPT SELECT a.id, f.id FROM main.album_member m JOIN main.album a ON a.key = m.album_key JOIN main.file f ON f.key = m.file_key));
        SELECT 'tag', abs((SELECT count(*) FROM old.tag) - (SELECT count(*) FROM main.tag)) + (SELECT count(*) FROM (
          SELECT id, name, name_key, created_at FROM old.tag EXCEPT SELECT id, name, name_key, created_at FROM main.tag));
        SELECT 'file_tag', abs((SELECT count(*) FROM old.file_tag) - (SELECT count(*) FROM main.file_tag)) + (SELECT count(*) FROM (
          SELECT file_id, tag_id, source, updated_at FROM old.file_tag
          EXCEPT SELECT f.id, t.id, ft.source, ft.updated_at FROM main.file_tag ft JOIN main.file f ON f.key = ft.file_key JOIN main.tag t ON t.key = ft.tag_key));
        -- Tables v12 does not rebuild: identical column for column.
        SELECT 'volume', abs((SELECT count(*) FROM old.volume) - (SELECT count(*) FROM main.volume)) + (SELECT count(*) FROM (SELECT * FROM old.volume EXCEPT SELECT * FROM main.volume));
        SELECT 'camera_log_override', abs((SELECT count(*) FROM old.camera_log_override) - (SELECT count(*) FROM main.camera_log_override)) + (SELECT count(*) FROM (SELECT * FROM old.camera_log_override EXCEPT SELECT * FROM main.camera_log_override));
        SELECT 'immich_account', abs((SELECT count(*) FROM old.immich_account) - (SELECT count(*) FROM main.immich_account)) + (SELECT count(*) FROM (SELECT * FROM old.immich_account EXCEPT SELECT * FROM main.immich_account));
        SELECT 'immich_path_mapping', abs((SELECT count(*) FROM old.immich_path_mapping) - (SELECT count(*) FROM main.immich_path_mapping)) + (SELECT count(*) FROM (SELECT * FROM old.immich_path_mapping EXCEPT SELECT * FROM main.immich_path_mapping));
        SELECT 'immich_library', abs((SELECT count(*) FROM old.immich_library) - (SELECT count(*) FROM main.immich_library)) + (SELECT count(*) FROM (SELECT * FROM old.immich_library EXCEPT SELECT * FROM main.immich_library));
        SELECT 'immich_album', abs((SELECT count(*) FROM old.immich_album) - (SELECT count(*) FROM main.immich_album)) + (SELECT count(*) FROM (SELECT * FROM old.immich_album EXCEPT SELECT * FROM main.immich_album));
        SELECT 'immich_album_asset', abs((SELECT count(*) FROM old.immich_album_asset) - (SELECT count(*) FROM main.immich_album_asset)) + (SELECT count(*) FROM (SELECT * FROM old.immich_album_asset EXCEPT SELECT * FROM main.immich_album_asset));
        SELECT 'edit_style', abs((SELECT count(*) FROM old.edit_style) - (SELECT count(*) FROM main.edit_style)) + (SELECT count(*) FROM (SELECT * FROM old.edit_style EXCEPT SELECT * FROM main.edit_style));
        SELECT 'published_render', abs((SELECT count(*) FROM old.published_render) - (SELECT count(*) FROM main.published_render)) + (SELECT count(*) FROM (SELECT * FROM old.published_render EXCEPT SELECT * FROM main.published_render));
        """
}

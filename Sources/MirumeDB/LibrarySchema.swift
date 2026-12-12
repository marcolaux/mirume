import Foundation
import GRDB
import MirumeCore

/// Schema and migrations for `library.sqlite`, the global library.
///
/// Written as SQL rather than through the query-builder DSL: this file is the
/// authoritative description of the storage model, and the constraints that
/// carry real design decisions — the partial indexes, the check constraints,
/// the deliberate *absence* of cascades — read more clearly as the statements
/// SQLite will actually run.
///
/// Migrations are append-only. Never edit a registered migration; add another.
enum LibrarySchema {
    /// - Parameter hooks: only a test, or the upgrade reporting its phase, passes
    ///   any. See `LibraryUpgrade`, which every existing library goes through.
    static func migrator(hooks: IntegerKeysHooks = IntegerKeysHooks()) -> DatabaseMigrator {
        var migrator = DatabaseMigrator()
        registerV1(in: &migrator)
        registerV2(in: &migrator)
        registerV3(in: &migrator)
        registerV4(in: &migrator)
        registerV5(in: &migrator)
        registerV6(in: &migrator)
        registerV7(in: &migrator)
        registerV8(in: &migrator)
        registerV9(in: &migrator)
        registerV10(in: &migrator)
        registerV11(in: &migrator)
        registerV13(in: &migrator, hooks: hooks)
        registerV14(in: &migrator)
        registerV15(in: &migrator)
        registerV16(in: &migrator)
        registerV17(in: &migrator)
        registerV18(in: &migrator)
        registerV19(in: &migrator)
        registerV20(in: &migrator)
        registerV21(in: &migrator)
        registerV22(in: &migrator)
        return migrator
    }

    private static func registerV1(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v1.initial") { db in
            // A mounted volume. Note there is no `is_mounted` column: mount
            // state is live, and a persisted copy goes stale the moment the NAS
            // is unplugged. Persisting it invites exactly the failure PLAN.md
            // calls out — treating an unmounted volume as thousands of missing
            // files. Callers ask the filesystem, not this table.
            try db.execute(sql: """
                CREATE TABLE volume (
                    id                      TEXT    PRIMARY KEY NOT NULL,
                    mount_point             TEXT    NOT NULL,
                    name                    TEXT,
                    is_local                BOOLEAN NOT NULL,
                    supports_persistent_ids BOOLEAN NOT NULL DEFAULT 0,
                    first_seen_at           DOUBLE  NOT NULL,
                    last_seen_at            DOUBLE  NOT NULL
                )
                """)

            // A folder the user dropped in. Files store (root_id, relative_path)
            // rather than an absolute path, so relinking a moved folder rewrites
            // one row here instead of every file beneath it.
            try db.execute(sql: """
                CREATE TABLE root (
                    id              TEXT   PRIMARY KEY NOT NULL,
                    volume_id       TEXT   NOT NULL REFERENCES volume(id),
                    path            TEXT   NOT NULL,
                    display_name    TEXT,
                    bookmark        BLOB,
                    added_at        DOUBLE NOT NULL,
                    last_scanned_at DOUBLE
                )
                """)
            try db.execute(sql: "CREATE INDEX root_on_volume ON root(volume_id)")

            // File identity. The columns after `size` are the tiered matcher's
            // evidence, strongest first; every one of them is nullable because
            // on SMB most of them are.
            //
            // `missing_since` rather than an `is_missing` flag: the timestamp
            // answers "how long has this been gone", which the relink UI wants,
            // and NULL is an unambiguous "present".
            try db.execute(sql: """
                CREATE TABLE file (
                    id                TEXT    PRIMARY KEY NOT NULL,
                    root_id           TEXT    NOT NULL REFERENCES root(id),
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
                )
                """)

            // Tier 1: the steady-state lookup, one indexed hit per scanned file.
            // Unique because two rows cannot occupy one path.
            try db.execute(sql: "CREATE UNIQUE INDEX file_on_location ON file(root_id, relative_path)")

            // Tier 2: survives renames and moves. Partial, because on a NAS
            // these columns are overwhelmingly NULL and there is no reason to
            // index tens of thousands of nulls.
            try db.execute(sql: """
                CREATE INDEX file_on_volume_document ON file(volume_id, document_id)
                WHERE document_id IS NOT NULL
                """)
            try db.execute(sql: """
                CREATE INDEX file_on_volume_inode ON file(volume_id, inode)
                WHERE inode IS NOT NULL
                """)

            // Tier 3: survives copies and remounts. The algorithm version leads
            // the index so a future sampling recipe can never be compared
            // against digests produced by the current one — a version mismatch
            // has to mean "recompute", not "different file".
            try db.execute(sql: """
                CREATE INDEX file_on_content_hash ON file(hash_algo_version, content_hash)
                WHERE content_hash IS NOT NULL
                """)

            // Narrows tier 3 to a candidate before paying for ~192 KiB of
            // network reads, and drives the bulk-relink-by-subtree flow.
            try db.execute(sql: "CREATE INDEX file_on_filename_size ON file(filename_lower, size)")

            // Pass B output. Split from `file` because it arrives much later,
            // is wide, and is entirely derived.
            //
            // The `source_*` columns are the validity key: they record the state
            // of the file this row was extracted from. A row whose source no
            // longer matches the file on disk is stale and reads as absent, so
            // nothing has to actively invalidate the cache when a file changes.
            try db.execute(sql: """
                CREATE TABLE file_metadata (
                    file_id                  TEXT    PRIMARY KEY NOT NULL
                                                     REFERENCES file(id) ON DELETE CASCADE,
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
                    extracted_at             DOUBLE  NOT NULL
                )
                """)
            try db.execute(sql: "CREATE INDEX file_metadata_on_capture_date ON file_metadata(capture_date)")
            try db.execute(sql: """
                CREATE INDEX file_metadata_on_camera_model ON file_metadata(camera_model)
                WHERE camera_model IS NOT NULL
                """)

            // User data, unlike everything else in this file. `stars` is
            // nullable because unrated is a distinct state from zero stars, and
            // a reject is stored as the flag rather than as XMP's -1 so that
            // "rejected and previously three stars" survives a round trip.
            //
            // `sidecar_modification_date` is what makes the "external metadata
            // changed" badge possible: it records the sidecar as we last read
            // or wrote it, so a later mtime means someone else edited it.
            try db.execute(sql: """
                CREATE TABLE rating (
                    file_id                   TEXT    PRIMARY KEY NOT NULL
                                                      REFERENCES file(id) ON DELETE CASCADE,
                    stars                     INTEGER,
                    is_rejected               BOOLEAN NOT NULL DEFAULT 0,
                    label                     TEXT,
                    updated_at                DOUBLE  NOT NULL,
                    sidecar_modification_date DOUBLE,
                    sidecar_written_at        DOUBLE,
                    CHECK (stars IS NULL OR (stars >= 0 AND stars <= 5))
                )
                """)
            try db.execute(sql: "CREATE INDEX rating_on_stars ON rating(stars)")

            // Log detection, per file. Defined now though M3 fills it, so that
            // shipping the feature is not also a migration.
            try db.execute(sql: """
                CREATE TABLE log_detection (
                    file_id     TEXT    PRIMARY KEY NOT NULL REFERENCES file(id) ON DELETE CASCADE,
                    profile     TEXT    NOT NULL,
                    confidence  INTEGER NOT NULL,
                    origin      TEXT    NOT NULL,
                    detected_at DOUBLE  NOT NULL
                )
                """)

            // The per-camera override, keyed on model string because that is
            // what the user actually chose against ("all my A7 IV clips").
            // Fixing one clip fixes the other 400 from that body, in every
            // project, permanently.
            //
            // A NULL `profile` is meaningful and is not the same as an absent
            // row: it records "this body is *not* log, stop guessing", which is
            // the correction a user makes when a Rec.709 clip was wrongly
            // auto-detected. An absent row means nobody has said anything yet.
            try db.execute(sql: """
                CREATE TABLE camera_log_override (
                    camera_model TEXT   PRIMARY KEY NOT NULL,
                    camera_make  TEXT,
                    profile      TEXT,
                    updated_at   DOUBLE NOT NULL
                )
                """)
        }
    }

    /// "We looked and it is not log" is an answer, and `log_detection.profile`
    /// being NOT NULL meant there was nowhere to put it — so ordinary footage
    /// looked identical to footage nobody had examined, and every launch paid
    /// to examine it again. Tier 1 reads a sidecar and tier 2 decodes a poster
    /// frame; on a NAS that is a network read per clip, forever.
    ///
    /// SQLite cannot drop a NOT NULL constraint in place, hence the rebuild.
    /// Foreign key checks are deferred because the table is recreated.
    private static func registerV2(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v2.not-log-is-an-answer", foreignKeyChecks: .deferred) { db in
            try db.execute(sql: """
                CREATE TABLE log_detection_v2 (
                    file_id     TEXT    PRIMARY KEY NOT NULL REFERENCES file(id) ON DELETE CASCADE,
                    profile     TEXT,
                    confidence  INTEGER NOT NULL,
                    origin      TEXT    NOT NULL,
                    detected_at DOUBLE  NOT NULL
                )
                """)
            try db.execute(sql: """
                INSERT INTO log_detection_v2 (file_id, profile, confidence, origin, detected_at)
                SELECT file_id, profile, confidence, origin, detected_at FROM log_detection
                """)
            try db.execute(sql: "DROP TABLE log_detection")
            try db.execute(sql: "ALTER TABLE log_detection_v2 RENAME TO log_detection")
        }
    }

    /// Indexes the planner was verified never to choose, and one it needs.
    ///
    /// The grid orders by `COALESCE(m.capture_date, f.modification_date)`,
    /// which no index on `capture_date` can serve, and the rating filter is
    /// `COALESCE(r.stars, 0) >= ?`, which `rating_on_stars` cannot serve either.
    /// Both cost a write per Pass B row and per rating for nothing. The partial
    /// index on `missing_since` is the opposite case: the missing-files row,
    /// relink, and reconciliation all ask for the rare rows that have one.
    private static func registerV3(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v3.indexes-the-planner-uses") { db in
            try db.execute(sql: "DROP INDEX IF EXISTS file_metadata_on_capture_date")
            try db.execute(sql: "DROP INDEX IF EXISTS rating_on_stars")
            try db.execute(sql: """
                CREATE INDEX IF NOT EXISTS file_on_missing
                ON file(missing_since) WHERE missing_since IS NOT NULL
                """)
        }
    }

    /// The user's own words about a frame.
    ///
    /// In the library rather than in a project document, for the same reason
    /// ratings are: it is written the instant it is typed, before any project
    /// exists, so quitting without saving cannot lose it — and one photo that
    /// two projects both contain has one note rather than two divergent ones.
    ///
    /// Nothing here goes near the file. A note is this app's own metadata and
    /// has no XMP field that other tools would agree on, so writing it to a
    /// sidecar would be inventing a private extension in someone else's format
    /// on top of writing where invariant 3 says not to.
    ///
    /// `CHECK (body <> '')` makes an empty note an absent row rather than a row
    /// holding an empty string. That is the opposite of `rating.stars`, where
    /// unrated and zero are genuinely different states — here they are not, and
    /// collapsing them means "does this frame have a note" is a question about
    /// row existence, which an index can answer and a string comparison across
    /// 10,000 rows cannot.
    private static func registerV4(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v4.notes") { db in
            try db.execute(sql: """
                CREATE TABLE file_note (
                    file_id    TEXT   PRIMARY KEY NOT NULL
                                      REFERENCES file(id) ON DELETE CASCADE,
                    body       TEXT   NOT NULL,
                    updated_at DOUBLE NOT NULL,
                    CHECK (body <> '')
                )
                """)
        }
    }

    /// The Immich mirror: a read-only local copy of what the server knows about
    /// assets and albums, plus the link from each mirrored asset to a local
    /// `file` row.
    ///
    /// Immich identifiers are opaque strings and stay `TEXT`. The mirror holds
    /// no API key (that lives in the Keychain). `immich_asset.file_id` is
    /// `SET NULL` rather than cascading: removing a file from the library must
    /// not erase what the server said about it, only the link.
    ///
    /// `file_metadata.origin` records who produced a row — 0 scanned from the
    /// file's own header, 1 taken from Immich. An Immich row is an ordinary
    /// valid `file_metadata` row, which is the whole of the Pass B skip.
    private static func registerV5(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v5.immich-mirror") { db in
            try db.execute(sql: """
                CREATE TABLE immich_account (
                    id                    TEXT    PRIMARY KEY NOT NULL,
                    server_url            TEXT    NOT NULL,
                    user_id               TEXT    NOT NULL,
                    display_name          TEXT    NOT NULL,
                    is_admin              BOOLEAN NOT NULL DEFAULT 0,
                    last_sync_at          DOUBLE,
                    last_asset_updated_at DOUBLE
                )
                """)
            try db.execute(sql: """
                CREATE TABLE immich_path_mapping (
                    account_id    TEXT NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
                    server_prefix TEXT NOT NULL,
                    local_prefix  TEXT NOT NULL,
                    library_id    TEXT,
                    PRIMARY KEY (account_id, server_prefix)
                )
                """)
            try db.execute(sql: """
                CREATE TABLE immich_library (
                    id                TEXT   PRIMARY KEY NOT NULL,
                    account_id        TEXT   NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
                    owner_id          TEXT   NOT NULL,
                    name              TEXT   NOT NULL,
                    import_paths_json TEXT   NOT NULL,
                    refreshed_at      DOUBLE NOT NULL
                )
                """)
            try db.execute(sql: """
                CREATE TABLE immich_asset (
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
                    file_id            TEXT    REFERENCES file(id) ON DELETE SET NULL
                )
                """)
            try db.execute(sql: "CREATE INDEX immich_asset_on_account_updated ON immich_asset(account_id, updated_at)")
            // Partial: external-library assets outside every mapping have no
            // local path, and the link query only ever asks for ones that do.
            try db.execute(sql: """
                CREATE INDEX immich_asset_on_local_path ON immich_asset(local_path)
                WHERE local_path IS NOT NULL
                """)
            try db.execute(sql: """
                CREATE INDEX immich_asset_on_file ON immich_asset(file_id)
                WHERE file_id IS NOT NULL
                """)

            try db.execute(sql: """
                CREATE TABLE immich_album (
                    id                     TEXT    PRIMARY KEY NOT NULL,
                    account_id             TEXT    NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
                    name                   TEXT    NOT NULL,
                    owner_user_id          TEXT    NOT NULL,
                    owner_name             TEXT    NOT NULL,
                    role                   TEXT    NOT NULL,
                    is_shared              BOOLEAN NOT NULL DEFAULT 0,
                    asset_count            INTEGER NOT NULL DEFAULT 0,
                    updated_at             DOUBLE  NOT NULL,
                    last_modified_asset_at DOUBLE
                )
                """)
            try db.execute(sql: "CREATE INDEX immich_album_on_account ON immich_album(account_id)")
            // No foreign key on `asset_id`: membership is fetched separately
            // from assets and may arrive before the asset it names is mirrored.
            try db.execute(sql: """
                CREATE TABLE immich_album_asset (
                    album_id TEXT NOT NULL REFERENCES immich_album(id) ON DELETE CASCADE,
                    asset_id TEXT NOT NULL,
                    PRIMARY KEY (album_id, asset_id)
                ) WITHOUT ROWID
                """)
            try db.execute(sql: "CREATE INDEX immich_album_asset_on_asset ON immich_album_asset(asset_id)")

            try db.execute(sql: "ALTER TABLE file_metadata ADD COLUMN origin INTEGER NOT NULL DEFAULT 0")
        }
    }

    /// Immich's two kinds of folder, and what the server says about each asset.
    ///
    /// Immich keeps everything it imports under one media root —
    /// `upload/<userID>/…` (or `library/<label>/…` with the storage template),
    /// with `thumbs/<ownerID>/…` beside it — and every external library is a
    /// folder of its own elsewhere. A mapping says which it is, so a scan can
    /// take only the user's own subfolder of the media root rather than every
    /// user's, and previews are found under the root rather than guessed.
    ///
    /// Existing rows are classified once. A row with a library id is an
    /// external library; one without whose server side ends in `/upload` was
    /// the upload folder of a media root, and becomes that root (both sides
    /// lose the `/upload`). Anything else is left external, and Settings asks
    /// for the media folder.
    ///
    /// `immich_source` marks the roots that belong to Immich. Files under them
    /// are shown only when the mirror knows them as visible — the one way to
    /// keep Locked Folder files, which the server never reports, out of the
    /// grid.
    private static func registerV6(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v6.immich-folder-kinds") { db in
            try db.execute(sql: "ALTER TABLE immich_path_mapping ADD COLUMN kind TEXT NOT NULL DEFAULT 'external'")
            try db.execute(sql: """
                UPDATE immich_path_mapping
                SET kind = 'mediaRoot',
                    server_prefix = substr(server_prefix, 1, length(server_prefix) - length('/upload')),
                    local_prefix = substr(local_prefix, 1, length(local_prefix) - length('/upload'))
                WHERE library_id IS NULL
                  AND server_prefix LIKE '%/upload'
                  AND local_prefix LIKE '%/upload'
                  -- The trimmed prefix is the primary key's other half; a row
                  -- already there would fail the migration and with it the
                  -- library. That row stays as it is.
                  AND NOT EXISTS (
                      SELECT 1 FROM immich_path_mapping x
                      WHERE x.account_id = immich_path_mapping.account_id
                        AND x.server_prefix = substr(immich_path_mapping.server_prefix, 1,
                            length(immich_path_mapping.server_prefix) - length('/upload'))
                  )
                  AND rowid = (
                      SELECT min(m.rowid) FROM immich_path_mapping m
                      WHERE m.account_id = immich_path_mapping.account_id
                        AND m.library_id IS NULL
                        AND m.server_prefix LIKE '%/upload'
                        AND m.local_prefix LIKE '%/upload'
                  )
                """)

            // `visibility` is the server's word: timeline, archive, hidden or
            // locked. NULL for rows mirrored before this, which read as
            // timeline until the next sync rewrites them.
            try db.execute(sql: "ALTER TABLE immich_asset ADD COLUMN visibility TEXT")

            try db.execute(sql: """
                CREATE TABLE immich_source (
                    root_id    TEXT PRIMARY KEY NOT NULL REFERENCES root(id) ON DELETE CASCADE,
                    account_id TEXT NOT NULL REFERENCES immich_account(id) ON DELETE CASCADE,
                    owner_id   TEXT NOT NULL,
                    kind       TEXT NOT NULL
                )
                """)
        }
    }

    /// Virtual copies: a second version of a file that exists only here.
    ///
    /// One row per copy, carrying everything a version owns — its rating, its
    /// note, its colour interpretation, and the edit recipe editing will fill —
    /// rather than a copy column threaded through `rating`, `file_note` and
    /// `log_detection`. Those tables describe the file and the original
    /// version, and are what the scan, the sidecar reader and Immich write; a
    /// copy is something only the user makes, and keeping it in one row keeps
    /// every one of those writers unaware of it.
    ///
    /// The rating columns are named exactly as `rating`'s are. The grid reads a
    /// copy's rating through the same alias and the same filter clauses as an
    /// original's, so a "≥ 3 stars" filter means one thing for both.
    ///
    /// `number` is the label the user sees — "Copy 1", "Copy 2" — and is never
    /// reused within a file while the copy holding it exists. The id is the
    /// identity.
    ///
    /// `log_override` distinguishes "this copy follows its file" (0) from "this
    /// copy has its own answer" (1); with 1, a NULL `log_profile` is the answer
    /// "not log", the same convention as `camera_log_override`.
    ///
    /// Cascades from `file`: removing a file from the library takes its copies
    /// with it, and `removeFiles` captures them first so undo brings them back.
    private static func registerV7(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v7.virtual-copies") { db in
            try db.execute(sql: """
                CREATE TABLE virtual_copy (
                    id                TEXT    PRIMARY KEY NOT NULL,
                    file_id           TEXT    NOT NULL REFERENCES file(id) ON DELETE CASCADE,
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
                    CHECK (stars IS NULL OR (stars >= 0 AND stars <= 5)),
                    CHECK (note IS NULL OR note <> ''),
                    CHECK (log_override = 1 OR log_profile IS NULL),
                    UNIQUE (file_id, number)
                )
                """)
        }
    }

    /// Non-destructive edits (PLAN.md "Develop", docs/DEVELOP.md).
    ///
    /// An original's recipe lives in `file_edit`, one row per edited file,
    /// cascading from `file` (and captured by `removeFiles` like a note, so
    /// undo brings it back). A copy's lives on its `virtual_copy` row, in the
    /// `edit_recipe` column v7 reserved. Either way the recipe is the encoded
    /// `EditRecipe` and `recipe_hash` its `contentHash`, which is what
    /// rendered-edit caches key on. No row, or NULL, means unedited: an
    /// identity recipe is never stored.
    ///
    /// `edit_style` holds the user's styles (partial recipes, applied on top)
    /// and presets (one tool's settings). Library-global, like every other
    /// piece of the user's own work.
    private static func registerV8(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v8.edits") { db in
            try db.execute(sql: """
                CREATE TABLE file_edit (
                    file_id     TEXT   PRIMARY KEY NOT NULL REFERENCES file(id) ON DELETE CASCADE,
                    recipe      BLOB   NOT NULL,
                    recipe_hash TEXT   NOT NULL,
                    updated_at  DOUBLE NOT NULL
                )
                """)
            try db.execute(sql: "ALTER TABLE virtual_copy ADD COLUMN edit_recipe_hash TEXT")
            try db.execute(sql: "ALTER TABLE virtual_copy ADD COLUMN edit_updated_at DOUBLE")
            try db.execute(sql: """
                CREATE TABLE edit_style (
                    id         TEXT    PRIMARY KEY NOT NULL,
                    name       TEXT    NOT NULL,
                    kind       TEXT    NOT NULL,
                    recipe     BLOB    NOT NULL,
                    sort_index INTEGER NOT NULL DEFAULT 0,
                    created_at DOUBLE  NOT NULL,
                    CHECK (name <> ''),
                    CHECK (kind IN ('style', 'preset'))
                )
                """)
        }
    }

    /// The ledger of renders Mirume published for Immich.
    ///
    /// Every file this app places under the edits root is one row here, and a
    /// file is only ever overwritten or deleted by us when it has a row: the
    /// guard that keeps the app from touching anything it did not write. No
    /// foreign keys on purpose. A render outlives the library entry of the
    /// photo it came from, and the ledger must still know it is ours.
    private static func registerV9(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v9.published-renders") { db in
            try db.execute(sql: """
                CREATE TABLE published_render (
                    path        TEXT   PRIMARY KEY NOT NULL,
                    account_id  TEXT   NOT NULL,
                    file_id     TEXT   NOT NULL,
                    copy_id     TEXT   NOT NULL DEFAULT '',
                    asset_id    TEXT,
                    stack_id    TEXT,
                    stack_state TEXT   NOT NULL DEFAULT 'pending',
                    recipe_hash TEXT   NOT NULL,
                    format      TEXT   NOT NULL,
                    written_at  DOUBLE NOT NULL,
                    last_error  TEXT,
                    CHECK (stack_state IN ('pending', 'stacked', 'notStacked')),
                    UNIQUE (account_id, file_id, copy_id)
                )
                """)
            try db.execute(sql: "CREATE INDEX published_render_on_file ON published_render(file_id)")
        }
    }

    /// The Bin's two read shapes — resolving an account's own trashed assets
    /// to their files, and counting them — must never walk an account's whole
    /// asset set. Nothing already in the schema serves a trash-prefixed
    /// lookup: `(account_id, updated_at)` orders the delta cursor by recency,
    /// and the other two indexes are partial on the columns they serve, so
    /// this one is partial the same way, keyed by the pair the queries name.
    ///
    /// Owner id in the key, not just the account: Immich's trash is
    /// per-owner. A partner's trashed asset cannot be restored by this
    /// account and is managed in Immich's web UI — it deliberately vanishes
    /// from our scopes, and the grid's visibility gate keeps it hidden.
    private static func registerV10(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v10.immich-bin") { db in
            try db.execute(sql: """
                CREATE INDEX immich_asset_on_account_trash ON immich_asset(account_id, owner_id)
                WHERE is_trashed = 1
                """)
        }
    }

    /// Albums that work without Immich — `library.sqlite`'s own rows, not the
    /// mirror's — and flat tags as XMP `dc:subject` keywords ride them.
    ///
    /// Plain `album`/`album_member` names are deliberate: the `immich_` prefix
    /// marks what a server owns, and these are the app's own concept.
    /// Duplicate album names are allowed (`Immich` does; rows disambiguate).
    ///
    /// `album_member` and `file_tag` key on `file_id`, so a file they hang off
    /// cascades away with the file it belongs to; the removal layer reads them
    /// out first for undo. A `tag` row lives as long as something uses it and
    /// is recreated on demand — never captured by a removal.
    ///
    /// `name_key` is the app-normalized spelling (trimmed, lowercased with
    /// Unicode rules — SQLite's `lower()` is ASCII-only) and carries the
    /// UNIQUE constraint instead of `name`: the display spelling stays as the
    /// user typed it or the sidecar wrote it, while case-insensitive reuse
    /// resolves by key.
    private static func registerV11(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v11.albums-tags") { db in
            try db.execute(sql: """
                CREATE TABLE album (
                    id         TEXT   PRIMARY KEY NOT NULL,
                    name       TEXT   NOT NULL,
                    created_at DOUBLE NOT NULL,
                    CHECK (name <> '')
                )
                """)
            try db.execute(sql: """
                CREATE TABLE album_member (
                    album_id TEXT NOT NULL REFERENCES album(id) ON DELETE CASCADE,
                    file_id  TEXT NOT NULL REFERENCES file(id) ON DELETE CASCADE,
                    PRIMARY KEY (album_id, file_id)
                ) WITHOUT ROWID
                """)
            try db.execute(sql: "CREATE INDEX album_member_on_file ON album_member(file_id)")
            try db.execute(sql: """
                CREATE TABLE tag (
                    id         TEXT   PRIMARY KEY NOT NULL,
                    name       TEXT   NOT NULL,
                    name_key   TEXT   NOT NULL UNIQUE,
                    created_at DOUBLE NOT NULL,
                    CHECK (name <> '')
                )
                """)
            try db.execute(sql: """
                CREATE TABLE file_tag (
                    file_id    TEXT   NOT NULL REFERENCES file(id) ON DELETE CASCADE,
                    tag_id     TEXT   NOT NULL REFERENCES tag(id) ON DELETE CASCADE,
                    source     INTEGER NOT NULL CHECK (source IN (0, 1)),
                    updated_at DOUBLE NOT NULL,
                    PRIMARY KEY (file_id, tag_id)
                ) WITHOUT ROWID
                """)
            try db.execute(sql: "CREATE INDEX file_tag_on_tag ON file_tag(tag_id)")
        }

        // A card is a fact about the volume, and has to hold while it is ejected
        // (PLAN.md, "Card importer and Move"). On `volume` rather than `root`
        // because a folder on a card gets no sidecars either.
        migrator.registerMigration("v12.card-volumes") { db in
            try db.execute(sql: "ALTER TABLE volume ADD COLUMN is_card BOOLEAN NOT NULL DEFAULT 0")
        }
    }

    // Every project this library's app opened, for the sidebar switcher and
    // File ▸ Open Recent (docs/PROJECTS-AND-ACCOUNT-PLAN.md, Part 1b). Keyed
    // by the document's own `project_meta.project_id`, so a moved or renamed
    // file is the same row. Only what the UI reads; the untitled session
    // never has a row. No foreign keys: a project is a document, not
    // anything else in this database.
    private static func registerV14(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v14.project-history") { db in
            try db.execute(sql: """
                CREATE TABLE project_history (
                    project_id      TEXT    PRIMARY KEY NOT NULL,
                    path            TEXT    NOT NULL,
                    display_name    TEXT    NOT NULL,
                    last_opened_at  REAL    NOT NULL
                )
                """)
            try db.execute(sql: """
                CREATE INDEX project_history_last_opened ON project_history(last_opened_at DESC)
                """)
        }
    }

    // Mirume's own bin (PLAN.md, "The bins"): a binned file is a row
    // here, and the file stays where it is until Empty Bin. A plain rowid
    // table, so GRDB's observations see its writes without being told.
    private static func registerV15(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v15.local-bin") { db in
            try db.execute(sql: """
                CREATE TABLE file_bin (
                    file_key   INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
                    binned_at  DOUBLE  NOT NULL
                )
                """)
        }
    }

    // Export folders the app made inside a library source (PLAN.md, write
    // inventory; the user, 2026-11-16): `<shoot>/export`, never scanned, so
    // exports never come back in as photos. One row per root that holds the
    // folder, keyed by the root, so a relinked or nested source needs no
    // rewrite and removing a source takes its rows with it.
    private static func registerV16(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v16.export-folders") { db in
            try db.execute(sql: """
                CREATE TABLE export_folder (
                    root_key       INTEGER NOT NULL REFERENCES root(key) ON DELETE CASCADE,
                    relative_path  TEXT    NOT NULL,
                    created_at     DOUBLE  NOT NULL,
                    PRIMARY KEY (root_key, relative_path)
                )
                """)
        }
    }

    // Snapshots (docs/DEVELOP.md, "History and snapshots"; the user,
    // 2026-11-29): named recipes a version can go back to. An original's are
    // its file's (`copy_id` NULL), a copy's are its own, the way recipes
    // route. Both references cascade, and both are deferred, so a removal's
    // undo may put the rows back in any order inside its one transaction —
    // a copy's snapshot before the copy. A plain rowid table, so GRDB's
    // observations see its writes without being told.
    private static func registerV17(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v17.edit-snapshots") { db in
            try db.execute(sql: """
                CREATE TABLE edit_snapshot (
                    id          TEXT    PRIMARY KEY NOT NULL,
                    file_key    INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
                    copy_id     TEXT    REFERENCES virtual_copy(id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
                    name        TEXT    NOT NULL CHECK (name <> ''),
                    recipe      BLOB,
                    created_at  DOUBLE  NOT NULL
                )
                """)
            try db.execute(sql: "CREATE INDEX edit_snapshot_owner ON edit_snapshot(file_key, copy_id, created_at)")
        }
    }

    // Match a look (docs/MATCH-LOOK-PLAN.md; both stores approved by the
    // user, 2026-11-30). `look_reference` keeps what a reference picture
    // gives a match: its colour samples (4096 OKLab triples as Float16) and
    // a 256 px JPEG thumbnail. Never the picture itself, never a file.
    // Keyed by the digest of its decoded pixels, which recipes name. A
    // reference a recipe, snapshot or style still names is retired, never
    // deleted, as a LUT is.
    //
    // `edit_style` takes a third kind, `look`: a Colour Look saved from a
    // match, which keeps its reference for "Match This Reference Again". A
    // CHECK constraint cannot be altered in place, so the table is rebuilt
    // with its rows.
    private static func registerV18(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v18.look-references") { db in
            try db.execute(sql: """
                CREATE TABLE look_reference (
                    digest      TEXT    PRIMARY KEY NOT NULL,
                    name        TEXT    NOT NULL,
                    samples     BLOB    NOT NULL,
                    thumbnail   BLOB    NOT NULL,
                    created_at  DOUBLE  NOT NULL,
                    used_at     DOUBLE  NOT NULL,
                    retired     INTEGER NOT NULL DEFAULT 0
                )
                """)
            try db.execute(sql: """
                CREATE TABLE edit_style_v18 (
                    id         TEXT    PRIMARY KEY NOT NULL,
                    name       TEXT    NOT NULL,
                    kind       TEXT    NOT NULL,
                    recipe     BLOB    NOT NULL,
                    sort_index INTEGER NOT NULL DEFAULT 0,
                    created_at DOUBLE  NOT NULL,
                    reference  TEXT,
                    CHECK (name <> ''),
                    CHECK (kind IN ('style', 'preset', 'look'))
                )
                """)
            try db.execute(sql: """
                INSERT INTO edit_style_v18 (id, name, kind, recipe, sort_index, created_at)
                SELECT id, name, kind, recipe, sort_index, created_at FROM edit_style
                """)
            try db.execute(sql: "DROP TABLE edit_style")
            try db.execute(sql: "ALTER TABLE edit_style_v18 RENAME TO edit_style")
        }
    }

    // Match a look was removed on 2026-12-01, after the user tried it. v18
    // stays registered because libraries have already run it, and a library
    // holding a migration this build does not know is refused as newer
    // (`LibraryUpgrade.refuseIfSuperseded`). This undoes it: `look_reference`
    // goes, and `edit_style` is rebuilt to its v8 shape (no `reference`
    // column, kinds `style` and `preset` only). A Colour Look saved from a
    // match is sliders plus a LUT, a valid ordinary style, so it is kept as
    // one and nothing the user saved is lost.
    private static func registerV19(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v19.remove-look-references") { db in
            try db.execute(sql: "DROP TABLE look_reference")
            try db.execute(sql: """
                CREATE TABLE edit_style_v19 (
                    id         TEXT    PRIMARY KEY NOT NULL,
                    name       TEXT    NOT NULL,
                    kind       TEXT    NOT NULL,
                    recipe     BLOB    NOT NULL,
                    sort_index INTEGER NOT NULL DEFAULT 0,
                    created_at DOUBLE  NOT NULL,
                    CHECK (name <> ''),
                    CHECK (kind IN ('style', 'preset'))
                )
                """)
            try db.execute(sql: """
                INSERT INTO edit_style_v19 (id, name, kind, recipe, sort_index, created_at)
                SELECT id, name, CASE kind WHEN 'look' THEN 'style' ELSE kind END, recipe, sort_index, created_at
                FROM edit_style
                """)
            try db.execute(sql: "DROP TABLE edit_style")
            try db.execute(sql: "ALTER TABLE edit_style_v19 RENAME TO edit_style")
            try restoreRecipesWithoutMatch(db)
        }
    }

    /// Every stored recipe a match was written into, stored again without
    /// it. Its `recipe_hash` is what edited tiles are cached under: left as
    /// it was, a matched photo's grid tile would keep the look no build can
    /// render any more. Decoding drops the unknown `match` key; the sliders
    /// the match wrote stay, as ordinary values. A recipe that becomes the
    /// identity goes, as an identity recipe is never stored.
    static func restoreRecipesWithoutMatch(_ db: Database) throws {
        let needle = "%\"match\":%"
        func reencoded(_ data: Data?) throws -> EditRecipe? {
            guard let data, let recipe = try? EditRecipe.decode(data) else { return nil }
            return recipe.normalized
        }
        for row in try Row.fetchAll(
            db, sql: "SELECT file_key, recipe FROM file_edit WHERE CAST(recipe AS TEXT) LIKE ?", arguments: [needle]
        ) {
            guard let recipe = try reencoded(row["recipe"]) else { continue }
            let key: Int64 = row["file_key"]
            if recipe.isIdentity {
                try db.execute(sql: "DELETE FROM file_edit WHERE file_key = ?", arguments: [key])
            } else {
                try db.execute(sql: "UPDATE file_edit SET recipe = ?, recipe_hash = ? WHERE file_key = ?",
                               arguments: [try recipe.encoded(), recipe.contentHash, key])
            }
        }
        for row in try Row.fetchAll(
            db, sql: "SELECT id, edit_recipe FROM virtual_copy WHERE CAST(edit_recipe AS TEXT) LIKE ?",
            arguments: [needle]
        ) {
            guard let recipe = try reencoded(row["edit_recipe"]) else { continue }
            let id: String = row["id"]
            if recipe.isIdentity {
                try db.execute(sql: "UPDATE virtual_copy SET edit_recipe = NULL, edit_recipe_hash = NULL WHERE id = ?",
                               arguments: [id])
            } else {
                try db.execute(sql: "UPDATE virtual_copy SET edit_recipe = ?, edit_recipe_hash = ? WHERE id = ?",
                               arguments: [try recipe.encoded(), recipe.contentHash, id])
            }
        }
        // Snapshots and styles have no hash; they are kept tidy all the same.
        for table in ["edit_snapshot", "edit_style"] {
            for row in try Row.fetchAll(
                db, sql: "SELECT id, recipe FROM \(table) WHERE CAST(recipe AS TEXT) LIKE ?", arguments: [needle]
            ) {
                guard let recipe = try reencoded(row["recipe"]) else { continue }
                try db.execute(sql: "UPDATE \(table) SET recipe = ? WHERE id = ?",
                               arguments: [try recipe.encoded(), row["id"] as String])
            }
        }
    }

    // Virtual copies can be binned on their own into Mirume's Bin
    // ("Aussortiert"), without touching the original file. Storing `binned_at`
    // directly on `virtual_copy` keeps `RemovedRecords` undo/restore automatic
    // and avoids an extra join on every grid fetch.
    private static func registerV20(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v20.virtual-copy-bin") { db in
            try db.execute(sql: "ALTER TABLE virtual_copy ADD COLUMN binned_at DOUBLE")
        }
    }

    // Album groups (sidebar folders for albums & smart views), saved Smart
    // Views (`smart_album`), and optional `external_id` for idempotent catalog
    // re-imports (e.g. Capture One `ZCOLLECTION.ZUUID`).
    private static func registerV21(in migrator: inout DatabaseMigrator) {
        migrator.registerMigration("v21.smart-albums-and-groups") { db in
            try db.execute(sql: """
                CREATE TABLE album_group (
                    key         INTEGER PRIMARY KEY AUTOINCREMENT,
                    id          TEXT    NOT NULL UNIQUE,
                    name        TEXT    NOT NULL,
                    parent_key  INTEGER REFERENCES album_group(key) ON DELETE SET NULL,
                    external_id TEXT,
                    created_at  DOUBLE  NOT NULL
                )
                """)
            try db.execute(sql: """
                CREATE UNIQUE INDEX album_group_on_external_id ON album_group(external_id)
                WHERE external_id IS NOT NULL
                """)

            try db.execute(sql: "ALTER TABLE album ADD COLUMN parent_key INTEGER REFERENCES album_group(key) ON DELETE SET NULL")
            try db.execute(sql: "ALTER TABLE album ADD COLUMN external_id TEXT")
            try db.execute(sql: """
                CREATE UNIQUE INDEX album_on_external_id ON album(external_id)
                WHERE external_id IS NOT NULL
                """)

            try db.execute(sql: """
                CREATE TABLE smart_album (
                    key            INTEGER PRIMARY KEY AUTOINCREMENT,
                    id             TEXT    NOT NULL UNIQUE,
                    name           TEXT    NOT NULL,
                    parent_key     INTEGER REFERENCES album_group(key) ON DELETE SET NULL,
                    external_id    TEXT,
                    predicate_json TEXT    NOT NULL,
                    created_at     DOUBLE  NOT NULL,
                    updated_at     DOUBLE  NOT NULL
                )
                """)
            try db.execute(sql: """
                CREATE UNIQUE INDEX smart_album_on_external_id ON smart_album(external_id)
                WHERE external_id IS NOT NULL
                """)
        }
    }
}

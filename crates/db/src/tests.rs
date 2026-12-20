use std::collections::HashMap;

use mirume_core::{FileMetadata, ObservedFile};
use rusqlite::OptionalExtension;

use super::*;

fn volume() -> mirume_fsio::Volume {
    mirume_fsio::Volume { id: "TEST-VOLUME".into(), mount_point: "/".into(), is_local: true, fs_type: "apfs".into() }
}

fn file(rel: &str, size: u64, modified: f64) -> ObservedFile {
    ObservedFile { rel: rel.into(), kind: MediaKind::from_name(rel).unwrap(), size, modified: Some(modified) }
}

fn on_disk() -> (tempfile::TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let gate = WriteGate::new();
    gate.allow(dir.path()).unwrap();
    let lib = Library::open(&dir.path().join("library.sqlite"), &gate).unwrap();
    (dir, lib)
}

#[test]
fn listing_grid_order_and_change_feed() {
    let (_dir, lib) = on_disk();
    let changes = lib.subscribe();
    let root = lib.add_root("/photos", &volume()).unwrap();
    assert_eq!(lib.add_root("/photos", &volume()).unwrap().key, root.key, "same path, same root");
    assert_eq!(root.id.len(), 36);
    assert_eq!(root.id, root.id.to_uppercase());
    let _ = changes.try_iter().count();

    let keys = lib
        .apply_listing(root.key, &root.volume_id, &[file("b.jpg", 1, 300.0), file("a/c.ARW", 2, 100.0), file("d.mov", 3, 200.0)], &[])
        .unwrap();
    assert_eq!(keys.len(), 3);
    let batch = changes.try_recv().unwrap();
    assert_eq!(batch.tables, BTreeSet::from(["file".to_owned()]));
    assert_eq!(batch.rows.len(), 3);
    assert!(batch.rows.iter().all(|r| r.1 == Op::Insert));

    let rels: Vec<_> = lib.grid_rows().unwrap().into_iter().map(|r| r.rel).collect();
    assert_eq!(rels, ["a/c.ARW", "d.mov", "b.jpg"]);

    // Metadata, then a change to the file makes it stale.
    let meta = FileMetadata { capture_date: Some(42.0), pixel_width: Some(6000), pixel_height: Some(4000), ..Default::default() };
    lib.write_metadata(&[(keys[0], meta.clone())]).unwrap();
    assert_eq!(lib.metadata(keys[0]).unwrap(), Some(meta));
    let known = lib.known_files(root.key).unwrap();
    assert!(known["b.jpg"].metadata_current);
    assert!(!known["d.mov"].metadata_current);
    lib.apply_listing(root.key, &root.volume_id, &[], &[(keys[0], file("b.jpg", 9, 300.0))]).unwrap();
    assert!(!lib.known_files(root.key).unwrap()["b.jpg"].metadata_current);

    // Missing files leave the grid but stay in the library.
    lib.mark_missing(&[keys[1]]).unwrap();
    let c = lib.counts().unwrap();
    assert_eq!((c.present, c.missing), (2, 1));
    assert_eq!(lib.grid_rows().unwrap().len(), 2);

    // A failed write publishes nothing and changes nothing.
    let before = lib.revision();
    let r: Result<()> = lib.write(|tx| {
        tx.execute("UPDATE file SET size = 0", [])?;
        Err(DbError::Refused("test".into()))
    });
    assert!(r.is_err());
    assert_eq!(lib.revision(), before);
    let _ = changes.try_iter().count();

    assert!(lib.remove_root(root.key).unwrap());
    let c = lib.counts().unwrap();
    assert_eq!((c.roots, c.present, c.missing, c.with_metadata), (0, 0, 0, 0));
    let batch = changes.try_recv().unwrap();
    assert!(batch.tables.contains("file") && batch.tables.contains("root"));
}

#[test]
fn reopens_and_refuses_what_it_must() {
    let dir = tempfile::tempdir().unwrap();
    let gate = WriteGate::new();
    gate.allow(&dir.path().join("own")).unwrap();
    gate.protect(&dir.path().join("own/photos")).unwrap();
    std::fs::create_dir_all(dir.path().join("own/photos")).unwrap();
    let path = dir.path().join("own/library.sqlite");
    {
        let lib = Library::open(&path, &gate).unwrap();
        let root = lib.add_root("/x", &volume()).unwrap();
        lib.apply_listing(root.key, "TEST-VOLUME", &[file("a.jpg", 1, 1.0)], &[]).unwrap();
    }
    let lib = Library::open(&path, &gate).unwrap();
    assert_eq!(lib.counts().unwrap().present, 1);
    drop(lib);

    assert!(matches!(Library::open(&dir.path().join("own/photos/library.sqlite"), &gate), Err(DbError::Refused(_))));
    assert!(matches!(Library::open(&dir.path().join("elsewhere.sqlite"), &gate), Err(DbError::Refused(_))));

    // A newer build's migration.
    {
        let c = Connection::open(&path).unwrap();
        c.execute("INSERT INTO mirume_migrations VALUES ('rust.v99.future', 0)", []).unwrap();
    }
    assert!(matches!(Library::open(&path, &gate), Err(DbError::Newer(_))));

    // A Swift-era library predating v13.integer-keys is refused as too old.
    let swift = dir.path().join("own/swift.sqlite");
    Connection::open(&swift)
        .unwrap()
        .execute_batch("CREATE TABLE grdb_migrations (identifier TEXT NOT NULL PRIMARY KEY); INSERT INTO grdb_migrations VALUES ('v12.card-volumes');")
        .unwrap();
    assert!(matches!(Library::open(&swift, &gate), Err(DbError::SwiftLibraryTooOld)));

    // A Swift-era library with an unknown future GRDB migration is refused as newer.
    let swift_future = dir.path().join("own/swift-future.sqlite");
    Connection::open(&swift_future)
        .unwrap()
        .execute_batch("CREATE TABLE grdb_migrations (identifier TEXT NOT NULL PRIMARY KEY); INSERT INTO grdb_migrations VALUES ('v13.integer-keys'), ('v99.future');")
        .unwrap();
    assert!(matches!(Library::open(&swift_future, &gate), Err(DbError::Newer(_))));
}

#[test]
fn readers_see_commits_while_a_write_is_open() {
    let (_dir, lib) = on_disk();
    let root = lib.add_root("/r", &volume()).unwrap();
    let batch: Vec<_> = (0..1000).map(|i| file(&format!("{i}.jpg"), 1, f64::from(i))).collect();
    lib.apply_listing(root.key, &root.volume_id, &batch, &[]).unwrap();
    let lib = Arc::new(lib);
    let (started_tx, started_rx) = mpsc::channel();
    let (finish_tx, finish_rx) = mpsc::channel::<()>();
    let writer = {
        let lib = Arc::clone(&lib);
        std::thread::spawn(move || {
            lib.write(|tx| {
                tx.execute("UPDATE file SET size = 2", [])?;
                started_tx.send(()).unwrap();
                finish_rx.recv().unwrap();
                Ok(())
            })
            .unwrap();
        })
    };
    started_rx.recv().unwrap();
    // WAL: the reader is not blocked and sees the last committed state.
    let t0 = std::time::Instant::now();
    let rows = lib.grid_rows().unwrap();
    assert!(t0.elapsed().as_millis() < 1000);
    assert_eq!(rows.len(), 1000);
    assert!(rows.iter().all(|r| r.size == 1));
    finish_tx.send(()).unwrap();
    writer.join().unwrap();
    assert!(lib.grid_rows().unwrap().iter().all(|r| r.size == 2));
}

#[test]
fn grid_query_walks_the_index() {
    let lib = Library::open_in_memory().unwrap();
    let plan: Vec<String> = lib
        .read(|c| {
            let mut st = c.prepare(
                "EXPLAIN QUERY PLAN SELECT f.key FROM file f INDEXED BY rust_file_on_grid_order
                 LEFT JOIN file_metadata m ON m.file_key = f.key
                 LEFT JOIN rating r ON r.file_key = f.key
                 LEFT JOIN file_edit e ON e.file_key = f.key
                 LEFT JOIN file_note n ON n.file_key = f.key
                 LEFT JOIN file_bin b ON b.file_key = f.key
                 WHERE f.missing_since IS NULL ORDER BY f.modification_date, f.filename_lower, f.key",
            )?;
            Ok(st.query_map([], |r| r.get::<_, String>(3))?.collect::<std::result::Result<_, _>>()?)
        })
        .unwrap();
    assert!(plan.iter().any(|p| p.contains("rust_file_on_grid_order")), "{plan:?}");
    assert!(!plan.iter().any(|p| p.contains("TEMP B-TREE")), "no sort step: {plan:?}");
}

/// Builds a faithful Swift-era GRDB library at `v21.smart-albums-and-groups`
/// (exact table shapes from `Sources/MirumeDB/LibrarySchema.swift` +
/// `LibrarySchema+IntegerKeys.swift`) populated with ratings, albums, groups,
/// smart albums, edits, virtual copies, snapshots, styles, notes, tags, and bin.
fn build_swift_v21_fixture(path: &Path) {
    let c = Connection::open(path).unwrap();
    c.execute_batch(
        "
        PRAGMA foreign_keys = ON;
        CREATE TABLE grdb_migrations (identifier TEXT NOT NULL PRIMARY KEY);
        INSERT INTO grdb_migrations VALUES
            ('v1.initial'), ('v2.not-log-is-an-answer'), ('v3.indexes-the-planner-uses'),
            ('v4.notes'), ('v5.immich-mirror'), ('v6.immich-folder-kinds'),
            ('v7.virtual-copies'), ('v8.edits'), ('v9.published-renders'),
            ('v10.immich-bin'), ('v11.albums-tags'), ('v12.card-volumes'),
            ('v13.integer-keys'), ('v14.project-history'), ('v15.local-bin'),
            ('v16.export-folders'), ('v17.edit-snapshots'), ('v18.look-references'),
            ('v19.remove-look-references'), ('v20.virtual-copy-bin'),
            ('v21.smart-albums-and-groups');

        CREATE TABLE volume (
            id TEXT PRIMARY KEY NOT NULL, mount_point TEXT NOT NULL, name TEXT,
            is_local BOOLEAN NOT NULL, supports_persistent_ids BOOLEAN NOT NULL DEFAULT 0,
            first_seen_at DOUBLE NOT NULL, last_seen_at DOUBLE NOT NULL,
            is_card BOOLEAN NOT NULL DEFAULT 0
        );
        CREATE TABLE root (
            key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
            volume_id TEXT NOT NULL REFERENCES volume(id), path TEXT NOT NULL,
            display_name TEXT, bookmark BLOB, added_at DOUBLE NOT NULL, last_scanned_at DOUBLE
        );
        CREATE TABLE file (
            key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
            root_key INTEGER NOT NULL REFERENCES root(key), relative_path TEXT NOT NULL,
            filename TEXT NOT NULL, filename_lower TEXT NOT NULL, file_extension TEXT NOT NULL,
            kind TEXT NOT NULL, volume_id TEXT NOT NULL REFERENCES volume(id),
            size INTEGER NOT NULL, modification_date DOUBLE, creation_date DOUBLE,
            inode INTEGER, document_id INTEGER, generation_id BLOB,
            content_hash BLOB, hash_algo_version INTEGER,
            first_seen_at DOUBLE NOT NULL, last_seen_at DOUBLE NOT NULL, missing_since DOUBLE,
            CHECK ((content_hash IS NULL) = (hash_algo_version IS NULL))
        );
        CREATE UNIQUE INDEX file_on_location ON file(root_key, relative_path);
        CREATE TABLE file_metadata (
            file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            capture_date DOUBLE, capture_date_source INTEGER, utc_offset_seconds INTEGER,
            camera_make TEXT, camera_model TEXT, lens_model TEXT,
            pixel_width INTEGER, pixel_height INTEGER, orientation INTEGER,
            iso INTEGER, exposure_time_seconds DOUBLE, f_number DOUBLE, focal_length_mm DOUBLE,
            duration_seconds DOUBLE, frame_rate DOUBLE, codec_four_cc TEXT,
            bits_per_component INTEGER, is_playable BOOLEAN, external_rating INTEGER,
            external_label TEXT, source_size INTEGER NOT NULL, source_modification_date DOUBLE,
            source_generation_id BLOB, extracted_at DOUBLE NOT NULL, origin INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE rating (
            file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            stars INTEGER, is_rejected BOOLEAN NOT NULL DEFAULT 0, label TEXT,
            updated_at DOUBLE NOT NULL, sidecar_modification_date DOUBLE, sidecar_written_at DOUBLE,
            CHECK (stars IS NULL OR (stars >= 0 AND stars <= 5))
        );
        CREATE TABLE log_detection (
            file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            profile TEXT, confidence INTEGER NOT NULL, origin TEXT NOT NULL, detected_at DOUBLE NOT NULL
        );
        CREATE TABLE camera_log_override (
            camera_model TEXT PRIMARY KEY NOT NULL, camera_make TEXT, profile TEXT, updated_at DOUBLE NOT NULL
        );
        CREATE TABLE file_note (
            file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            body TEXT NOT NULL, updated_at DOUBLE NOT NULL, CHECK (body <> '')
        );
        CREATE TABLE file_edit (
            file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            recipe BLOB NOT NULL, recipe_hash TEXT NOT NULL, updated_at DOUBLE NOT NULL
        );
        CREATE TABLE virtual_copy (
            id TEXT PRIMARY KEY NOT NULL, file_key INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
            number INTEGER NOT NULL, created_at DOUBLE NOT NULL,
            stars INTEGER, is_rejected BOOLEAN NOT NULL DEFAULT 0, label TEXT, rating_updated_at DOUBLE,
            note TEXT, note_updated_at DOUBLE, log_override BOOLEAN NOT NULL DEFAULT 0, log_profile TEXT,
            edit_recipe BLOB, edit_recipe_hash TEXT, edit_updated_at DOUBLE, binned_at DOUBLE,
            UNIQUE (file_key, number)
        );
        CREATE TABLE edit_snapshot (
            id TEXT PRIMARY KEY NOT NULL,
            file_key INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
            copy_id TEXT REFERENCES virtual_copy(id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
            name TEXT NOT NULL CHECK (name <> ''), recipe BLOB, created_at DOUBLE NOT NULL
        );
        CREATE TABLE edit_style (
            id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, kind TEXT NOT NULL,
            recipe BLOB NOT NULL, sort_index INTEGER NOT NULL DEFAULT 0, created_at DOUBLE NOT NULL,
            CHECK (name <> ''), CHECK (kind IN ('style', 'preset'))
        );
        CREATE TABLE album_group (
            key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
            parent_key INTEGER REFERENCES album_group(key) ON DELETE SET NULL,
            external_id TEXT, created_at DOUBLE NOT NULL
        );
        CREATE TABLE album (
            key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
            created_at DOUBLE NOT NULL, parent_key INTEGER REFERENCES album_group(key) ON DELETE SET NULL,
            external_id TEXT, CHECK (name <> '')
        );
        CREATE TABLE album_member (
            album_key INTEGER NOT NULL REFERENCES album(key) ON DELETE CASCADE,
            file_key INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
            PRIMARY KEY (album_key, file_key)
        ) WITHOUT ROWID;
        CREATE TABLE smart_album (
            key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
            parent_key INTEGER REFERENCES album_group(key) ON DELETE SET NULL,
            external_id TEXT, predicate_json TEXT NOT NULL, created_at DOUBLE NOT NULL, updated_at DOUBLE NOT NULL
        );
        CREATE TABLE tag (
            key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
            name_key TEXT NOT NULL UNIQUE, created_at DOUBLE NOT NULL, CHECK (name <> '')
        );
        CREATE TABLE file_tag (
            file_key INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
            tag_key INTEGER NOT NULL REFERENCES tag(key) ON DELETE CASCADE,
            source INTEGER NOT NULL CHECK (source IN (0, 1)), updated_at DOUBLE NOT NULL,
            PRIMARY KEY (file_key, tag_key)
        ) WITHOUT ROWID;
        CREATE TABLE file_bin (
            file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
            binned_at DOUBLE NOT NULL
        );
        CREATE TABLE export_folder (
            root_key INTEGER NOT NULL REFERENCES root(key) ON DELETE CASCADE,
            relative_path TEXT NOT NULL, created_at DOUBLE NOT NULL,
            PRIMARY KEY (root_key, relative_path)
        );

        -- Populate realistic Swift-era user data.
        INSERT INTO volume VALUES ('VOL-SWIFT-1', '/', 'Macintosh HD', 1, 1, 1700000000.0, 1700000100.0, 0);
        INSERT INTO root (key, id, volume_id, path, added_at) VALUES
            (1, 'R1111111-1111-1111-1111-111111111111', 'VOL-SWIFT-1', '/Users/test/Photos', 1700000000.0);
        INSERT INTO file (key, id, root_key, relative_path, filename, filename_lower, file_extension, kind, volume_id, size, modification_date, first_seen_at, last_seen_at) VALUES
            (1, 'F1111111-1111-1111-1111-111111111111', 1, '2026/IMG_0001.ARW', 'IMG_0001.ARW', 'img_0001.arw', 'arw', 'raw', 'VOL-SWIFT-1', 25000000, 1760000100.0, 1760000100.0, 1760000100.0),
            (2, 'F2222222-2222-2222-2222-222222222222', 1, '2026/IMG_0002.JPG', 'IMG_0002.JPG', 'img_0002.jpg', 'jpg', 'photo', 'VOL-SWIFT-1', 4200000, 1760000200.0, 1760000200.0, 1760000200.0),
            (3, 'F3333333-3333-3333-3333-333333333333', 1, '2026/C0001.MP4', 'C0001.MP4', 'c0001.mp4', 'mp4', 'video', 'VOL-SWIFT-1', 88000000, 1760000300.0, 1760000300.0, 1760000300.0);
        INSERT INTO file_metadata (file_key, capture_date, pixel_width, pixel_height, orientation, source_size, source_modification_date, extracted_at, origin) VALUES
            (1, 1760000100.0, 6000, 4000, 1, 25000000, 1760000100.0, 1760000105.0, 0),
            (2, 1760000200.0, 4000, 3000, 1, 4200000, 1760000200.0, 1760000205.0, 0);

        INSERT INTO rating (file_key, stars, is_rejected, label, updated_at) VALUES
            (1, 5, 0, 'Green', 1760001000.0),
            (2, 3, 0, 'Red', 1760001100.0),
            (3, NULL, 1, NULL, 1760001200.0);

        INSERT INTO album_group (key, id, name, parent_key, created_at) VALUES
            (1, 'G1111111-1111-1111-1111-111111111111', '2026 Clients', NULL, 1760002000.0);
        INSERT INTO album (key, id, name, created_at, parent_key) VALUES
            (1, 'A1111111-1111-1111-1111-111111111111', 'Hochzeit Müller', 1760002100.0, 1);
        INSERT INTO album_member (album_key, file_key) VALUES (1, 1), (1, 2);
        INSERT INTO smart_album (key, id, name, parent_key, predicate_json, created_at, updated_at) VALUES
            (1, 'S1111111-1111-1111-1111-111111111111', '5-Star Picks', 1, '{\"minRating\":5}', 1760002200.0, 1760002200.0);

        INSERT INTO file_edit (file_key, recipe, recipe_hash, updated_at) VALUES
            (1, CAST('{\"exposure\":{\"exposure\":0.75},\"schema\":1}' AS BLOB), 'swift-opaque-sha256-abc123', 1760003000.0);
        INSERT INTO virtual_copy (id, file_key, number, created_at, stars, is_rejected, label, note, edit_recipe, edit_recipe_hash, edit_updated_at, binned_at) VALUES
            ('VC111111-1111-1111-1111-111111111111', 1, 1, 1760003100.0, 4, 0, 'Blue', 'B&W print crop', CAST('{\"mono\":{\"enabled\":true},\"schema\":1}' AS BLOB), 'swift-vc-hash-999', 1760003150.0, 1760003200.0);
        INSERT INTO edit_snapshot (id, file_key, copy_id, name, recipe, created_at) VALUES
            ('SN111111-1111-1111-1111-111111111111', 1, NULL, 'Before warmth', CAST('{\"exposure\":{\"exposure\":0.5},\"schema\":1}' AS BLOB), 1760003050.0);
        INSERT INTO edit_style (id, name, kind, recipe, sort_index, created_at) VALUES
            ('ST111111-1111-1111-1111-111111111111', 'Portra Warm', 'style', CAST('{\"schema\":1,\"whiteBalance\":{\"temp\":5600}}' AS BLOB), 0, 1760003300.0);

        INSERT INTO file_note (file_key, body, updated_at) VALUES (1, 'Hero cover frame', 1760004000.0);
        INSERT INTO tag (key, id, name, name_key, created_at) VALUES (1, 'T1111111-1111-1111-1111-111111111111', 'Portfolio', 'portfolio', 1760004100.0);
        INSERT INTO file_tag (file_key, tag_key, source, updated_at) VALUES (1, 1, 1, 1760004100.0);
        INSERT INTO file_bin (file_key, binned_at) VALUES (3, 1760004200.0);
        ",
    )
    .unwrap();
}

#[test]
fn upgrades_swift_v21_library_in_place_preserving_ratings_albums_and_edits() {
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("own");
    std::fs::create_dir_all(&own).unwrap();
    let lib_path = own.join("library.sqlite");
    build_swift_v21_fixture(&lib_path);

    let gate = WriteGate::new();
    gate.allow(&own).unwrap();

    // First open upgrades in place with a mandatory verified backup + log.
    let (lib, report) = Library::open_with_upgrade_report(&lib_path, &gate).unwrap();
    let report = report.expect("expected UpgradeReport for Swift-era library");
    assert!(report.backup.is_file(), "backup must exist on disk");
    assert!(report.log.is_file(), "upgrade log must exist on disk");
    let log_text = std::fs::read_to_string(&report.log).unwrap();
    assert!(log_text.contains("integrity_check after: ok"), "{log_text}");

    // Backup is a clean pre-upgrade snapshot without `zz.rust-owned`.
    let backup_conn = Connection::open_with_flags(&report.backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let backup_has_sentinel: bool = backup_conn
        .query_row("SELECT 1 FROM grdb_migrations WHERE identifier = 'zz.rust-owned'", [], |_| Ok(true))
        .optional()
        .unwrap()
        .unwrap_or(false);
    assert!(!backup_has_sentinel, "backup must remain untouched Swift pre-cutover");

    // Live DB records the Swift cutover sentinel so older Swift builds refuse it.
    let live_has_sentinel: bool = lib
        .read(|c| {
            Ok(c.query_row("SELECT 1 FROM grdb_migrations WHERE identifier = 'zz.rust-owned'", [], |_| Ok(true))
                .optional()?
                .unwrap_or(false))
        })
        .unwrap();
    assert!(live_has_sentinel, "live DB must record zz.rust-owned cutover sentinel");

    // Every rating, album, album group, smart album, edit, virtual copy,
    // snapshot, style, note, tag, and bin entry is intact.
    let counts = lib.compat_counts().unwrap();
    assert_eq!(counts.ratings, 3);
    assert_eq!(counts.albums, 1);
    assert_eq!(counts.album_members, 2);
    assert_eq!(counts.file_edits, 1);
    assert_eq!(counts.virtual_copies, 1);
    assert_eq!(counts.edit_snapshots, 1);
    assert_eq!(counts.edit_styles, 1);
    assert_eq!(counts.notes, 1);
    assert_eq!(counts.user_tags, 1);
    assert_eq!(counts.binned, 1);

    let grid = lib.grid_rows().unwrap();
    assert_eq!(grid.len(), 3);
    assert_eq!(grid[0].rating, Some(5));
    assert_eq!(grid[1].rating, Some(3));
    assert_eq!(grid[2].rating, None);

    let r1 = lib.rating(1).unwrap().unwrap();
    assert_eq!((r1.stars, r1.is_rejected, r1.label.as_deref()), (Some(5), false, Some("Green")));
    let r3 = lib.rating(3).unwrap().unwrap();
    assert_eq!((r3.stars, r3.is_rejected), (None, true));

    let groups = lib.album_groups().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "2026 Clients");
    let albums = lib.albums().unwrap();
    assert_eq!(albums.len(), 1);
    assert_eq!(albums[0].name, "Hochzeit Müller");
    assert_eq!(albums[0].parent_key, Some(groups[0].key));
    assert_eq!(albums[0].member_count, 2);
    assert_eq!(lib.album_members(albums[0].key).unwrap(), vec![1, 2]);
    let smarts = lib.smart_albums().unwrap();
    assert_eq!(smarts.len(), 1);
    assert_eq!(smarts[0].predicate_json, r#"{"minRating":5}"#);

    let edit = lib.file_edit(1).unwrap().unwrap();
    assert_eq!(edit.recipe_hash, "swift-opaque-sha256-abc123", "opaque Swift hash must stay verbatim");
    assert_eq!(edit.recipe, br#"{"exposure":{"exposure":0.75},"schema":1}"#);

    let copies = lib.virtual_copies(1).unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].note.as_deref(), Some("B&W print crop"));
    assert_eq!(copies[0].edit_recipe_hash.as_deref(), Some("swift-vc-hash-999"));
    assert!(copies[0].binned_at.is_some());

    assert_eq!(lib.edit_snapshots(1).unwrap()[0].name, "Before warmth");
    assert_eq!(lib.edit_styles().unwrap()[0].name, "Portra Warm");
    assert_eq!(lib.note(1).unwrap().as_deref(), Some("Hero cover frame"));
    assert_eq!(lib.user_tags(1).unwrap(), vec!["Portfolio"]);
    assert!(lib.is_binned(3).unwrap());
    drop(lib);

    // Reopening the upgraded library is idempotent and writes no second backup.
    let (_lib2, report2) = Library::open_with_upgrade_report(&lib_path, &gate).unwrap();
    assert!(report2.is_none());
}

#[test]
fn upgrades_swift_v13_floor_library_additively() {
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("own");
    std::fs::create_dir_all(&own).unwrap();
    let lib_path = own.join("v13.sqlite");
    {
        let c = Connection::open(&lib_path).unwrap();
        c.execute_batch(
            "
            CREATE TABLE grdb_migrations (identifier TEXT NOT NULL PRIMARY KEY);
            INSERT INTO grdb_migrations VALUES ('v1.initial'), ('v13.integer-keys');
            CREATE TABLE volume (id TEXT PRIMARY KEY NOT NULL, mount_point TEXT NOT NULL, name TEXT,
                is_local BOOLEAN NOT NULL, supports_persistent_ids BOOLEAN NOT NULL DEFAULT 0,
                first_seen_at DOUBLE NOT NULL, last_seen_at DOUBLE NOT NULL);
            CREATE TABLE root (key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
                volume_id TEXT NOT NULL REFERENCES volume(id), path TEXT NOT NULL,
                display_name TEXT, bookmark BLOB, added_at DOUBLE NOT NULL, last_scanned_at DOUBLE);
            CREATE TABLE file (key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
                root_key INTEGER NOT NULL REFERENCES root(key), relative_path TEXT NOT NULL,
                filename TEXT NOT NULL, filename_lower TEXT NOT NULL, file_extension TEXT NOT NULL,
                kind TEXT NOT NULL, volume_id TEXT NOT NULL REFERENCES volume(id), size INTEGER NOT NULL,
                modification_date DOUBLE, creation_date DOUBLE, inode INTEGER, document_id INTEGER,
                generation_id BLOB, content_hash BLOB, hash_algo_version INTEGER,
                first_seen_at DOUBLE NOT NULL, last_seen_at DOUBLE NOT NULL, missing_since DOUBLE);
            CREATE TABLE file_metadata (file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
                capture_date DOUBLE, capture_date_source INTEGER, utc_offset_seconds INTEGER,
                camera_make TEXT, camera_model TEXT, lens_model TEXT, pixel_width INTEGER,
                pixel_height INTEGER, orientation INTEGER, iso INTEGER, exposure_time_seconds DOUBLE,
                f_number DOUBLE, focal_length_mm DOUBLE, duration_seconds DOUBLE, frame_rate DOUBLE,
                codec_four_cc TEXT, bits_per_component INTEGER, is_playable BOOLEAN,
                external_rating INTEGER, external_label TEXT, source_size INTEGER NOT NULL,
                source_modification_date DOUBLE, source_generation_id BLOB,
                extracted_at DOUBLE NOT NULL, origin INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE rating (file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
                stars INTEGER, is_rejected BOOLEAN NOT NULL DEFAULT 0, label TEXT,
                updated_at DOUBLE NOT NULL, sidecar_modification_date DOUBLE, sidecar_written_at DOUBLE);
            CREATE TABLE album (key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
                name TEXT NOT NULL, created_at DOUBLE NOT NULL);
            CREATE TABLE album_member (album_key INTEGER NOT NULL REFERENCES album(key) ON DELETE CASCADE,
                file_key INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
                PRIMARY KEY (album_key, file_key)) WITHOUT ROWID;
            CREATE TABLE virtual_copy (id TEXT PRIMARY KEY NOT NULL,
                file_key INTEGER NOT NULL REFERENCES file(key) ON DELETE CASCADE,
                number INTEGER NOT NULL, created_at DOUBLE NOT NULL,
                stars INTEGER, is_rejected BOOLEAN NOT NULL DEFAULT 0, label TEXT, rating_updated_at DOUBLE,
                note TEXT, note_updated_at DOUBLE, log_override BOOLEAN NOT NULL DEFAULT 0, log_profile TEXT,
                edit_recipe BLOB, edit_recipe_hash TEXT, edit_updated_at DOUBLE);

            INSERT INTO volume VALUES ('V1', '/', 'HD', 1, 1, 1.0, 1.0);
            INSERT INTO root (key, id, volume_id, path, added_at) VALUES (1, 'R1', 'V1', '/photos', 1.0);
            INSERT INTO file (key, id, root_key, relative_path, filename, filename_lower, file_extension, kind, volume_id, size, modification_date, first_seen_at, last_seen_at)
                VALUES (1, 'F1', 1, 'a.jpg', 'a.jpg', 'a.jpg', 'jpg', 'photo', 'V1', 100, 10.0, 1.0, 1.0);
            INSERT INTO rating (file_key, stars, is_rejected, updated_at) VALUES (1, 4, 0, 2.0);
            INSERT INTO album (key, id, name, created_at) VALUES (1, 'A1', 'Old Album', 2.0);
            INSERT INTO album_member VALUES (1, 1);
            ",
        )
        .unwrap();
    }

    let gate = WriteGate::new();
    gate.allow(&own).unwrap();
    let (lib, report) = Library::open_with_upgrade_report(&lib_path, &gate).unwrap();
    assert!(report.is_some());
    assert_eq!(lib.grid_rows().unwrap()[0].rating, Some(4));
    assert_eq!(lib.albums().unwrap()[0].name, "Old Album");
    // Newly added post-v13 tables work immediately.
    lib.set_note(1, Some("Added after v13 upgrade")).unwrap();
    assert_eq!(lib.note(1).unwrap().as_deref(), Some("Added after v13 upgrade"));
}

#[test]
fn enriched_grid_rows_surface_ratings_camera_edits_notes_bin_and_duration() {
    let lib = Library::open_in_memory().unwrap();
    let root = lib.add_root("/photos", &volume()).unwrap();
    let keys = lib
        .apply_listing(
            root.key,
            &root.volume_id,
            &[file("a.arw", 100, 100.0), file("b.mov", 200, 200.0)],
            &[],
        )
        .unwrap();
    let (k1, k2) = (keys[0], keys[1]);

    lib.write_metadata(&[
        (
            k1,
            FileMetadata {
                camera_make: Some("Sony".into()),
                camera_model: Some("ILCE-7M4".into()),
                pixel_width: Some(6000),
                pixel_height: Some(4000),
                ..Default::default()
            },
        ),
        (
            k2,
            FileMetadata {
                camera_make: Some("Sony".into()),
                camera_model: Some("FX3".into()),
                duration_seconds: Some(12.5),
                ..Default::default()
            },
        ),
    ])
    .unwrap();

    lib.set_rating(k1, Some(4)).unwrap();
    lib.set_label(k1, Some("Green")).unwrap();
    lib.set_file_edit(k1, br#"{"exposure":{"exposure":0.5}}"#, "hash-1").unwrap();
    lib.set_note(k1, Some("Great light")).unwrap();

    lib.set_rejected(k2, true).unwrap();
    lib.set_binned(k2, true).unwrap();

    let rows = lib.grid_rows().unwrap();
    assert_eq!(rows.len(), 2);

    assert_eq!(rows[0].key, k1);
    assert_eq!(rows[0].rating, Some(4));
    assert!(!rows[0].is_rejected);
    assert_eq!(rows[0].label.as_deref(), Some("Green"));
    assert_eq!(rows[0].camera_make.as_deref(), Some("Sony"));
    assert_eq!(rows[0].camera_model.as_deref(), Some("ILCE-7M4"));
    assert!(rows[0].has_edit);
    assert!(rows[0].has_note);
    assert!(!rows[0].is_binned);
    assert_eq!(rows[0].duration_seconds, None);

    assert_eq!(rows[1].key, k2);
    assert_eq!(rows[1].rating, None);
    assert!(rows[1].is_rejected);
    assert_eq!(rows[1].label, None);
    assert_eq!(rows[1].camera_make.as_deref(), Some("Sony"));
    assert_eq!(rows[1].camera_model.as_deref(), Some("FX3"));
    assert!(!rows[1].has_edit);
    assert!(!rows[1].has_note);
    assert!(rows[1].is_binned);
    assert_eq!(rows[1].duration_seconds, Some(12.5));
}

#[test]
fn album_crud_and_memberships() {
    let lib = Library::open_in_memory().unwrap();
    let root = lib.add_root("/photos", &volume()).unwrap();
    let keys = lib
        .apply_listing(root.key, &root.volume_id, &[file("1.jpg", 10, 1.0), file("2.jpg", 20, 2.0)], &[])
        .unwrap();

    let a1 = lib.create_album("Selects", None).unwrap();
    let a2 = lib.create_album("Prints", None).unwrap();
    lib.add_to_album(a1.key, keys[0]).unwrap();
    lib.add_to_album(a1.key, keys[1]).unwrap();
    lib.add_to_album(a2.key, keys[1]).unwrap();

    let memberships = lib.all_album_memberships().unwrap();
    assert_eq!(memberships.get(&a1.key), Some(&vec![keys[0], keys[1]]));
    assert_eq!(memberships.get(&a2.key), Some(&vec![keys[1]]));

    lib.rename_album(a1.key, "Final Selects").unwrap();
    let albums = lib.albums().unwrap();
    assert_eq!(albums.iter().find(|a| a.key == a1.key).unwrap().name, "Final Selects");

    lib.delete_album(a1.key).unwrap();
    assert_eq!(lib.albums().unwrap().len(), 1);
    let memberships = lib.all_album_memberships().unwrap();
    assert!(!memberships.contains_key(&a1.key));
    assert_eq!(memberships.get(&a2.key), Some(&vec![keys[1]]));
}

#[test]
fn tags_queries_aggregate_and_lookup() {
    let lib = Library::open_in_memory().unwrap();
    let root = lib.add_root("/photos", &volume()).unwrap();
    let keys = lib
        .apply_listing(root.key, &root.volume_id, &[file("1.jpg", 10, 1.0), file("2.jpg", 20, 2.0)], &[])
        .unwrap();

    lib.set_user_tag(keys[0], "Portrait", true).unwrap();
    lib.set_user_tag(keys[0], "Night", true).unwrap();
    lib.set_user_tag(keys[1], "portrait", true).unwrap();

    assert_eq!(lib.all_user_tags().unwrap(), vec![("Night".into(), 1), ("Portrait".into(), 2)]);
    assert_eq!(lib.file_keys_with_tag("PORTRAIT").unwrap(), vec![keys[0], keys[1]]);
    assert_eq!(lib.file_keys_with_tag("night").unwrap(), vec![keys[0]]);
    assert!(lib.file_keys_with_tag("   ").unwrap().is_empty());

    let by_file = lib.all_file_tags().unwrap();
    assert_eq!(by_file.get(&keys[0]), Some(&vec!["Night".into(), "Portrait".into()]));
    assert_eq!(by_file.get(&keys[1]), Some(&vec!["Portrait".into()]));

    lib.set_user_tag(keys[0], "Night", false).unwrap();
    assert_eq!(lib.all_user_tags().unwrap(), vec![("Portrait".into(), 2)]);
}

#[test]
fn snapshots_styles_and_virtual_copies_crud() {
    let lib = Library::open_in_memory().unwrap();
    let root = lib.add_root("/photos", &volume()).unwrap();
    let keys = lib
        .apply_listing(root.key, &root.volume_id, &[file("1.arw", 10, 1.0), file("2.arw", 20, 2.0)], &[])
        .unwrap();
    let (k1, k2) = (keys[0], keys[1]);

    // Virtual copies auto-number from 1 per file.
    let vc1 = lib.create_virtual_copy(k1, Some(br#"{"exposure":{"exposure":0.3}}"#), Some("h1")).unwrap();
    let vc2 = lib.create_virtual_copy(k1, None, None).unwrap();
    let vc_other = lib.create_virtual_copy(k2, None, None).unwrap();
    assert_eq!(vc1.number, 1);
    assert_eq!(vc2.number, 2);
    assert_eq!(vc_other.number, 1);
    assert_eq!(lib.all_virtual_copies().unwrap().len(), 3);

    lib.set_virtual_copy_edit(&vc2.id, Some(br#"{"bw":true}"#), Some("h2")).unwrap();
    let copies_k1 = lib.virtual_copies(k1).unwrap();
    assert_eq!(copies_k1[1].edit_recipe_hash.as_deref(), Some("h2"));
    assert_eq!(copies_k1[1].edit_recipe.as_deref(), Some(&br#"{"bw":true}"#[..]));

    // Edit snapshots (both on master and on a virtual copy).
    let s1 = lib.create_edit_snapshot(k1, None, "Base", Some(br#"{"schema":1}"#)).unwrap();
    let s2 = lib.create_edit_snapshot(k1, Some(&vc1.id), "Copy 1 Look", None).unwrap();
    let snaps = lib.edit_snapshots(k1).unwrap();
    assert_eq!(snaps.len(), 2);
    assert_eq!(snaps[0].id, s1.id);
    assert_eq!(snaps[1].copy_id.as_deref(), Some(vc1.id.as_str()));
    lib.delete_edit_snapshot(&s2.id).unwrap();
    assert_eq!(lib.edit_snapshots(k1).unwrap().len(), 1);

    // Edit styles.
    let st1 = lib.create_edit_style("Warm Film", "style", br#"{"schema":1}"#).unwrap();
    let st2 = lib.create_edit_style("Crisp BW", "preset", br#"{"schema":1,"bw":true}"#).unwrap();
    assert!(st2.sort_index > st1.sort_index);
    assert_eq!(lib.edit_styles().unwrap().len(), 2);
    lib.delete_edit_style(&st1.id).unwrap();
    let styles = lib.edit_styles().unwrap();
    assert_eq!(styles.len(), 1);
    assert_eq!(styles[0].id, st2.id);

    // Delete virtual copy.
    lib.delete_virtual_copy(&vc1.id).unwrap();
    assert_eq!(lib.virtual_copies(k1).unwrap().len(), 1);
    assert_eq!(lib.all_virtual_copies().unwrap().len(), 2);
}

fn obs(rel: &str, kind: MediaKind, size: u64, modified: Option<f64>) -> ObservedFile {
    ObservedFile { rel: rel.into(), kind, size, modified }
}

#[test]
fn edit_style_kind_normalizes_user_and_team_ignores_process_version() {
    let lib = Library::open_in_memory().expect("open");
    let st = lib.create_edit_style("Legacy User Style", "user", br#"{"schema":1}"#).expect("user style");
    assert_eq!(st.kind, "style");
    let preset = lib
        .create_edit_style_typed("B&W Preset", EditStyleKind::Preset, br#"{"schema":1,"bw":true}"#)
        .expect("preset");
    assert_eq!(preset.kind, "preset");

    // Team sync must ignore `processVersion` alongside `schema` so it is never broadcast as an unknown tool key.
    let vol = volume();
    let root = lib.add_root("/photos", &vol).expect("add root");
    let keys = lib
        .apply_listing(root.key, &vol.id, &[obs("a.arw", MediaKind::Raw, 100, Some(10.0))], &[])
        .expect("list");
    let k1 = keys[0];
    lib.join_team(&TeamMembership {
        team_id: "t1".into(),
        team_name: "Studio".into(),
        folder_path: "/photos/.mirume-team".into(),
        device: mirume_core::team::TeamDeviceId::new("d-1"),
        author: "Alice".into(),
        joined_at: 100.0,
    })
    .expect("join team");
    let tr_id = mirume_core::team::TeamRootId::new("r-1");
    lib.update_team_roots(&[(tr_id.clone(), "Photos".into(), None, None)]).expect("team root");
    lib.map_team_root(&tr_id, Some("/photos"), TeamRootMappedBy::User).expect("map root");
    lib.set_file_edit(
        k1,
        br#"{"schema":1,"processVersion":2,"exposure":{"exposure":0.75}}"#,
        "hash-1",
    )
    .expect("set edit");
    lib.publish_team_changes().expect("publish");
    let outbox = lib.pending_team_operations(100).expect("peek");
    let fields: Vec<String> = outbox.into_iter().map(|(_, op)| op.field).collect();
    assert!(fields.iter().any(|f| f == "recipe:exposure"), "fields={fields:?}");
    assert!(!fields.iter().any(|f| f.contains("processVersion")), "processVersion leaked: {fields:?}");
}

#[test]
fn missing_rows_and_smart_album_compiler_and_crud() {
    use mirume_core::smart_album::{
        MatchKind, SmartAlbumField, SmartAlbumOperator, SmartAlbumPredicate, SmartAlbumRule, SmartAlbumValue,
    };

    let lib = Library::open_in_memory().expect("open");
    let vol = volume();
    let root = lib.add_root("/shoot", &vol).expect("root");
    let keys = lib
        .apply_listing(
            root.key,
            &vol.id,
            &[
                obs("2026/IMG_0001.ARW", MediaKind::Raw, 40_000, Some(1_700_000_000.0)),
                obs("2026/IMG_0002.JPG", MediaKind::Image, 5_000, Some(1_700_050_000.0)),
                obs("2026/IMG_0003.ARW", MediaKind::Raw, 42_000, Some(1_600_000_000.0)),
                obs("2026/GONE.ARW", MediaKind::Raw, 30_000, Some(1_700_000_000.0)),
            ],
            &[],
        )
        .expect("list");
    let (k1, k2, k3, k4) = (keys[0], keys[1], keys[2], keys[3]);

    lib.mark_missing(&[k4]).expect("mark missing");
    let missing = lib.missing_rows().expect("missing rows");
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].key, k4);
    assert_eq!(lib.roots_with_missing_files().expect("roots missing").get(&root.key), Some(&1));

    lib.write_metadata(&[
        (
            k1,
            FileMetadata {
                capture_date: Some(1_700_000_000.0),
                camera_model: Some("ILCE-7M4".into()),
                lens_model: Some("FE 35mm F1.4 GM".into()),
                iso: Some(800),
                f_number: Some(1.4),
                focal_length_mm: Some(35.0),
                ..FileMetadata::default()
            },
        ),
        (
            k2,
            FileMetadata {
                capture_date: Some(1_700_050_000.0),
                camera_model: Some("DC-S9".into()),
                lens_model: Some("LUMIX S 50mm".into()),
                iso: Some(100),
                f_number: Some(2.8),
                focal_length_mm: Some(50.0),
                ..FileMetadata::default()
            },
        ),
        (
            k3,
            FileMetadata {
                capture_date: Some(1_600_000_000.0),
                camera_model: Some("ILCE-7M4".into()),
                iso: Some(3200),
                f_number: Some(4.0),
                focal_length_mm: Some(85.0),
                ..FileMetadata::default()
            },
        ),
    ])
    .expect("meta");

    lib.set_rating(k1, Some(5)).expect("rate 1");
    lib.set_label(k1, Some("Red")).expect("label 1");
    lib.set_user_tag(k1, "Portfolio", true).expect("tag 1");
    lib.set_file_edit(k1, br#"{"schema":1,"exposure":{"exposure":0.5}}"#, "h1").expect("edit 1");

    lib.set_rating(k2, Some(4)).expect("rate 2");
    lib.set_user_tag(k2, "Portfolio", true).expect("tag 2");
    lib.set_rejected(k3, true).expect("reject 3");

    // Album group + move_album + smart album CRUD.
    let grp = lib.create_album_group("Selects", None).expect("group");
    let alb = lib.create_album("Prints", None).expect("album");
    lib.move_album(alb.key, Some(grp.key)).expect("move album");
    assert_eq!(lib.albums().expect("albums")[0].parent_key, Some(grp.key));

    let pred = SmartAlbumPredicate::all([
        SmartAlbumRule::new(SmartAlbumField::Tag, SmartAlbumOperator::Contains, SmartAlbumValue::Text("port".into())),
        SmartAlbumRule::new(SmartAlbumField::Rating, SmartAlbumOperator::GreaterThanOrEqual, SmartAlbumValue::Int(4)),
        SmartAlbumRule::new(SmartAlbumField::FileExtension, SmartAlbumOperator::NotEquals, SmartAlbumValue::Text("jpeg".into())),
        SmartAlbumRule::new(SmartAlbumField::ColorLabel, SmartAlbumOperator::Equals, SmartAlbumValue::Text("Rot".into())),
        SmartAlbumRule::new(SmartAlbumField::IsEdited, SmartAlbumOperator::Equals, SmartAlbumValue::Bool(true)),
        SmartAlbumRule::new(SmartAlbumField::Iso, SmartAlbumOperator::GreaterThanOrEqual, SmartAlbumValue::Int(400)),
        SmartAlbumRule::new(SmartAlbumField::FNumber, SmartAlbumOperator::LessThanOrEqual, SmartAlbumValue::Double(2.0)),
        SmartAlbumRule::new(SmartAlbumField::FocalLengthMm, SmartAlbumOperator::Equals, SmartAlbumValue::Double(35.0)),
        SmartAlbumRule::new(SmartAlbumField::CameraModel, SmartAlbumOperator::Contains, SmartAlbumValue::Text("7m4".into())),
        SmartAlbumRule::new(SmartAlbumField::LensModel, SmartAlbumOperator::StartsWith, SmartAlbumValue::Text("fe 35".into())),
        SmartAlbumRule::new(SmartAlbumField::MediaKind, SmartAlbumOperator::Equals, SmartAlbumValue::Text("raw".into())),
        SmartAlbumRule::new(SmartAlbumField::Filename, SmartAlbumOperator::StartsWith, SmartAlbumValue::Text("img_0001".into())),
        SmartAlbumRule::new(SmartAlbumField::AnyText, SmartAlbumOperator::Contains, SmartAlbumValue::Text("gm".into())),
        SmartAlbumRule::new(SmartAlbumField::CaptureDate, SmartAlbumOperator::InLastDays, SmartAlbumValue::Int(7)),
    ]);

    let now_ref = 1_700_100_000.0;
    let matched = lib.smart_album_file_keys_at(&pred, now_ref).expect("eval");
    assert_eq!(matched, vec![k1]);

    // Rejected rule (`rating == -1`) finds k3.
    let rej_pred = SmartAlbumPredicate::Group {
        match_kind: MatchKind::Any,
        children: vec![SmartAlbumPredicate::Rule(SmartAlbumRule::new(
            SmartAlbumField::Rating,
            SmartAlbumOperator::Equals,
            SmartAlbumValue::Int(-1),
        ))],
    };
    assert_eq!(lib.smart_album_file_keys_at(&rej_pred, now_ref).expect("rej"), vec![k3]);

    let smart = lib.create_smart_album("Hero RAWs", &pred, Some(grp.key)).expect("create smart");
    let counts = lib.smart_album_counts_at(now_ref).expect("counts");
    assert_eq!(counts.get(&smart.key), Some(&1));

    lib.rename_smart_album(smart.key, "Top Selects").expect("rename smart");
    lib.delete_smart_album(smart.key).expect("delete smart");
    assert!(lib.smart_albums().expect("list smart").is_empty());
}

#[test]
fn immich_log_and_export_folder_tables_work() {
    let lib = Library::open_in_memory().expect("open");
    let vol = volume();
    let root = lib.add_root("/nas/photos", &vol).expect("root");
    let keys = lib
        .apply_listing(root.key, &vol.id, &[obs("2026/A.ARW", MediaKind::Raw, 500, Some(1.0))], &[])
        .expect("list");
    let k1 = keys[0];

    // Immich account, path mapping, library, asset linking, album, source, published render.
    lib.upsert_immich_account(&ImmichAccountRecord {
        id: "acc-1".into(),
        server_url: "https://immich.example".into(),
        user_id: "u-1".into(),
        display_name: "Alice".into(),
        is_admin: true,
        last_sync_at: Some(10.0),
        last_asset_updated_at: None,
    })
    .expect("acc");
    assert_eq!(lib.immich_accounts().expect("accs").len(), 1);

    lib.upsert_immich_path_mapping(&ImmichPathMappingRecord {
        account_id: "acc-1".into(),
        server_prefix: "/data/photos".into(),
        local_prefix: "/nas/photos".into(),
        library_id: None,
        kind: "external".into(),
    })
    .expect("mapping");
    assert_eq!(lib.immich_path_mappings("acc-1").expect("maps").len(), 1);

    lib.upsert_immich_library(&ImmichLibraryRecord {
        id: "lib-1".into(),
        account_id: "acc-1".into(),
        owner_id: "u-1".into(),
        name: "External".into(),
        import_paths_json: r#"["/data/photos"]"#.into(),
        refreshed_at: 10.0,
    })
    .expect("immich lib");
    assert_eq!(lib.immich_libraries("acc-1").expect("libs").len(), 1);

    lib.upsert_immich_assets(&[ImmichAssetRecord {
        asset_id: "asset-1".into(),
        account_id: "acc-1".into(),
        owner_id: "u-1".into(),
        library_id: Some("lib-1".into()),
        original_path: "/data/photos/2026/A.ARW".into(),
        local_path: Some("/nas/photos/2026/A.ARW".into()),
        checksum: None,
        asset_type: "IMAGE".into(),
        is_trashed: false,
        is_favorite: true,
        rating: Some(5),
        description: None,
        width: Some(6000),
        height: Some(4000),
        make: Some("Sony".into()),
        model: Some("ILCE-7M4".into()),
        lens_model: None,
        date_time_original: Some(100.0),
        time_zone: None,
        iso: Some(100),
        f_number: Some(2.8),
        exposure_time_s: Some(0.01),
        focal_length_mm: Some(50.0),
        duration_ms: None,
        file_created_at: 100.0,
        file_modified_at: 100.0,
        updated_at: 100.0,
        file_key: None,
        visibility: Some("timeline".into()),
    }])
    .expect("upsert asset");
    assert_eq!(lib.link_immich_assets().expect("link"), 1);
    assert_eq!(lib.immich_asset("asset-1").expect("get").expect("some").file_key, Some(k1));

    lib.upsert_immich_album(&ImmichAlbumRecord {
        id: "ialb-1".into(),
        account_id: "acc-1".into(),
        name: "Trip".into(),
        owner_user_id: "u-1".into(),
        owner_name: "Alice".into(),
        role: "owner".into(),
        is_shared: false,
        asset_count: 1,
        updated_at: 100.0,
        last_modified_asset_at: None,
    })
    .expect("ialb");
    lib.set_immich_album_assets("ialb-1", &["asset-1".into()]).expect("album assets");
    assert_eq!(lib.immich_album_assets("ialb-1").expect("get assets"), vec!["asset-1"]);

    lib.upsert_immich_source(&ImmichSourceRecord {
        root_key: root.key,
        account_id: "acc-1".into(),
        owner_id: "u-1".into(),
        kind: "external".into(),
    })
    .expect("immich source");
    assert_eq!(lib.immich_sources().expect("sources").len(), 1);

    lib.upsert_published_render(&PublishedRenderRecord {
        path: "/edits/A__edit.heic".into(),
        account_id: "acc-1".into(),
        file_id: "fid-1".into(),
        copy_id: String::new(),
        asset_id: Some("asset-1".into()),
        stack_id: None,
        stack_state: "pending".into(),
        recipe_hash: "abc".into(),
        format: "heic".into(),
        written_at: 100.0,
        last_error: None,
    })
    .expect("render");
    assert_eq!(lib.published_renders_for_file("fid-1").expect("renders").len(), 1);

    // Log detection & camera log override (auto detection must never overwrite userPerClip).
    lib.set_log_detection(k1, Some("sonySLog3"), 2, "userPerClip").expect("user log");
    lib.record_auto_log_detection(k1, None, 1, "heuristic").expect("auto log ignored");
    assert_eq!(lib.log_detection(k1).expect("get log").expect("some").profile.as_deref(), Some("sonySLog3"));

    lib.set_camera_log_override("DC-S9", Some("Panasonic"), Some("panasonicVLog")).expect("cam override");
    assert_eq!(lib.camera_log_overrides().expect("cam overrides").len(), 1);

    // Export folders.
    lib.register_export_folder(root.key, "2026/export/").expect("register export");
    assert_eq!(lib.export_folder_paths().expect("export paths"), vec!["/nas/photos/2026/export"]);
}

#[test]
fn mirume_project_document_uses_delete_journal_advisory_lock_and_save_as() {
    let dir = tempfile::tempdir().expect("tempdir");
    let proj_path = dir.path().join("shoot.mirume");
    let copy_path = dir.path().join("shoot-copy.mirume");

    let gate = WriteGate::new();
    gate.allow_project_document(&proj_path).expect("allow proj");
    gate.allow_project_document(&copy_path).expect("allow copy");

    // Opening a non-existent `.mirume` document must fail without creating an empty file on disk.
    assert!(ProjectDocument::open_at(&proj_path, &gate, 1000.0, 60.0).is_err());
    assert!(!proj_path.exists());

    let doc = ProjectDocument::create_at(&proj_path, &gate, 1000.0, 60.0).expect("create doc");
    assert!(!doc.is_read_only());
    assert_eq!(doc.journal_mode().expect("journal").to_lowercase(), "delete");
    let orig_id = doc.project_id().expect("project_id").to_owned();

    doc.add_membership(&["f1".into(), "f2".into()]).expect("membership");
    let col = doc.create_collection("Selects", "grid").expect("collection");
    doc.add_to_collection(&col.id, "f1", "").expect("add to col");
    doc.upsert_canvas_item(&CanvasItemRecord {
        scope_id: String::new(),
        file_id: "f1".into(),
        x: 10.0,
        y: 20.0,
        width: 300.0,
        height: 200.0,
        z: 1,
        rotation: 0.0,
    })
    .expect("canvas");
    doc.set_workspace_layout_json(r#"{"version":1}"#).expect("layout");

    // Second open while live lock is held must open read-only and refuse writes.
    let ro = ProjectDocument::open_at(&proj_path, &gate, 1010.0, 60.0).expect("open ro");
    assert!(ro.is_read_only());
    assert!(ro.blocked_by().is_some());
    assert!(ro.add_membership(&["f3".into()]).is_err());
    assert_eq!(ro.membership().expect("ro membership"), vec!["f1", "f2"]);
    drop(ro);

    // Heartbeat extends lock; save_as creates a writable copy with a fresh project_id.
    doc.refresh_lock_at(1030.0).expect("heartbeat");
    let saved = doc.save_as(&copy_path, &gate).expect("save_as");
    assert!(!saved.is_read_only());
    assert_eq!(saved.membership().expect("copy membership"), vec!["f1", "f2"]);
    assert_ne!(saved.project_id(), Some(orig_id.as_str()));
    saved.release_lock().expect("release saved");

    // Release lock -> reopen writably.
    doc.release_lock().expect("release");
    drop(doc);
    let reopened = ProjectDocument::open_at(&proj_path, &gate, 1035.0, 60.0).expect("reopen");
    assert!(!reopened.is_read_only());
    assert_eq!(reopened.workspace_layout_json().expect("layout").as_deref(), Some(r#"{"version":1}"#));
    reopened.release_lock().expect("release reopened");

    // Simulate stale lock (> 60s old) from another host: must be taken over automatically.
    {
        let conn = rusqlite::Connection::open(&proj_path).expect("raw open");
        conn.execute(
            "INSERT OR REPLACE INTO access_lock (id, host, process_id, owner_token, taken_at, heartbeat_at)
             VALUES (1, 'other-mac.local', 99999, 'stale-tok', 100.0, 100.0)",
            [],
        )
        .expect("seed stale lock");
    }
    let blocked_fresh = ProjectDocument::open_at(&proj_path, &gate, 140.0, 60.0).expect("fresh remote lock");
    assert!(blocked_fresh.is_read_only());
    drop(blocked_fresh);

    let taken_over = ProjectDocument::open_at(&proj_path, &gate, 165.0, 60.0).expect("stale takeover");
    assert!(!taken_over.is_read_only());
    taken_over.release_lock().expect("release taken over");
}

#[test]
fn legacy_imagelancer_v1_project_opens_migrates_collection_member_and_resolves_ids() {
    let dir = tempfile::tempdir().expect("tempdir");
    let legacy_path = dir.path().join("OldMacShoot.imagelancer");

    // Create a genuine Swift-era `v1.initial` `.imagelancer` project document
    // (no `workspace`/`workspace_layout`, `collection_member` without `copy_id`).
    {
        let conn = rusqlite::Connection::open(&legacy_path).expect("seed legacy sqlite");
        conn.execute_batch(
            "
            CREATE TABLE grdb_migrations (identifier TEXT NOT NULL PRIMARY KEY);
            INSERT INTO grdb_migrations (identifier) VALUES ('v1.initial');
            CREATE TABLE project_meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);
            INSERT INTO project_meta (key, value) VALUES ('created_at', '1700000000.0');
            CREATE TABLE project_root (
                id TEXT PRIMARY KEY NOT NULL,
                path TEXT NOT NULL,
                display_name TEXT,
                bookmark BLOB,
                added_at DOUBLE NOT NULL,
                sort_order INTEGER NOT NULL
            );
            INSERT INTO project_root (id, path, display_name, bookmark, added_at, sort_order)
            VALUES ('root-uuid-1', '/Volumes/Photos/Iceland/', 'Iceland', NULL, 1700000000.0, 0);
            CREATE TABLE membership (
                file_id TEXT PRIMARY KEY NOT NULL,
                position INTEGER NOT NULL,
                added_at DOUBLE NOT NULL
            );
            INSERT INTO membership (file_id, position, added_at)
            VALUES ('FILE-UUID-1', 0, 1700000000.0), ('FILE-UUID-2', 1, 1700000001.0);
            CREATE TABLE collection (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                view_mode TEXT NOT NULL,
                sort_order INTEGER NOT NULL,
                created_at DOUBLE NOT NULL
            );
            INSERT INTO collection (id, name, view_mode, sort_order, created_at)
            VALUES ('col-1', 'Selects', 'grid', 0, 1700000000.0);
            CREATE TABLE collection_member (
                collection_id TEXT NOT NULL REFERENCES collection(id) ON DELETE CASCADE,
                file_id TEXT NOT NULL REFERENCES membership(file_id) ON DELETE CASCADE,
                position INTEGER NOT NULL,
                added_at DOUBLE NOT NULL,
                PRIMARY KEY (collection_id, file_id)
            );
            INSERT INTO collection_member (collection_id, file_id, position, added_at)
            VALUES ('col-1', 'FILE-UUID-1', 0, 1700000000.0);
            CREATE TABLE canvas_item (
                scope_id TEXT NOT NULL,
                file_id TEXT NOT NULL REFERENCES membership(file_id) ON DELETE CASCADE,
                x DOUBLE NOT NULL, y DOUBLE NOT NULL,
                width DOUBLE NOT NULL, height DOUBLE NOT NULL,
                z INTEGER NOT NULL, rotation DOUBLE NOT NULL DEFAULT 0,
                PRIMARY KEY (scope_id, file_id)
            );
            CREATE TABLE view_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                state_json TEXT NOT NULL,
                updated_at DOUBLE NOT NULL
            );
            ",
        )
        .expect("seed v1 schema");
    }

    let gate = mirume_fsio::write::WriteGate::new();
    gate.allow_project_document(&legacy_path).expect("WriteGate must allow .imagelancer");
    let doc = ProjectDocument::open_at(&legacy_path, &gate, 2000.0, 60.0).expect("open legacy .imagelancer");
    assert_eq!(doc.roots().expect("roots").len(), 1);
    assert_eq!(doc.membership().expect("membership"), vec!["FILE-UUID-1", "FILE-UUID-2"]);
    // v3 migration must have added `copy_id` while preserving the v1 collection member row!
    assert_eq!(doc.collection_members("col-1").expect("collection_members"), vec![("FILE-UUID-1".into(), "".into())]);
    assert!(doc.project_id().is_some());
    doc.release_lock().expect("release legacy");

    // Verify `Library::file_keys_for_ids` resolves persistent file UUIDs to local keys.
    let lib = Library::open_in_memory().expect("mem lib");
    let vol = volume();
    let root = lib.add_root("/Volumes/Photos/Iceland", &vol).expect("root");
    let keys = lib
        .apply_listing(root.key, &vol.id, &[obs("a.jpg", MediaKind::Image, 100, Some(1.0))], &[])
        .expect("listing");
    let file_uuid: String = lib
        .read(|c| Ok(c.query_row("SELECT id FROM file WHERE key = ?1", [keys[0]], |r| r.get(0))?))
        .expect("uuid query");
    let resolved = lib
        .file_keys_for_ids(&[file_uuid, "MISSING-UUID".into()])
        .expect("resolve ids");
    assert_eq!(resolved, std::collections::HashSet::from([keys[0]]));
}

#[test]
fn relink_engine_and_duplicates_match_swift() {
    let lib = Library::open_in_memory().expect("open");
    let vol = volume();
    let root = lib.add_root("/old/trip", &vol).expect("root");
    let keys = lib
        .apply_listing(
            root.key,
            &vol.id,
            &[
                obs("day1/A.ARW", MediaKind::Raw, 1000, Some(1.0)),
                obs("day1/B.ARW", MediaKind::Raw, 2000, Some(2.0)),
                obs("day1/C.ARW", MediaKind::Raw, 3000, Some(3.0)),
            ],
            &[],
        )
        .expect("list");
    let (ka, kb, kc) = (keys[0], keys[1], keys[2]);
    lib.mark_missing(&[ka, kb, kc]).expect("missing");

    let candidates = vec![
        obs("day1/A.ARW", MediaKind::Raw, 1000, Some(1.0)),   // RelativePathAndSize
        obs("renamed/B.ARW", MediaKind::Raw, 2000, Some(2.0)), // FilenameAndSize
        obs("other/C.ARW", MediaKind::Raw, 9999, Some(3.0)),   // FilenameOnly (different size)
    ];
    let assess = lib.assess_relink(root.key, "/new/trip", &vol.id, &candidates).expect("assess");
    assert_eq!(assess.total_missing, 3);
    assert!((assess.coverage() - 1.0).abs() < 1e-6);
    assert_eq!(assess.matches[0].evidence, RelinkEvidence::RelativePathAndSize);
    assert_eq!(assess.matches[1].evidence, RelinkEvidence::FilenameAndSize);
    assert_eq!(assess.matches[2].evidence, RelinkEvidence::FilenameOnly);

    // Apply with default bulk threshold `FilenameAndSize`: A and B relink, C stays missing.
    let rep = lib.apply_relink(&assess, RelinkEvidence::FilenameAndSize).expect("apply");
    assert_eq!(rep.relinked, vec![ka, kb]);
    assert_eq!(rep.still_missing, vec![kc]);
    assert_eq!(lib.roots().expect("roots")[0].path, "/new/trip");

    // Duplicates: add a twin of A.ARW with identical byte size.
    let dup_keys = lib
        .apply_listing(root.key, &vol.id, &[obs("copy/A_copy.ARW", MediaKind::Raw, 1000, Some(10.0))], &[])
        .expect("add dup");
    let k_dup = dup_keys[0];
    let unhashed = lib.unhashed_duplicate_candidates().expect("unhashed");
    assert_eq!(unhashed.len(), 2);

    let digest = [0xABu8; 32];
    assert_eq!(lib.store_content_hashes_if_missing(&[(ka, 2, &digest), (k_dup, 2, &digest)]).expect("store"), 2);
    lib.set_rating(k_dup, Some(5)).expect("rate copy");

    let groups = lib.duplicate_groups().expect("groups");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].redundant_bytes(), 1000);
    // Rated copy wins suggested_keep.
    assert_eq!(groups[0].suggested_keep(), Some(k_dup));
}

#[test]
fn capture_one_catalog_importer_reads_catalog_and_smart_criteria() {
    let dir = tempfile::tempdir().expect("tempdir");
    let c1_db = dir.path().join("Studio.cocatalogdb");
    {
        let conn = rusqlite::Connection::open(&c1_db).expect("create c1");
        conn.execute_batch(
            "
            CREATE TABLE ZENTITIES (Z_ENT INTEGER, ZNAME TEXT);
            INSERT INTO ZENTITIES VALUES (2, 'AlbumCollection'), (5, 'SmartCollection'), (7, 'ProjectCollection'), (8, 'VirtualFolderCollection');

            CREATE TABLE ZPATHLOCATION (Z_PK INTEGER PRIMARY KEY, ZWINROOT TEXT, ZMACROOT TEXT, ZRELATIVEPATH TEXT, ZISRELATIVE INTEGER);
            INSERT INTO ZPATHLOCATION VALUES (1, 'X:/Photos', NULL, '2025/Shoot', 0);

            CREATE TABLE ZIMAGE (Z_PK INTEGER PRIMARY KEY, ZIMAGELOCATION INTEGER, ZIMAGEFILENAME TEXT, ZISINSIDECATALOG INTEGER, ZISTRASHED INTEGER);
            INSERT INTO ZIMAGE VALUES (10, 1, 'A1.ARW', 0, 0);
            INSERT INTO ZIMAGE VALUES (11, 1, 'A2.JPG', 0, 0);
            INSERT INTO ZIMAGE VALUES (12, 1, 'TRASHED.ARW', 0, 1);

            CREATE TABLE ZVARIANT (Z_PK INTEGER PRIMARY KEY, ZIMAGE INTEGER, ZINDEX INTEGER, ZCOMBINEDSETTINGS INTEGER, ZADJUSTMENTLAYER INTEGER);
            INSERT INTO ZVARIANT VALUES (100, 10, 0, 200, NULL);
            INSERT INTO ZVARIANT VALUES (101, 11, 0, 201, NULL);

            CREATE TABLE ZVARIANTLAYER (Z_PK INTEGER PRIMARY KEY, ZMETADATA INTEGER);
            INSERT INTO ZVARIANTLAYER VALUES (200, 300), (201, 301);

            CREATE TABLE ZVARIANTMETADATA (Z_PK INTEGER PRIMARY KEY, ZBASIC_RATING INTEGER, ZCOLOR_TAG_INDEX INTEGER, ZBASIC_LABEL TEXT, ZCONTENT_KEYWORDS TEXT);
            INSERT INTO ZVARIANTMETADATA VALUES (300, 5, 4, NULL, 'Portfolio, Street');
            INSERT INTO ZVARIANTMETADATA VALUES (301, 3, 1, NULL, 'Portfolio');

            CREATE TABLE ZCOLLECTION (
                Z_PK INTEGER PRIMARY KEY, Z_ENT INTEGER, ZUUID TEXT, ZNAME TEXT, ZPARENT INTEGER,
                ZCOLLECTIONINDEX INTEGER, ZSMARTCRITERIA TEXT,
                ZLASTCAPTURESCOLLECTION INTEGER, ZLASTIMPORTSCOLLECTION INTEGER, ZTRASHCOLLECTION INTEGER, ZALLIMAGESCOLLECTION INTEGER
            );
            INSERT INTO ZCOLLECTION (Z_PK, Z_ENT, ZUUID, ZNAME, ZPARENT, ZCOLLECTIONINDEX) VALUES (1, 8, 'grp-1', 'Client Work', NULL, 0);
            INSERT INTO ZCOLLECTION (Z_PK, Z_ENT, ZUUID, ZNAME, ZPARENT, ZCOLLECTIONINDEX) VALUES (2, 2, 'alb-1', 'Hero Picks', 1, 1);
            INSERT INTO ZCOLLECTION (Z_PK, Z_ENT, ZUUID, ZNAME, ZPARENT, ZCOLLECTIONINDEX, ZSMARTCRITERIA) VALUES (
                3, 5, 'smt-1', '5-Star RAWs', 1, 2,
                '<MatchOperator Kind=\"AND\"><Condition Enabled=\"YES\"><Key>IB_I_BASIC_RATING</Key><Operator>5</Operator><Criterion>4</Criterion></Condition><Condition Enabled=\"YES\"><Key>IB_S_EXP_FORMAT</Key><Operator>8</Operator><Criterion>jpg</Criterion></Condition></MatchOperator>'
            );

            CREATE TABLE ZVARIANTINCOLLECTION (ZCOLLECTION INTEGER, ZVARIANT INTEGER);
            INSERT INTO ZVARIANTINCOLLECTION VALUES (2, 100);
            ",
        )
        .expect("seed c1");
    }

    let lib = Library::open_in_memory().expect("open lib");
    let vol = volume();
    let root = lib.add_root("/Volumes/NAS/Photos", &vol).expect("add root");
    let keys = lib
        .apply_listing(
            root.key,
            &vol.id,
            &[
                obs("2025/Shoot/A1.ARW", MediaKind::Raw, 40_000, Some(1.0)),
                obs("2025/Shoot/A2.JPG", MediaKind::Image, 5_000, Some(2.0)),
            ],
            &[],
        )
        .expect("list");
    let (k1, k2) = (keys[0], keys[1]);

    let insp = CaptureOneCatalogImporter::inspect(&c1_db, &lib).expect("inspect");
    assert_eq!(insp.total_images, 2);
    assert_eq!(insp.roots.len(), 1);
    assert_eq!(insp.roots[0].prefix, "X:/Photos");
    assert_eq!(insp.roots[0].suggested_local_path.as_deref(), Some("/Volumes/NAS/Photos"));
    assert_eq!(insp.smart_albums.len(), 1);

    let mut mappings = std::collections::HashMap::new();
    mappings.insert("X:/Photos".to_owned(), "/Volumes/NAS/Photos".to_owned());
    let preview = CaptureOneCatalogImporter::evaluate_mappings(&mappings, &c1_db, &lib).expect("preview");
    assert_eq!(preview.total_matched_images, 2);
    assert_eq!(preview.total_matched_album_members, 1);

    let opts = CaptureOneImportOptions::default();
    let report = CaptureOneCatalogImporter::perform_import(&c1_db, &mappings, &opts, &lib).expect("import");
    assert_eq!(report.matched_images, 2);
    assert_eq!(report.groups_created, 1);
    assert_eq!(report.albums_created, 1);
    assert_eq!(report.album_memberships_added, 1);
    assert_eq!(report.smart_albums_created, 1);
    assert_eq!(report.ratings_applied, 2);
    assert_eq!(report.keyword_links_added, 3);

    assert_eq!(lib.rating(k1).expect("r1").expect("some").stars, Some(5));
    assert_eq!(lib.rating(k1).expect("r1").expect("some").label.as_deref(), Some("Green"));
    assert_eq!(lib.rating(k2).expect("r2").expect("some").label.as_deref(), Some("Red"));
    assert_eq!(lib.user_tags(k1).expect("tags1"), vec!["Portfolio", "Street"]);

    // Imported smart album evaluates live against Mirume's library and finds only k1 (RAW, >=4 stars, !=jpg).
    let smart_counts = lib.smart_album_counts().expect("smart counts");
    let smt = &lib.smart_albums().expect("smts")[0];
    assert_eq!(smart_counts.get(&smt.key), Some(&1));

    // Re-importing is idempotent (updates rather than duplicating groups/albums/smart albums).
    let report2 = CaptureOneCatalogImporter::perform_import(&c1_db, &mappings, &opts, &lib).expect("reimport");
    assert_eq!(report2.groups_created, 0);
    assert_eq!(report2.groups_updated, 1);
    assert_eq!(report2.albums_created, 0);
    assert_eq!(report2.albums_updated, 1);
    assert_eq!(report2.smart_albums_created, 0);
    assert_eq!(report2.smart_albums_updated, 1);
}

#[test]
fn rich_grid_rows_virtual_copy_grid_rows_faceted_counts_smart_albums_and_grdb_timestamps() {
    use mirume_core::smart_album::{
        SmartAlbumField, SmartAlbumOperator, SmartAlbumPredicate, SmartAlbumRule, SmartAlbumValue,
    };

    let lib = Library::open_in_memory().expect("open");
    let vol = volume();
    let root = lib.add_root("/shoot", &vol).expect("root");
    // File 1 has LATER modification_date (500.0) but EARLIER EXIF capture_date (50.0).
    // File 2 has EARLIER modification_date (200.0) and LATER EXIF capture_date (300.0).
    // File 3 will be binned, File 4 will be marked missing.
    let keys = lib
        .apply_listing(
            root.key,
            &vol.id,
            &[
                obs("later_mod_earlier_exif.arw", MediaKind::Raw, 1000, Some(500.0)),
                obs("earlier_mod_later_exif.arw", MediaKind::Raw, 2000, Some(200.0)),
                obs("binned.arw", MediaKind::Raw, 3000, Some(600.0)),
                obs("missing.arw", MediaKind::Raw, 4000, Some(700.0)),
            ],
            &[],
        )
        .expect("list");
    let (k1, k2, k3, k4) = (keys[0], keys[1], keys[2], keys[3]);

    lib.write_metadata(&[
        (k1, FileMetadata { capture_date: Some(50.0), ..FileMetadata::default() }),
        (k2, FileMetadata { capture_date: Some(300.0), ..FileMetadata::default() }),
    ])
    .expect("meta");

    // Virtual copy on k1 with independent rating, label ("Pink"), rejection, edit, and bin toggles.
    let vc1 = lib
        .create_virtual_copy(k1, Some(br#"{"schema":1,"exposure":{"exposure":0.8}}"#), Some("vc-h1"))
        .expect("vc1");
    lib.set_virtual_copy_rating(&vc1.id, Some(4)).expect("vc rate");
    lib.set_virtual_copy_label(&vc1.id, Some("Pink")).expect("vc label");
    lib.set_virtual_copy_rejected(&vc1.id, true).expect("vc reject");
    lib.set_virtual_copy_binned(&vc1.id, true).expect("vc bin");

    let vc_rows = lib.virtual_copy_grid_rows().expect("vc grid rows");
    assert_eq!(vc_rows.len(), 1);
    assert_eq!(vc_rows[0].id, vc1.id);
    assert_eq!(vc_rows[0].file_key, k1);
    assert_eq!(vc_rows[0].number, 1);
    assert_eq!(vc_rows[0].capture_date, Some(50.0));
    assert_eq!(vc_rows[0].stars, Some(4));
    assert!(vc_rows[0].is_rejected);
    assert_eq!(vc_rows[0].label.as_deref(), Some("Pink"));
    assert!(vc_rows[0].has_edit);
    assert!(vc_rows[0].is_binned);

    lib.set_virtual_copy_binned(&vc1.id, false).expect("vc unbin");
    assert!(!lib.virtual_copy_grid_rows().expect("vc grid rows")[0].is_binned);

    // RichGridRow orders by COALESCE(m.capture_date, f.modification_date) ASC, f.key ASC, copy_number ASC!
    lib.set_binned(k3, true).expect("bin k3");
    lib.mark_missing(&[k4]).expect("missing k4");

    let rich = lib.rich_grid_rows().expect("rich grid");
    // Expected order: (k1, orig, 50.0), (k1, vc1, 50.0), (k2, orig, 300.0), (k3, orig, 600.0); k4 is missing so excluded.
    let order: Vec<(i64, Option<String>, i64)> = rich
        .iter()
        .map(|r| (r.key, r.copy_id.clone(), r.copy_number))
        .collect();
    assert_eq!(
        order,
        vec![
            (k1, None, 0),
            (k1, Some(vc1.id.clone()), 1),
            (k2, None, 0),
            (k3, None, 0),
        ]
    );
    assert_eq!(rich[0].capture_date, Some(50.0));
    assert_eq!(rich[2].capture_date, Some(300.0));

    // If k2's size changes without re-extracting metadata, stale capture_date must NOT join in rich_grid_rows.
    lib.apply_listing(
        root.key,
        &vol.id,
        &[],
        &[(k2, obs("earlier_mod_later_exif.arw", MediaKind::Raw, 9999, Some(200.0)))],
    )
    .expect("update k2 size");
    let rich_after_change = lib.rich_grid_rows().expect("rich after size change");
    let k2_row = rich_after_change.iter().find(|r| r.key == k2).expect("k2 row");
    assert_eq!(k2_row.capture_date, None, "stale metadata must not join");

    // Inflated Album & Tag counts fix: binned (k3) and missing (k4) excluded; source=0 tags included!
    let alb = lib.create_album("Selects", None).expect("album");
    for &fk in &[k1, k2, k3, k4] {
        lib.add_to_album(alb.key, fk).expect("add member");
    }
    assert_eq!(lib.albums().expect("albums")[0].member_count, 2, "must exclude binned & missing");

    lib.set_user_tag(k1, "UserTag", true).expect("user tag k1");
    lib.set_user_tag(k3, "UserTag", true).expect("user tag binned k3");
    lib.set_user_tag(k4, "UserTag", true).expect("user tag missing k4");
    lib.import_xmp_sidecar_metadata(&[crate::XmpIngestEntry {
        file_key: k2,
        stars: Some(5),
        is_rejected: false,
        label: Some("Pink".into()),
        keywords: vec!["XmpTag".into()],
    }])
    .expect("import xmp");

    let tag_counts = lib.all_user_tags().expect("all_user_tags");
    assert_eq!(
        tag_counts,
        vec![("UserTag".into(), 1), ("XmpTag".into(), 1)],
        "must include source=0 XmpTag and exclude binned/missing files"
    );
    let all_ft = lib.all_file_tags().expect("all_file_tags");
    assert_eq!(all_ft.get(&k2), Some(&vec!["XmpTag".to_owned()]));

    // Smart Album excludes binned (k3) & missing (k4), compiles Pink label, and preserves AlbumGroup parent_key!
    lib.set_label(k3, Some("Pink")).expect("pink on binned");
    lib.set_label(k4, Some("Pink")).expect("pink on missing");
    let pink_pred = SmartAlbumPredicate::all([SmartAlbumRule::new(
        SmartAlbumField::ColorLabel,
        SmartAlbumOperator::Equals,
        SmartAlbumValue::Text("pink".into()),
    )]);
    assert_eq!(lib.smart_album_file_keys(&pink_pred).expect("pink keys"), vec![k2]);

    let grp = lib.create_album_group("Editorial", None).expect("group");
    let sa = lib
        .create_smart_album("Pink Picks", &pink_pred, Some(grp.key))
        .expect("create sa");
    assert_eq!(lib.smart_album_parent_key(sa.key).expect("parent"), Some(grp.key));
    lib.update_smart_album_preserving_parent(sa.key, "Pink Selects", &pink_pred)
        .expect("update preserving parent");
    let updated_sa = &lib.smart_albums().expect("list sa")[0];
    assert_eq!(updated_sa.name, "Pink Selects");
    assert_eq!(updated_sa.parent_key, Some(grp.key), "AlbumGroup parent_key must survive edit");

    // Immich fast file_key lookup sets.
    lib.upsert_immich_account(&ImmichAccountRecord {
        id: "acc".into(),
        server_url: "https://immich.local".into(),
        user_id: "u1".into(),
        display_name: "Marco".into(),
        is_admin: true,
        last_sync_at: Some(100.0),
        last_asset_updated_at: Some(100.0),
    })
    .expect("immich acc");
    let mk_asset = |aid: &str, fk: i64, trashed: bool| ImmichAssetRecord {
        asset_id: aid.into(),
        account_id: "acc".into(),
        owner_id: "u1".into(),
        library_id: None,
        original_path: format!("/orig/{aid}"),
        local_path: None,
        checksum: None,
        asset_type: "IMAGE".into(),
        is_trashed: trashed,
        is_favorite: false,
        rating: None,
        description: None,
        width: Some(100),
        height: Some(100),
        make: None,
        model: None,
        lens_model: None,
        date_time_original: None,
        time_zone: None,
        iso: None,
        f_number: None,
        exposure_time_s: None,
        focal_length_mm: None,
        duration_ms: None,
        file_created_at: 1.0,
        file_modified_at: 1.0,
        updated_at: 1.0,
        file_key: Some(fk),
        visibility: None,
    };
    lib.upsert_immich_assets(&[mk_asset("a1", k1, false), mk_asset("a2", k2, true)])
        .expect("immich assets");
    lib.upsert_immich_album(&ImmichAlbumRecord {
        id: "alb-1".into(),
        account_id: "acc".into(),
        name: "Trips".into(),
        owner_user_id: "u1".into(),
        owner_name: "Marco".into(),
        role: "owner".into(),
        is_shared: false,
        asset_count: 1,
        updated_at: 1.0,
        last_modified_asset_at: None,
    })
    .expect("immich alb");
    lib.set_immich_album_assets("alb-1", &["a1".into()]).expect("immich alb assets");
    assert_eq!(lib.immich_all_file_keys(), std::collections::HashSet::from([k1]));
    assert_eq!(lib.immich_album_file_keys("alb-1"), std::collections::HashSet::from([k1]));
    assert_eq!(lib.immich_trashed_file_keys(), std::collections::HashSet::from([k2]));

    // GRDB ISO-8601 TEXT timestamp in `file_tag.updated_at` parses cleanly during Team Sync publish.
    lib.join_team(&TeamMembership {
        team_id: "t-iso".into(),
        team_name: "Studio".into(),
        folder_path: "/shoot/.mirume-team".into(),
        device: mirume_core::team::TeamDeviceId::new("d-iso"),
        author: "Marco".into(),
        joined_at: 100.0,
    })
    .expect("join team");
    let tr_id = mirume_core::team::TeamRootId::new("r-iso");
    lib.update_team_roots(&[(tr_id.clone(), "Shoot".into(), None, None)]).expect("team root");
    lib.map_team_root(&tr_id, Some("/shoot"), TeamRootMappedBy::User).expect("map root");
    lib.write(|tx| {
        tx.execute(
            "UPDATE file_tag SET updated_at = '2026-06-15 14:30:00.500' WHERE file_key = ?1",
            [k1],
        )?;
        tx.execute("INSERT OR IGNORE INTO team_dirty_file (file_key) VALUES (?1)", [k1])?;
        Ok(())
    })
    .expect("write grdb text timestamp");
    lib.publish_team_changes().expect("publish with GRDB TEXT timestamp");
    let ops = lib.pending_team_operations(50).expect("ops");
    let tag_op = ops
        .iter()
        .map(|(_, op)| op)
        .find(|op| op.field == "tag:usertag")
        .expect("tag op");
    // 2026-06-15T14:30:00.500Z = 1781533800500 ms
    assert!(tag_op.stamp.wall_ms >= 1_781_533_800_500, "stamp={:?}", tag_op.stamp);
}

#[test]
fn remove_root_chunked_deletes_multi_batch_and_has_copy_snapshot_index() {
    let lib = Library::open_in_memory().unwrap();
    let r1 = lib.add_root("/shoot-a", &volume()).unwrap();
    let r2 = lib.add_root("/shoot-b", &volume()).unwrap();

    let files_a: Vec<_> = (0..12).map(|i| file(&format!("a_{i:02}.arw"), 100 + i as u64, 1.0)).collect();
    let files_b: Vec<_> = (0..3).map(|i| file(&format!("b_{i:02}.arw"), 200 + i as u64, 2.0)).collect();
    let keys_a = lib.apply_listing(r1.key, &r1.volume_id, &files_a, &[]).unwrap();
    let keys_b = lib.apply_listing(r2.key, &r2.volume_id, &files_b, &[]).unwrap();

    // Attach virtual copies + edit snapshots to verify ON DELETE CASCADE across chunks and the new partial index.
    let vc = lib.create_virtual_copy(keys_a[0], Some(b"{}"), Some("h-vc")).unwrap();
    lib.create_edit_snapshot(keys_a[0], Some(&vc.id), "v1", Some(b"{}")).unwrap();

    let has_index: bool = lib
        .read(|c| {
            let n: i64 = c.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'edit_snapshot_on_copy'",
                [],
                |r| r.get(0),
            )?;
            Ok(n == 1)
        })
        .unwrap();
    assert!(has_index, "rust.v5.perf_indexes must create edit_snapshot_on_copy");

    let mut progress_steps = Vec::new();
    let (removed, deleted_keys) = lib
        .remove_root_chunked(r1.key, 5, |done, total| progress_steps.push((done, total)))
        .unwrap();
    assert!(removed);
    assert_eq!(deleted_keys.len(), 12);
    assert!(progress_steps.len() >= 3, "expected multi-chunk progress: {progress_steps:?}");
    assert_eq!(progress_steps.last(), Some(&(12, 12)));

    assert_eq!(lib.roots().unwrap().len(), 1);
    assert_eq!(lib.roots().unwrap()[0].key, r2.key);
    assert_eq!(lib.grid_rows().unwrap().len(), keys_b.len());
    assert!(lib.all_virtual_copies().unwrap().is_empty());
}

#[test]
fn table_change_subscription_and_batch_mutations_and_smart_album_count() {
    let lib = Library::open_in_memory().unwrap();
    let rx = lib.subscribe_tables();
    let root = lib.add_root("/batch", &volume()).unwrap();
    let files: Vec<_> = (0..6).map(|i| file(&format!("p_{i}.jpg"), 50 + i as u64, 1.0)).collect();
    let keys = lib.apply_listing(root.key, &root.volume_id, &files, &[]).unwrap();
    let vc = lib.create_virtual_copy(keys[0], None, None).unwrap();

    // Drain initial notifications and confirm table-level feed saw `root` and `file`.
    let mut seen_tables = std::collections::BTreeSet::new();
    while let Ok(batch) = rx.try_recv() {
        seen_tables.extend(batch.tables.iter().cloned());
    }
    assert!(seen_tables.contains("root"));
    assert!(seen_tables.contains("file"));

    // Batch triage + edits + tags + album membership.
    lib.set_triage_batch(
        &[
            (keys[0], Some(5), false, Some("Green"), false),
            (keys[1], Some(4), false, None, true),
        ],
        &[(vc.id.as_str(), Some(3), true, Some("Red"), false)],
    )
    .unwrap();
    lib.set_file_edits_batch(
        &[(keys[0], Some((b"{}", "h0"))), (keys[1], None)],
        &[(vc.id.as_str(), Some((b"{}", "hvc")))],
    )
    .unwrap();
    lib.set_user_tag_batch(&[keys[0], keys[1]], "Keeper", true).unwrap();
    assert_eq!(lib.file_keys_with_tag("keeper").unwrap().len(), 2);
    lib.set_user_tag_batch(&[keys[0], keys[1]], "Keeper", false).unwrap();
    assert!(lib.all_user_tags().unwrap().is_empty(), "orphan tag should be cleaned up once");

    let alb = lib.create_album("Batch", None).unwrap();
    lib.add_to_album_batch(alb.key, &keys[0..3]).unwrap();
    assert_eq!(lib.all_album_memberships().unwrap()[&alb.key].len(), 3);
    lib.remove_from_album_batch(alb.key, &keys[1..2]).unwrap();
    assert_eq!(lib.all_album_memberships().unwrap()[&alb.key].len(), 2);

    // Batch metadata lookup and O(1)-materialization smart_album_match_count.
    lib.write_metadata(&[(
        keys[0],
        FileMetadata { camera_make: Some("Nikon".into()), camera_model: Some("Z8".into()), ..Default::default() },
    )])
    .unwrap();
    let meta = lib.metadata_batch(&keys).unwrap();
    assert_eq!(meta.len(), 1);
    assert_eq!(meta[&keys[0]].camera_model.as_deref(), Some("Z8"));

    let pred = mirume_core::smart_album::SmartAlbumPredicate::all([
        mirume_core::smart_album::SmartAlbumRule::new(
            mirume_core::smart_album::SmartAlbumField::Rating,
            mirume_core::smart_album::SmartAlbumOperator::GreaterThanOrEqual,
            mirume_core::smart_album::SmartAlbumValue::Int(4),
        ),
    ]);
    assert_eq!(lib.smart_album_match_count(&pred).unwrap(), 1); // keys[1] is binned so excluded

    // Chunked catalog-only file deletion.
    let deleted = lib.delete_files_chunked(&keys[2..6], 2).unwrap();
    assert_eq!(deleted, 4);
    assert_eq!(lib.grid_rows().unwrap().len(), 2);
}

#[test]
fn root_selection_narrows_a_root_until_cleared() {
    let (_dir, lib) = on_disk();
    let root = lib.add_root("/bla/blu", &volume()).unwrap();
    assert_eq!(lib.root_selection(root.key).unwrap(), None, "a new root reads its whole folder");

    assert_eq!(lib.add_root_selection(root.key, &["image1.jpg".into()]).unwrap(), 1);
    assert_eq!(lib.add_root_selection(root.key, &["image1.jpg".into(), "sub/x.jpg".into()]).unwrap(), 1);
    assert_eq!(lib.root_selection(root.key).unwrap(), Some(vec!["image1.jpg".to_owned(), "sub/x.jpg".to_owned()]));
    assert_eq!(lib.partial_roots().unwrap(), HashMap::from([(root.key, 2)]));

    assert!(lib.clear_root_selection(root.key).unwrap());
    assert_eq!(lib.root_selection(root.key).unwrap(), None);
    assert!(!lib.clear_root_selection(root.key).unwrap());

    lib.add_root_selection(root.key, &["image1.jpg".into()]).unwrap();
    assert!(lib.remove_root(root.key).unwrap());
    assert!(lib.partial_roots().unwrap().is_empty(), "removing a root removes its selection");
}

#[test]
fn a_partial_root_is_created_with_its_list_and_never_narrows_a_whole_one() {
    let (_dir, lib) = on_disk();
    let partial = lib.add_partial_root("/bla/blu", &volume(), &["image1.jpg".into()]).unwrap();
    assert_eq!(lib.root_selection(partial.key).unwrap(), Some(vec!["image1.jpg".to_owned()]));
    let again = lib.add_partial_root("/bla/blu", &volume(), &["image3.jpg".into()]).unwrap();
    assert_eq!(again.key, partial.key, "same folder, same root");
    assert_eq!(lib.root_selection(partial.key).unwrap().map(|v| v.len()), Some(2));

    let whole = lib.add_root("/photos", &volume()).unwrap();
    lib.add_partial_root("/photos", &volume(), &["x.jpg".into()]).unwrap();
    assert_eq!(lib.root_selection(whole.key).unwrap(), None, "a whole-folder root stays whole");
}

#[test]
fn v7_query_indexes_albums_group_by_and_smart_album_counts_parity() {
    use mirume_core::smart_album::{SmartAlbumField, SmartAlbumOperator, SmartAlbumPredicate, SmartAlbumRule, SmartAlbumValue};

    let lib = Library::open_in_memory().unwrap();

    // Verify all 3 rust.v7.query_indexes exist in sqlite_master.
    let expected_indexes = [
        "idx_file_size_present",
        "idx_file_tag_source_key",
        "idx_file_metadata_capture_date",
    ];
    for idx_name in expected_indexes {
        let exists: bool = lib
            .read(|c| {
                let n: i64 = c.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    [idx_name],
                    |r| r.get(0),
                )?;
                Ok(n == 1)
            })
            .unwrap();
        assert!(exists, "rust.v7.query_indexes must create index {idx_name}");
    }

    // Empty library smart album count returns 0 (never NULL error).
    let pred_5star = SmartAlbumPredicate::all([SmartAlbumRule::new(
        SmartAlbumField::Rating,
        SmartAlbumOperator::Equals,
        SmartAlbumValue::Int(5),
    )]);
    let pred_iso = SmartAlbumPredicate::all([SmartAlbumRule::new(
        SmartAlbumField::Iso,
        SmartAlbumOperator::GreaterThanOrEqual,
        SmartAlbumValue::Int(800),
    )]);
    let sa_stars = lib.create_smart_album("Five Stars", &pred_5star, None).unwrap();
    let sa_iso = lib.create_smart_album("High ISO", &pred_iso, None).unwrap();
    let empty_counts = lib.smart_album_counts().unwrap();
    assert_eq!(empty_counts.get(&sa_stars.key), Some(&0));
    assert_eq!(empty_counts.get(&sa_iso.key), Some(&0));

    // Populate roots, files, ratings, metadata, bin, missing, and albums.
    let root = lib.add_root("/shoot-v7", &volume()).unwrap();
    let keys = lib
        .apply_listing(
            root.key,
            &root.volume_id,
            &[
                file("a.arw", 1000, 10.0),
                file("b.arw", 1000, 20.0),
                file("c.jpg", 500, 30.0),
                file("d.jpg", 600, 40.0),
            ],
            &[],
        )
        .unwrap();
    lib.set_rating(keys[0], Some(5)).unwrap();
    lib.set_rating(keys[1], Some(5)).unwrap();
    lib.set_binned(keys[1], true).unwrap();
    lib.mark_missing(&[keys[2]]).unwrap();
    lib.write_metadata(&[(
        keys[0],
        FileMetadata { iso: Some(1600), capture_date: Some(1_700_000_000.0), ..Default::default() },
    )])
    .unwrap();

    // Albums: empty album, mixed album (present + binned + missing), and ordering by name COLLATE NOCASE.
    let alb_zeta = lib.create_album("zeta", None).unwrap();
    let alb_alpha = lib.create_album("Alpha", None).unwrap();
    let alb_empty = lib.create_album("middle", None).unwrap();
    lib.add_to_album_batch(alb_zeta.key, &keys).unwrap(); // keys[0] & keys[3] are present+unbinned -> 2
    lib.add_to_album(alb_alpha.key, keys[1]).unwrap(); // binned -> 0
    lib.add_to_album(alb_alpha.key, keys[2]).unwrap(); // missing -> 0

    let albums = lib.albums().unwrap();
    let summary: Vec<(&str, i64)> = albums.iter().map(|a| (a.name.as_str(), a.member_count)).collect();
    assert_eq!(summary, vec![("Alpha", 0), ("middle", 0), ("zeta", 2)]);
    assert_eq!(albums[1].key, alb_empty.key);

    // Multi-album single-pass smart_album_counts parity against smart_album_file_keys.
    let counts = lib.smart_album_counts().unwrap();
    assert_eq!(counts.get(&sa_stars.key), Some(&(lib.smart_album_file_keys(&pred_5star).unwrap().len() as i64)));
    assert_eq!(counts.get(&sa_iso.key), Some(&(lib.smart_album_file_keys(&pred_iso).unwrap().len() as i64)));
    assert_eq!(counts.get(&sa_stars.key), Some(&1)); // keys[1] is binned
    assert_eq!(counts.get(&sa_iso.key), Some(&1)); // keys[3] has NULL iso
}

#[test]
fn purge_trashed_files_removes_rows_prunes_empty_partial_roots_and_keeps_whole_roots() {
    let lib = Library::open_in_memory().unwrap();
    let vol = volume();

    // 1. Partial root with 1 file: purging that file removes the file, its root_selection, and the empty partial root.
    let partial_one = lib.add_partial_root("/photos/single", &vol, &["only.jpg".into()]).unwrap();
    let p1_keys = lib
        .apply_listing(partial_one.key, &vol.id, &[file("only.jpg", 100, 1.0)], &[])
        .unwrap();

    // 2. Partial root with 2 files: purging 1 removes only that file & its selection, keeping the root & sibling.
    let partial_two = lib
        .add_partial_root("/photos/pair", &vol, &["keep.jpg".into(), "drop.jpg".into()])
        .unwrap();
    let p2_keys = lib
        .apply_listing(
            partial_two.key,
            &vol.id,
            &[file("keep.jpg", 100, 1.0), file("drop.jpg", 200, 2.0)],
            &[],
        )
        .unwrap();

    // 3. Whole root with 1 file: purging that file removes the file row but keeps the whole root folder.
    let whole = lib.add_root("/photos/whole", &vol).unwrap();
    let w_keys = lib
        .apply_listing(whole.key, &vol.id, &[file("gone.jpg", 300, 3.0)], &[])
        .unwrap();

    let purged = lib.purge_trashed_files(&[p1_keys[0], p2_keys[1], w_keys[0]]).unwrap();
    assert_eq!(purged, 3);
    assert!(lib.missing_rows().unwrap().is_empty(), "purged files must not linger in Missing Files");

    let root_paths: Vec<String> = lib.roots().unwrap().into_iter().map(|r| r.path).collect();
    assert_eq!(root_paths, vec!["/photos/pair".to_owned(), "/photos/whole".to_owned()]);
    assert_eq!(lib.root_selection(partial_two.key).unwrap(), Some(vec!["keep.jpg".to_owned()]));
    assert_eq!(lib.root_selection(whole.key).unwrap(), None);
}

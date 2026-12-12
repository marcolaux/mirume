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

    // A Swift-era library.
    let swift = dir.path().join("own/swift.sqlite");
    Connection::open(&swift).unwrap().execute_batch("CREATE TABLE grdb_migrations (identifier TEXT NOT NULL PRIMARY KEY)").unwrap();
    assert!(matches!(Library::open(&swift, &gate), Err(DbError::SwiftLibrary)));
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
                 WHERE f.missing_since IS NULL ORDER BY f.modification_date, f.filename_lower, f.key",
            )?;
            Ok(st.query_map([], |r| r.get::<_, String>(3))?.collect::<std::result::Result<_, _>>()?)
        })
        .unwrap();
    assert!(plan.iter().any(|p| p.contains("rust_file_on_grid_order")), "{plan:?}");
    assert!(!plan.iter().any(|p| p.contains("TEMP B-TREE")), "no sort step: {plan:?}");
}

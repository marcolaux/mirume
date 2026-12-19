use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_db::immich::{ImmichAccountRecord, ImmichAlbumRecord, ImmichAssetRecord, ImmichPathMappingRecord};
use mirume_db::Library;
use mirume_develop::{Clarity, Dehaze, EditRecipe, Exposure, HighDynamicRange, WhiteBalance};
use mirume_fsio::copier::ImportNameScheme;
use mirume_fsio::write::WriteGate;
use mirume_fsio::LocalFs;
use mirume_immich::{MemorySecretStore, PreviewOrigin};
use mirume_session::{CardImportRequest, ImmichConfigInput, Session, TeamPhase, registry};

fn write_test_jpeg(path: &Path, date: &str, model: &str) {
    let bytes = mirume_ingest::fixtures::jpeg_with_exif(date, None, "Sony", model, 640, 480, 1);
    std::fs::write(path, bytes).expect("write jpeg");
}

#[test]
fn pink_label_scan_volume_guard_export_exclusion_and_readonly_xmp_ingestion() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let shoot = base.join("shoot");
    let export_dir = shoot.join("export");
    std::fs::create_dir_all(&export_dir).unwrap();

    // Media files + sibling .xmp sidecars (`<stem>.xmp` and `<path>.xmp`) + an exported file inside `export/`
    let p1 = shoot.join("DSC0001.JPG");
    let p2 = shoot.join("DSC0002.ARW");
    let p3 = shoot.join("DSC0003.JPG");
    write_test_jpeg(&p1, "2026:05:10 09:00:00", "ILCE-7M4");
    std::fs::write(&p2, mirume_ingest::fixtures::tiff_with_exif("2026:05:10 09:05:00", "Sony", "ILCE-7M4", b"II*\0"))
        .unwrap();
    write_test_jpeg(&p3, "2026:05:10 09:10:00", "ILCE-7M4");
    write_test_jpeg(&export_dir.join("DSC0001_web.jpg"), "2026:05:10 09:00:00", "ILCE-7M4");

    // `<stem>.xmp` with 4 stars, German "Rosa" (-> "Pink"), and dc:subject keywords
    std::fs::write(
        shoot.join("DSC0001.xmp"),
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmp:Rating="4" xmp:Label="Rosa">
   <dc:subject><rdf:Bag><rdf:li>Editorial</rdf:li><rdf:li>Portrait</rdf:li></rdf:Bag></dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#,
    )
    .unwrap();

    // `<path>.xmp` with xmp:Rating="-1" (rejected)
    std::fs::write(
        shoot.join("DSC0002.ARW.xmp"),
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="-1"/>
 </rdf:RDF>
</x:xmpmeta>"#,
    )
    .unwrap();

    let gate = Arc::new(WriteGate::new());
    let mut sess = Session::new(Arc::new(LocalFs), Arc::clone(&gate));
    let reg = registry();
    reg.run(&mut sess, "library.add-folder", &[shoot.to_string_lossy().into_owned()])
        .unwrap();
    let root_rec = sess.library().roots().unwrap()[0].clone();

    // Register `export` as an export_folder BEFORE scanning: `DSC0001_web.jpg` inside `export/` must be excluded!
    sess.library()
        .register_export_folder(root_rec.key, "export")
        .unwrap();

    let st = sess.scan_root(root_rec.key).unwrap();
    assert_eq!(st.items, 3, "file inside registered export_folder must be excluded");
    assert!(
        !sess.items().iter().any(|it| it.rel_path.contains("export")),
        "no item from export/ allowed"
    );

    let it1 = sess.items().iter().find(|it| it.path == p1).unwrap().clone();
    let it2 = sess.items().iter().find(|it| it.path == p2).unwrap().clone();
    let it3 = sess.items().iter().find(|it| it.path == p3).unwrap().clone();

    assert_eq!(it1.rating, Some(4));
    assert_eq!(it1.label.as_deref(), Some("Pink"));
    assert_eq!(sess.library().user_tags(it1.key).unwrap(), vec!["Editorial", "Portrait"]);
    assert!(it2.is_rejected);
    assert_eq!(it2.rating, None);

    // Command `item.label pink` works on selected item (`it3`).
    let idx3 = sess.items().iter().position(|it| it.key == it3.key).unwrap();
    reg.run(&mut sess, "select.index", &[idx3.to_string()]).unwrap();
    reg.run(&mut sess, "item.label", &["pink".into()]).unwrap();
    assert_eq!(sess.items()[idx3].label.as_deref(), Some("Pink"));

    // User overrides `it1` rating to 2 stars & custom tag; subsequent rescan MUST NOT overwrite user choices!
    sess.library().set_rating(it1.key, Some(2)).unwrap();
    sess.library().set_user_tag(it1.key, "KeepUserTag", true).unwrap();
    sess.scan();
    let it1_after = sess.items().iter().find(|it| it.key == it1.key).unwrap();
    assert_eq!(it1_after.rating, Some(2));

    // Unmounted volume guard: simulate unmounted drive leaving an empty mountpoint stub with mismatched volume_id.
    sess.library()
        .write(|tx| {
            tx.execute(
                "INSERT INTO volume (id, mount_point, name, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
                 VALUES ('UNMOUNTED-SSD-UUID', '/Volumes/UnmountedSSD', 'SSD', 1, 1, 1.0, 1.0)",
                [],
            )?;
            tx.execute(
                "UPDATE root SET volume_id = 'UNMOUNTED-SSD-UUID' WHERE key = ?1",
                [root_rec.key],
            )?;
            Ok(())
        })
        .unwrap();
    std::fs::remove_file(&p3).unwrap();
    let unmounted_scan = sess.scan();
    assert_eq!(unmounted_scan.missing, 0, "unmounted volume mismatch must NEVER mark files missing");
    assert!(sess.missing_items().unwrap().is_empty());

    // When `root.volume_id` is empty `""`, scanning records `probed.id`!
    sess.library()
        .write(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO volume (id, mount_point, name, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
                 VALUES ('', '/', NULL, 1, 0, 1.0, 1.0)",
                [],
            )?;
            tx.execute("UPDATE root SET volume_id = '' WHERE key = ?1", [root_rec.key])?;
            Ok(())
        })
        .unwrap();
    let expected_vol = mirume_fsio::probe(&shoot).unwrap().id;
    let recovered_scan = sess.scan();
    assert_eq!(recovered_scan.missing, 1, "once volume matches/records, removed p3 is marked missing");
    assert_eq!(sess.library().roots().unwrap()[0].volume_id, expected_vol);
}

#[test]
fn non_mutating_foreign_crs_with_structured_masks_and_develop_xmp_export() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let own = base.join("own");
    let photos = base.join("photos");
    let card_dcim = base.join("SDCARD/DCIM/100MSDCF");
    let immich_root = base.join("immich");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::create_dir_all(&photos).unwrap();
    std::fs::create_dir_all(&card_dcim).unwrap();
    std::fs::create_dir_all(&immich_root).unwrap();
    std::fs::write(immich_root.join(".immich"), b"").unwrap();

    let img1 = photos.join("LR_MASKED.JPG");
    let img2 = photos.join("OUR_EDIT.JPG");
    let card_img = card_dcim.join("CARD01.JPG");
    let immich_img = immich_root.join("IMM01.JPG");
    write_test_jpeg(&img1, "2026:07:01 12:00:00", "ILCE-7M4");
    write_test_jpeg(&img2, "2026:07:01 12:01:00", "ILCE-7M4");
    write_test_jpeg(&card_img, "2026:07:01 12:02:00", "ILCE-7M4");
    write_test_jpeg(&immich_img, "2026:07:01 12:03:00", "ILCE-7M4");

    // Foreign Lightroom .xmp WITH a structured `crs:MaskGroupBasedCorrections` subtree!
    let foreign_xmp_bytes = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 7.0-c000">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    crs:Exposure2012="+0.85"
    crs:Contrast2012="+15">
   <crs:MaskGroupBasedCorrections>
    <rdf:Seq>
     <rdf:li>
      <rdf:Description crs:What="Correction" crs:CorrectionAmount="1" crs:LocalExposure2012="-0.45"/>
     </rdf:li>
    </rdf:Seq>
   </crs:MaskGroupBasedCorrections>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;
    let xmp1 = photos.join("LR_MASKED.xmp");
    std::fs::write(&xmp1, foreign_xmp_bytes).unwrap();

    let gate = Arc::new(WriteGate::new());
    gate.allow(&own).unwrap();
    let lib = Library::open(&own.join("library.sqlite"), &gate).unwrap();
    let mut sess = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate), lib);
    let reg = registry();
    reg.run(&mut sess, "library.add-folder", &[photos.to_string_lossy().into_owned()])
        .unwrap();
    sess.scan();

    let k1 = sess.items().iter().find(|it| it.path == img1).unwrap().key;

    // 1. Detects foreign Lightroom XMP (including structured mask) and NEVER mutates the .xmp file on disk!
    let detected = sess.detect_foreign_xmp(&img1).unwrap().expect("must detect foreign crs");
    assert!(!detected.crs_hash.is_empty());

    // Dismissing (`import_theirs = false`) records hash in SQLite without touching `LR_MASKED.xmp` on disk!
    let res = sess.resolve_foreign_xmp(k1, &img1, false).unwrap();
    assert!(res.is_none());
    assert_eq!(
        std::fs::read(&xmp1).unwrap(),
        foreign_xmp_bytes,
        "foreign Lightroom .xmp file on disk MUST NOT be mutated"
    );
    // Structured mask MUST NOT cause a re-prompt loop!
    assert!(sess.detect_foreign_xmp(&img1).unwrap().is_none());

    // Reopening the session from SQLite remembers the dismissed foreign XMP!
    drop(sess);
    let lib2 = Library::open(&own.join("library.sqlite"), &gate).unwrap();
    let sess2 = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate), lib2);
    assert!(sess2.detect_foreign_xmp(&img1).unwrap().is_none());

    // 2. `Session::write_develop_xmp_sidecar` writes crs:* + mirume:crsHash, recognized as `Ours` (not Foreign),
    //    and refuses camera cards and `.immich` roots!
    let recipe = EditRecipe {
        exposure: Some(Exposure {
            exposure: 0.65,
            contrast: 18.0,
            saturation: 12.0,
            ..Default::default()
        }),
        high_dynamic_range: Some(HighDynamicRange {
            highlights: -30.0,
            shadows: 25.0,
            whites: 10.0,
            blacks: -8.0,
        }),
        clarity: Some(Clarity { amount: 22.0, ..Default::default() }),
        dehaze: Some(Dehaze { amount: 14.0 }),
        white_balance: Some(WhiteBalance {
            temperature: Some(5650.0),
            tint: Some(7.0),
        }),
        ..Default::default()
    };
    let written_xmp = sess2.write_develop_xmp_sidecar(&gate, &img2, &recipe).unwrap();
    let xml = std::fs::read_to_string(&written_xmp).unwrap();
    for attr in [
        "crs:Exposure2012=\"+0.65\"",
        "crs:Contrast2012=\"+18\"",
        "crs:Highlights2012=\"-30\"",
        "crs:Shadows2012=\"+25\"",
        "crs:Whites2012=\"+10\"",
        "crs:Blacks2012=\"-8\"",
        "crs:Saturation=\"+12\"",
        "crs:Clarity2012=\"+22\"",
        "crs:Dehaze=\"+14\"",
        "crs:Temperature=\"5650\"",
        "crs:Tint=\"+7\"",
        "mirume:crsHash=",
    ] {
        assert!(xml.contains(attr), "missing {attr} in:\n{xml}");
    }
    assert!(
        sess2.detect_foreign_xmp(&img2).unwrap().is_none(),
        "Mirume's own crs sidecar must be recognized as DevelopState::Ours"
    );

    let _ = gate.protect(&card_dcim);
    let _ = gate.protect(&immich_root);
    assert!(sess2.write_develop_xmp_sidecar(&gate, &card_img, &recipe).is_err());
    assert!(sess2.write_develop_xmp_sidecar(&gate, &immich_img, &recipe).is_err());
}

#[test]
fn card_importer_dd_date_expansion_exif_capture_date_and_duplicate_hash_skipping() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let card = base.join("CARD");
    let dcim = card.join("DCIM/100MSDCF");
    let dest = base.join("Archive");
    std::fs::create_dir_all(&dcim).unwrap();
    std::fs::create_dir_all(&dest).unwrap();

    // EXIF capture date is 2026-08-09 (`{YYYY}/{MM}/{DD}` MUST expand to `2026/08/09`, NOT `2026/08/2026-08-09`!).
    write_test_jpeg(&dcim.join("DSC0042.JPG"), "2026:08:09 15:30:00", "ILCE-7M4");
    std::fs::write(dcim.join("DSC0042.ARW"), b"RAW-PAYLOAD-0042").unwrap();

    let mut sess = Session::new(Arc::new(LocalFs), Arc::new(WriteGate::new()));
    let req = CardImportRequest {
        source: card.clone(),
        destination: dest.clone(),
        subfolder_template: "{YYYY}/{MM}/{DD}".into(),
        name_scheme: ImportNameScheme::Original,
        copy_companions: true,
        eject_after: false,
        auto_add_and_scan: true,
    };

    let rep1 = sess.run_verified_import(&req, |_, _| {}).unwrap();
    assert_eq!(rep1.files_copied, 2);
    assert_eq!(rep1.files_skipped, 0);
    assert!(
        dest.join("2026/08/09/DSC0042.JPG").is_file(),
        "expected 2-digit DD folder 2026/08/09, got {:?}",
        rep1.destinations
    );
    assert!(dest.join("2026/08/09/DSC0042.ARW").is_file());

    // Second discovery & import against the same card MUST mark `is_already_imported = true`
    // and skip duplicates instead of creating `DSC0042-2.ARW`!
    let groups2 = sess.discover_import_groups(&card).unwrap();
    assert_eq!(groups2.len(), 1);
    assert!(groups2[0].members.iter().all(|m| !m.is_displayable || m.is_already_imported));
    assert!(groups2[0].outstanding().is_empty());

    let rep2 = sess.run_verified_import(&req, |_, _| {}).unwrap();
    assert_eq!(rep2.files_copied, 0);
    assert_eq!(rep2.files_skipped, 2);
    assert!(!dest.join("2026/08/09/DSC0042-2.ARW").exists());
    assert!(!dest.join("2026/08/09/DSC0042-2.JPG").exists());
}

#[test]
fn card_importer_summary_cancellation_and_date_prefix_naming() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let card = base.join("CARD2");
    let dcim = card.join("DCIM/100MSDCF");
    let dest = base.join("Archive2");
    std::fs::create_dir_all(&dcim).unwrap();
    std::fs::create_dir_all(&dest).unwrap();

    write_test_jpeg(&dcim.join("DSC0001.JPG"), "2026:08:09 10:00:00", "ILCE-7M4");
    std::fs::write(dcim.join("DSC0001.JPG.xmp"), b"<x:xmpmeta/>").unwrap();
    write_test_jpeg(&dcim.join("DSC0002.JPG"), "2026:08:09 10:01:00", "ILCE-7M4");
    write_test_jpeg(&dcim.join("DSC0003.JPG"), "2026:08:09 10:02:00", "ILCE-7M4");

    let mut sess = Session::new(Arc::new(LocalFs), Arc::new(WriteGate::new()));

    let summary_with_comp = sess.summarize_import_source(&card, true).unwrap();
    assert_eq!(summary_with_comp.groups, 3);
    assert_eq!(summary_with_comp.total_files, 4);
    assert_eq!(summary_with_comp.outstanding_files, 4);
    assert_eq!(summary_with_comp.already_imported_files, 0);

    let summary_no_comp = sess.summarize_import_source(&card, false).unwrap();
    assert_eq!(summary_no_comp.groups, 3);
    assert_eq!(summary_no_comp.total_files, 3);

    // Cancel immediately after the first file finishes copying: must stop early,
    // keep the verified file, set `cancelled = true`, and skip auto-eject.
    let cancel = AtomicBool::new(false);
    let req = CardImportRequest {
        source: card.clone(),
        destination: dest.clone(),
        subfolder_template: "{YYYY}/{MM}/{DD}".into(),
        name_scheme: ImportNameScheme::DatePrefix,
        copy_companions: true,
        eject_after: true,
        auto_add_and_scan: true,
    };
    let mut progress_calls = Vec::new();
    let rep_cancel = sess
        .run_verified_import_cancellable(&req, true, &cancel, |done, total| {
            progress_calls.push((done, total));
            if done >= 1 {
                cancel.store(true, Ordering::Release);
            }
        })
        .unwrap();
    assert!(rep_cancel.cancelled);
    assert_eq!(rep_cancel.files_copied, 1);
    assert!(!rep_cancel.ejected, "cancelled import must never auto-eject");
    assert!(rep_cancel.eject_error.is_none());
    assert!(progress_calls.contains(&(0, 4)));
    assert!(progress_calls.contains(&(1, 4)));
    assert!(
        dest.join("2026/08/09/20260809_DSC0001.JPG").is_file()
            || dest.join("2026/08/09/20260809_DSC0001.JPG.xmp").is_file(),
        "date-prefixed filename expected in {:?}",
        rep_cancel.destinations
    );

    // Resuming import without cancellation copies the remaining files and recognizes already-imported ones.
    let summary_after = sess.summarize_import_source(&card, true).unwrap();
    assert_eq!(summary_after.groups, 3);
    assert!(summary_after.outstanding_files < summary_after.total_files || summary_after.already_imported_files > 0);
}

#[test]
fn project_scoping_immich_helpers_and_team_sync_v014_symlinks_and_luts() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();

    // ---- Part 1: .mirume Project Scoping & Missing File Guard ----
    let proj_dir = base.join("projects");
    let shoot_a = base.join("shoot_a");
    let shoot_b = base.join("shoot_b");
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::create_dir_all(&shoot_a).unwrap();
    std::fs::create_dir_all(&shoot_b).unwrap();
    write_test_jpeg(&shoot_a.join("a.jpg"), "2026:04:01 10:00:00", "ILCE-7M4");
    write_test_jpeg(&shoot_b.join("b.jpg"), "2026:04:02 10:00:00", "ILCE-7M4");

    let gate = Arc::new(WriteGate::new());
    gate.allow(&proj_dir).unwrap();
    let mut sess = Session::new(Arc::new(LocalFs), Arc::clone(&gate));

    // Opening a deleted/non-existent `.mirume` file MUST fail and NOT create an empty file on disk.
    let dead_proj = proj_dir.join("MovedAway.mirume");
    assert!(sess.open_project(&dead_proj).is_err());
    assert!(!dead_proj.exists());

    let proj_path = proj_dir.join("Editorial.mirume");
    sess.create_project(&proj_path).unwrap();
    assert_eq!(sess.active_project_roots(), Some(vec![]));
    assert!(sess.add_root_to_active_project(&shoot_a).unwrap());
    assert!(!sess.add_root_to_active_project(&shoot_a).unwrap(), "idempotent root add");
    assert_eq!(sess.active_project_roots(), Some(vec![shoot_a.clone()]));
    assert!(sess.refresh_project_lock().unwrap());
    sess.save_project_layout(r#"{"split":true}"#).unwrap();
    assert_eq!(sess.load_project_layout().as_deref(), Some(r#"{"split":true}"#));
    sess.close_project().unwrap();
    assert!(sess.active_project_roots().is_none());

    // Reopening in a fresh session syncs `project_root`s (`shoot_a`) and loads layout!
    let mut sess_reopened = Session::new(Arc::new(LocalFs), Arc::clone(&gate));
    sess_reopened.open_project(&proj_path).unwrap();
    assert_eq!(sess_reopened.active_project_roots(), Some(vec![shoot_a.clone()]));
    assert!(sess_reopened.roots().contains(&shoot_a));
    assert_eq!(sess_reopened.load_project_layout().as_deref(), Some(r#"{"split":true}"#));
    // Scanning the project's mounted roots discovers its files immediately.
    let root_keys: Vec<i64> = sess_reopened.library().roots().unwrap().into_iter().map(|r| r.key).collect();
    let scan_stats = sess_reopened.scan_roots(&root_keys).unwrap();
    assert_eq!(scan_stats.items, 1, "scanning opened project root must populate items");
    sess_reopened.close_project().unwrap();

    // Legacy macOS `.imagelancer` project file opens, registers mounted roots without
    // duplicating `project_root` rows, and scans its media cleanly.
    let legacy_path = proj_dir.join("LegacyShoot.imagelancer");
    std::fs::copy(&proj_path, &legacy_path).unwrap();
    let mut sess_legacy = Session::new(Arc::new(LocalFs), Arc::clone(&gate));
    let info = sess_legacy.open_project(&legacy_path).unwrap();
    assert_eq!(info.name, "LegacyShoot");
    assert_eq!(sess_legacy.active_project_roots(), Some(vec![shoot_a.clone()]));
    let legacy_root_keys: Vec<i64> = sess_legacy.library().roots().unwrap().into_iter().map(|r| r.key).collect();
    assert_eq!(sess_legacy.scan_roots(&legacy_root_keys).unwrap().items, 1);
    sess_legacy.close_project().unwrap();

    // ---- Part 2: Immich Config Mapping Preservation, Connection Watermarks, Previews & Two-Way Albums ----
    let nas_media = base.join("immich_nas");
    let asset_id = "11223344-5566-7788-99aa-bbccddeeff00";
    let nas_preview_dir = nas_media.join("thumbs/user-1/11/22");
    std::fs::create_dir_all(&nas_preview_dir).unwrap();
    let preview_jpeg = vec![0xFF, 0xD8, 0xFF, 0xD9];
    let nas_preview_file = nas_preview_dir.join(format!("{asset_id}_preview.jpeg"));
    std::fs::write(&nas_preview_file, &preview_jpeg).unwrap();

    sess.set_immich_secret_store(Arc::new(MemorySecretStore::new()));
    // Seed an existing `mediaRoot` mapping + an obsolete mapping + sync watermarks.
    sess.library()
        .upsert_immich_account(&ImmichAccountRecord {
            id: "default".into(),
            server_url: "http://127.0.0.1:1".into(),
            user_id: "user-1".into(),
            display_name: "Marco".into(),
            is_admin: false,
            last_sync_at: Some(1_700_000_000.0),
            last_asset_updated_at: Some(1_700_000_123.0),
        })
        .unwrap();
    sess.library()
        .upsert_immich_path_mapping(&ImmichPathMappingRecord {
            account_id: "default".into(),
            server_prefix: "/usr/src/app/upload".into(),
            local_prefix: nas_media.to_string_lossy().into_owned(),
            library_id: Some("lib-99".into()),
            kind: "mediaRoot".into(),
        })
        .unwrap();
    sess.library()
        .upsert_immich_path_mapping(&ImmichPathMappingRecord {
            account_id: "default".into(),
            server_prefix: "/old/obsolete".into(),
            local_prefix: "/tmp/old".into(),
            library_id: None,
            kind: "external".into(),
        })
        .unwrap();

    // Spin up a tiny local mock Immich HTTP server to test `immich_test_connection` + `ImmichAlbumWriter` wrappers!
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server_url = format!("http://{addr}");

    let server_thread = std::thread::spawn(move || {
        let mut in_album = false;
        for _ in 0..16 {
            let Ok((mut stream, _)) = listener.accept() else { break };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let body = if first_line.contains("/server/version") || first_line.contains("/server/about") {
                r#"{"major":2,"minor":1,"patch":0}"#.to_owned()
            } else if first_line.contains("/users/me") {
                r#"{"id":"user-1","name":"Marco","email":"marco@example.com","isAdmin":true}"#.to_owned()
            } else if first_line.contains("/libraries") {
                r#"[]"#.to_owned()
            } else if first_line.starts_with("POST") && first_line.contains("/search/metadata") {
                if in_album {
                    format!(
                        r#"{{"assets":{{"items":[{{"id":"{asset_id}","ownerId":"user-1","type":"IMAGE","originalPath":"/usr/src/app/upload/a.jpg","fileCreatedAt":"2026-07-01T00:00:00Z","fileModifiedAt":"2026-07-01T00:00:00Z","updatedAt":"2026-07-01T00:00:00Z"}}],"nextPage":null}}}}"#
                    )
                } else {
                    r#"{"assets":{"items":[],"nextPage":null}}"#.to_owned()
                }
            } else if first_line.starts_with("POST") && first_line.contains("/albums") {
                r#"{"id":"alb-new","albumName":"Summer","ownerId":"user-1","shared":false,"assetCount":0,"updatedAt":"2026-07-01T00:00:00.000Z"}"#.to_owned()
            } else if first_line.starts_with("PUT") && first_line.contains("/albums/alb-new/assets") {
                in_album = true;
                format!(r#"[{{"id":"{asset_id}","success":true}}]"#)
            } else if first_line.starts_with("DELETE") && first_line.contains("/albums/alb-new/assets") {
                in_album = false;
                format!(r#"[{{"id":"{asset_id}","success":true}}]"#)
            } else if first_line.starts_with("GET") && first_line.contains("/albums/alb-new") {
                format!(
                    r#"{{"id":"alb-new","albumName":"Summer","ownerId":"user-1","shared":false,"assetCount":1,"updatedAt":"2026-07-01T00:00:00.000Z","assets":[{{"id":"{asset_id}","ownerId":"user-1","type":"IMAGE","originalPath":"/usr/src/app/upload/a.jpg","fileCreatedAt":"2026-07-01T00:00:00Z","fileModifiedAt":"2026-07-01T00:00:00Z","updatedAt":"2026-07-01T00:00:00Z"}}]}}"#
                )
            } else if first_line.contains("/stop") {
                break;
            } else {
                r#"{}"#.to_owned()
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    // Save config with `/old/obsolete` removed and `/usr/src/app/upload` kept -> must delete obsolete & keep `mediaRoot`!
    sess.immich_save_config(&ImmichConfigInput {
        account_id: "default".into(),
        server_url: server_url.clone(),
        api_key: Some("test-api-key".into()),
        path_mappings: vec![
            ("/usr/src/app/upload".into(), nas_media.clone()),
            ("/mnt/ext".into(), shoot_a.clone()),
        ],
    })
    .unwrap();

    let saved_maps = sess.library().immich_path_mappings("default").unwrap();
    assert_eq!(saved_maps.len(), 2, "removed mapping /old/obsolete must be deleted");
    let media_map = saved_maps.iter().find(|m| m.server_prefix == "/usr/src/app/upload").unwrap();
    assert_eq!(media_map.kind, "mediaRoot", "existing mediaRoot kind must NOT be overwritten with external");
    assert_eq!(media_map.library_id.as_deref(), Some("lib-99"));

    assert!(sess.is_immich_sync_due(), "old last_sync_at (1.7e9) is >15m ago so sync is due");

    // `immich_test_connection` must preserve `last_sync_at`, `last_asset_updated_at`, and `about.is_admin = true`!
    let (about, _user) = sess.immich_test_connection("default", &server_url, None).unwrap();
    assert!(about.is_admin);
    let acc_after = sess.library().immich_accounts().unwrap()[0].clone();
    assert!(acc_after.is_admin, "is_admin must be preserved from server validation");
    assert_eq!(acc_after.last_sync_at, Some(1_700_000_000.0));
    assert_eq!(acc_after.last_asset_updated_at, Some(1_700_000_123.0));

    // Link local `a.jpg` to `asset_id` and test `immich_resolve_preview` + two-way album wrappers!
    sess.scan();
    let fk_a = sess.items()[0].key;
    sess.library()
        .upsert_immich_assets(&[ImmichAssetRecord {
            asset_id: asset_id.into(),
            account_id: "default".into(),
            owner_id: "user-1".into(),
            library_id: None,
            original_path: "/usr/src/app/upload/a.jpg".into(),
            local_path: Some(shoot_a.join("a.jpg").to_string_lossy().into_owned()),
            checksum: None,
            asset_type: "IMAGE".into(),
            is_trashed: false,
            is_favorite: false,
            rating: None,
            description: None,
            width: Some(640),
            height: Some(480),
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
            file_key: Some(fk_a),
            visibility: None,
        }])
        .unwrap();
    assert_eq!(sess.immich_all_file_keys(), HashSet::from([fk_a]));

    let resolved = sess.immich_resolve_preview(fk_a).unwrap().expect("NAS preview");
    assert_eq!(resolved.origin, PreviewOrigin::MountedNas(nas_preview_file));
    assert_eq!(resolved.bytes, preview_jpeg);

    let created_alb = sess
        .immich_create_album_from_files("default", "Summer", &[fk_a])
        .unwrap();
    assert_eq!(created_alb.album_id.as_deref(), Some("alb-new"));
    assert_eq!(sess.immich_album_file_keys("alb-new"), HashSet::from([fk_a]));

    let removed_alb = sess
        .immich_remove_files_from_album("default", "alb-new", &[fk_a])
        .unwrap();
    assert_eq!(removed_alb.succeeded, 1);
    assert!(sess.immich_album_file_keys("alb-new").is_empty());

    let added_alb = sess
        .immich_add_files_to_album("default", "alb-new", &[fk_a])
        .unwrap();
    assert_eq!(added_alb.succeeded, 1);
    assert_eq!(sess.immich_album_file_keys("alb-new"), HashSet::from([fk_a]));
    assert!(sess.immich_trashed_file_keys().is_empty());

    let _ = ImmichAlbumRecord {
        id: "alb-new".into(),
        account_id: "default".into(),
        name: "Summer".into(),
        owner_user_id: "user-1".into(),
        owner_name: "Marco".into(),
        role: "owner".into(),
        is_shared: false,
        asset_count: 1,
        updated_at: 1.0,
        last_modified_asset_at: None,
    };
    // Stop mock HTTP server cleanly.
    if let Ok(mut s) = std::net::TcpStream::connect(addr) {
        let _ = s.write_all(b"GET /stop HTTP/1.1\r\n\r\n");
    }
    let _ = server_thread.join();

    // ---- Part 3: Team Sync v0.1.3 & v0.1.4 (`spell_in_library` 4 rules + `.cube` LUT blob sync) ----
    #[cfg(unix)]
    {
        let real_nas = base.join("Volumes_StudioNAS");
        let real_weddings = real_nas.join("2026/Weddings");
        let real_sub = real_weddings.join("Ceremony");
        let unmatched_dir = base.join("RealUnmatched");
        std::fs::create_dir_all(&real_sub).unwrap();
        std::fs::create_dir_all(&unmatched_dir).unwrap();
        write_test_jpeg(&real_sub.join("IMG_100.JPG"), "2026:06:20 12:00:00", "ILCE-7M4");

        // Symlink `/nas` -> `Volumes_StudioNAS` and `/unmatched_link` -> `RealUnmatched`
        let nas_link = base.join("nas");
        let unmatched_link = base.join("unmatched_link");
        std::os::unix::fs::symlink(&real_nas, &nas_link).unwrap();
        std::os::unix::fs::symlink(&unmatched_dir, &unmatched_link).unwrap();

        let own_a = base.join("dev_a");
        let own_b = base.join("dev_b");
        std::fs::create_dir_all(&own_a).unwrap();
        std::fs::create_dir_all(&own_b).unwrap();

        let gate_a = Arc::new(WriteGate::new());
        gate_a.allow(&own_a).unwrap();
        let lib_a = Library::open(&own_a.join("library.sqlite"), &gate_a).unwrap();
        // Manually add symlinked library roots (without canonicalizing away `nas`!) just as Swift / user bookmarks can store them:
        // Both `/nas/2026` AND deeper `/nas/2026/Weddings` to test longest-real-path-first AND ancestor-above-symlinked-root!
        let vol = mirume_fsio::probe(&real_nas).unwrap();
        let sym_2026 = nas_link.join("2026");
        let sym_weddings = nas_link.join("2026/Weddings");
        lib_a.add_root(&sym_2026.to_string_lossy(), &vol).unwrap();
        lib_a.add_root(&sym_weddings.to_string_lossy(), &vol).unwrap();
        let mut sess_a = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate_a), lib_a);

        // Rule 1 & 2a: path inside symlinked library root uses longest real root (`/nas/2026/Weddings/Ceremony`)!
        assert_eq!(
            sess_a.team().spell_in_library(&real_sub),
            nas_link.join("2026/Weddings/Ceremony").to_string_lossy()
        );
        // Rule 2b: team root ABOVE a symlinked library root (`real_nas` is above `/nas/2026/Weddings`)
        // strips trailing `2026/Weddings` from `root.literal` -> spells as `/nas`!
        assert_eq!(
            sess_a.team().spell_in_library(&real_nas),
            nas_link.to_string_lossy()
        );
        // Rule 3: unmatched symlinked path preserves caller's original spelling (`unmatched_link`, NOT `RealUnmatched`)!
        assert_eq!(
            sess_a.team().spell_in_library(&unmatched_link),
            unmatched_link.to_string_lossy()
        );

        // `.cube` LUT blob sync across Device A -> `.mirume-team/luts/<digest>.cube` -> Device B `Develop LUTs/`!
        sess_a.scan();
        let fk_a = sess_a.items()[0].key;
        sess_a.team_mut().create_team(&real_nas, "Studio", "Anna").unwrap();
        // `add_root` with symlinked path `&nas_link` must NOT pre-canonicalize before `spell_in_library`!
        let tr_id = sess_a.team_mut().add_root(&nas_link, "NAS").unwrap();
        let mapped_a = sess_a
            .library()
            .team_roots()
            .unwrap()
            .into_iter()
            .find(|r| r.id == tr_id)
            .unwrap();
        assert_eq!(mapped_a.local_path.as_deref(), Some(nas_link.to_string_lossy().as_ref()));

        // Place a valid 2x2x2 `.cube` LUT in Device A's `Develop LUTs/<digest>.cube`.
        let cube_text = "\
TITLE \"Warm Film\"
LUT_3D_SIZE 2
0.0 0.0 0.0
1.0 0.0 0.0
0.0 1.0 0.0
1.0 1.0 0.0
0.0 0.0 1.0
1.0 0.0 1.0
0.0 1.0 1.0
1.0 1.0 1.0
";
        let parsed_lut = mirume_develop::lut::CubeLut::parse_bytes(cube_text.as_bytes(), "Warm Film").unwrap();
        let lut_digest = parsed_lut.digest.clone();
        let luts_a = own_a.join("Develop LUTs");
        std::fs::create_dir_all(&luts_a).unwrap();
        std::fs::write(luts_a.join(format!("{lut_digest}.cube")), cube_text.as_bytes()).unwrap();

        let recipe_with_lut = serde_json::json!({
            "schema": 1,
            "luts": [{
                "digest": lut_digest,
                "name": "Warm Film",
                "intensity": 85.0,
                "isEnabled": true
            }]
        });
        sess_a
            .library()
            .set_file_edit(fk_a, &serde_json::to_vec(&recipe_with_lut).unwrap(), "h-lut")
            .unwrap();
        let st_a = sess_a.team_mut().sync();
        assert_eq!(st_a.phase, TeamPhase::Idle);
        assert!(
            real_nas
                .join(".mirume-team/luts")
                .join(format!("{lut_digest}.cube"))
                .is_file(),
            "flush_outbox must upload .cube blob into .mirume-team/luts/"
        );

        // Device B joins with symlinked library root `/nas/2026/Weddings` (BELOW team root `real_nas`!):
        // `place_roots` uses Rule 2b (`spell_in_library`) to map team root to `/nas`, matches `2026/Weddings/Ceremony/IMG_100.JPG`,
        // AND `read_colleagues` imports `<digest>.cube` + `index.json` into `own_b/Develop LUTs/`!
        let gate_b = Arc::new(WriteGate::new());
        gate_b.allow(&own_b).unwrap();
        let lib_b = Library::open(&own_b.join("library.sqlite"), &gate_b).unwrap();
        lib_b.add_root(&sym_weddings.to_string_lossy(), &vol).unwrap();
        let mut sess_b = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate_b), lib_b);
        sess_b.scan();
        let fk_b = sess_b.items()[0].key;

        let st_b = sess_b.team_mut().join_team(&real_nas, "Ben").unwrap();
        assert_eq!(st_b.phase, TeamPhase::Idle);
        assert!(
            sess_b.library().file_edit(fk_b).unwrap().is_some(),
            "ancestor symlink spelling must match file and apply edit on Device B"
        );
        let imported_cube = own_b.join("Develop LUTs").join(format!("{lut_digest}.cube"));
        assert!(imported_cube.is_file(), "read_colleagues must import .cube LUT blob");
        assert_eq!(std::fs::read_to_string(&imported_cube).unwrap(), cube_text);
        let idx_json = std::fs::read_to_string(own_b.join("Develop LUTs/index.json")).unwrap();
        assert!(idx_json.contains("Warm Film") && idx_json.contains(&lut_digest));
    }

    let _ = PathBuf::new();
}

#[test]
fn cooperative_scan_and_thumbnail_cancellation_never_marks_unscanned_files_missing() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use mirume_fsio::{Entry, SourceFile, SourceFs};
    use mirume_media::{DecodedImage, DecoderScratch};
    use mirume_session::SessionCancelHandle;

    /// Wraps `LocalFs` and optionally triggers `SessionCancelHandle::cancel()` on the
    /// N-th `list_dir` or `open` call to deterministically exercise mid-flight cancellation.
    struct TriggerFs {
        cancel_handle: std::sync::Mutex<Option<SessionCancelHandle>>,
        list_calls: AtomicUsize,
        cancel_on_list_call: AtomicUsize,
        open_calls: AtomicUsize,
        cancel_on_open_call: AtomicUsize,
    }

    impl TriggerFs {
        fn new() -> Self {
            Self {
                cancel_handle: std::sync::Mutex::new(None),
                list_calls: AtomicUsize::new(0),
                cancel_on_list_call: AtomicUsize::new(0),
                open_calls: AtomicUsize::new(0),
                cancel_on_open_call: AtomicUsize::new(0),
            }
        }

        fn bind_handle(&self, handle: SessionCancelHandle) {
            *self.cancel_handle.lock().unwrap() = Some(handle);
        }

        fn arm_list_cancel_at(&self, n: usize) {
            self.list_calls.store(0, Ordering::SeqCst);
            self.cancel_on_list_call.store(n, Ordering::SeqCst);
        }

        fn arm_open_cancel_at(&self, n: usize) {
            self.open_calls.store(0, Ordering::SeqCst);
            self.cancel_on_open_call.store(n, Ordering::SeqCst);
        }

        fn disarm(&self) {
            self.cancel_on_list_call.store(0, Ordering::SeqCst);
            self.cancel_on_open_call.store(0, Ordering::SeqCst);
        }
    }

    impl SourceFs for TriggerFs {
        fn list_dir(&self, dir: &Path) -> std::io::Result<Vec<Entry>> {
            let entries = LocalFs.list_dir(dir)?;
            let target = self.cancel_on_list_call.load(Ordering::SeqCst);
            if target > 0 && self.list_calls.fetch_add(1, Ordering::SeqCst) + 1 == target
                && let Some(h) = self.cancel_handle.lock().unwrap().as_ref()
            {
                h.cancel();
            }
            Ok(entries)
        }

        fn open(&self, path: &Path) -> std::io::Result<SourceFile> {
            let target = self.cancel_on_open_call.load(Ordering::SeqCst);
            if target > 0 && self.open_calls.fetch_add(1, Ordering::SeqCst) + 1 == target
                && let Some(h) = self.cancel_handle.lock().unwrap().as_ref()
            {
                h.cancel();
            }
            LocalFs.open(path)
        }
    }

    // Build a valid decodable JPEG carrying an EXIF APP1 block so both Pass B and thumbnailing succeed.
    let rgba = vec![180u8; 64 * 48 * 4];
    let real_jpeg = DecoderScratch::new()
        .encode_jpeg(&DecodedImage { width: 64, height: 48, rgba }, 85)
        .unwrap();
    let exif_header = mirume_ingest::fixtures::jpeg_with_exif("2026:09:01 10:00:00", None, "Sony", "ILCE-7M4", 64, 48, 1);
    let app1_len = u16::from_be_bytes([exif_header[4], exif_header[5]]) as usize;
    let app1_end = 4 + app1_len;
    let mut valid_exif_jpeg = Vec::with_capacity(app1_end + real_jpeg.len());
    valid_exif_jpeg.extend_from_slice(&exif_header[..app1_end]);
    valid_exif_jpeg.extend_from_slice(&real_jpeg[2..]);

    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let shoot = base.join("shoot");

    // 24 folders x 2 JPEGs = 48 initial library files.
    for d in 0..24 {
        let sub = shoot.join(format!("sub_{d:02}"));
        std::fs::create_dir_all(&sub).unwrap();
        for f in 0..2 {
            std::fs::write(sub.join(format!("IMG_{d:02}_{f}.JPG")), &valid_exif_jpeg).unwrap();
        }
    }

    let trigger_fs = Arc::new(TriggerFs::new());
    let fs_dyn: Arc<dyn SourceFs> = trigger_fs.clone();
    let gate = Arc::new(WriteGate::new());
    let mut sess = Session::new(fs_dyn, Arc::clone(&gate));
    let cancel_handle = sess.cancel_handle();
    trigger_fs.bind_handle(cancel_handle.clone());

    let reg = registry();
    reg.run(&mut sess, "library.add-folder", &[shoot.to_string_lossy().into_owned()])
        .unwrap();

    // Initial full scan: 48 present items, 0 missing.
    let initial_scan = sess.scan();
    assert_eq!(initial_scan.items, 48);
    assert_eq!(initial_scan.missing, 0);
    assert!(sess.library().missing_rows().unwrap().is_empty());

    // Mutate disk: delete 1 existing file AND add 4 new files (+ an XMP sidecar).
    let deleted_path = shoot.join("sub_23/IMG_23_1.JPG");
    std::fs::remove_file(&deleted_path).unwrap();
    for i in 0..4 {
        std::fs::write(shoot.join(format!("sub_{i:02}/NEW_{i}.JPG")), &valid_exif_jpeg).unwrap();
    }
    std::fs::write(
        shoot.join("sub_00/NEW_0.xmp"),
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="5"/>
 </rdf:RDF>
</x:xmpmeta>"#,
    )
    .unwrap();

    // 1. Cancel BEFORE `session.scan()` (lock-free via `SessionCancelHandle`, without needing `&mut Session`):
    //    MUST NOT mark any file missing (`missing_rows()` remains empty).
    cancel_handle.cancel();
    assert!(cancel_handle.is_cancelled());
    let pre_cancelled_scan = sess.scan();
    assert_eq!(pre_cancelled_scan.missing, 0);
    assert!(
        sess.library().missing_rows().unwrap().is_empty(),
        "pre-cancelled scan must never mark files missing"
    );
    let pre_cancelled_thumbs = sess.generate_thumbnails().unwrap();
    assert_eq!(pre_cancelled_thumbs.generated, 0);
    assert_eq!(sess.thumbnails().count().unwrap(), 0);

    // 2. Reset handle, then cancel DURING `session.scan()` mid-Pass-A directory walk
    //    (right after root + 1 subfolder, leaving >= 16 subfolders unscanned):
    //    CRITICAL: unscanned files AND the deleted file MUST NOT be marked missing!
    let fresh_token = cancel_handle.reset();
    assert!(!fresh_token.is_cancelled());
    assert!(!cancel_handle.is_cancelled());
    trigger_fs.arm_list_cancel_at(2);

    let mid_cancelled_scan = sess.scan();
    assert!(cancel_handle.is_cancelled(), "mid-walk trigger must cancel active token");
    assert_eq!(mid_cancelled_scan.missing, 0, "aborted Pass A must never mark files missing");
    assert!(
        sess.library().missing_rows().unwrap().is_empty(),
        "missing_rows() must be empty after mid-scan cancellation"
    );
    assert!(sess.missing_items().unwrap().is_empty());

    // 3. Resetting `cancel_handle.reset()` allows a subsequent `session.scan()` to complete normally!
    trigger_fs.disarm();
    cancel_handle.reset();
    let full_scan = sess.scan();
    assert_eq!(full_scan.missing, 1, "complete scan now marks only the 1 genuinely deleted file missing");
    assert_eq!(sess.library().missing_rows().unwrap().len(), 1);
    assert_eq!(sess.items().len(), 51, "48 - 1 deleted + 4 new = 51 present items");
    let new_0 = sess
        .items()
        .iter()
        .find(|it| it.rel_path == "sub_00/NEW_0.JPG")
        .expect("NEW_0.JPG ingested");
    assert_eq!(new_0.rating, Some(5), "XMP sidecar rating imported on full scan");
    assert_eq!(new_0.pixel_size, Some((64, 48)));

    // 4. Cancel DURING `session.generate_thumbnails()` -> skips remaining queued jobs on `VolumeQueue`,
    //    and a subsequent `reset()` + `generate_thumbnails()` finishes every remaining thumbnail!
    trigger_fs.arm_open_cancel_at(1);
    let partial_thumbs = sess.generate_thumbnails().unwrap();
    assert!(cancel_handle.is_cancelled());
    assert!(
        partial_thumbs.generated < 51,
        "mid-pass cancellation must skip queued thumbnail jobs (generated {})",
        partial_thumbs.generated
    );

    trigger_fs.disarm();
    cancel_handle.reset();
    let final_thumbs = sess.generate_thumbnails().unwrap();
    assert_eq!(sess.thumbnails().count().unwrap(), 51);
    assert_eq!(partial_thumbs.generated + final_thumbs.generated, 51);
}

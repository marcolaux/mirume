use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_core::smart_album::{SmartAlbumField, SmartAlbumOperator, SmartAlbumPredicate, SmartAlbumRule, SmartAlbumValue};
use mirume_db::Library;
use mirume_develop::export_plan::{
    ExportBorder, ExportColorSpace, ExportLocation, ExportLocationBase, ExportMetadataPolicy, ExportPlanItem,
    ExportPreset, ExportRecipeFormat, ExportScale, ExportSource, OutputSharpening, ResampleKernel, TemplateValues,
};
use mirume_develop::look_match::{LookMatchTake, ReferenceLookStore};
use mirume_develop::lut::ExportLutOptions;
use mirume_develop::portrait::PortraitSliders;
use mirume_develop::{EditRecipe, Exposure, FacePart, NormalizedPoint, TileImage};
use mirume_fsio::copier::ImportNameScheme;
use mirume_fsio::trash::TrashBackend;
use mirume_fsio::volume::{Volume, VolumeEntry};
use mirume_fsio::write::WriteGate;
use mirume_fsio::LocalFs;
use mirume_immich::{MemorySecretStore, PublishCandidate, PublishConfig, PublishFormat};
use mirume_media::log_color::LogProfile;
use mirume_media::log_detect::LogDetectionOutcome;
use mirume_ml::Rgba8ImageView;
use mirume_session::{
    CardImportRequest, QueryScope, Session, SessionAiMaskKind, estimate_auto_wb, pick_white_balance_at, registry,
    sample_color_range_at,
};

struct TempTrashBackend {
    trash_dir: PathBuf,
    vol_id: String,
}

impl TrashBackend for TempTrashBackend {
    fn volume_id(&self, _path: &Path) -> Option<String> {
        Some(self.vol_id.clone())
    }

    fn trash_item(&self, path: &Path) -> io::Result<PathBuf> {
        let name = path.file_name().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let dest = self.trash_dir.join(format!("{}-{}", uuid::Uuid::new_v4().hyphenated(), name.to_string_lossy()));
        std::fs::rename(path, &dest)?;
        Ok(dest)
    }
}

fn write_test_jpeg(path: &Path, date: &str, model: &str) {
    let bytes = mirume_ingest::fixtures::jpeg_with_exif(date, None, "Sony", model, 600, 400, 1);
    std::fs::write(path, bytes).expect("write jpeg");
}

#[test]
fn project_document_lifecycle_smart_albums_groups_and_multi_scope() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let photos = root.join("photos");
    let proj_dir = root.join("projects");
    std::fs::create_dir_all(&photos).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();

    write_test_jpeg(&photos.join("a.jpg"), "2026:06:01 10:00:00", "ILCE-7M4");
    write_test_jpeg(&photos.join("b.jpg"), "2026:06:02 10:00:00", "X-T5");

    let gate = Arc::new(WriteGate::new());
    gate.allow(&proj_dir).unwrap();
    let mut sess = Session::new(Arc::new(LocalFs), Arc::clone(&gate));
    let reg = registry();
    reg.run(&mut sess, "library.add-folder", &[photos.to_string_lossy().into_owned()]).unwrap();
    sess.scan();
    assert_eq!(sess.items().len(), 2);

    // 1. ProjectDocument open / save_as / recent projects (strictly DELETE journal mode)
    let p1 = proj_dir.join("ClientShoot");
    let info1 = sess.create_project(&p1).unwrap();
    assert!(info1.path.ends_with("ClientShoot.mirume"));
    assert_eq!(sess.active_project().unwrap().journal_mode().unwrap().to_lowercase(), "delete");
    let p2 = proj_dir.join("ClientShoot_v2.mirume");
    let info2 = sess.save_project_as(&p2).unwrap();
    assert_eq!(info2.name, "ClientShoot_v2");
    assert_eq!(sess.recent_projects().len(), 2);
    assert_eq!(sess.recent_projects()[0], info2.path);
    sess.close_project().unwrap();

    // 2. Album Groups & Smart Albums via SmartAlbumSqlCompiler
    let k0 = sess.items()[0].key;
    let k1 = sess.items()[1].key;
    sess.rate_item(0, 5).unwrap();
    let grp = sess.create_album_group("Clients", None).unwrap();
    let album = sess.library().create_album("Selects", None).unwrap();
    sess.move_album_to_group(album.key, Some(grp.key)).unwrap();
    sess.library().add_to_album(album.key, k1).unwrap();

    let pred = SmartAlbumPredicate::all([SmartAlbumRule::new(
        SmartAlbumField::Rating,
        SmartAlbumOperator::GreaterThanOrEqual,
        SmartAlbumValue::Int(4),
    )]);
    let smart = sess.create_smart_album("4+ Stars", &pred, Some(grp.key)).unwrap();
    assert_eq!(sess.evaluate_smart_album(smart.key).unwrap(), vec![k0]);
    assert_eq!(sess.smart_album_counts().unwrap().get(&smart.key), Some(&1));

    // Multi-scope union: SmartAlbum (k0) U Album (k1) -> both items!
    let union = sess
        .items_matching_scopes(&[QueryScope::SmartAlbum(smart.key), QueryScope::Album(album.key)])
        .unwrap();
    assert_eq!(union.len(), 2);

    sess.delete_smart_album(smart.key).unwrap();
    sess.delete_album_group(grp.key).unwrap();
}

#[test]
fn camera_card_verified_import_relink_duplicates_and_trash_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let card = root.join("SDCARD");
    let dcim = card.join("DCIM/100MSDCF");
    let dest = root.join("Imported");
    let moved_dest = root.join("MovedArchive");
    let trash_dir = root.join("MockTrash");
    std::fs::create_dir_all(&dcim).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::create_dir_all(&moved_dest).unwrap();
    std::fs::create_dir_all(&trash_dir).unwrap();

    write_test_jpeg(&dcim.join("DSC0001.JPG"), "2026:08:10 12:00:00", "ILCE-7M4");
    std::fs::write(dcim.join("DSC0001.ARW"), b"RAW-BYTES-0001").unwrap();
    std::fs::write(dcim.join("DSC0001.xmp"), "<x:xmpmeta/>").unwrap();

    let mut sess = Session::new(Arc::new(LocalFs), Arc::new(WriteGate::new()));
    let vols = vec![VolumeEntry {
        volume: Volume { id: "CARD-1".into(), mount_point: card.clone(), is_local: true, fs_type: "exfat".into() },
        name: "SDCARD".into(),
        is_removable: true,
        is_ejectable: true,
    }];
    let cards = sess.detect_camera_cards_from_volumes(&vols);
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].name, "SDCARD");

    let report = sess
        .run_verified_import(
            &CardImportRequest {
                source: card.clone(),
                destination: dest.clone(),
                subfolder_template: "{YYYY}/{YYYY}-{MM}-{DD}".into(),
                name_scheme: ImportNameScheme::Original,
                copy_companions: true,
                eject_after: false,
                auto_add_and_scan: true,
            },
            |_, _| {},
        )
        .unwrap();
    assert_eq!(report.groups_discovered, 1);
    assert_eq!(report.files_copied, 3);
    assert!(sess.items().len() >= 2);

    // Duplicates: copy one imported JPEG to a second file in dest, rescan, detect duplicate group!
    let first_jpg = sess.items().iter().find(|it| it.path.extension().and_then(|e| e.to_str()) == Some("JPG")).unwrap().path.clone();
    let dup_jpg = first_jpg.with_file_name("DSC0001_copy.JPG");
    std::fs::copy(&first_jpg, &dup_jpg).unwrap();
    sess.scan();
    let dup_groups = sess.scan_duplicates().unwrap();
    assert_eq!(dup_groups.len(), 1);
    assert_eq!(dup_groups[0].files.len(), 2);

    // TrashGate + Put Back undo: trash the duplicate copy, verify it disappears & restores!
    let dup_key = dup_groups[0].files.iter().find(|f| f.path == dup_jpg).unwrap().file_key;
    let vol = mirume_fsio::probe(&dest).unwrap();
    let backend = TempTrashBackend { trash_dir: trash_dir.clone(), vol_id: vol.id };
    let trash_out = sess.move_items_to_trash(&[dup_key], Some(&backend)).unwrap();
    assert_eq!(trash_out.forgotten, vec![dup_key]);
    assert!(!dup_jpg.exists());
    assert!(sess.can_put_back_trash());
    assert_eq!(sess.missing_items().unwrap().len(), 1);

    let (restored, failed) = sess.put_back_last_trash().unwrap();
    assert_eq!(restored, 1);
    assert!(failed.is_empty());
    assert!(dup_jpg.exists());
    assert!(sess.missing_items().unwrap().is_empty());

    // RelinkEngine: move all imported files to `moved_dest`, rescan -> missing -> relink!
    let rel_sub = first_jpg.strip_prefix(&dest).unwrap().parent().unwrap().to_path_buf();
    std::fs::create_dir_all(moved_dest.join(&rel_sub)).unwrap();
    for entry in std::fs::read_dir(dest.join(&rel_sub)).unwrap() {
        let p = entry.unwrap().path();
        let target = moved_dest.join(&rel_sub).join(p.file_name().unwrap());
        std::fs::rename(&p, &target).unwrap();
    }
    sess.scan();
    assert!(!sess.missing_items().unwrap().is_empty());
    let relink_reports = sess.relink_all_missing_from_folder(&moved_dest).unwrap();
    assert!(!relink_reports.is_empty());
    assert!(sess.missing_items().unwrap().is_empty());
}

#[test]
fn foreign_xmp_crs_resolution_metadata_lru_and_log_detection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let photos = root.join("shoot");
    std::fs::create_dir_all(&photos).unwrap();

    let img_path = photos.join("IMG_0010.JPG");
    write_test_jpeg(&img_path, "2026:09:01 14:30:00", "ILCE-7M4");
    let xmp_path = photos.join("IMG_0010.xmp");
    std::fs::write(
        &xmp_path,
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    crs:Exposure2012="+1.25"
    crs:Contrast2012="+20"/>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
    )
    .unwrap();

    // Sony LOG sidecar
    let clip_path = photos.join("C0001.MP4");
    std::fs::write(
        &clip_path,
        mirume_ingest::fixtures::quicktime(1_700_000_000, 600, 600, 1920, 1080, b"avc1", true),
    )
    .unwrap();
    std::fs::write(
        photos.join("C0001M01.XML"),
        r#"<NonRealTimeMeta><AcquisitionRecord><Group name="CameraUnitMetadataSet"><Item name="CaptureGammaEquation" value="s-log3-cine"/></Group></AcquisitionRecord></NonRealTimeMeta>"#,
    )
    .unwrap();

    let mut sess = Session::new(Arc::new(LocalFs), Arc::new(WriteGate::new()));
    let reg = registry();
    reg.run(&mut sess, "library.add-folder", &[photos.to_string_lossy().into_owned()]).unwrap();
    sess.scan();

    let img_item = sess.items().iter().find(|i| i.path == img_path).unwrap().clone();
    // 1. MetadataReader 48-entry LRU
    let meta1 = sess.read_full_metadata(&img_item);
    assert!(!meta1.is_empty());
    assert_eq!(sess.metadata_reader().cached_len(), 1);
    let meta2 = sess.read_full_metadata(&img_item);
    assert_eq!(meta1, meta2);

    // 2. Foreign Lightroom crs: detection + resolution (Import Settings stamps mirume:crsHash)
    let foreign = sess.detect_foreign_xmp(&img_path).unwrap().expect("should detect foreign crs");
    assert!(!foreign.crs_hash.is_empty());
    let imported = sess.resolve_foreign_xmp(img_item.key, &img_path, true).unwrap().expect("imported recipe");
    assert!(imported.exposure.unwrap().exposure > 1.0);
    // After resolving, foreign banner clears because mirume:crsHash matches!
    assert!(sess.detect_foreign_xmp(&img_path).unwrap().is_none());

    // 3. Surgical XMP sync preserves crs: while writing rating & label & tags
    sess.library().set_label(img_item.key, Some("Green")).unwrap();
    sess.library().set_user_tag(img_item.key, "Hero", true).unwrap();
    sess.sync_item_xmp(img_item.key, &img_path, true).unwrap();
    let xmp_after = std::fs::read_to_string(&xmp_path).unwrap();
    assert!(xmp_after.contains("Green"));
    assert!(xmp_after.contains("Hero"));
    assert!(xmp_after.contains("Exposure2012"));

    // 4. 3-Tier LogDetector detects Sony S-Log3.Cine from M01.XML sidecar
    let det = sess.detect_log_profile(&clip_path, None);
    assert!(matches!(det, LogDetectionOutcome::Log(d) if d.profile == LogProfile::SonySLog3Cine), "got {det:?}");
}

#[test]
fn develop_solvers_portrait_ai_masks_look_match_luts_styles_and_multi_export() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let out_dir = root.join("exports");
    let look_dir = root.join("looks");
    let photos = root.join("photos");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::create_dir_all(&look_dir).unwrap();
    std::fs::create_dir_all(&photos).unwrap();
    write_test_jpeg(&photos.join("p.jpg"), "2026:10:01 10:00:00", "ILCE-7M4");

    let gate = Arc::new(WriteGate::new());
    gate.allow(&look_dir).unwrap();
    let mut sess = Session::new(Arc::new(LocalFs), Arc::clone(&gate));
    sess.use_mock_vision();
    sess.set_reference_look_store(ReferenceLookStore::with_gate(&look_dir, Arc::clone(&gate)));

    let reg = registry();
    reg.run(&mut sess, "library.add-folder", &[photos.to_string_lossy().into_owned()]).unwrap();
    sess.scan();
    let key = sess.items()[0].key;

    // 1. Bundled 20 spektrafilm LUTs
    assert_eq!(sess.film_luts().len(), 20);

    // 2. Solvers (Auto Light, Auto WB, Pick WB, Auto Straighten, Sample Color Range)
    let w = 64u32;
    let h = 64u32;
    let linear_rgba = vec![[0.18f32, 0.22, 0.28, 1.0]; (w * h) as usize];
    let auto_recipe = sess.solve_auto_light_for_pixels(&linear_rgba, w, h, &EditRecipe::default());
    assert!(auto_recipe.exposure.is_some());
    let wb = estimate_auto_wb(&linear_rgba, w, h, None);
    assert!(wb.temperature.is_some());
    let wb_pt = pick_white_balance_at(&linear_rgba, w, h, NormalizedPoint { x: 0.5, y: 0.5 }, None);
    assert!(wb_pt.temperature.is_some());
    let _straighten = sess.estimate_auto_straighten_for_pixels(&linear_rgba, w, h);
    let range = sample_color_range_at(&linear_rgba, w, h, NormalizedPoint { x: 0.5, y: 0.5 });
    assert!(range.width > 0.0);

    // 3. PortraitSliders <-> "Portrait · …" layer sync
    let sliders = PortraitSliders {
        skin_smoothing: 45.0,
        eye_brightness: 30.0,
        ..Default::default()
    };
    let synced = sess.sync_portrait_sliders(key, &sliders, None).unwrap();
    assert!(synced.mask_layers.as_ref().is_some_and(|l| !l.is_empty()));

    // 4. CachedVisionService mock: faces & AI masks (Subject, People, Select, Face)
    // Paint a warm skin-toned portrait center on a cool blue background so mock vision detects a face.
    let mut rgba8 = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let dx = x as f32 - 32.0;
            let dy = y as f32 - 32.0;
            if dx * dx + dy * dy <= 16.0 * 16.0 {
                rgba8[idx..idx + 4].copy_from_slice(&[215, 165, 130, 255]);
            } else {
                rgba8[idx..idx + 4].copy_from_slice(&[40, 80, 140, 255]);
            }
        }
    }
    let view = Rgba8ImageView::new(w, h, &rgba8).unwrap();
    let faces = sess.detect_faces_for_image("hash-1", 1, &view).unwrap();
    assert!(!faces.is_empty());
    let subj = sess.compute_ai_mask("hash-1", 1, &view, &SessionAiMaskKind::Subject).unwrap();
    assert_eq!((subj.width, subj.height), (w, h));
    let face_mask = sess.compute_ai_mask("hash-1", 1, &view, &SessionAiMaskKind::Face(FacePart::Skin)).unwrap();
    assert_eq!((face_mask.width, face_mask.height), (w, h));

    // 5. LookMatch 3 Takes + ReferenceLookStore persistence
    let profile = sess.extract_reference_look("ref-1", 1, &view);
    let takes = sess
        .predict_look_match_takes(&profile, "Ref", "tgt-1", 1, &view, &EditRecipe::default())
        .unwrap();
    assert_eq!(takes.len(), 3);
    assert!(takes.contains_key(&LookMatchTake::Subtle));
    assert!(takes.contains_key(&LookMatchTake::Balanced));
    assert!(takes.contains_key(&LookMatchTake::Bold));
    let saved = sess.save_reference_look("Cinema Ref", &profile, LookMatchTake::Balanced).unwrap();
    assert_eq!(sess.saved_reference_looks().len(), 1);
    sess.delete_reference_look(&saved.id).unwrap();
    assert!(sess.saved_reference_looks().is_empty());

    // 6. .mirumestyle export/import & .cube #LUMIXPHOTOSTYLE LUT export
    let graded = EditRecipe {
        exposure: Some(Exposure { exposure: 0.4, contrast: 15.0, ..Default::default() }),
        ..Default::default()
    };
    sess.set_recipe(key, graded).unwrap();
    let style_bytes = sess.current_recipe(key).canonical_json_bytes().unwrap();
    let style_rec = sess.library().create_edit_style("Warm Look", "style", &style_bytes).unwrap();
    let style_path = sess.export_style_file(&style_rec.id, &out_dir).unwrap();
    assert!(style_path.is_file());
    let imported_style = sess.import_style_file(&style_path).unwrap();
    assert_eq!(imported_style.name, "Warm Look");

    let cube_path = out_dir.join("lumix_look.cube");
    let (cube_bytes, _) = sess
        .export_cube_lut(
            key,
            &cube_path,
            &ExportLutOptions {
                size: 17,
                title: Some("Warm Look".into()),
                lumix_realtime_lut: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(cube_bytes > 0);
    let cube_text = std::fs::read_to_string(&cube_path).unwrap();
    assert!(cube_text.starts_with("#LUMIXPHOTOSTYLE"));

    // 7. Multi-Recipe ExportPlan through WriteGate
    let tiles = TileImage::from_rgba8_srgb(32, 24, &vec![128u8; 32 * 24 * 4]);
    let item = ExportPlanItem {
        source: ExportSource::LinearTiles { tiles, orientation: 1 },
        recipe: sess.current_recipe(key),
        source_path: None,
        source_exif_bytes: None,
        template_values: TemplateValues {
            filename: "DSC0001".into(),
            camera: Some("ILCE-7M4".into()),
            counter: 1,
            ..Default::default()
        },
    };
    let preset = ExportPreset {
        id: uuid::Uuid::new_v4(),
        name: "Web JPEG".into(),
        file_tag: "web".into(),
        format: ExportRecipeFormat::Jpeg { quality: 88 },
        color_space: ExportColorSpace::Srgb,
        scale: ExportScale::Original,
        never_enlarge: true,
        kernel: ResampleKernel::Lanczos3,
        sharpening: OutputSharpening::None,
        border: ExportBorder::default(),
        metadata: ExportMetadataPolicy::default(),
        location: ExportLocation { base: ExportLocationBase::ChosenWhenExporting, subfolder: String::new() },
        naming_template: "{filename}_{preset}".into(),
        built_in: None,
    };
    let plan_report = sess.execute_multi_recipe_export(vec![item], vec![preset], Some(&out_dir)).unwrap();
    assert_eq!(plan_report.outcomes.len(), 1);
    assert!(plan_report.outcomes[0].output_path.is_file());
}

#[test]
fn immich_config_secret_store_publish_edit_and_team_force_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let own = root.join("own");
    let edits_root = root.join("immich_edits");
    let photos = root.join("photos");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::create_dir_all(&edits_root).unwrap();
    std::fs::create_dir_all(&photos).unwrap();
    write_test_jpeg(&photos.join("a.jpg"), "2026:11:01 10:00:00", "ILCE-7M4");

    let gate = Arc::new(WriteGate::new());
    gate.allow(&own).unwrap();
    let lib = Library::open(&own.join("library.sqlite"), &gate).unwrap();
    let mut sess = Session::with_library(Arc::new(LocalFs), Arc::clone(&gate), lib);
    let secrets = Arc::new(MemorySecretStore::new());
    sess.set_immich_secret_store(secrets);

    let reg = registry();
    reg.run(&mut sess, "library.add-folder", &[photos.to_string_lossy().into_owned()]).unwrap();
    sess.scan();

    sess.immich_save_config(&mirume_session::ImmichConfigInput {
        account_id: "default".into(),
        server_url: "https://immich.example.com/".into(),
        api_key: Some("secret-key-123".into()),
        path_mappings: vec![("/mnt/photos".into(), photos.clone())],
    })
    .unwrap();
    assert!(sess.immich_has_saved_key("default"));
    let mapper = sess.immich_path_mapper("default").unwrap();
    assert_eq!(
        mapper.local_path_for_server_path("/mnt/photos/a.jpg").as_deref(),
        Some(photos.join("a.jpg").to_string_lossy().as_ref())
    );

    // Non-destructive __edit publish via WriteGate
    let tiles = TileImage::from_rgba8_srgb(16, 16, &vec![200u8; 16 * 16 * 4]);
    let recipe = EditRecipe {
        exposure: Some(Exposure { exposure: 0.5, ..Default::default() }),
        ..Default::default()
    };
    let recipe_hash = PublishCandidate::hash_recipe(&recipe);
    let candidate = PublishCandidate {
        file_id: "file-uuid-1".into(),
        copy_id: String::new(),
        copy_number: 0,
        root_path: photos.clone(),
        relative_path: "a.jpg".into(),
        original_immich_asset_id: None,
        recipe,
        recipe_hash,
    };
    let pub_out = sess
        .immich_publish_edit(
            "default",
            &candidate,
            &tiles,
            &PublishConfig {
                edits_root: edits_root.clone(),
                enabled: true,
                paused: false,
                format: PublishFormat::Jpeg,
                rest_seconds: 0.0,
                library_id: None,
            },
        )
        .unwrap();
    assert!(pub_out.render_path.is_file());
    assert!(pub_out.render_path.to_string_lossy().contains("__edit"));

    // TeamSync::force_read_again works cleanly even when not joined
    let st = sess.team_mut().force_read_again();
    assert_eq!(st.phase, mirume_session::TeamPhase::NotJoined);
    let _ = HashMap::<String, String>::new();
}

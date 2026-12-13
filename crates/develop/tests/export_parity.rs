//! End-to-end parity tests for Capture One–style Multi-Recipe `ExportPlan`
//! in `crates/develop/src/export_plan.rs` and `export.rs`.

use std::io::Cursor;

use image::ImageDecoder;
use img_parts::jpeg::Jpeg;
use img_parts::png::Png;
use img_parts::{Bytes, ImageEXIF, ImageICC};
use mirume_develop::export::ExportError;
use mirume_develop::export_plan::{
    BorderUnit, BuiltInExportPreset, ExportBorder, ExportColorSpace, ExportLocation, ExportLocationBase,
    ExportMetadataPolicy, ExportPlan, ExportPlanItem, ExportPreset, ExportPresetLibrary, ExportRecipeFormat,
    ExportScale, ExportSettingsStore, ExportSource, ExportTemplate, GroupCheckState, OutputSharpening, ResampleKernel,
    TemplateValues, exif_has_gps_tags,
};
use mirume_develop::{EditRecipe, Exposure, TileImage};
use mirume_fsio::write::{WriteError, WriteGate};
use mirume_raw::{CfaPattern, RawFrame, RawMeta};
use moxcms::ColorProfile;
use uuid::Uuid;

/// Builds a synthetic little-endian TIFF EXIF block containing:
/// - Make = "SONY"
/// - Model = "ILCE-7M4"
/// - Orientation = `orientation` (e.g. 6)
/// - Copyright = "Copyright 2026 Mirume"
/// - Exif SubIFD with ISO = 400
/// - GPS SubIFD (`0x8825`) with GPSLatitudeRef = "N" & GPSLongitudeRef = "E"
fn build_synthetic_exif_with_gps(orientation: u16) -> Vec<u8> {
    let mut out = Vec::new();
    // TIFF header: little-endian, magic 42, IFD0 at offset 8.
    out.extend_from_slice(b"II\x2A\0");
    out.extend_from_slice(&8u32.to_le_bytes());

    // 6 IFD0 entries: Make(0x010F), Model(0x0110), Orientation(0x0112), Copyright(0x8298), ExifIFD(0x8769), GPSIFD(0x8825)
    let make = b"SONY\0";
    let model = b"ILCE-7M4\0";
    let copyright = b"Copyright 2026 Mirume\0";

    let ifd0_count: u16 = 6;
    let ifd0_end = 8 + 2 + usize::from(ifd0_count) * 12 + 4;
    let make_off = ifd0_end as u32;
    let model_off = make_off + make.len() as u32 + (make.len() as u32 % 2);
    let copy_off = model_off + model.len() as u32 + (model.len() as u32 % 2);
    let exif_sub_off = copy_off + copyright.len() as u32 + (copyright.len() as u32 % 2);
    // Exif SubIFD has 1 entry (ISO 0x8827) -> 2 + 12 + 4 = 18 bytes.
    let gps_sub_off = exif_sub_off + 18;

    out.extend_from_slice(&ifd0_count.to_le_bytes());
    let push_entry = |buf: &mut Vec<u8>, tag: u16, typ: u16, count: u32, val: [u8; 4]| {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&typ.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&val);
    };

    push_entry(&mut out, 0x010F, 2, make.len() as u32, make_off.to_le_bytes());
    push_entry(&mut out, 0x0110, 2, model.len() as u32, model_off.to_le_bytes());
    let mut orient_val = [0u8; 4];
    orient_val[0..2].copy_from_slice(&orientation.to_le_bytes());
    push_entry(&mut out, 0x0112, 3, 1, orient_val);
    push_entry(&mut out, 0x8298, 2, copyright.len() as u32, copy_off.to_le_bytes());
    push_entry(&mut out, 0x8769, 4, 1, exif_sub_off.to_le_bytes());
    push_entry(&mut out, 0x8825, 4, 1, gps_sub_off.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

    // Strings (padded to even boundary).
    out.extend_from_slice(make);
    if out.len() % 2 == 1 {
        out.push(0);
    }
    out.extend_from_slice(model);
    if out.len() % 2 == 1 {
        out.push(0);
    }
    out.extend_from_slice(copyright);
    if out.len() % 2 == 1 {
        out.push(0);
    }

    assert_eq!(out.len(), exif_sub_off as usize);
    // Exif SubIFD: 1 entry (ISOSpeedRatings 0x8827 = 400).
    out.extend_from_slice(&1u16.to_le_bytes());
    let mut iso_val = [0u8; 4];
    iso_val[0..2].copy_from_slice(&400u16.to_le_bytes());
    push_entry(&mut out, 0x8827, 3, 1, iso_val);
    out.extend_from_slice(&0u32.to_le_bytes());

    assert_eq!(out.len(), gps_sub_off as usize);
    // GPS SubIFD: 2 entries (GPSLatitudeRef 0x0001 = "N\0", GPSLongitudeRef 0x0003 = "E\0").
    out.extend_from_slice(&2u16.to_le_bytes());
    push_entry(&mut out, 0x0001, 2, 2, [b'N', 0, 0, 0]);
    push_entry(&mut out, 0x0003, 2, 2, [b'E', 0, 0, 0]);
    out.extend_from_slice(&0u32.to_le_bytes());

    out
}

/// Builds a synthetic 24×16 LinearRgb RAW frame with a bright red top-left corner
/// and EXIF orientation `6` (90° CW -> becomes 16×24 with red at top-right!).
fn synthetic_oriented_raw_frame() -> RawFrame {
    let w = 24u32;
    let h = 16u32;
    let mut pixels = vec![0u16; (w * h * 3) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 3) as usize;
            if x < 6 && y < 6 {
                // Bright red marker in unrotated top-left (becomes top-right after 90° CW).
                pixels[idx] = 52000;
                pixels[idx + 1] = 4000;
                pixels[idx + 2] = 4000;
            } else {
                // Mid-grey neutral background.
                pixels[idx] = 20000;
                pixels[idx + 1] = 20000;
                pixels[idx + 2] = 20000;
            }
        }
    }
    RawFrame {
        meta: RawMeta {
            width: w,
            height: h,
            active_rect: [0, 0, w, h],
            cfa: CfaPattern::LinearRgb,
            black_level: [0.0; 4],
            white_level: [65535.0; 4],
            as_shot_wb: [1.0, 1.0, 1.0],
            cam_to_srgb: [
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            baseline_exposure_ev: 0.0,
            orientation: 6, // Rotate 90° CW
            make: "SONY".into(),
            model: "ILCE-7M4".into(),
            as_shot_kelvin: Some(5500.0),
            as_shot_tint: Some(0.0),
            dng_warp: None,
            dng_vignette: None,
        },
        pixels,
    }
}

#[test]
fn preset_library_groups_settings_store_and_naming_tokens() {
    let mut lib = ExportPresetLibrary::seeded();
    assert_eq!(lib.presets.len(), 6);
    assert_eq!(lib.checked_presets().len(), 1);

    let web_id = BuiltInExportPreset::JpegWeb2048.id();
    let tiff_id = BuiltInExportPreset::Tiff16Archival.id();
    let png_id = BuiltInExportPreset::Png16Lossless.id();
    let gid = lib.add_group("Client Delivery", vec![web_id, tiff_id, png_id]);

    assert_eq!(lib.check_state_of_group(gid), GroupCheckState::None);
    lib.toggle_group(gid);
    assert_eq!(lib.check_state_of_group(gid), GroupCheckState::All);
    assert_eq!(lib.checked_presets().len(), 4); // 1 default + 3 group members

    // JSON roundtrip via ExportSettingsStore.
    let json = ExportSettingsStore::to_json_pretty(&lib).expect("serialize");
    let reloaded = ExportSettingsStore::from_json(&json).expect("deserialize");
    assert_eq!(reloaded.presets.len(), 6);
    assert_eq!(reloaded.groups.len(), 1);
    assert_eq!(reloaded.checked, lib.checked);

    // Token expansion including `{seq:4}`, `{camera}`, `{rating}`, `{copy}`, `{preset}`.
    let vals = TemplateValues {
        filename: "DSC00042".into(),
        capture_date: Some((2026, 7, 4)),
        today: Some((2026, 12, 13)),
        camera: Some("ILCE-7M4".into()),
        rating: Some(5),
        counter: 7,
        preset: "web-2048".into(),
        copy_suffix: "_copy2".into(),
    };
    let name = ExportTemplate::expand_name(
        "{year}-{month}-{day}_{camera}_r{rating}_{seq:4}_{filename}{copy}_{preset}",
        &vals,
    );
    assert_eq!(name, "2026-07-04_ILCE-7M4_r5_0007_DSC00042_copy2_web-2048");

    // Path traversal rejected in subfolder template.
    assert!(ExportTemplate::expand_folder("../escape", &vals).is_err());
    assert!(ExportTemplate::expand_folder("/abs/path", &vals).is_err());
    assert_eq!(
        ExportTemplate::expand_folder("{preset}/{year}", &vals).expect("valid subfolder"),
        vec!["web-2048".to_owned(), "2026".to_owned()]
    );
}

#[test]
fn multi_recipe_batch_export_icc_profiles_gps_strip_borders_collisions_and_heic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out_root = dir.path().join("exports");
    std::fs::create_dir_all(&out_root).expect("mkdir exports");

    let gate = WriteGate::new();
    gate.allow(&out_root).expect("allow exports");

    // Pre-create an existing file to verify collision-safe `_1` / `_2` naming (never overwrites!).
    let jpeg_sub = out_root.join("jpeg-web");
    std::fs::create_dir_all(&jpeg_sub).expect("mkdir jpeg-web");
    std::fs::write(jpeg_sub.join("IMG_0001.jpg"), b"DO-NOT-OVERWRITE").expect("preexisting");

    let mut presets = vec![
        // 1. JPEG Web: linear downscale 32x24 -> 16x12, + 2px white border -> 20x16, StripGps, sRGB ICC
        ExportPreset {
            id: Uuid::new_v4(),
            name: "JPEG Web Framed".into(),
            file_tag: "jpeg-web".into(),
            format: ExportRecipeFormat::Jpeg { quality: 90 },
            color_space: ExportColorSpace::Srgb,
            scale: ExportScale::LongEdge(16),
            never_enlarge: true,
            kernel: ResampleKernel::Lanczos3,
            sharpening: OutputSharpening::Screen,
            border: ExportBorder {
                enabled: true,
                thickness_percent_or_px: 2.0,
                unit: BorderUnit::Pixels,
                color_srgb: [255, 255, 255],
            },
            metadata: ExportMetadataPolicy::StripGps,
            naming_template: "{filename}{copy}".into(),
            location: ExportLocation {
                base: ExportLocationBase::ChosenWhenExporting,
                subfolder: "{preset}".into(),
            },
            built_in: None,
        },
        // 2. PNG 16-bit Display P3 ICC + full EXIF (Orientation rewritten to 1)
        ExportPreset {
            id: Uuid::new_v4(),
            name: "PNG 16 P3".into(),
            file_tag: "png16-p3".into(),
            format: ExportRecipeFormat::Png16,
            color_space: ExportColorSpace::DisplayP3,
            scale: ExportScale::Original,
            never_enlarge: true,
            kernel: ResampleKernel::Lanczos3,
            sharpening: OutputSharpening::None,
            border: ExportBorder::default(),
            metadata: ExportMetadataPolicy::All,
            naming_template: "{filename}{copy}".into(),
            location: ExportLocation {
                base: ExportLocationBase::ChosenWhenExporting,
                subfolder: "{preset}".into(),
            },
            built_in: None,
        },
        // 3. TIFF 16-bit Adobe RGB 1998 ICC
        ExportPreset {
            id: Uuid::new_v4(),
            name: "TIFF 16 AdobeRGB".into(),
            file_tag: "tiff16-adobergb".into(),
            format: ExportRecipeFormat::Tiff16,
            color_space: ExportColorSpace::AdobeRgb1998,
            scale: ExportScale::Original,
            never_enlarge: true,
            kernel: ResampleKernel::Lanczos3,
            sharpening: OutputSharpening::MattePrint,
            border: ExportBorder::default(),
            metadata: ExportMetadataPolicy::CopyrightAndCameraOnly,
            naming_template: "{filename}{copy}".into(),
            location: ExportLocation {
                base: ExportLocationBase::ChosenWhenExporting,
                subfolder: "{preset}".into(),
            },
            built_in: None,
        },
    ];

    #[cfg(target_os = "macos")]
    {
        // 4, 5, 6. macOS HEIC 8-bit, HEIC 10-bit (Display P3), HEIC 10-bit HDR (Extended Range)
        presets.push(ExportPreset {
            id: Uuid::new_v4(),
            name: "HEIC 8-bit".into(),
            file_tag: "heic8".into(),
            format: ExportRecipeFormat::Heic8 { quality: 88 },
            color_space: ExportColorSpace::DisplayP3,
            scale: ExportScale::Original,
            never_enlarge: true,
            kernel: ResampleKernel::Lanczos3,
            sharpening: OutputSharpening::None,
            border: ExportBorder::default(),
            metadata: ExportMetadataPolicy::None,
            naming_template: "{filename}{copy}".into(),
            location: ExportLocation {
                base: ExportLocationBase::ChosenWhenExporting,
                subfolder: "{preset}".into(),
            },
            built_in: None,
        });
        presets.push(ExportPreset {
            id: Uuid::new_v4(),
            name: "HEIC 10-bit".into(),
            file_tag: "heic10".into(),
            format: ExportRecipeFormat::Heic10 { quality: 88 },
            color_space: ExportColorSpace::DisplayP3,
            scale: ExportScale::Original,
            never_enlarge: true,
            kernel: ResampleKernel::Lanczos3,
            sharpening: OutputSharpening::None,
            border: ExportBorder::default(),
            metadata: ExportMetadataPolicy::None,
            naming_template: "{filename}{copy}".into(),
            location: ExportLocation {
                base: ExportLocationBase::ChosenWhenExporting,
                subfolder: "{preset}".into(),
            },
            built_in: None,
        });
        presets.push(ExportPreset {
            id: Uuid::new_v4(),
            name: "HEIC 10-bit HDR".into(),
            file_tag: "heic10-hdr".into(),
            format: ExportRecipeFormat::Heic10Hdr { quality: 88 },
            color_space: ExportColorSpace::DisplayP3,
            scale: ExportScale::Original,
            never_enlarge: true,
            kernel: ResampleKernel::Lanczos3,
            sharpening: OutputSharpening::None,
            border: ExportBorder::default(),
            metadata: ExportMetadataPolicy::None,
            naming_template: "{filename}{copy}".into(),
            location: ExportLocation {
                base: ExportLocationBase::ChosenWhenExporting,
                subfolder: "{preset}".into(),
            },
            built_in: None,
        });
    }

    let exif_with_gps = build_synthetic_exif_with_gps(6);
    assert!(exif_has_gps_tags(&exif_with_gps), "fixture must contain GPS tags");

    // Source image includes HDR headroom highlights (`> 1.0`) for HEIC HDR test.
    let tiles = TileImage::filled(32, 24, [0.4, 0.25, 0.15, 1.0]);
    let mut hdr_tiles = tiles.clone();
    hdr_tiles.set_pixel(10, 10, [2.5, 2.0, 1.5, 1.0]);

    // Item 0 & Item 1 share filename `IMG_0001` (testing both disk collision `_1` and in-batch collision `_2`),
    // Item 2 is a virtual copy (`_copy2`).
    let items = vec![
        ExportPlanItem {
            source: ExportSource::LinearTiles { tiles: hdr_tiles.clone(), orientation: 1 },
            recipe: EditRecipe {
                exposure: Some(Exposure { exposure: 0.25, ..Default::default() }),
                ..Default::default()
            },
            source_path: None,
            source_exif_bytes: Some(exif_with_gps.clone()),
            template_values: TemplateValues {
                filename: "IMG_0001".into(),
                counter: 1,
                ..Default::default()
            },
        },
        ExportPlanItem {
            source: ExportSource::LinearTiles { tiles: tiles.clone(), orientation: 1 },
            recipe: EditRecipe::default(),
            source_path: None,
            source_exif_bytes: Some(exif_with_gps.clone()),
            template_values: TemplateValues {
                filename: "IMG_0001".into(),
                counter: 2,
                ..Default::default()
            },
        },
        ExportPlanItem {
            source: ExportSource::LinearTiles { tiles, orientation: 1 },
            recipe: EditRecipe::default(),
            source_path: None,
            source_exif_bytes: None,
            template_values: TemplateValues {
                filename: "IMG_0001".into(),
                copy_suffix: "_copy2".into(),
                counter: 3,
                ..Default::default()
            },
        },
    ];

    let plan = ExportPlan::build(items, presets.clone(), Some(&out_root)).expect("build plan");
    let report = plan.execute(&gate, None).expect("execute multi-recipe plan");
    assert_eq!(report.outcomes.len(), 3 * presets.len());

    // Pre-existing file was NEVER overwritten; item 0 got `_1`, item 1 got `_2`, item 2 got `_copy2`!
    assert_eq!(std::fs::read(jpeg_sub.join("IMG_0001.jpg")).expect("orig untouched"), b"DO-NOT-OVERWRITE");
    let jpeg1_path = jpeg_sub.join("IMG_0001_1.jpg");
    let jpeg2_path = jpeg_sub.join("IMG_0001_2.jpg");
    let jpeg_copy_path = jpeg_sub.join("IMG_0001_copy2.jpg");
    assert!(jpeg1_path.exists());
    assert!(jpeg2_path.exists());
    assert!(jpeg_copy_path.exists());

    // Verify JPEG 1: resized to 16x12 + 2px white border = 20x16, sRGB ICC embedded, GPS STRIPPED, Orientation = 1!
    let jpeg1_bytes = std::fs::read(&jpeg1_path).expect("read jpeg1");
    let decoded_jpeg = image::load_from_memory(&jpeg1_bytes).expect("decode jpeg").to_rgb8();
    assert_eq!(decoded_jpeg.dimensions(), (20, 16));
    // Top-left corner pixel is inside the 2px white border.
    let corner = decoded_jpeg.get_pixel(0, 0);
    assert!(corner[0] >= 250 && corner[1] >= 250 && corner[2] >= 250, "border must be crisp white, got {corner:?}");

    let jp = Jpeg::from_bytes(Bytes::from(jpeg1_bytes)).expect("parse jpeg parts");
    let jp_icc = jp.icc_profile().expect("JPEG must embed ICC profile");
    assert!(ColorProfile::new_from_slice(&jp_icc).is_ok(), "embedded JPEG ICC must parse via moxcms");
    let jp_exif = jp.exif().expect("JPEG must keep non-GPS EXIF");
    assert!(!exif_has_gps_tags(&jp_exif), "StripGps must strip GPS IFD");
    let parsed_jp_exif = exif::Reader::new().read_raw(jp_exif.to_vec()).expect("kamadak-exif parse");
    let orient = parsed_jp_exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY).expect("orientation");
    assert_eq!(orient.value.get_uint(0), Some(1), "exported EXIF orientation MUST be 1");
    let model = parsed_jp_exif.get_field(exif::Tag::Model, exif::In::PRIMARY).expect("model kept");
    assert!(model.display_value().to_string().contains("ILCE-7M4"));

    // Verify PNG 16-bit: Display P3 ICC profile embedded + full EXIF (GPS preserved under All, Orientation = 1).
    let png_path = out_root.join("png16-p3/IMG_0001.png");
    let png_bytes = std::fs::read(&png_path).expect("read png16");
    let pn = Png::from_bytes(Bytes::from(png_bytes.clone())).expect("parse png parts");
    let pn_icc = pn.icc_profile().expect("PNG16 must embed Display P3 ICC");
    let p3_profile = ColorProfile::new_from_slice(&pn_icc).expect("parse P3 ICC via moxcms");
    let ref_p3 = ExportColorSpace::DisplayP3.icc_profile_bytes().expect("ref p3");
    // Skip ICC header creation timestamp bytes 24..36 when comparing canonical profile bodies.
    assert_eq!(&pn_icc[36..], &ref_p3[36..]);
    let _ = p3_profile;
    let pn_exif = pn.exif().expect("PNG16 must carry EXIF under All");
    assert!(exif_has_gps_tags(&pn_exif), "All policy preserves GPS");

    // Verify TIFF 16-bit: Adobe RGB 1998 ICC profile embedded (tag 34675)!
    let tiff_path = out_root.join("tiff16-adobergb/IMG_0001.tif");
    let tiff_bytes = std::fs::read(&tiff_path).expect("read tiff16");
    let mut tiff_dec = image::codecs::tiff::TiffDecoder::new(Cursor::new(tiff_bytes)).expect("tiff decoder");
    let tiff_icc = tiff_dec
        .icc_profile()
        .expect("read tiff icc")
        .expect("TIFF16 must embed Adobe RGB ICC tag 34675");
    let ref_adobe = ExportColorSpace::AdobeRgb1998.icc_profile_bytes().expect("ref adobe rgb");
    assert_eq!(&tiff_icc[36..], &ref_adobe[36..]);
    assert!(ColorProfile::new_from_slice(&tiff_icc).is_ok());

    // Verify macOS HEIC 8-bit, 10-bit, and 10-bit HDR outputs exist and have valid ISO-BMFF `ftyp` boxes!
    #[cfg(target_os = "macos")]
    for tag in ["heic8", "heic10", "heic10-hdr"] {
        let heic_path = out_root.join(format!("{tag}/IMG_0001.heic"));
        let heic_bytes = std::fs::read(&heic_path).expect("read heic");
        assert!(heic_bytes.len() > 64, "{tag} must produce non-empty HEIC");
        assert_eq!(&heic_bytes[4..8], b"ftyp", "{tag} must have ISO-BMFF ftyp box");
    }
}

#[test]
fn raw_frame_full_res_16bit_oriented_upright_and_protected_root_refusal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let protected_src = dir.path().join("protected_raws");
    let out_dir = dir.path().join("safe_out");
    std::fs::create_dir_all(&protected_src).expect("mkdir src");
    std::fs::create_dir_all(&out_dir).expect("mkdir out");

    let gate = WriteGate::new();
    gate.protect(&protected_src).expect("protect source root");
    gate.allow(&out_dir).expect("allow safe_out");

    let frame = synthetic_oriented_raw_frame();
    let png16_preset = BuiltInExportPreset::Png16Lossless.preset();

    // 1. Protected root refusal: MUST fail before writing anything!
    let bad_item = ExportPlanItem {
        source: ExportSource::RawFile {
            path: protected_src.join("DSC0001.DNG"),
            frame: Some(frame.clone()),
            params: None,
        },
        recipe: EditRecipe::default(),
        source_path: Some(protected_src.join("DSC0001.DNG")),
        source_exif_bytes: None,
        template_values: TemplateValues { filename: "DSC0001".into(), counter: 1, ..Default::default() },
    };
    let bad_plan = ExportPlan::build(vec![bad_item], vec![png16_preset.clone()], Some(&protected_src)).expect("plan");
    let err = bad_plan.execute(&gate, None).expect_err("must refuse protected root");
    assert!(matches!(err, ExportError::Write(WriteError::Protected(_))));
    assert!(!protected_src.join("png-16bit").exists(), "must not create folders in protected root");

    // 2. Full-res 16-bit RAW export with Orientation = 6 (24x16 rotated 90° CW -> 16x24 upright!).
    let ok_item = ExportPlanItem {
        source: ExportSource::RawFile {
            path: protected_src.join("DSC0001.DNG"),
            frame: Some(frame),
            params: None,
        },
        recipe: EditRecipe::default(),
        source_path: Some(protected_src.join("DSC0001.DNG")),
        source_exif_bytes: None,
        template_values: TemplateValues { filename: "DSC0001".into(), counter: 1, ..Default::default() },
    };
    let ok_plan = ExportPlan::build(vec![ok_item], vec![png16_preset], Some(&out_dir)).expect("plan");
    let report = ok_plan.execute(&gate, None).expect("execute RAW export");
    assert_eq!(report.outcomes.len(), 1);
    let outcome = &report.outcomes[0];
    assert_eq!((outcome.width, outcome.height), (16, 24), "orientation 6 must swap 24x16 -> 16x24");

    // Verify 16-bit PNG pixels: red marker originally at top-left (0..6, 0..6) must now sit at top-right (10..16, 0..6)!
    let png_bytes = std::fs::read(&outcome.output_path).expect("read png");
    let img16 = image::load_from_memory(&png_bytes).expect("decode png16").to_rgb16();
    assert_eq!(img16.dimensions(), (16, 24));
    let top_right = img16.get_pixel(13, 2);
    let top_left = img16.get_pixel(2, 2);
    assert!(top_right[0] > top_right[1] + 10_000, "top-right must be red after 90° CW rotation, got {top_right:?}");
    assert!((i32::from(top_left[0]) - i32::from(top_left[1])).abs() < 2000, "top-left must be neutral grey, got {top_left:?}");
}

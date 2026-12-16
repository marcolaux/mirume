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
            profile_tone_curve: None,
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

/// Builds a synthetic DNG/RAW-like TIFF header carrying camera EXIF + GPS alongside
/// RAW strip/tile/SubIFD and DNG specification tags (`0x0111`, `0x0117`, `0x0142..=0x0145`,
/// `0x014A`, `0xC612`, `0xC621`, `0xC740`) plus a large fake strip payload.
fn build_synthetic_dng_tiff_with_raw_tags() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"II\x2A\0");
    out.extend_from_slice(&8u32.to_le_bytes());

    let make = b"NIKON CORPORATION\0";
    let model = b"NIKON Z 8\0";
    let fake_opcodes = vec![0xABu8; 4096];
    let fake_raw_strip = vec![0x55u8; 32_768];

    // 14 IFD0 tags (sorted ascending):
    // 0x010F Make, 0x0110 Model, 0x0111 StripOffsets, 0x0112 Orientation(6),
    // 0x0117 StripByteCounts, 0x0142 TileWidth, 0x0143 TileLength, 0x0144 TileOffsets,
    // 0x0145 TileByteCounts, 0x014A SubIFDs, 0x8769 ExifIFD, 0x8825 GPSIFD,
    // 0xC612 DNGVersion, 0xC740 OpcodeList1.
    let ifd0_count: u16 = 14;
    let ifd0_end = 8 + 2 + usize::from(ifd0_count) * 12 + 4;
    let make_off = ifd0_end as u32;
    let model_off = make_off + make.len() as u32;
    let opcodes_off = model_off + model.len() as u32;
    let exif_off = opcodes_off + fake_opcodes.len() as u32;
    let gps_off = exif_off + 18;
    let strip_off = gps_off + 30;

    out.extend_from_slice(&ifd0_count.to_le_bytes());
    let push = |b: &mut Vec<u8>, tag: u16, typ: u16, cnt: u32, val: [u8; 4]| {
        b.extend_from_slice(&tag.to_le_bytes());
        b.extend_from_slice(&typ.to_le_bytes());
        b.extend_from_slice(&cnt.to_le_bytes());
        b.extend_from_slice(&val);
    };

    push(&mut out, 0x010F, 2, make.len() as u32, make_off.to_le_bytes());
    push(&mut out, 0x0110, 2, model.len() as u32, model_off.to_le_bytes());
    push(&mut out, 0x0111, 4, 1, strip_off.to_le_bytes());
    push(&mut out, 0x0112, 3, 1, [6, 0, 0, 0]);
    push(&mut out, 0x0117, 4, 1, (fake_raw_strip.len() as u32).to_le_bytes());
    push(&mut out, 0x0142, 3, 1, [0, 1, 0, 0]);
    push(&mut out, 0x0143, 3, 1, [0, 1, 0, 0]);
    push(&mut out, 0x0144, 4, 1, strip_off.to_le_bytes());
    push(&mut out, 0x0145, 4, 1, (fake_raw_strip.len() as u32).to_le_bytes());
    push(&mut out, 0x014A, 4, 1, strip_off.to_le_bytes());
    push(&mut out, 0x8769, 4, 1, exif_off.to_le_bytes());
    push(&mut out, 0x8825, 4, 1, gps_off.to_le_bytes());
    push(&mut out, 0xC612, 1, 4, [1, 6, 0, 0]);
    push(&mut out, 0xC740, 7, fake_opcodes.len() as u32, opcodes_off.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    out.extend_from_slice(make);
    out.extend_from_slice(model);
    out.extend_from_slice(&fake_opcodes);
    assert_eq!(out.len(), exif_off as usize);

    // Exif SubIFD: ISO = 800
    out.extend_from_slice(&1u16.to_le_bytes());
    let iso_bytes = 800u16.to_le_bytes();
    push(&mut out, 0x8827, 3, 1, [iso_bytes[0], iso_bytes[1], 0, 0]);
    out.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(out.len(), gps_off as usize);

    // GPS SubIFD: N / E
    out.extend_from_slice(&2u16.to_le_bytes());
    push(&mut out, 0x0001, 2, 2, [b'N', 0, 0, 0]);
    push(&mut out, 0x0003, 2, 2, [b'E', 0, 0, 0]);
    out.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(out.len(), strip_off as usize);

    out.extend_from_slice(&fake_raw_strip);
    out
}

#[test]
fn export_plan_luts_external_masks_lazy_raw_cancellation_dng_strip_and_tiff_heic_exif() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use mirume_develop::export::{ExportDevelopContext, develop_upright_tiles_with_context};
    use mirume_develop::export_plan::extract_source_exif_bytes;
    use mirume_develop::lut::{CubeLut, ExportLutOptions, FilmLutRegistry, MemoryLutResolver, format_cube};
    use mirume_develop::masks::{ExternalMask, ExternalMaskProvider};
    use mirume_develop::{LutDomain, LutEntry, MaskComponent, MaskLayer, MaskShape, SwiftMask};

    // 1. DNG/RAW TIFF tag stripping in `extract_source_exif_bytes`:
    let dng_bytes = build_synthetic_dng_tiff_with_raw_tags();
    assert!(dng_bytes.len() > 36_000);
    let clean_exif = extract_source_exif_bytes(&dng_bytes).expect("extract sanitized DNG EXIF");
    assert!(
        clean_exif.len() < 1024,
        "sanitized DNG EXIF must strip multi-KB raw strips/opcodes, got {} bytes",
        clean_exif.len()
    );
    let parsed_dng = exif::Reader::new().read_raw(clean_exif.clone()).expect("valid TIFF EXIF");
    assert!(
        parsed_dng
            .get_field(exif::Tag::Model, exif::In::PRIMARY)
            .expect("model")
            .display_value()
            .to_string()
            .contains("Z 8")
    );
    assert!(parsed_dng.get_field(exif::Tag::StripOffsets, exif::In::PRIMARY).is_none(), "0x0111 StripOffsets must be stripped");
    assert!(parsed_dng.get_field(exif::Tag::StripByteCounts, exif::In::PRIMARY).is_none(), "0x0117 StripByteCounts must be stripped");
    assert!(parsed_dng.get_field(exif::Tag(exif::Context::Tiff, 0x0142), exif::In::PRIMARY).is_none(), "0x0142 TileWidth must be stripped");
    assert!(parsed_dng.get_field(exif::Tag(exif::Context::Tiff, 0x014A), exif::In::PRIMARY).is_none(), "0x014A SubIFDs must be stripped");
    assert!(parsed_dng.get_field(exif::Tag(exif::Context::Tiff, 0xC612), exif::In::PRIMARY).is_none(), "0xC612 DNGVersion must be stripped");
    assert!(parsed_dng.get_field(exif::Tag(exif::Context::Tiff, 0xC740), exif::In::PRIMARY).is_none(), "0xC740 OpcodeList1 must be stripped");
    assert!(exif_has_gps_tags(&clean_exif), "GPS must still be present before policy filtering");

    // 2. Bundled `spektrafilm` LUT + custom LUT + ExternalMask via `develop_upright_tiles_with_context` & `ExportPlan`:
    let reg = FilmLutRegistry::load_bundled().expect("bundled spektrafilm LUTs");
    let bundled_meta = &reg.entries()[0];
    let tiles = TileImage::filled(16, 16, [0.22, 0.25, 0.28, 1.0]);
    let bundled_recipe = EditRecipe {
        luts: Some(vec![LutEntry {
            name: bundled_meta.name.clone(),
            digest: bundled_meta.digest.clone(),
            intensity: 100.0,
            is_enabled: true,
            input_domain: LutDomain::DisplaySrgb,
        }]),
        ..Default::default()
    };
    let (plain_out, _) = mirume_develop::develop_upright_tiles(&tiles, 1, &EditRecipe::default(), None);
    let (bundled_out, _) = mirume_develop::develop_upright_tiles(&tiles, 1, &bundled_recipe, None);
    assert_ne!(
        plain_out.to_rgba8_srgb(),
        bundled_out.to_rgba8_srgb(),
        "develop_upright_tiles must resolve bundled spektrafilm LUTs out of the box"
    );

    // Custom LUT + right-half Subject ExternalMask in ExportPlan::execute_with_resolvers:
    let mut custom_data = Vec::with_capacity(8 * 8 * 8);
    for b in 0..8 {
        for g in 0..8 {
            for r in 0..8 {
                custom_data.push([
                    ((r as f32 / 7.0) * 1.35).min(1.0),
                    (g as f32 / 7.0) * 0.85,
                    (b as f32 / 7.0) * 0.65,
                    1.0,
                ]);
            }
        }
    }
    let tmp_cube = CubeLut {
        dimension: 8,
        data: custom_data,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
        digest: String::new(),
        title: "WarmExport8".into(),
        comments: Vec::new(),
    };
    let cube_txt = format_cube(&tmp_cube, &ExportLutOptions { size: 8, title: Some("WarmExport8".into()), ..Default::default() });
    let parsed_cube = Arc::new(CubeLut::parse_bytes(cube_txt.as_bytes(), "WarmExport8").expect("parse cube"));
    let mut mem_res = MemoryLutResolver::new();
    mem_res.insert(Arc::clone(&parsed_cube));
    let lut_res_arc: Arc<dyn mirume_develop::lut::LutResolver> = Arc::new(mem_res);

    let mut mask_r8 = vec![0u8; 16 * 24];
    for y in 0..24u32 {
        for x in 8..16u32 {
            mask_r8[(y * 16 + x) as usize] = 255;
        }
    }
    let ext_masks = Arc::new(ExternalMaskProvider {
        subject: Some(ExternalMask::new(16, 24, mask_r8)),
        ..Default::default()
    });

    let recipe_lut_mask = EditRecipe {
        luts: Some(vec![LutEntry {
            name: "WarmExport8".into(),
            digest: parsed_cube.digest.clone(),
            intensity: 100.0,
            is_enabled: true,
            input_domain: LutDomain::DisplaySrgb,
        }]),
        mask_layers: Some(vec![MaskLayer::new(
            "Right Subject Lift",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Subject)],
                feather: 0.0,
            },
            EditRecipe {
                exposure: Some(Exposure { exposure: 1.5, ..Default::default() }),
                ..Default::default()
            },
        )]),
        ..Default::default()
    };

    // Test direct `develop_upright_tiles_with_context`:
    let portrait_tiles = TileImage::filled(24, 16, [0.18, 0.18, 0.18, 1.0]);
    let dev_ctx = ExportDevelopContext::default()
        .with_lut_resolver(Some(Arc::clone(&lut_res_arc)))
        .with_external_masks(Some(Arc::clone(&ext_masks)));
    let (ctx_out, _) = develop_upright_tiles_with_context(&portrait_tiles, 6, &recipe_lut_mask, None, &dev_ctx);
    assert_eq!((ctx_out.width(), ctx_out.height()), (16, 24));
    assert!(
        ctx_out.get_pixel(12, 12)[0] > ctx_out.get_pixel(3, 12)[0] * 1.8,
        "Right-half Subject ExternalMask must brighten x=12 relative to x=3 on upright portrait"
    );

    // 3. LazyRaw + TIFF16 & HEIC10 EXIF/GPS metadata policies + cooperative cancellation:
    let dir = tempfile::tempdir().expect("tempdir");
    let out_dir = dir.path().join("exports");
    std::fs::create_dir_all(&out_dir).expect("mkdir");
    let gate = WriteGate::new();
    gate.allow(&out_dir).expect("allow");

    let lazy_calls = Arc::new(AtomicUsize::new(0));
    let lazy_calls_cl = Arc::clone(&lazy_calls);
    let lazy_item = ExportPlanItem {
        source: ExportSource::LazyRaw(Arc::new(move || {
            lazy_calls_cl.fetch_add(1, Ordering::SeqCst);
            Ok(synthetic_oriented_raw_frame())
        })),
        recipe: recipe_lut_mask.clone(),
        source_path: None,
        source_exif_bytes: Some(dng_bytes.clone()),
        template_values: TemplateValues { filename: "LAZY_RAW".into(), counter: 1, ..Default::default() },
    };

    let mut tiff_all = BuiltInExportPreset::Tiff16Archival.preset();
    tiff_all.file_tag = "tiff-all".into();
    tiff_all.metadata = ExportMetadataPolicy::All;

    let mut tiff_nogps = BuiltInExportPreset::Tiff16Archival.preset();
    tiff_nogps.id = Uuid::new_v4();
    tiff_nogps.file_tag = "tiff-nogps".into();
    tiff_nogps.metadata = ExportMetadataPolicy::StripGps;

    let mut presets = vec![tiff_all.clone(), tiff_nogps.clone()];
    #[cfg(target_os = "macos")]
    {
        let mut heic_all = BuiltInExportPreset::HeicShare10Bit.preset();
        heic_all.file_tag = "heic-all".into();
        heic_all.metadata = ExportMetadataPolicy::All;

        let mut heic_nogps = BuiltInExportPreset::HeicShare10Bit.preset();
        heic_nogps.id = Uuid::new_v4();
        heic_nogps.file_tag = "heic-nogps".into();
        heic_nogps.metadata = ExportMetadataPolicy::StripGps;

        presets.push(heic_all);
        presets.push(heic_nogps);
    }

    let plan = ExportPlan::build(vec![lazy_item], presets, Some(&out_dir)).expect("build lazy plan");
    assert_eq!(lazy_calls.load(Ordering::SeqCst), 0, "LazyRaw must not unpack during ExportPlan::build");

    let ext_for_cb = Arc::clone(&ext_masks);
    let report = plan
        .execute_with_resolvers(&gate, None, Some(Arc::clone(&lut_res_arc)), None, move |_, _| {
            Some(ExportDevelopContext::default().with_external_masks(Some(Arc::clone(&ext_for_cb))))
        })
        .expect("execute lazy plan");
    assert_eq!(lazy_calls.load(Ordering::SeqCst), 1, "LazyRaw must unpack exactly once across all presets");
    assert!(report.outcomes.len() >= 2);

    // Verify TIFF16 preserved BOTH Adobe RGB moxcms ICC profile AND camera EXIF + GPS policy!
    let tiff_all_bytes = std::fs::read(out_dir.join("tiff-all/LAZY_RAW.tif")).expect("read tiff-all");
    let mut tiff_dec = image::codecs::tiff::TiffDecoder::new(Cursor::new(&tiff_all_bytes)).expect("decode tiff");
    let tiff_icc = tiff_dec.icc_profile().expect("read icc").expect("TIFF must keep Adobe RGB ICC");
    let ref_adobe = ExportColorSpace::AdobeRgb1998.icc_profile_bytes().expect("ref adobe");
    assert_eq!(&tiff_icc[36..], &ref_adobe[36..]);

    let tiff_all_exif = exif::Reader::new()
        .read_from_container(&mut Cursor::new(&tiff_all_bytes))
        .expect("kamadak-exif must read TIFF16 metadata");
    assert!(
        tiff_all_exif
            .get_field(exif::Tag::Model, exif::In::PRIMARY)
            .expect("model")
            .display_value()
            .to_string()
            .contains("Z 8")
    );
    assert_eq!(
        tiff_all_exif
            .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
            .expect("orient")
            .value
            .get_uint(0),
        Some(1)
    );
    assert!(exif_has_gps_tags(&tiff_all_bytes), "TIFF16 under All policy must preserve GPS");

    let tiff_nogps_bytes = std::fs::read(out_dir.join("tiff-nogps/LAZY_RAW.tif")).expect("read tiff-nogps");
    assert!(!exif_has_gps_tags(&tiff_nogps_bytes), "TIFF16 under StripGps must strip GPS");
    let tiff_nogps_exif = exif::Reader::new()
        .read_from_container(&mut Cursor::new(&tiff_nogps_bytes))
        .expect("TIFF16 StripGps still carries camera EXIF");
    assert!(tiff_nogps_exif.get_field(exif::Tag::Model, exif::In::PRIMARY).is_some());

    // On macOS, verify HEIC10 preserved EXIF/GPS under All, stripped GPS under StripGps,
    // AND `extract_source_exif_bytes` reads `.HEIC` via ImageIO `CGImageSourceCopyPropertiesAtIndex`!
    #[cfg(target_os = "macos")]
    {
        let heic_all_bytes = std::fs::read(out_dir.join("heic-all/LAZY_RAW.heic")).expect("read heic-all");
        let heic_all_extracted = extract_source_exif_bytes(&heic_all_bytes).expect("ImageIO extract EXIF from HEIC");
        let parsed_heic_all = exif::Reader::new().read_raw(heic_all_extracted.clone()).expect("parse HEIC EXIF");
        assert!(
            parsed_heic_all
                .get_field(exif::Tag::Model, exif::In::PRIMARY)
                .expect("heic model")
                .display_value()
                .to_string()
                .contains("Z 8")
        );
        assert!(exif_has_gps_tags(&heic_all_extracted), "HEIC10 under All must preserve GPS");

        let heic_nogps_bytes = std::fs::read(out_dir.join("heic-nogps/LAZY_RAW.heic")).expect("read heic-nogps");
        let heic_nogps_extracted = extract_source_exif_bytes(&heic_nogps_bytes).expect("ImageIO extract EXIF from HEIC StripGps");
        assert!(!exif_has_gps_tags(&heic_nogps_extracted), "HEIC10 under StripGps must strip GPS");
    }

    // 4. Cooperative cancellation between lazy items stops immediately without unpacking remaining items!
    let cancel_token = Arc::new(AtomicBool::new(false));
    let cancel_in_loader = Arc::clone(&cancel_token);
    let second_called = Arc::new(AtomicUsize::new(0));
    let second_called_cl = Arc::clone(&second_called);

    let item_a = ExportPlanItem {
        source: ExportSource::LazyImage(Arc::new(move || {
            // Signal cancellation right as item 0 finishes loading -> must abort before writing/running item 1!
            cancel_in_loader.store(true, Ordering::SeqCst);
            Ok((TileImage::filled(8, 8, [0.2, 0.2, 0.2, 1.0]), 1))
        })),
        recipe: EditRecipe::default(),
        source_path: None,
        source_exif_bytes: None,
        template_values: TemplateValues { filename: "BATCH_A".into(), counter: 1, ..Default::default() },
    };
    let item_b = ExportPlanItem {
        source: ExportSource::LazyImage(Arc::new(move || {
            second_called_cl.fetch_add(1, Ordering::SeqCst);
            Ok((TileImage::filled(8, 8, [0.2, 0.2, 0.2, 1.0]), 1))
        })),
        recipe: EditRecipe::default(),
        source_path: None,
        source_exif_bytes: None,
        template_values: TemplateValues { filename: "BATCH_B".into(), counter: 2, ..Default::default() },
    };
    let cancel_plan = ExportPlan::build(
        vec![item_a, item_b],
        vec![BuiltInExportPreset::JpegFullSize.preset()],
        Some(&out_dir),
    )
    .expect("build cancel plan");
    let cancel_err = cancel_plan
        .execute_with_resolvers(&gate, None, None, Some(&cancel_token), |_, _| None)
        .expect_err("must cancel");
    assert!(matches!(cancel_err, ExportError::Cancelled));
    assert_eq!(second_called.load(Ordering::SeqCst), 0, "cancelled batch must never unpack subsequent LazyImage/LazyRaw items");
}

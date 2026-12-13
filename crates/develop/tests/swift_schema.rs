#![allow(clippy::field_reassign_with_default)]

//! Comprehensive tests for 100% Swift-compatible `EditRecipe` schema (all 28 tools +
//! `lookMatchProvenance`), canonical JSON & SHA-256 `content_hash`, SE-0295 `MaskShape`,
//! disabled-layer preservation, legacy M4 upgrades, `MonochromeStyle`, `.mirumestyle`
//! `StyleFile` codec, Lightroom `CRSImport` / `CRSMapping`, and multi-channel tone LUTs.

use std::collections::HashSet;

use mirume_develop::{
    AdaptiveTone, AiSelection, BaseCharacteristics, BaseToneCurve, BlackAndWhite, BrushStroke, BrushStrokes,
    BurnEdge, BurnEdges, Clarity, ClarityMethod, ClarityMode, ColorAdjustment, ColorBalance, ColorBalanceZone,
    ColorBand, ColorEditor, ColorEditorRange, ColorRange, CurvePoint, Curves, Dehaze, DevelopState, EditHistory,
    EditRecipe, EditStyle, Exposure, FacePart, FaceRegion, Geometry, GrainFull, GrainKind, HighDynamicRange,
    Keystone, LensCorrection, Levels, LevelsChannel, LinearGradient, LogInterpretation, LookMatch,
    LookMatchProvenance, LuminanceRange, LutDomain, LutEntry, MaskComponent, MaskComponentMode, MaskLayer, MaskShape,
    Moire, MomentsQuality, Monochrome, MonochromeStyle, NoiseReduction, NormalizedPoint, NormalizedRect,
    ProcessVersion, PurpleFringe, RadialFalloff, RadialGradient, Retouch, RetouchMode, Sharpening, SkinTone,
    Smoothing, StyleFile, StyleFileError, StyleKind, SwiftMask, TonalityProtection, ToneCurve, ToningPreset, Tool,
    VignetteFull, WhiteBalance, canonical_crs, crs_hash, crs_values_from_recipe, develop_state,
    extract_crs_settings, recipe_from_crs, render_cpu, XmpValue,
};
use sha2::{Digest, Sha256};

/// Builds a recipe with every single one of the 28 Swift tool groups set to a non-default value.
fn full_swift_recipe() -> EditRecipe {
    let mut r = EditRecipe::default();
    r.base = Some(BaseCharacteristics {
        tone_curve: BaseToneCurve::Linear,
        highlight_recovery: true,
        vendor_lens_correction: true,
        log_interpretation: LogInterpretation::AsRecorded,
        high_dynamic_range: true,
    });
    r.white_balance = Some(WhiteBalance { temperature: Some(5200.0), tint: Some(4.0) });
    r.exposure = Some(Exposure { exposure: 0.5, contrast: 12.0, brightness: -4.0, saturation: 8.0 });
    r.high_dynamic_range = Some(HighDynamicRange { highlights: 25.0, shadows: 30.0, whites: 5.0, blacks: -10.0 });
    r.levels = Some(Levels::from_channels(
        LevelsChannel { input_black: 0.05, input_white: 0.95, midtone: 1.1, output_black: 0.0, output_white: 1.0 },
        LevelsChannel { input_black: 0.02, ..Default::default() },
        LevelsChannel::default(),
        LevelsChannel { output_white: 0.92, ..Default::default() },
    ));
    r.set_curves(Some(Curves {
        rgb: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(0.5, 0.6), CurvePoint::new(1.0, 1.0)],
        luma: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(0.25, 0.2), CurvePoint::new(1.0, 1.0)],
        red: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(0.5, 0.55), CurvePoint::new(1.0, 1.0)],
        green: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(1.0, 1.0)],
        blue: vec![CurvePoint::new(0.0, 0.05), CurvePoint::new(1.0, 0.95)],
    }));
    r.geometry = Some(Geometry {
        quarter_turns: 1,
        flip_horizontal: true,
        flip_vertical: false,
        angle: 2.5,
        crop: Some(NormalizedRect::new(0.1, 0.1, 0.8, 0.7)),
    });
    r.color_balance = Some(ColorBalance {
        master: ColorBalanceZone::new(20.0, 5.0, 3.0, 4.0),
        shadows: ColorBalanceZone::new(240.0, 20.0, 0.0, -5.0),
        midtones: ColorBalanceZone::new(140.0, 10.0, 2.0, 0.0),
        highlights: ColorBalanceZone::new(60.0, 15.0, -3.0, 2.0),
    });
    let mut editor = ColorEditor::default();
    editor.set_band(ColorBand::Green, ColorAdjustment::new(5.0, -10.0, 0.0));
    editor.ranges.push(ColorEditorRange::new(120.0, 40.0, 25.0, ColorAdjustment::new(-3.0, 15.0, 4.0)));
    let mut skin = SkinTone::default();
    skin.uniformity_hue = 30.0;
    editor.skin_tone = Some(skin);
    r.color_editor = Some(editor);
    r.black_and_white = Some(BlackAndWhite {
        enabled: true,
        red: 20.0,
        yellow: 10.0,
        green: -5.0,
        cyan: -15.0,
        blue: -30.0,
        magenta: 12.0,
        highlight_hue: 55.0,
        highlight_saturation: 15.0,
        shadow_hue: 225.0,
        shadow_saturation: 10.0,
        ..Default::default()
    });
    r.luts = Some(vec![LutEntry {
        digest: "0123abcd".into(),
        name: "Velvia".into(),
        input_domain: LutDomain::SonySLog3,
        intensity: 75.0,
        is_enabled: true,
    }]);
    r.look_match = Some(LookMatch {
        name: "Ref".into(),
        take: "balanced_lut".into(),
        strength: 90.0,
        is_enabled: true,
        coefficients: vec![0.01f32; LookMatch::COEFFICIENT_COUNT],
    });
    r.clarity = Some(Clarity {
        method: ClarityMethod::Punch,
        amount: 15.0,
        structure: 20.0,
        ..Default::default()
    });
    r.dehaze = Some(Dehaze { amount: 15.0 });
    r.set_vignette_full(Some(VignetteFull {
        amount: -30.0,
        midpoint: 45.0,
        roundness: 20.0,
        feather: 60.0,
        center_x: -10.0,
        center_y: 5.0,
    }));
    r.sharpening = Some(Sharpening { amount: 140.0, radius: 1.2, threshold: 2.0, halo_suppression: 30.0 });
    r.noise_reduction = Some(NoiseReduction { luminance: Some(40.0), color: Some(25.0), detail: Some(50.0) });
    r.set_grain_full(Some(GrainFull {
        kind: GrainKind::Film,
        amount: 25.0,
        granularity: 45.0,
        hardness: 15.0,
        seed: 0,
    }));
    r.purple_fringe = Some(PurpleFringe { amount: 50.0 });
    r.moire = Some(Moire { amount: Some(10.0) });
    r.lens = Some(LensCorrection { distortion: 12.0, red_cyan: -5.0, blue_yellow: 4.0, light_falloff: 18.0 });
    r.keystone = Some(Keystone { vertical: 30.0, horizontal: -12.0, aspect: 85.0 });

    let mut layer_adj = EditRecipe::default();
    layer_adj.exposure = Some(Exposure { exposure: 0.4, ..Default::default() });
    let mut sub_comp = MaskComponent::new(MaskShape::Brush(BrushStrokes {
        strokes: vec![BrushStroke::new(vec![NormalizedPoint::new(0.2, 0.2)], 0.05)],
    }));
    sub_comp.mode = MaskComponentMode::Subtract;
    r.mask_layers = Some(vec![MaskLayer::new(
        "Sky",
        SwiftMask {
            components: vec![
                MaskComponent::new(MaskShape::Linear(LinearGradient {
                    start: NormalizedPoint::new(0.5, 0.0),
                    end: NormalizedPoint::new(0.5, 0.4),
                    tone: 0.0,
                    color: 0.0,
                })),
                sub_comp,
            ],
            feather: 10.0,
        },
        layer_adj,
    )]);

    r.smoothing = Some(Smoothing { amount: 30.0, texture: 60.0 });
    r.monochrome = Some(Monochrome {
        structure: 10.0,
        structure_shadows: 15.0,
        structure_midtones: 20.0,
        structure_highlights: -5.0,
        fine_structure: 12.0,
        toning: ToningPreset::Selenium.toning(),
    });
    r.protection = Some(TonalityProtection::new(20.0, 40.0));
    r.adaptive_tone = Some(AdaptiveTone {
        dynamic_brightness: 15.0,
        amplify_whites: 10.0,
        amplify_blacks: 20.0,
        soft_contrast: 30.0,
    });
    r.burn_edges = Some(BurnEdges {
        left: BurnEdge::new(40.0, 30.0, 80.0),
        ..Default::default()
    });
    r
}

#[test]
fn empty_recipe_canonical_json_and_hash_match_swift_byte_for_byte() {
    let empty = EditRecipe::default();
    assert!(empty.is_identity());
    assert!(empty.tools().is_empty());

    let bytes = empty.to_canonical_json_bytes().unwrap();
    let json = std::str::from_utf8(&bytes).unwrap();
    assert_eq!(json, r#"{"schema":1}"#, "V1 processVersion must be omitted to match Swift");

    let expected_hash = mirume_core::team::hex_lower(&Sha256::digest(br#"{"schema":1}"#));
    assert_eq!(empty.content_hash(), expected_hash);

    // Exact integer-valued floats must format without `.0` (matching Swift JSONEncoder).
    let mut r = EditRecipe::default();
    r.exposure = Some(Exposure { exposure: 1.0, contrast: -0.0, brightness: 0.0, saturation: 100.0 });
    let text = String::from_utf8(r.to_canonical_json_bytes().unwrap()).unwrap();
    assert_eq!(
        text,
        r#"{"exposure":{"brightness":0,"contrast":0,"exposure":1,"saturation":100},"schema":1}"#
    );
}

#[test]
fn all_28_swift_tools_roundtrip_and_tool_operations() {
    let recipe = full_swift_recipe();
    assert_eq!(Tool::ALL.len(), 28);
    assert_eq!(Tool::LAYER_TOOLS.len(), 12);
    assert_eq!(Tool::DEFAULT_PASTE.len(), 25);
    assert!(!Tool::DEFAULT_PASTE.contains(&Tool::Geometry));
    assert!(!Tool::DEFAULT_PASTE.contains(&Tool::Keystone));
    assert!(!Tool::DEFAULT_PASTE.contains(&Tool::Layers));
    assert!(Tool::DEFAULT_PASTE.contains(&Tool::Lut));
    assert!(!Tool::LAYER_TOOLS.contains(&Tool::Lut));

    assert_eq!(recipe.tools(), Tool::ALL.to_vec());
    assert_eq!(recipe.extracting(Tool::ALL), recipe);

    // Full JSON round-trip preserves all 28 tool groups identically.
    let bytes = recipe.to_canonical_json_bytes().unwrap();
    let decoded = EditRecipe::from_json_bytes(&bytes).unwrap();
    assert_eq!(decoded, recipe.normalized());
    assert_eq!(decoded.content_hash(), recipe.content_hash());

    // Extracting a subset leaves all other tools None.
    let part = recipe.extracting([Tool::Exposure, Tool::Curves]);
    assert_eq!(part.tools(), vec![Tool::Exposure, Tool::Curves]);
    assert_eq!(part.exposure, recipe.exposure);
    assert!(part.base.is_none());
    assert!(part.geometry.is_none());

    // Applying replaces chosen tools (including clearing to None).
    let mut src = EditRecipe::default();
    src.exposure = Some(Exposure { exposure: -1.0, ..Default::default() });
    let applied = recipe.applying(&src, [Tool::Exposure, Tool::Curves]);
    assert_eq!(applied.exposure.unwrap().exposure, -1.0);
    assert!(applied.curves_all().is_none());
    assert_eq!(applied.white_balance, recipe.white_balance);
    assert_eq!(applied.geometry, recipe.geometry);

    // Applying style layers on top without touching unmentioned tools.
    let mut style = EditRecipe::default();
    style.white_balance = Some(WhiteBalance { temperature: Some(3200.0), tint: None });
    style.black_and_white = Some(BlackAndWhite { enabled: true, red: 40.0, ..Default::default() });
    let styled = recipe.applying_style(&style);
    assert_eq!(styled.white_balance, style.white_balance);
    assert_eq!(styled.black_and_white, style.black_and_white);
    assert_eq!(styled.exposure, recipe.exposure);
    assert_eq!(styled.tools(), Tool::ALL.to_vec());
}

#[test]
fn look_match_provenance_excluded_from_hash_and_normalized_when_alone() {
    let prov = LookMatchProvenance {
        id: "550E8400-E29B-41D4-A716-446655440000".into(),
        reference_name: "Kodak.jpg".into(),
        take: "balanced_edit".into(),
        saved_look_id: Some("660E8400-E29B-41D4-A716-446655440001".into()),
    };

    // Provenance alone on an otherwise untouched photo normalizes away.
    let solo = EditRecipe { look_match_provenance: Some(prov.clone()), ..Default::default() };
    assert!(solo.is_identity());
    assert!(solo.normalized().look_match_provenance.is_none());

    // Alongside a real edit, provenance survives roundtrip with exact `savedLookID` key,
    // yet does NOT alter `content_hash()`.
    let base = EditRecipe { exposure: Some(Exposure { exposure: 0.5, ..Default::default() }), ..Default::default() };
    let with_prov = EditRecipe { look_match_provenance: Some(prov.clone()), ..base.clone() };
    assert_eq!(with_prov.content_hash(), base.content_hash());

    let text = String::from_utf8(with_prov.to_canonical_json_bytes().unwrap()).unwrap();
    assert!(text.contains(r#""savedLookID":"660E8400-E29B-41D4-A716-446655440001""#), "{text}");
    let back = EditRecipe::from_json_bytes(text.as_bytes()).unwrap();
    assert_eq!(back.look_match_provenance, Some(prov));
}

#[test]
fn white_balance_and_optional_zero_tools_preserve_explicit_values() {
    // CRITICAL BUGFIX: Some(6500.0) and Some(0.0) are explicit WB values, NOT "as shot" (None).
    let wb_explicit = EditRecipe {
        white_balance: Some(WhiteBalance { temperature: Some(6500.0), tint: Some(0.0) }),
        ..Default::default()
    };
    let norm = wb_explicit.normalized();
    assert_eq!(norm.white_balance, Some(WhiteBalance { temperature: Some(6500.0), tint: Some(0.0) }));
    assert!(!norm.is_identity());

    // Only temperature == None && tint == None strips WhiteBalance.
    let wb_as_shot = EditRecipe {
        white_balance: Some(WhiteBalance { temperature: None, tint: None }),
        ..Default::default()
    };
    assert!(wb_as_shot.normalized().white_balance.is_none());
    assert!(wb_as_shot.is_identity());

    // NoiseReduction and Moire preserve Some(0.0) (meaning "explicitly off" vs decoder default).
    let nr_off = EditRecipe {
        noise_reduction: Some(NoiseReduction { luminance: Some(0.0), color: None, detail: None }),
        moire: Some(Moire { amount: Some(0.0) }),
        ..Default::default()
    };
    let nr_norm = nr_off.normalized();
    assert_eq!(nr_norm.noise_reduction.unwrap().luminance, Some(0.0));
    assert_eq!(nr_norm.moire.unwrap().amount, Some(0.0));

    // Off-but-mixed BlackAndWhite is kept so re-enabling restores the mix.
    let bw_mixed_off = EditRecipe {
        black_and_white: Some(BlackAndWhite { enabled: false, red: 35.0, ..Default::default() }),
        ..Default::default()
    };
    assert!(bw_mixed_off.normalized().black_and_white.is_some());
}

#[test]
fn lut_stack_normalizes_caps_and_upgrades_legacy_single_lut() {
    let mut r = EditRecipe::default();
    r.luts = Some(vec![
        LutEntry::new("a", "First"),
        LutEntry::new("", "Empty"),
        LutEntry { digest: "b".into(), is_enabled: false, ..Default::default() },
        LutEntry::new("c", "Third"),
        LutEntry::new("d", "Fourth"),
        LutEntry::new("e", "FifthDropped"),
    ]);
    let norm = r.normalized();
    let kept = norm.luts.as_ref().unwrap();
    assert_eq!(kept.len(), LutEntry::MAX_STACK);
    assert_eq!(kept.iter().map(|l| l.digest.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c", "d"]);
    assert!(!kept[1].is_enabled, "disabled LUT must be preserved");

    // Legacy pre-stack single `"lut"` key decodes to 1-element `luts` and re-encodes as `"luts"`.
    let legacy = br#"{"schema":1,"lut":{"digest":"deadbeef","name":"Portra 400","inputDomain":"panasonicVLog","intensity":60,"isEnabled":true}}"#;
    let upgraded = EditRecipe::from_json_bytes(legacy).unwrap();
    let luts = upgraded.luts.as_ref().unwrap();
    assert_eq!(luts.len(), 1);
    assert_eq!(luts[0].input_domain, LutDomain::PanasonicVLog);
    assert_eq!(luts[0].intensity, 60.0);
    let reencoded = String::from_utf8(upgraded.to_canonical_json_bytes().unwrap()).unwrap();
    assert!(reencoded.contains(r#""luts":["#) && !reencoded.contains(r#""lut":"#), "{reencoded}");

    // Unknown future inputDomain falls back to DisplaySrgb.
    let future = reencoded.replace("panasonicVLog", "voodooLog");
    let lenient = EditRecipe::from_json_bytes(future.as_bytes()).unwrap();
    assert_eq!(lenient.luts.unwrap()[0].input_domain, LutDomain::DisplaySrgb);

    // Every LutDomain exact Swift rawValue spelling round-trips.
    for (domain, expected) in [
        (LutDomain::DisplaySrgb, "displaySRGB"),
        (LutDomain::AppleLog, "appleLog"),
        (LutDomain::SonySLog3, "sonySLog3"),
        (LutDomain::SonySLog2, "sonySLog2"),
        (LutDomain::PanasonicVLog, "panasonicVLog"),
        (LutDomain::CanonCLog3, "canonCLog3"),
        (LutDomain::NikonNLog, "nikonNLog"),
        (LutDomain::FujiFLog2, "fujiFLog2"),
        (LutDomain::DjiDLogM, "djiDLogM"),
    ] {
        let s = serde_json::to_string(&domain).unwrap();
        assert_eq!(s, format!("\"{expected}\""));
        let back: LutDomain = serde_json::from_str(&s).unwrap();
        assert_eq!(back, domain);
    }
}

#[test]
fn se0295_mask_shapes_disabled_layer_preservation_and_lenient_decode() {
    // All 10 SE-0295 MaskShape wire forms round-trip identically.
    let shapes = vec![
        (MaskShape::Full, r#"{"full":{}}"#),
        (MaskShape::Subject, r#"{"subject":{}}"#),
        (MaskShape::People, r#"{"people":{}}"#),
        (
            MaskShape::Linear(LinearGradient {
                start: NormalizedPoint::new(0.5, 0.0),
                end: NormalizedPoint::new(0.5, 0.4),
                tone: 25.0,
                color: 10.0,
            }),
            r#"{"linear":{"_0":{"color":10,"end":{"x":0.5,"y":0.4},"start":{"x":0.5,"y":0},"tone":25}}}"#,
        ),
        (
            MaskShape::Radial(RadialGradient {
                center: NormalizedPoint::new(0.5, 0.5),
                radius_x: 0.2,
                radius_y: 0.1,
                angle: 15.0,
                feather: 50.0,
                falloff: RadialFalloff::Bell,
                tone: 0.0,
                color: 0.0,
            }),
            r#"{"radial":{"_0":{"angle":15,"center":{"x":0.5,"y":0.5},"color":0,"falloff":"bell","feather":50,"radiusX":0.2,"radiusY":0.1,"tone":0}}}"#,
        ),
        (
            MaskShape::Brush(BrushStrokes {
                strokes: vec![BrushStroke::new(vec![NormalizedPoint::new(0.1, 0.2)], 0.04)],
            }),
            r#"{"brush":{"_0":{"strokes":[{"flow":100,"hardness":50,"isEraser":false,"points":[{"x":0.1,"y":0.2}],"radius":0.04}]}}}"#,
        ),
        (
            MaskShape::Select(AiSelection {
                include: vec![NormalizedPoint::new(0.4, 0.6)],
                exclude: vec![],
            }),
            r#"{"select":{"_0":{"exclude":[],"include":[{"x":0.4,"y":0.6}]}}}"#,
        ),
        (
            MaskShape::ColorRange(ColorRange { hue: 120.0, width: 30.0, smoothness: 20.0 }),
            r#"{"colorRange":{"_0":{"hue":120,"smoothness":20,"width":30}}}"#,
        ),
        (
            MaskShape::LuminanceRange(LuminanceRange { low: 0.2, high: 0.8, softness: 0.1 }),
            r#"{"luminanceRange":{"_0":{"high":0.8,"low":0.2,"softness":0.1}}}"#,
        ),
        (
            MaskShape::Face(FaceRegion { part: FacePart::Skin, face: Some(0) }),
            r#"{"face":{"_0":{"face":0,"part":"skin"}}}"#,
        ),
    ];

    for (shape, expected_json) in shapes {
        let val = serde_json::to_value(&shape).unwrap();
        let canon = mirume_develop::recipe::canonicalize_recipe_value(&val);
        let text = serde_json::to_string(&canon).unwrap();
        assert_eq!(text, expected_json);
        let back: MaskShape = serde_json::from_str(&text).unwrap();
        assert_eq!(back, shape);
    }

    // CRITICAL BUGFIX: normalized() MUST NOT delete disabled, 0-opacity, or unadjusted layers!
    let mut disabled_layer = MaskLayer::new("Disabled", SwiftMask::default(), EditRecipe::default());
    disabled_layer.is_enabled = false;
    let mut zero_op_layer = MaskLayer::new("ZeroOp", SwiftMask::default(), EditRecipe::default());
    zero_op_layer.opacity = 0.0;
    let mut restricted_adj = EditRecipe::default();
    restricted_adj.exposure = Some(Exposure { exposure: 1.0, ..Default::default() });
    restricted_adj.sharpening = Some(Sharpening { amount: 200.0, ..Default::default() });
    restricted_adj.geometry = Some(Geometry { angle: 3.0, ..Default::default() });
    restricted_adj.monochrome = Some(Monochrome {
        structure: 25.0,
        toning: ToningPreset::Sepia.toning(),
        ..Default::default()
    });
    let mut heal_layer = MaskLayer::new(
        "Heal",
        SwiftMask { components: vec![MaskComponent::new(MaskShape::Subject)], feather: 0.0 },
        restricted_adj,
    );
    heal_layer.retouch = Some(Retouch { mode: RetouchMode::Heal, offset: NormalizedPoint::new(0.05, -0.02) });

    let r = EditRecipe {
        mask_layers: Some(vec![disabled_layer, zero_op_layer, heal_layer]),
        ..Default::default()
    };
    let norm = r.normalized();
    let layers = norm.mask_layers.as_ref().expect("layers must survive normalized()");
    assert_eq!(layers.len(), 3, "disabled, 0-opacity, and unadjusted layers must all survive");
    assert!(!layers[0].is_enabled);
    assert_eq!(layers[1].opacity, 0.0);
    // Layer adjustments are filtered to LAYER_TOOLS only (exposure kept, sharpening/geometry stripped, toning stripped).
    assert_eq!(layers[2].adjustments.exposure.unwrap().exposure, 1.0);
    assert!(layers[2].adjustments.sharpening.is_none());
    assert!(layers[2].adjustments.geometry.is_none());
    assert_eq!(layers[2].adjustments.monochrome.unwrap().structure, 25.0);
    assert!(layers[2].adjustments.monochrome.unwrap().toning.is_identity());
    assert!(layers[2].is_effective());

    // Empty layers list normalizes to None.
    let empty_layers = EditRecipe { mask_layers: Some(vec![]), ..Default::default() };
    assert!(empty_layers.normalized().mask_layers.is_none());
    assert!(empty_layers.is_identity());

    // Lenient decoding drops unknown future MaskShape components rather than failing.
    let json = String::from_utf8(norm.to_canonical_json_bytes().unwrap()).unwrap();
    let with_future = json.replace(r#""subject""#, r#""hologram""#);
    let lenient = EditRecipe::from_json_bytes(with_future.as_bytes()).unwrap();
    assert_eq!(lenient.mask_layers.as_ref().unwrap()[2].mask.components.len(), 0);
    assert_eq!(lenient.mask_layers.as_ref().unwrap()[2].adjustments.exposure.unwrap().exposure, 1.0);
}

#[test]
fn legacy_m4_recipe_upgrades_cleanly_to_swift_schema() {
    let legacy_m4 = br#"{
        "schema": 1,
        "processVersion": "v1",
        "levels": {"inputBlack": 0.05, "inputWhite": 0.95, "midtone": 1.2, "outputBlack": 0.01, "outputWhite": 0.99},
        "curves": {"points": [{"x": 0.0, "y": 0.0}, {"x": 0.5, "y": 0.65}, {"x": 1.0, "y": 1.0}]},
        "clarity": {"amount": 40.0, "structure": 15.0, "compress": 10.0, "radius": 128.0, "eps": 0.05, "sigmaR": 1.2, "mode": "guided"},
        "blackAndWhite": {"enabled": true, "red": 25.0, "toneHue": 42.0, "toneStrength": 20.0},
        "grain": {"amount": 30.0, "size": 35.0, "seed": 7},
        "layers": [{
            "id": "m-1",
            "name": "Sky",
            "enabled": false,
            "opacity": 0.8,
            "mask": {"kind": "linearGradient", "start": [0.5, 0.0], "end": [0.5, 0.5], "invert": true},
            "adjustments": {"exposure": -0.6, "contrast": 10.0, "saturation": 5.0, "clarity": 12.0, "warmth": 0.0, "tint": 0.0}
        }]
    }"#;

    let decoded = EditRecipe::from_json_bytes(legacy_m4).unwrap();
    assert_eq!(decoded.process_version, ProcessVersion::V1);
    assert!((decoded.levels.unwrap().rgb.input_black - 0.05).abs() < 1e-6);
    assert!((decoded.levels.unwrap().rgb.midtone - 1.2).abs() < 1e-6);
    assert_eq!(decoded.curves_all().unwrap().rgb.len(), 3);
    assert_eq!(decoded.clarity.unwrap().amount, 40.0);
    assert_eq!(decoded.clarity.unwrap().mode, ClarityMode::Guided);
    assert!(decoded.black_and_white.unwrap().enabled);
    assert_eq!(decoded.grain.unwrap().size, 35.0);
    let ml = &decoded.mask_layers.as_ref().unwrap()[0];
    assert_eq!(ml.name, "Sky");
    assert!(!ml.is_enabled, "disabled M4 layer preserved on upgrade");
    assert!((ml.opacity - 80.0).abs() < 1e-6);
    assert!(ml.mask.components[0].is_inverted);
    assert!((ml.adjustments.exposure.unwrap().exposure - (-0.6)).abs() < 1e-6);

    // Re-encoding writes Swift keys (`rgb`, `isEnabled`, `granularity`, `clarity`, SE-0295 `linear`).
    let re = String::from_utf8(decoded.to_canonical_json_bytes().unwrap()).unwrap();
    assert!(re.contains(r#""inputBlack":0.05"#) && re.contains(r#""rgb":"#) || re.contains(r#""rgb":{"#));
    assert!(re.contains(r#""isEnabled":true"#));
    assert!(re.contains(r#""granularity":35"#));
    assert!(re.contains(r#""linear":{"_0":"#));
    assert!(!re.contains(r#""processVersion""#));
}

#[test]
fn forward_and_backward_compatible_decoding_matches_swift() {
    // Unknown future tool + unknown future slider + unknown enum values survive.
    let json = br#"{"schema":1,"exposure":{"exposure":1,"futureSlider":5},"futureTool":{"x":3},"levels":{"rgb":{"inputBlack":0.1}},"geometry":{"angle":2},"base":{"toneCurve":"filmic-v9","logInterpretation":"futureLog"}}"#;
    let decoded = EditRecipe::from_json_bytes(json).unwrap();
    assert_eq!(decoded.exposure.unwrap().exposure, 1.0);
    assert_eq!(decoded.exposure.unwrap().contrast, 0.0);
    assert!((decoded.levels.unwrap().rgb.input_black - 0.1).abs() < 1e-9);
    assert!((decoded.levels.unwrap().rgb.input_white - 1.0).abs() < 1e-9);
    assert_eq!(decoded.geometry.unwrap().angle, 2.0);
    assert_eq!(decoded.base.unwrap().tone_curve, BaseToneCurve::Auto);
    assert_eq!(decoded.base.unwrap().log_interpretation, LogInterpretation::Automatic);
    assert!(decoded.extra.contains_key("futureTool"));
}

#[test]
fn monochrome_styles_match_swift_behavior() {
    assert_eq!(MonochromeStyle::ALL.len(), 12);
    assert_eq!(ToningPreset::ALL.len(), 8);

    for style in MonochromeStyle::ALL {
        let color_recipe = style.recipe(false);
        assert!(color_recipe.black_and_white.unwrap().enabled);
        assert!(color_recipe.layers.is_none() && color_recipe.mask_layers.is_none());
        assert!(color_recipe.geometry.is_none() && color_recipe.lens.is_none() && color_recipe.base.is_none());
        assert_eq!(color_recipe.normalized(), color_recipe);

        let mono_recipe = style.recipe(true);
        assert!(mono_recipe.black_and_white.is_none());
        assert!(!mono_recipe.tools().contains(&Tool::BlackAndWhite));
    }
    assert!(MonochromeStyle::Neutral.recipe(true).is_identity());

    // Toning style preserves existing structure; structure style preserves existing toning.
    let mut edit = EditRecipe::default();
    edit.monochrome = Some(Monochrome {
        structure: 40.0,
        structure_midtones: 30.0,
        fine_structure: 15.0,
        ..Default::default()
    });
    let sepia = MonochromeStyle::Sepia.applied(&edit, true);
    let m = sepia.monochrome.unwrap();
    assert_eq!(m.structure, 40.0);
    assert_eq!(m.structure_midtones, 30.0);
    assert_eq!(m.fine_structure, 15.0);
    assert_eq!(m.toning, ToningPreset::Sepia.toning());

    let mut toned = EditRecipe::default();
    toned.monochrome = Some(Monochrome { toning: ToningPreset::Selenium.toning(), ..Default::default() });
    let dramatic = MonochromeStyle::Dramatic.applied(&toned, true);
    let dm = dramatic.monochrome.unwrap();
    assert_eq!(dm.toning, ToningPreset::Selenium.toning());
    assert_eq!(dm.structure, 35.0);
    assert_eq!(dm.structure_shadows, 15.0);
}

#[test]
fn style_file_codec_matches_swift_mirumestyle() {
    let mut r = EditRecipe::default();
    r.exposure = Some(Exposure { exposure: 0.7, contrast: 12.0, ..Default::default() });
    r.clarity = Some(Clarity { amount: 25.0, ..Default::default() });
    r.color_balance = Some(ColorBalance {
        shadows: ColorBalanceZone::new(220.0, 20.0, 0.0, 0.0),
        ..Default::default()
    });
    r.set_curves(Some(Curves {
        rgb: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(0.3, 0.25), CurvePoint::new(1.0, 1.0)],
        ..Default::default()
    }));

    let style = EditStyle::new("Warm Portrait", StyleKind::Style, r.clone());
    let data = StyleFile::encode(&style).unwrap();
    let back = StyleFile::decode(&data).unwrap();
    assert_eq!(back.name, "Warm Portrait");
    assert_eq!(back.kind, StyleKind::Style);
    assert_eq!(back.recipe, r.normalized());
    assert_ne!(back.id, style.id, "decoded style mints a fresh UUID");
    assert_eq!(back.id, back.id.to_ascii_uppercase(), "UUID is uppercase hyphenated");

    // Preset kind preserved.
    let preset = EditStyle::new("Curve", StyleKind::Preset, r);
    assert_eq!(StyleFile::decode(&StyleFile::encode(&preset).unwrap()).unwrap().kind, StyleKind::Preset);

    // Document shape.
    let doc: serde_json::Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(doc["version"], 1);
    assert_eq!(doc["kind"], "style");
    assert_eq!(doc["name"], "Warm Portrait");
    assert!(doc["recipe"]["exposure"].is_object());

    // Tolerant decode (missing kind, extra fields, unknown future tool).
    let future = br#"{"name":"From The Future","futureField":[1,2],"recipe":{"exposure":{"exposure":0.5},"hologram":{"amount":90},"schema":99,"layers":[{"name":"L","mystery":true}]}}"#;
    let parsed = StyleFile::decode(future).unwrap();
    assert_eq!(parsed.name, "From The Future");
    assert_eq!(parsed.kind, StyleKind::Style);
    assert_eq!(parsed.recipe.exposure.unwrap().exposure, 0.5);

    // Garbage & empty name refused.
    assert_eq!(StyleFile::decode(b"not json"), Err(StyleFileError::NotAStyle));
    assert_eq!(StyleFile::decode(b"[1,2,3]"), Err(StyleFileError::NotAStyle));
    assert_eq!(StyleFile::decode(br#"{"recipe":{}}"#), Err(StyleFileError::NotAStyle));
    assert_eq!(StyleFile::decode(br#"{"name":"   ","recipe":{}}"#), Err(StyleFileError::EmptyName));
    assert_eq!(StyleFile::decode(br#"{"name":"x","recipe":5}"#), Err(StyleFileError::NotAStyle));

    // Unique names & safe filenames.
    let taken: HashSet<String> = ["Warm", "Warm 2", "Warm 3"].into_iter().map(str::to_owned).collect();
    assert_eq!(StyleFile::unique_name("Warm", &taken), "Warm 4");
    assert_eq!(StyleFile::unique_name("Cool", &taken), "Cool");
    assert_eq!(
        StyleFile::file_name(&EditStyle::new("A/B: C", StyleKind::Style, EditRecipe::default())),
        "A-B- C.mirumestyle"
    );
    assert_eq!(
        StyleFile::file_name(&EditStyle::new("  ", StyleKind::Style, EditRecipe::default())),
        "Style.mirumestyle"
    );
}

#[test]
fn crs_import_roundtrip_lightroom_xmp_and_develop_state() {
    // 1. Tone, WB, HDR, Clarity, Dehaze round-trip.
    let mut r = EditRecipe::default();
    r.white_balance = Some(WhiteBalance { temperature: Some(5200.0), tint: Some(-8.0) });
    r.exposure = Some(Exposure { exposure: 0.75, contrast: 12.0, brightness: 0.0, saturation: -20.0 });
    r.high_dynamic_range = Some(HighDynamicRange { highlights: 35.0, shadows: 20.0, whites: -10.0, blacks: 5.0 });
    r.clarity = Some(Clarity { amount: 30.0, structure: -15.0, ..Default::default() });
    r.dehaze = Some(Dehaze { amount: 25.0 });
    let crs = crs_values_from_recipe(&r, true, Some(1));
    let back = recipe_from_crs(&crs, true, Some(1));
    assert_eq!(back.white_balance, r.white_balance);
    assert_eq!(back.exposure, r.exposure);
    assert_eq!(back.high_dynamic_range, r.high_dynamic_range);
    assert_eq!(back.clarity, r.clarity);
    assert_eq!(back.dehaze, r.dehaze);
    // Non-RAW ignores Kelvin WB.
    assert!(recipe_from_crs(&crs, false, Some(1)).white_balance.is_none());

    // 2. Curves, ColorEditor, ColorBalance (HSL <-> OKLCh), B&W, Detail, Optics round-trip.
    let mut rich = EditRecipe::default();
    rich.set_curves(Some(Curves {
        rgb: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(0.25, 0.2), CurvePoint::new(0.75, 0.82), CurvePoint::new(1.0, 1.0)],
        blue: vec![CurvePoint::new(0.0, 0.05), CurvePoint::new(1.0, 0.95)],
        ..Default::default()
    }));
    let mut editor = ColorEditor::default();
    editor.set_band(ColorBand::Red, ColorAdjustment::new(15.0, -30.0, 10.0));
    editor.set_band(ColorBand::Cyan, ColorAdjustment::new(-9.0, 40.0, -5.0));
    rich.color_editor = Some(editor);
    rich.color_balance = Some(ColorBalance {
        shadows: ColorBalanceZone::new(250.0, 30.0, 0.0, -10.0),
        highlights: ColorBalanceZone::new(60.0, 20.0, 0.0, 5.0),
        midtones: ColorBalanceZone::new(150.0, 10.0, 0.0, 0.0),
        master: ColorBalanceZone::new(20.0, 5.0, 0.0, 8.0),
    });
    rich.sharpening = Some(Sharpening { amount: 300.0, radius: 1.5, threshold: 2.0, halo_suppression: 0.0 });
    rich.noise_reduction = Some(NoiseReduction { luminance: Some(40.0), color: Some(25.0), detail: Some(50.0) });
    rich.set_grain_full(Some(GrainFull { kind: GrainKind::Harsh, amount: 30.0, granularity: 40.0, hardness: 0.0, seed: 0 }));
    rich.purple_fringe = Some(PurpleFringe { amount: 50.0 });
    rich.set_vignette_full(Some(VignetteFull { amount: -30.0, midpoint: 40.0, roundness: 10.0, feather: 60.0, center_x: 0.0, center_y: 0.0 }));
    rich.lens = Some(LensCorrection { distortion: 12.0, light_falloff: 20.0, ..Default::default() });
    rich.keystone = Some(Keystone { vertical: 15.0, horizontal: -8.0, aspect: 100.0 });
    rich.geometry = Some(Geometry { angle: 2.5, crop: Some(NormalizedRect::new(0.1, 0.05, 0.7, 0.8)), ..Default::default() });

    let rich_crs = crs_values_from_recipe(&rich, true, Some(1));
    let rich_back = recipe_from_crs(&rich_crs, true, Some(1));
    assert_eq!(rich_back.curves_all().unwrap().rgb.len(), 4);
    assert!((rich_back.color_editor.as_ref().unwrap().band(ColorBand::Red).hue - 15.0).abs() <= 0.2);
    let cb = rich_back.color_balance.unwrap();
    let hue_dist = |a: f64, b: f64| {
        let d = (a - b).abs();
        d.min(360.0 - d)
    };
    assert!(hue_dist(cb.shadows.hue, 250.0) <= 2.0);
    assert!(hue_dist(cb.highlights.hue, 60.0) <= 2.0);
    assert_eq!(rich_back.noise_reduction, rich.noise_reduction);
    assert_eq!(rich_back.grain_full(), rich.grain_full());
    assert_eq!(rich_back.vignette_full(), rich.vignette_full());
    assert!(recipe_from_crs(&rich_crs, true, Some(6)).geometry.is_none(), "rotated file crop must not import");

    // 3. Full Adobe Lightroom XMP fixture parsed with quick-xml.
    let lightroom_xmp = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
    <x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 7.0-c000">
     <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
      <rdf:Description rdf:about=""
        xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
        crs:Version="15.0"
        crs:WhiteBalance="Custom"
        crs:Temperature="5350"
        crs:Tint="+11"
        crs:Exposure2012="+0.45"
        crs:Contrast2012="+18"
        crs:Highlights2012="-62"
        crs:Shadows2012="+40"
        crs:Whites2012="+7"
        crs:Blacks2012="-12"
        crs:Texture="+14"
        crs:Clarity2012="+9"
        crs:Dehaze="+6"
        crs:Saturation="-4"
        crs:SaturationAdjustmentOrange="+12"
        crs:HueAdjustmentBlue="-20"
        crs:Sharpness="40"
        crs:LuminanceSmoothing="15"
        crs:HasCrop="True"
        crs:CropTop="0.100000"
        crs:CropLeft="0.050000"
        crs:CropBottom="0.900000"
        crs:CropRight="0.950000"
        crs:CropAngle="-1.25"
        crs:HasSettings="True">
       <crs:ToneCurvePV2012>
        <rdf:Seq>
         <rdf:li>0, 0</rdf:li>
         <rdf:li>64, 58</rdf:li>
         <rdf:li>255, 255</rdf:li>
        </rdf:Seq>
       </crs:ToneCurvePV2012>
      </rdf:Description>
     </rdf:RDF>
    </x:xmpmeta>
    <?xpacket end="w"?>"#;

    let vals = extract_crs_settings(lightroom_xmp).unwrap();
    assert_eq!(vals.get("Exposure2012"), Some(&XmpValue::Text("+0.45".into())));
    assert_eq!(develop_state(lightroom_xmp).unwrap(), DevelopState::Foreign);

    let imported = recipe_from_crs(&vals, true, Some(1));
    assert_eq!(imported.white_balance, Some(WhiteBalance { temperature: Some(5350.0), tint: Some(11.0) }));
    assert!((imported.exposure.unwrap().exposure - 0.45).abs() < 1e-9);
    assert_eq!(imported.high_dynamic_range.unwrap().highlights, 62.0);
    assert_eq!(imported.high_dynamic_range.unwrap().shadows, 40.0);
    assert_eq!(imported.clarity.unwrap().structure, 14.0);
    assert_eq!(imported.clarity.unwrap().amount, 9.0);
    assert!((imported.color_editor.as_ref().unwrap().band(ColorBand::Blue).hue - (-6.0)).abs() < 1e-9);
    assert_eq!(imported.color_editor.as_ref().unwrap().band(ColorBand::Orange).saturation, 12.0);
    assert_eq!(imported.curves_all().unwrap().rgb.len(), 3);
    assert!((imported.sharpening.unwrap().amount - (40.0 / 0.15)).abs() < 1e-6);
    assert_eq!(imported.noise_reduction.unwrap().luminance, Some(15.0));
    assert!((imported.geometry.unwrap().angle - (-1.25)).abs() < 1e-9);
    assert!((imported.geometry.unwrap().crop.unwrap().height - 0.8).abs() < 1e-9);

    // 4. mirume:crsHash ownership detection (None / Ours / Foreign).
    let no_crs = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about=""/></rdf:RDF></x:xmpmeta>"#;
    assert_eq!(develop_state(no_crs).unwrap(), DevelopState::None);

    let canon = canonical_crs(&vals);
    let digest = crs_hash(&canon);
    assert_eq!(digest.len(), 32);
    let ours_xmp = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:mirume="http://ns.laux.wtf/mirume/1.0/" crs:Exposure2012="+0.50" mirume:crsHash="{}"/></rdf:RDF></x:xmpmeta>"#,
        crs_hash("Exposure2012=+0.50")
    );
    assert_eq!(develop_state(ours_xmp.as_bytes()).unwrap(), DevelopState::Ours);

    // Structured crs: element forces Foreign even if text properties match.
    let structured_xmp = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:mirume="http://ns.laux.wtf/mirume/1.0/" crs:Exposure2012="+0.50" mirume:crsHash="{}"><crs:Look><rdf:Description crs:Name="Adobe Color"/></crs:Look></rdf:Description></rdf:RDF></x:xmpmeta>"#,
        crs_hash("Exposure2012=+0.50")
    );
    assert_eq!(develop_state(structured_xmp.as_bytes()).unwrap(), DevelopState::Foreign);
}

#[test]
fn multichannel_levels_and_curves_cpu_behavior() {
    let neutral_px = vec![[0.18f32, 0.18, 0.18, 1.0]; 16];

    // Red-only Levels boosts Red without affecting Green or Blue.
    let r_levels = EditRecipe {
        levels: Some(Levels::from_channels(
            LevelsChannel::default(),
            LevelsChannel { midtone: 2.0, ..Default::default() },
            LevelsChannel::default(),
            LevelsChannel::default(),
        )),
        ..Default::default()
    };
    let out_r = render_cpu(&neutral_px, 4, 4, &r_levels, MomentsQuality::Full);
    assert!(out_r[0][0] > 0.30, "red channel boosted: {:?}", out_r[0]);
    assert!((out_r[0][1] - 0.18).abs() < 1e-4, "green untouched: {:?}", out_r[0]);
    assert!((out_r[0][2] - 0.18).abs() < 1e-4, "blue untouched: {:?}", out_r[0]);

    // Luma-only Curve scales a coloured pixel proportionally (preserves hue/chromaticity).
    let color_px = vec![[0.4f32, 0.2, 0.1, 1.0]; 16];
    let mut luma_recipe = EditRecipe::default();
    luma_recipe.set_curves(Some(Curves {
        luma: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(0.5, 0.7), CurvePoint::new(1.0, 1.0)],
        ..Default::default()
    }));
    let out_luma = render_cpu(&color_px, 4, 4, &luma_recipe, MomentsQuality::Full);
    assert!(out_luma[0][0] > color_px[0][0], "luma curve lifted brightness");
    let ratio_rg = out_luma[0][0] / out_luma[0][1];
    let ratio_gb = out_luma[0][1] / out_luma[0][2];
    assert!((ratio_rg - 2.0).abs() < 1e-4, "chromaticity R/G preserved: {ratio_rg}");
    assert!((ratio_gb - 2.0).abs() < 1e-4, "chromaticity G/B preserved: {ratio_gb}");
}

#[test]
fn history_and_tone_curve_endpoint_checks() {
    let mut h = EditHistory::default();
    let r1 = EditRecipe { exposure: Some(Exposure { exposure: 1.0, ..Default::default() }), ..Default::default() };
    assert!(h.push(r1.clone()));
    assert!(!h.push(r1));
    assert!(h.can_undo());
    assert!(h.undo().unwrap().is_identity());
    assert_eq!(h.redo().unwrap().exposure.unwrap().exposure, 1.0);

    assert!(ToneCurve::default().is_identity());
    let crushed = ToneCurve { points: vec![CurvePoint::new(0.2, 0.0), CurvePoint::new(1.0, 1.0)] };
    assert!(!crushed.is_identity());
    // Swift EditRecipe.swift:293 drops a curve channel as identity iff every point satisfies |x - y| < 1e-9.
    let on_diag = ToneCurve { points: vec![CurvePoint::new(0.2, 0.2), CurvePoint::new(1.0, 1.0)] };
    assert!(on_diag.is_identity());
    let off_diag = ToneCurve { points: vec![CurvePoint::new(0.2, 0.2 + 1e-6), CurvePoint::new(1.0, 1.0)] };
    assert!(!off_diag.is_identity());
}

#[test]
fn crs_import_handles_hostile_garbage_without_panicking_or_out_of_range() {
    use mirume_develop::CrsValues;
    let mut vals = CrsValues::new();
    for (k, v) in [
        ("Exposure2012", XmpValue::Text("abc".into())),
        ("Contrast2012", XmpValue::Text(String::new())),
        ("Saturation", XmpValue::Text("nan".into())),
        ("Highlights2012", XmpValue::Text("1e999".into())),
        ("Shadows2012", XmpValue::Text("+".into())),
        ("Whites2012", XmpValue::Text("--5".into())),
        ("Temperature", XmpValue::Text("hot".into())),
        ("Tint", XmpValue::Text("∞".into())),
        ("Clarity2012", XmpValue::Text("9999".into())),
        ("Dehaze", XmpValue::Text("-9999".into())),
        (
            "ToneCurvePV2012",
            XmpValue::List(vec![
                String::new(),
                "x, y".into(),
                "1,2,3".into(),
                "300, -40".into(),
                "10, 10".into(),
                "10, 20".into(),
            ]),
        ),
        ("ToneCurvePV2012Red", XmpValue::List(vec!["5, 5".into()])),
        ("HueAdjustmentRed", XmpValue::Text("1000".into())),
        ("SaturationAdjustmentRed", XmpValue::Text("-1000".into())),
        ("SplitToningShadowHue", XmpValue::Text("720.5".into())),
        ("SplitToningShadowSaturation", XmpValue::Text("500".into())),
        ("Sharpness", XmpValue::Text("900".into())),
        ("SharpenRadius", XmpValue::Text("-4".into())),
        ("GrainAmount", XmpValue::Text("1000000".into())),
        ("HasCrop", XmpValue::Text("True".into())),
        ("CropTop", XmpValue::Text("0.9".into())),
        ("CropBottom", XmpValue::Text("0.1".into())),
        ("CropLeft", XmpValue::Text("x".into())),
        ("CropRight", XmpValue::Text("2".into())),
        ("CropAngle", XmpValue::Text("400".into())),
        ("PerspectiveVertical", XmpValue::List(vec!["wrong".into()])),
    ] {
        vals.insert(k.into(), v);
    }

    let recipe = recipe_from_crs(&vals, true, None);
    assert!(recipe.exposure.is_none());
    assert!(recipe.clarity.map_or(0.0, |c| c.amount) <= 100.0);
    assert!(recipe.dehaze.map_or(0.0, |d| d.amount) >= -100.0);
    assert!(recipe.geometry.map_or(0.0, |g| g.angle.abs()) <= 45.0);
    assert!(recipe.geometry.and_then(|g| g.crop).is_none());
    for pt in recipe.curves_all().map_or_else(Vec::new, |c| c.rgb) {
        assert!((0.0..=1.0).contains(&pt.x) && (0.0..=1.0).contains(&pt.y));
    }
    assert!(recipe.sharpening.map_or(0.0, |s| s.amount) <= 1000.0);
    assert!(recipe.sharpening.map_or(1.0, |s| s.radius) >= Sharpening::RADIUS_MIN);
    assert!(recipe.grain.map_or(0.0, |g| g.amount) <= 100.0);
    assert!(recipe.to_canonical_json_bytes().is_ok());
}

#[test]
fn swift_wire_escaping_f32_scientific_brush_curve_identity_and_lenient_process_version() {
    // 1. Forward-slash escaping in layer names, LUT names, and write_canonical_json (matching Swift JSONEncoder([.sortedKeys])).
    let mut slash_recipe = EditRecipe::default();
    slash_recipe.luts = Some(vec![LutEntry {
        digest: "abcd1234".into(),
        name: "Film / Kodak / Portra".into(),
        input_domain: LutDomain::DisplaySrgb,
        intensity: 80.0,
        is_enabled: true,
    }]);
    let mut layer = MaskLayer::new("Sky / Foreground", SwiftMask::default(), EditRecipe::default());
    layer.id = "11111111-1111-4111-8111-111111111111".into();
    slash_recipe.mask_layers = Some(vec![layer]);

    let bytes = slash_recipe.to_canonical_json_bytes().unwrap();
    let json = std::str::from_utf8(&bytes).unwrap();
    let expected_slash_json = r#"{"layers":[{"adjustments":{"schema":1},"id":"11111111-1111-4111-8111-111111111111","isEnabled":true,"mask":{"components":[],"feather":0},"name":"Sky \/ Foreground","opacity":100}],"luts":[{"digest":"abcd1234","inputDomain":"displaySRGB","intensity":80,"isEnabled":true,"name":"Film \/ Kodak \/ Portra"}],"schema":1}"#;
    assert_eq!(json, expected_slash_json, "canonical JSON must escape '/' as '\\/' matching Swift");
    let expected_hash = mirume_core::team::hex_lower(&Sha256::digest(expected_slash_json.as_bytes()));
    assert_eq!(slash_recipe.content_hash(), expected_hash);

    // Deserialization reads both escaped "\/" and unescaped "/" identically.
    let back_escaped = EditRecipe::from_json_bytes(json.as_bytes()).unwrap();
    let unescaped_json = json.replace(r#"\/"#, "/");
    let back_unescaped = EditRecipe::from_json_bytes(unescaped_json.as_bytes()).unwrap();
    assert_eq!(back_escaped.mask_layers.as_ref().unwrap()[0].name, "Sky / Foreground");
    assert_eq!(back_escaped.luts.as_ref().unwrap()[0].name, "Film / Kodak / Portra");
    assert_eq!(back_escaped, back_unescaped);
    assert_eq!(back_escaped.content_hash(), back_unescaped.content_hash());

    // write_canonical_json helper also escapes '/' as '\/' and formats small exponents as 1e-05.
    let val = serde_json::json!({"b/c": "Sky / Clouds", "a": 1e-5_f64});
    let mut canon_buf = Vec::new();
    mirume_develop::recipe::write_canonical_json(&val, &mut canon_buf);
    assert_eq!(
        std::str::from_utf8(&canon_buf).unwrap(),
        r#"{"a":1e-05,"b\/c":"Sky \/ Clouds"}"#
    );

    // 2. LookMatch f32 single-precision shortest formatting & 2-digit scientific exponents (1e-05, -1e-05, 1.5e-05).
    let mut coeffs = vec![0.0f32; LookMatch::COEFFICIENT_COUNT];
    coeffs[0] = 0.12345679_f32;
    coeffs[1] = 0.01_f32;
    coeffs[2] = 1e-5_f32;
    coeffs[3] = -1.5e-5_f32;
    coeffs[4] = 0.0001_f32;
    coeffs[5] = 1e-6_f32;
    let lm_recipe = EditRecipe {
        look_match: Some(LookMatch {
            name: "Ref / A".into(),
            take: "balanced_lut".into(),
            strength: 90.0,
            is_enabled: true,
            coefficients: coeffs.clone(),
        }),
        ..Default::default()
    };
    let lm_json = String::from_utf8(lm_recipe.to_canonical_json_bytes().unwrap()).unwrap();
    assert!(
        lm_json.contains("[0.12345679,0.01,1e-05,-1.5e-05,0.0001,1e-06,0,"),
        "f32 LookMatch coefficients must use shortest f32 & Swift e-05 exponent: {lm_json}"
    );
    assert!(!lm_json.contains("0.123456791"), "must not emit f64-widened garbage digits: {lm_json}");
    assert!(!lm_json.contains("0.009999999"), "must not emit f64-widened 0.01f32: {lm_json}");
    assert!(lm_json.contains(r#""name":"Ref \/ A""#), "slash escaped in LookMatch name: {lm_json}");
    let lm_back = EditRecipe::from_json_bytes(lm_json.as_bytes()).unwrap();
    assert_eq!(lm_back.look_match.as_ref().unwrap().coefficients, coeffs);

    // 3. BrushStroke omits pressures/pressureSizes/pressureFlows when pressures is None, emits all 3 when Some.
    let no_pressure = BrushStroke::new(vec![NormalizedPoint::new(0.25, 0.5)], 0.05);
    let mut with_pressure = no_pressure.clone();
    with_pressure.pressures = Some(vec![0.75]);
    with_pressure.pressure_sizes = true;
    with_pressure.pressure_flows = false;

    let mut comp = MaskComponent::new(MaskShape::Brush(BrushStrokes {
        strokes: vec![no_pressure, with_pressure],
    }));
    comp.id = "22222222-2222-4222-8222-222222222222".into();
    let mut brush_layer = MaskLayer::new(
        "Brush",
        SwiftMask { components: vec![comp], feather: 0.0 },
        EditRecipe::default(),
    );
    brush_layer.id = "33333333-3333-4333-8333-333333333333".into();
    let brush_recipe = EditRecipe { mask_layers: Some(vec![brush_layer]), ..Default::default() };
    let brush_json = String::from_utf8(brush_recipe.to_canonical_json_bytes().unwrap()).unwrap();
    assert!(
        brush_json.contains(
            r#"{"flow":100,"hardness":50,"isEraser":false,"points":[{"x":0.25,"y":0.5}],"radius":0.05},{"flow":100,"hardness":50,"isEraser":false,"points":[{"x":0.25,"y":0.5}],"pressureFlows":false,"pressureSizes":true,"pressures":[0.75],"radius":0.05}"#
        ),
        "BrushStroke pressure fields mismatch: {brush_json}"
    );
    let brush_back = EditRecipe::from_json_bytes(brush_json.as_bytes()).unwrap();
    assert_eq!(brush_back, brush_recipe);

    // 4. Curve identity rule (EditRecipe.swift:293): |x - y| < 1e-9 without requiring (0,0)/(1,1) endpoints.
    let mut diag_curve_recipe = EditRecipe::default();
    diag_curve_recipe.set_curves(Some(Curves {
        rgb: vec![CurvePoint::new(0.15, 0.15), CurvePoint::new(0.5, 0.5 + 1e-10), CurvePoint::new(0.85, 0.85)],
        luma: vec![CurvePoint::new(0.2, 0.2), CurvePoint::new(0.8, 0.8)],
        ..Default::default()
    }));
    assert!(diag_curve_recipe.is_identity(), "diagonal curve with |x - y| < 1e-9 must normalize to identity");
    assert!(diag_curve_recipe.normalized().curves_all().is_none());

    let mut non_diag_curve = EditRecipe::default();
    non_diag_curve.set_curves(Some(Curves {
        rgb: vec![CurvePoint::new(0.2, 0.25), CurvePoint::new(0.8, 0.8)],
        ..Default::default()
    }));
    assert!(!non_diag_curve.is_identity());
    assert!(non_diag_curve.normalized().curves_all().is_some());

    // 5. Lenient ProcessVersion deserialization (Design Rule 6): "v2" / "v99" load without error,
    //    default process_version to ProcessVersion::V1 (keeping ProcessVersion Copy), and preserve unknown version.
    fn assert_copy<T: Copy>(_: T) {}
    assert_copy(ProcessVersion::V1);

    let pv_v2: ProcessVersion = serde_json::from_str(r#""v2""#).expect("ProcessVersion lenient decode");
    assert_eq!(pv_v2, ProcessVersion::V1);

    let future_v2 = br#"{"schema":1,"processVersion":"v2","exposure":{"exposure":0.75}}"#;
    let decoded_v2 = EditRecipe::from_json_bytes(future_v2).expect("v2 recipe must load leniently");
    assert_eq!(decoded_v2.process_version, ProcessVersion::V1);
    assert_eq!(decoded_v2.unknown_process_version.as_deref(), Some("v2"));
    assert!((decoded_v2.exposure.unwrap().exposure - 0.75).abs() < 1e-9);
    let roundtrip_v2 = String::from_utf8(decoded_v2.to_canonical_json_bytes().unwrap()).unwrap();
    assert!(
        roundtrip_v2.contains(r#""processVersion":"v2""#),
        "unknown future processVersion must survive round-trip: {roundtrip_v2}"
    );

    let future_v99 = br#"{"schema":1,"processVersion":"v99","exposure":{"contrast":10}}"#;
    let decoded_v99 = EditRecipe::from_json_bytes(future_v99).expect("v99 recipe must load leniently");
    assert_eq!(decoded_v99.process_version, ProcessVersion::V1);
    assert_eq!(decoded_v99.unknown_process_version.as_deref(), Some("v99"));
}

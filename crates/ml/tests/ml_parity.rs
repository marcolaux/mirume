//! Unit and integration parity tests for `mirume-ml`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mirume_fsio::write::WriteGate;
use mirume_ml::{
    AiMaskCache, CachedVisionService, DetectedFaceLandmarks, DeterministicMockVision,
    FEATURE_PRINT_DIM, FaceLandmarkProvider, FeaturePrint768, FeaturePrintProvider,
    HorizonProvider, InstanceSegmentation, MaskKind, MlError, MlResult, R8Mask, Rgba8Image,
    Rgba8ImageView, SegmentationProvider, VisionBackend, build_cache_key, complete_face_oval,
    decode_r8_pixels, encode_r8_pixels, hash_selection_prompt, linear_to_srgb_u8,
    vision_bbox_to_top_left, vision_landmark_point_to_top_left,
};

// ---- Test image builders ---------------------------------------------------------

/// Creates a synthetic 256x256 sRGB image with two well-separated foreground objects
/// (a red circle on the left and a blue square on the right) over a neutral dark backdrop.
fn synthetic_two_object_scene(w: u32, h: u32) -> Rgba8Image {
    let mut data = vec![0u8; w as usize * h as usize * 4];
    let left_cx = w as f32 * 0.28;
    let left_cy = h as f32 * 0.50;
    let left_r = w as f32 * 0.14;

    let rx0 = (w as f32 * 0.60) as u32;
    let rx1 = (w as f32 * 0.84) as u32;
    let ry0 = (h as f32 * 0.32) as u32;
    let ry1 = (h as f32 * 0.68) as u32;

    for y in 0..h {
        for x in 0..w {
            let idx = (y as usize * w as usize + x as usize) * 4;
            let dx = x as f32 - left_cx;
            let dy = y as f32 - left_cy;
            let in_circle = dx * dx + dy * dy <= left_r * left_r;
            let in_square = x >= rx0 && x < rx1 && y >= ry0 && y < ry1;

            let rgba = if in_circle {
                [225, 45, 45, 255]
            } else if in_square {
                [40, 95, 235, 255]
            } else {
                [24, 28, 34, 255]
            };
            data[idx..idx + 4].copy_from_slice(&rgba);
        }
    }
    Rgba8Image::new(w, h, data).expect("valid RGBA8 scene")
}

/// Creates a synthetic portrait-like sRGB image with a warm skin-toned oval head,
/// dark eyes, mouth, and shoulders over a cool dark background.
fn synthetic_portrait_scene(w: u32, h: u32) -> Rgba8Image {
    let mut data = vec![0u8; w as usize * h as usize * 4];
    let cx = w as f32 * 0.50;
    let head_cy = h as f32 * 0.42;
    let head_rx = w as f32 * 0.17;
    let head_ry = h as f32 * 0.22;

    let left_eye = (cx - head_rx * 0.36, head_cy - head_ry * 0.12);
    let right_eye = (cx + head_rx * 0.36, head_cy - head_ry * 0.12);
    let eye_r = head_rx * 0.14;

    for y in 0..h {
        for x in 0..w {
            let idx = (y as usize * w as usize + x as usize) * 4;
            let xf = x as f32;
            let yf = y as f32;

            let hdx = (xf - cx) / head_rx;
            let hdy = (yf - head_cy) / head_ry;
            let in_head = hdx * hdx + hdy * hdy <= 1.0;

            let sdx = (xf - cx) / (w as f32 * 0.30);
            let sdy = (yf - h as f32 * 0.85) / (h as f32 * 0.26);
            let in_shoulders = sdx * sdx + sdy * sdy <= 1.0;

            let in_left_eye =
                (xf - left_eye.0).powi(2) + (yf - left_eye.1).powi(2) <= eye_r * eye_r;
            let in_right_eye =
                (xf - right_eye.0).powi(2) + (yf - right_eye.1).powi(2) <= eye_r * eye_r;

            let mdx = (xf - cx) / (head_rx * 0.32);
            let mdy = (yf - (head_cy + head_ry * 0.45)) / (head_ry * 0.08);
            let in_mouth = mdx * mdx + mdy * mdy <= 1.0;

            let rgba = if in_left_eye || in_right_eye {
                [35, 30, 28, 255]
            } else if in_mouth {
                [175, 78, 72, 255]
            } else if in_head {
                [218, 168, 136, 255]
            } else if in_shoulders {
                [56, 86, 130, 255]
            } else {
                [26, 36, 52, 255]
            };
            data[idx..idx + 4].copy_from_slice(&rgba);
        }
    }
    Rgba8Image::new(w, h, data).expect("valid RGBA8 portrait")
}

/// Creates a synthetic landscape with a tilted horizon line at `tilt_deg`.
fn synthetic_tilted_horizon(w: u32, h: u32, tilt_deg: f64) -> Rgba8Image {
    let mut data = vec![0u8; w as usize * h as usize * 4];
    let slope = tilt_deg.to_radians().tan();
    let cx = w as f64 * 0.5;
    let cy = h as f64 * 0.5;

    for y in 0..h {
        for x in 0..w {
            let horizon_y = cy + (x as f64 - cx) * slope;
            let rgba = if (y as f64) < horizon_y {
                [110, 175, 235, 255]
            } else {
                [38, 72, 46, 255]
            };
            let idx = (y as usize * w as usize + x as usize) * 4;
            data[idx..idx + 4].copy_from_slice(&rgba);
        }
    }
    Rgba8Image::new(w, h, data).expect("valid horizon scene")
}

// ---- 1. R8Mask, linear->sRGB proxy, and InstanceSegmentation tests ---------------

#[test]
fn linear_rgba_f32_downscale_and_srgb_encode() {
    let w = 200u32;
    let h = 100u32;
    let mut linear = vec![0.0f32; w as usize * h as usize * 4];
    for px in linear.as_chunks_mut::<4>().0.iter_mut() {
        // Linear 0.214041 -> sRGB ~0.5 (127-128).
        px[0] = 0.214_041;
        px[1] = 1.0;
        px[2] = 0.0;
        px[3] = 1.0;
    }

    let proxy = Rgba8ImageView::from_linear_rgba_f32(w, h, &linear, 100)
        .expect("downscale linear RGBA f32");
    assert_eq!(proxy.width, 100);
    assert_eq!(proxy.height, 50);
    let center = proxy.as_view().pixel(50, 25);
    assert!((center[0] as i32 - 128).abs() <= 1, "expected ~128 sRGB mid-grey, got {}", center[0]);
    assert_eq!(center[1], 255);
    assert_eq!(center[2], 0);
    assert_eq!(center[3], 255);
    assert_eq!(linear_to_srgb_u8(0.0), 0);
    assert_eq!(linear_to_srgb_u8(1.0), 255);
}

#[test]
fn r8_mask_bilinear_resize_union_invert_and_bbox() {
    // 2x2 mask: top-left=0, top-right=255, bottom-left=255, bottom-right=0
    let mask = R8Mask::new(2, 2, vec![0, 255, 255, 0]).expect("valid 2x2 mask");

    // Pixel centers: (0.25, 0.25) -> 0.0; (0.75, 0.25) -> 1.0; center (0.5, 0.5) -> 0.5
    assert!((mask.sample_normalized(0.25, 0.25) - 0.0).abs() < 1e-4);
    assert!((mask.sample_normalized(0.75, 0.25) - 1.0).abs() < 1e-4);
    assert!((mask.sample_normalized(0.50, 0.50) - 0.5).abs() < 1e-4);

    // Resize to 8x8 preserves center blend and dimensions.
    let upscaled = mask.resize_to(8, 8);
    assert_eq!((upscaled.width, upscaled.height), (8, 8));
    assert!((upscaled.sample_normalized(0.5, 0.5) - 0.5).abs() < 0.05);

    // Invert
    let inv = mask.invert();
    assert_eq!(inv.pixels, vec![255, 0, 0, 255]);

    // Union of mask and its inverse is solid 255.
    let full = mask.union(&inv);
    assert_eq!(full.pixels, vec![255, 255, 255, 255]);

    // Bounding box on a 10x8 mask with a 3x2 active patch at (4, 3).
    let mut box_mask = R8Mask::empty(10, 8);
    assert_eq!(box_mask.bounding_box(1), None);
    for y in 3..5 {
        for x in 4..7 {
            box_mask.pixels[y * 10 + x] = 200;
        }
    }
    assert_eq!(box_mask.bounding_box(128), Some([4, 3, 3, 2]));
    assert_eq!(box_mask.bounding_box(220), None);

    let norm = box_mask.normalized_bounding_box(128, 1).expect("normalized bbox");
    assert!((norm[0] - 0.3).abs() < 1e-5);
    assert!((norm[1] - 0.25).abs() < 1e-5);
    assert!((norm[2] - 0.5).abs() < 1e-5);
    assert!((norm[3] - 0.5).abs() < 1e-5);
}

#[test]
fn instance_segmentation_positive_negative_and_bbox_selection() {
    let w = 100u32;
    let h = 100u32;

    // Instance 1: left box [10..40, 20..80]
    let mut m1 = R8Mask::empty(w, h);
    for y in 20..80 {
        for x in 10..40 {
            m1.pixels[(y * w + x) as usize] = 255;
        }
    }
    // Instance 2: right box [60..90, 20..80]
    let mut m2 = R8Mask::empty(w, h);
    for y in 20..80 {
        for x in 60..90 {
            m2.pixels[(y * w + x) as usize] = 255;
        }
    }

    let seg = InstanceSegmentation::from_masks(w, h, vec![(1, m1.clone()), (2, m2.clone())]);
    assert_eq!(seg.instances.len(), 2);

    // Click on left instance only.
    let left_only = seg.select_at(0.25, 0.50).expect("hit left instance");
    assert!(left_only.sample_normalized(0.25, 0.50) > 0.9);
    assert!(left_only.sample_normalized(0.75, 0.50) < 0.05);

    // Click on background misses.
    assert!(seg.select_at(0.50, 0.50).is_none());

    // Positive on both + negative on right => leaves left instance only.
    let filtered = seg
        .select_with_prompts(&[[0.25, 0.50], [0.75, 0.50]], &[[0.75, 0.50]], None)
        .expect("left remains after excluding right");
    assert!(filtered.sample_normalized(0.25, 0.50) > 0.9);
    assert!(filtered.sample_normalized(0.75, 0.50) < 0.05);

    // Bounding box covering both instances + negative click on left => leaves right instance only.
    let box_minus_left = seg
        .select_with_prompts(&[], &[[0.25, 0.50]], Some([0.05, 0.10, 0.90, 0.80]))
        .expect("right remains inside bbox");
    assert!(box_minus_left.sample_normalized(0.75, 0.50) > 0.9);
    assert!(box_minus_left.sample_normalized(0.25, 0.50) < 0.05);

    // Overlapping/hierarchical instances (outer composite [10..90] + inner sub-instance [60..90]):
    // positive click on left half of outer composite + negative click on inner sub-instance
    // must pixel-wise subtract the inner sub-instance from the composite mask!
    let mut outer = R8Mask::empty(w, h);
    for y in 20..80 {
        for x in 10..90 {
            outer.pixels[(y * w + x) as usize] = 255;
        }
    }
    let hier = InstanceSegmentation::from_masks(w, h, vec![(1, outer), (2, m2)]);
    let carved = hier
        .select_with_prompts(&[[0.25, 0.50]], &[[0.75, 0.50]], None)
        .expect("carved outer minus inner");
    assert!(carved.sample_normalized(0.25, 0.50) > 0.9, "positive region kept");
    assert!(carved.sample_normalized(0.75, 0.50) < 0.05, "negative sub-instance subtracted");
}

#[test]
fn oklab_salient_region_fallback_soft_sky_negative_exclusion_and_bbox_seed_sampling() {
    use mirume_ml::salient_region_fallback;

    // 1) Smooth sky gradient over dark green foliage: clicking sky selects sky with soft edges,
    //    rejects foliage, and honors negative exclusion points.
    let (w, h) = (128u32, 128u32);
    let mut sky_scene = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let rgba = if y < 68 {
                let t = y as f32 / 68.0;
                [
                    (92.0 + 36.0 * t) as u8,
                    (158.0 + 30.0 * t) as u8,
                    (232.0 + 14.0 * t) as u8,
                    255,
                ]
            } else {
                [36, 74, 42, 255]
            };
            sky_scene[idx..idx + 4].copy_from_slice(&rgba);
        }
    }
    let sky_img = Rgba8Image::new(w, h, sky_scene).expect("sky scene");
    let sky_mask = salient_region_fallback(&sky_img.as_view(), &[[0.25, 0.25]], &[], None)
        .expect("sky fallback");
    assert!(sky_mask.sample_normalized(0.25, 0.25) > 0.9, "clicked sky selected");
    assert!(sky_mask.sample_normalized(0.75, 0.30) > 0.5, "gradient sky across horizon selected");
    assert!(sky_mask.sample_normalized(0.50, 0.80) < 0.05, "green foliage rejected");
    // Must produce smooth feathered values (not just hard 0/255 binary pixels).
    assert!(
        sky_mask.pixels.iter().any(|&p| (8..=247).contains(&p)),
        "expected soft feathered intermediate alpha values"
    );

    // Adding a negative point on the right sky carves out the right half while keeping the left half.
    let sky_minus_right =
        salient_region_fallback(&sky_img.as_view(), &[[0.20, 0.25]], &[[0.82, 0.25]], None)
            .expect("sky with negative point");
    assert!(sky_minus_right.sample_normalized(0.20, 0.25) > 0.85);
    assert!(sky_minus_right.sample_normalized(0.82, 0.25) < 0.15);

    // 2) `bbox` WITHOUT `positive_pts` around the left red circle in `synthetic_two_object_scene`:
    //    must sample center as positive seeds and outside border as negative seeds, selecting the
    //    red circle rather than returning a solid white rectangle!
    let two_obj = synthetic_two_object_scene(128, 128);
    let bbox = [0.10, 0.30, 0.36, 0.40];
    let bbox_mask = salient_region_fallback(&two_obj.as_view(), &[], &[], Some(bbox))
        .expect("bbox-only salient fallback");
    assert!(
        bbox_mask.sample_normalized(0.28, 0.50) > 0.85,
        "red circle center inside bbox must be selected"
    );
    assert!(
        bbox_mask.sample_normalized(0.12, 0.32) < 0.15,
        "dark background corner inside bbox must be excluded (not a solid white rectangle)"
    );
    assert!(
        bbox_mask.sample_normalized(0.72, 0.50) == 0.0,
        "pixels outside bbox must remain zero"
    );
}

// ---- 2. Vision bottom-left -> top-left transform & forehead oval completion ------

#[test]
fn vision_coordinate_flip_and_forehead_oval_completion() {
    // Vision bbox (bottom-left origin): x=0.25, y=0.20, w=0.30, h=0.40
    // Vision top edge = 0.20 + 0.40 = 0.60 => top-left y = 1.0 - 0.60 = 0.40
    let vision_bbox = [0.25f32, 0.20, 0.30, 0.40];
    let top_left_bbox = vision_bbox_to_top_left(
        vision_bbox[0],
        vision_bbox[1],
        vision_bbox[2],
        vision_bbox[3],
    );
    assert!((top_left_bbox[0] - 0.25).abs() < 1e-6);
    assert!((top_left_bbox[1] - 0.40).abs() < 1e-6);
    assert!((top_left_bbox[2] - 0.30).abs() < 1e-6);
    assert!((top_left_bbox[3] - 0.40).abs() < 1e-6);

    // Point at top-center of face bbox in Vision coords: (0.5, 1.0) -> image top-left (0.40, 0.40)
    let top_center = vision_landmark_point_to_top_left(vision_bbox, [0.5, 1.0]);
    assert!((top_center[0] - 0.40).abs() < 1e-6);
    assert!((top_center[1] - 0.40).abs() < 1e-6);

    // Point at bottom-center (chin) in Vision coords: (0.5, 0.0) -> image top-left (0.40, 0.80)
    let chin = vision_landmark_point_to_top_left(vision_bbox, [0.5, 0.0]);
    assert!((chin[0] - 0.40).abs() < 1e-6);
    assert!((chin[1] - 0.80).abs() < 1e-6);

    // Forehead completion closes open jawline above the eyebrows (smaller Y in top-left coords).
    let jawline = vec![
        [0.27, 0.56],
        [0.31, 0.72],
        [0.40, 0.80],
        [0.49, 0.72],
        [0.53, 0.56],
    ];
    let left_brow = vec![[0.31, 0.51], [0.36, 0.49]];
    let right_brow = vec![[0.44, 0.49], [0.49, 0.51]];

    let closed = complete_face_oval(&jawline, top_left_bbox, &left_brow, &right_brow);
    assert!(closed.len() > jawline.len(), "forehead arc points should be appended");

    let min_y = closed.iter().map(|p| p[1]).reduce(f32::min).expect("non-empty oval");
    assert!(
        min_y < 0.49,
        "completed forehead crown (y={min_y}) must sit above eyebrows (y=0.49)"
    );
    assert!(closed.iter().all(|&[x, y]| (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)));

    // Empty jawline fallback synthesizes a closed 24-point oval from bbox.
    let fallback_oval = complete_face_oval(&[], top_left_bbox, &[], &[]);
    assert_eq!(fallback_oval.len(), 24);
}

// ---- 3. FeaturePrint768 normalization, cosine similarity, and f16 packing --------

#[test]
fn feature_print_norm_cosine_and_f16_roundtrip() {
    let mut vals_a = [0.0f32; FEATURE_PRINT_DIM];
    let mut vals_b = [0.0f32; FEATURE_PRINT_DIM];
    for i in 0..FEATURE_PRINT_DIM {
        vals_a[i] = ((i as f32) * 0.031).sin();
        vals_b[i] = ((i as f32) * 0.031).cos();
    }
    let a = FeaturePrint768::new(vals_a, 2);
    let b = FeaturePrint768::new(vals_b, 2);

    let a_norm = a.l2_normalized();
    assert!((a_norm.l2_norm() - 1.0).abs() < 1e-4);
    assert!((a.cosine_similarity(&a_norm) - 1.0).abs() < 1e-5);
    assert!(a.cosine_similarity(&b).abs() < 0.15);

    let f16_bytes = a_norm.to_f16_bytes();
    assert_eq!(f16_bytes.len(), FEATURE_PRINT_DIM * 2);
    let unpacked = FeaturePrint768::from_f16_bytes(&f16_bytes, 2).expect("decode f16");
    assert!(a_norm.cosine_similarity(&unpacked) > 0.9999);

    // Non-768 input adapts cleanly to 768 elements.
    let adapted = FeaturePrint768::from_slice_adapted(&[1.0, 2.0, 3.0, 4.0], 2);
    assert_eq!(adapted.values.len(), FEATURE_PRINT_DIM);
    assert!((adapted.values[0] - 1.0).abs() < 1e-5);
    assert!((adapted.values[FEATURE_PRINT_DIM - 1] - 4.0).abs() < 1e-5);
}

// ---- 4. AiMaskCache (`WriteGate`, RLE, LRU budget) & CachedVisionService ---------

#[test]
fn r8_packbits_rle_roundtrip_and_compression() {
    // Typical mask: mostly 0 with a solid 255 block in the middle.
    let mut flat_mask = vec![0u8; 256 * 256];
    for y in 64..192 {
        for x in 64..192 {
            flat_mask[y * 256 + x] = 255;
        }
    }
    let encoded = encode_r8_pixels(&flat_mask);
    assert!(
        encoded.len() < flat_mask.len() / 10,
        "expected >= 10x compression on flat mask, got {} vs {}",
        encoded.len(),
        flat_mask.len()
    );
    let decoded = decode_r8_pixels(&encoded, flat_mask.len()).expect("decode RLE mask");
    assert_eq!(decoded, flat_mask);

    // High-entropy noise falls back cleanly to raw passthrough and still round-trips.
    let noise: Vec<u8> =
        (0..1024u32).map(|i| (i.wrapping_mul(1_103_515_245).wrapping_add(12_345) >> 16) as u8).collect();
    let encoded_noise = encode_r8_pixels(&noise);
    let decoded_noise = decode_r8_pixels(&encoded_noise, noise.len()).expect("decode noise mask");
    assert_eq!(decoded_noise, noise);
}

#[test]
fn ai_mask_cache_write_gate_persistence_and_lru_eviction() {
    let dir = tempfile::tempdir().expect("tempdir");
    let own = dir.path().join("own");
    let src = dir.path().join("photos");
    std::fs::create_dir_all(&own).expect("create own");
    std::fs::create_dir_all(&src).expect("create src");

    let gate = WriteGate::new();
    gate.allow(&own).expect("allow own");
    gate.protect(&src).expect("protect src");

    // Refused inside protected source root and outside allowed roots.
    assert!(matches!(
        AiMaskCache::open(&src.join("thumbs.sqlite"), &gate),
        Err(MlError::WriteRefused(_))
    ));
    assert!(matches!(
        AiMaskCache::open(&dir.path().join("thumbs.sqlite"), &gate),
        Err(MlError::WriteRefused(_))
    ));

    // Allowed inside `own/thumbs.sqlite` and survives reopen.
    let db_path = own.join("thumbs.sqlite");
    let mask = R8Mask::filled(32, 32, 200);
    let key = build_cache_key("sha256-photo-1", 1, MaskKind::Subject, None);
    {
        let cache = AiMaskCache::open(&db_path, &gate).expect("open allowed thumbs.sqlite");
        cache.put_mask(&key, MaskKind::Subject, "sha256-photo-1", &mask).expect("put mask");
        assert_eq!(cache.count().expect("count"), 1);
    }
    {
        let reopened = AiMaskCache::open(&db_path, &gate).expect("reopen thumbs.sqlite");
        let loaded = reopened
            .get_mask(&key, MaskKind::Subject)
            .expect("get mask")
            .expect("mask persisted");
        assert_eq!(loaded, mask);
    }

    // Byte-budget LRU eviction: store 3 incompressible 1000-byte masks under a 2200-byte budget.
    // Touch mask A so mask B becomes the least-recently-used and is evicted when C is inserted!
    let make_noise_mask = |seed: u32| -> R8Mask {
        let pixels: Vec<u8> = (0..1000u32)
            .map(|i| (((i.wrapping_add(seed * 97)) * 73 + seed * 19) & 0xFF) as u8)
            .collect();
        R8Mask::new(25, 40, pixels).expect("valid noise mask")
    };
    let budget_cache = AiMaskCache::open_in_memory_with_budget(2200).expect("in-memory cache");
    let ka = build_cache_key("photo-a", 1, MaskKind::Subject, None);
    let kb = build_cache_key("photo-b", 1, MaskKind::Subject, None);
    let kc = build_cache_key("photo-c", 1, MaskKind::Subject, None);

    budget_cache
        .put_mask(&ka, MaskKind::Subject, "photo-a", &make_noise_mask(1))
        .expect("put A");
    budget_cache
        .put_mask(&kb, MaskKind::Subject, "photo-b", &make_noise_mask(2))
        .expect("put B");
    // Touch A so B is now the oldest!
    assert!(budget_cache.get_mask(&ka, MaskKind::Subject).expect("touch A").is_some());
    budget_cache
        .put_mask(&kc, MaskKind::Subject, "photo-c", &make_noise_mask(3))
        .expect("put C");

    assert!(budget_cache.total_bytes().expect("total bytes") <= 2200);
    assert!(budget_cache.get_mask(&ka, MaskKind::Subject).expect("get A").is_some(), "A was touched and must survive");
    assert!(budget_cache.get_mask(&kb, MaskKind::Subject).expect("get B").is_none(), "B was LRU and must be evicted");
    assert!(budget_cache.get_mask(&kc, MaskKind::Subject).expect("get C").is_some(), "C was just inserted and must survive");
}

/// Wrapper around `DeterministicMockVision` that counts actual neural/provider invocations.
struct CountingVision {
    inner: DeterministicMockVision,
    subject_calls: AtomicUsize,
    instance_calls: AtomicUsize,
    face_calls: AtomicUsize,
    fp_calls: AtomicUsize,
}

impl CountingVision {
    fn new() -> Self {
        Self {
            inner: DeterministicMockVision::new(),
            subject_calls: AtomicUsize::new(0),
            instance_calls: AtomicUsize::new(0),
            face_calls: AtomicUsize::new(0),
            fp_calls: AtomicUsize::new(0),
        }
    }
}

impl SegmentationProvider for CountingVision {
    fn segment_subject(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        self.subject_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.segment_subject(img)
    }

    fn segment_people(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        self.inner.segment_people(img)
    }

    fn segment_instances(&self, img: &Rgba8ImageView<'_>) -> MlResult<InstanceSegmentation> {
        self.instance_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.segment_instances(img)
    }

    fn segment_selection(
        &self,
        img: &Rgba8ImageView<'_>,
        positive_pts: &[[f32; 2]],
        negative_pts: &[[f32; 2]],
        bbox: Option<[f32; 4]>,
    ) -> MlResult<R8Mask> {
        self.inner.segment_selection(img, positive_pts, negative_pts, bbox)
    }
}

impl FaceLandmarkProvider for CountingVision {
    fn detect_faces(&self, img: &Rgba8ImageView<'_>) -> MlResult<Vec<DetectedFaceLandmarks>> {
        self.face_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.detect_faces(img)
    }
}

impl FeaturePrintProvider for CountingVision {
    fn extract_feature_print(&self, img: &Rgba8ImageView<'_>) -> MlResult<FeaturePrint768> {
        self.fp_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.extract_feature_print(img)
    }
}

impl HorizonProvider for CountingVision {
    fn detect_horizon_angle_deg(&self, img: &Rgba8ImageView<'_>) -> MlResult<Option<f64>> {
        self.inner.detect_horizon_angle_deg(img)
    }
}

#[test]
fn cached_vision_service_avoids_duplicate_provider_calls() {
    let counter = Arc::new(CountingVision::new());
    let backend = VisionBackend::from_unified(counter.clone());
    let cache = AiMaskCache::open_in_memory().expect("in-memory cache");
    let service = CachedVisionService::new(backend, cache);

    let scene = synthetic_two_object_scene(128, 128);
    let view = scene.as_view();

    // 1st subject call computes and caches.
    let m1 = service.segment_subject("hash-scene", 1, &view).expect("1st subject");
    assert_eq!(counter.subject_calls.load(Ordering::SeqCst), 1);

    // 2nd subject call hits hot memory LRU.
    let m2 = service.segment_subject("hash-scene", 1, &view).expect("2nd subject");
    assert_eq!(m1, m2);
    assert_eq!(counter.subject_calls.load(Ordering::SeqCst), 1);
    assert_eq!(service.stats().memory_hits, 1);

    // Clear hot memory LRU -> 3rd call rehydrates from SQLite without invoking provider!
    service.clear_memory_cache();
    let m3 = service.segment_subject("hash-scene", 1, &view).expect("3rd subject");
    assert_eq!(m1, m3);
    assert_eq!(counter.subject_calls.load(Ordering::SeqCst), 1);
    assert_eq!(service.stats().sqlite_hits, 1);

    // Multiple distinct interactive click selections reuse ONE `segment_instances` call!
    let sel_left = service
        .segment_selection("hash-scene", 1, &view, &[[0.28, 0.50]], &[], None)
        .expect("select left");
    let sel_right = service
        .segment_selection("hash-scene", 1, &view, &[[0.72, 0.50]], &[], None)
        .expect("select right");
    assert_eq!(counter.instance_calls.load(Ordering::SeqCst), 1);
    assert!(sel_left.sample_normalized(0.28, 0.50) > 0.8);
    assert!(sel_left.sample_normalized(0.72, 0.50) < 0.1);
    assert!(sel_right.sample_normalized(0.72, 0.50) > 0.8);
    assert!(sel_right.sample_normalized(0.28, 0.50) < 0.1);

    // Selection hash is deterministic and distinguishes different prompts.
    assert_eq!(
        hash_selection_prompt(&[[0.25, 0.50]], &[], None),
        hash_selection_prompt(&[[0.25, 0.50]], &[], None)
    );
    assert_ne!(
        hash_selection_prompt(&[[0.25, 0.50]], &[], None),
        hash_selection_prompt(&[[0.25, 0.50]], &[[0.75, 0.50]], None)
    );

    // Faces and feature print also cache cleanly across memory flush.
    let portrait = synthetic_portrait_scene(128, 128);
    let pview = portrait.as_view();
    let f1 = service.detect_faces("hash-portrait", 1, &pview).expect("faces 1");
    assert_eq!(f1.len(), 1);
    service.clear_memory_cache();
    let f2 = service.detect_faces("hash-portrait", 1, &pview).expect("faces 2");
    assert_eq!(f1, f2);
    assert_eq!(counter.face_calls.load(Ordering::SeqCst), 1);

    let fp1 = service.extract_feature_print("hash-portrait", 1, &pview).expect("fp 1");
    service.clear_memory_cache();
    let fp2 = service.extract_feature_print("hash-portrait", 1, &pview).expect("fp 2");
    assert_eq!(fp1, fp2);
    assert_eq!(counter.fp_calls.load(Ordering::SeqCst), 1);
}

// ---- 5. DeterministicMockVision cross-platform smoke test ------------------------

#[test]
fn deterministic_mock_vision_end_to_end() {
    let backend = VisionBackend::mock();
    let two_obj = synthetic_two_object_scene(128, 128);
    let portrait = synthetic_portrait_scene(128, 128);
    let horizon = synthetic_tilted_horizon(128, 128, 6.0);

    let subj = backend.segment_subject(&two_obj.as_view()).expect("mock subject");
    assert!(subj.coverage(128) > 0.05 && subj.coverage(128) < 0.50);

    let inst = backend.segment_instances(&two_obj.as_view()).expect("mock instances");
    assert_eq!(inst.instances.len(), 2, "two separated shapes should yield 2 instances");

    let ppl = backend.segment_people(&portrait.as_view()).expect("mock people");
    assert!(!ppl.is_empty());

    let faces = backend.detect_faces(&portrait.as_view()).expect("mock faces");
    assert_eq!(faces.len(), 1);
    assert!(!faces[0].face_contour.is_empty());
    assert!(!faces[0].left_eye.is_empty());
    assert!(!faces[0].outer_lips.is_empty());

    let fp_obj = backend.extract_feature_print(&two_obj.as_view()).expect("mock fp obj");
    let fp_port = backend.extract_feature_print(&portrait.as_view()).expect("mock fp portrait");
    assert_eq!(fp_obj.revision, 2);
    assert!((fp_obj.cosine_similarity(&fp_obj) - 1.0).abs() < 1e-5);
    assert!(fp_obj.cosine_similarity(&fp_port) < 0.99);

    let deg = backend
        .detect_horizon_angle_deg(&horizon.as_view())
        .expect("mock horizon")
        .expect("horizon detected");
    assert!((deg - 6.0).abs() < 2.5, "expected ~6 deg horizon tilt, got {deg}");
}

// ---- 6. macOS live MacVisionProvider smoke tests ---------------------------------

#[cfg(target_os = "macos")]
#[test]
fn macos_vision_provider_live_smoke() {
    use mirume_ml::{MacVisionProvider, PersonSegmentationQuality};

    assert_eq!(PersonSegmentationQuality::default(), PersonSegmentationQuality::Accurate);
    let provider = MacVisionProvider::new();
    assert_eq!(provider.person_quality, PersonSegmentationQuality::Accurate);
    let portrait = synthetic_portrait_scene(256, 256);
    let two_obj = synthetic_two_object_scene(256, 256);
    let pview = portrait.as_view();
    let oview = two_obj.as_view();

    // 1. FeaturePrint rev 2: expect either a valid finite 768-d vector or a graceful Vision error
    //    if Neural Engine / Vision models are blocked in a restricted sandbox.
    match provider.extract_feature_print(&oview) {
        Ok(fp) => {
            eprintln!("macOS Vision FeaturePrint rev={} l2_norm={:.4}", fp.revision, fp.l2_norm());
            assert_eq!(fp.values.len(), FEATURE_PRINT_DIM);
            assert!(fp.values.iter().all(|v| v.is_finite()), "all 768 values must be finite");
            assert!(fp.l2_norm() > 0.0, "feature print should have non-zero L2 norm");
            assert_eq!(fp.revision, 2, "expected VNGenerateImageFeaturePrintRequest revision 2");
            // Same image must produce highly consistent embedding.
            if let Ok(fp2) = provider.extract_feature_print(&oview) {
                assert!(fp.cosine_similarity(&fp2) > 0.99);
            }
        }
        Err(MlError::Vision(msg)) => {
            eprintln!("macOS Vision FeaturePrint unavailable in sandbox: {msg}");
        }
        Err(other) => panic!("unexpected non-Vision error from extract_feature_print: {other}"),
    }

    // 2. Subject segmentation: must execute cleanly without ObjC traps/panics.
    match provider.segment_subject(&oview) {
        Ok(mask) => {
            eprintln!(
                "macOS Vision subject mask {}x{} coverage={:.3}",
                mask.width,
                mask.height,
                mask.coverage(128)
            );
            assert_eq!(mask.pixels.len(), mask.width as usize * mask.height as usize);
        }
        Err(MlError::Vision(msg)) => {
            eprintln!("macOS Vision subject unavailable in sandbox: {msg}");
        }
        Err(other) => panic!("unexpected error from segment_subject: {other}"),
    }

    // 3. People segmentation: must execute cleanly without ObjC traps/panics.
    match provider.segment_people(&pview) {
        Ok(mask) => {
            eprintln!(
                "macOS Vision people mask {}x{} coverage={:.3}",
                mask.width,
                mask.height,
                mask.coverage(128)
            );
            assert_eq!(mask.pixels.len(), mask.width as usize * mask.height as usize);
        }
        Err(MlError::Vision(msg)) => {
            eprintln!("macOS Vision people unavailable in sandbox: {msg}");
        }
        Err(other) => panic!("unexpected error from segment_people: {other}"),
    }

    // 4. Face landmark detection: must execute cleanly; any detected face must have valid [0..1] coords.
    match provider.detect_faces(&pview) {
        Ok(faces) => {
            eprintln!("macOS Vision detected {} face(s)", faces.len());
            for face in &faces {
                assert!(!face.face_contour.is_empty());
                assert!(face.bounding_box[2] > 0.0 && face.bounding_box[3] > 0.0);
            }
        }
        Err(MlError::Vision(msg)) => {
            eprintln!("macOS Vision faces unavailable in sandbox: {msg}");
        }
        Err(other) => panic!("unexpected error from detect_faces: {other}"),
    }

    // 5. Interactive selection & horizon: must execute cleanly without panicking.
    match provider.segment_selection(&oview, &[[0.28, 0.50]], &[[0.72, 0.50]], None) {
        Ok(mask) => {
            assert_eq!(mask.pixels.len(), mask.width as usize * mask.height as usize);
        }
        Err(MlError::Vision(_)) => {}
        Err(other) => panic!("unexpected error from segment_selection: {other}"),
    }

    let horizon = synthetic_tilted_horizon(256, 256, 5.0);
    match provider.detect_horizon_angle_deg(&horizon.as_view()) {
        Ok(Some(deg)) => assert!(deg.is_finite()),
        Ok(None) | Err(MlError::Vision(_)) => {}
        Err(other) => panic!("unexpected error from detect_horizon_angle_deg: {other}"),
    }
}

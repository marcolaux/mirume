use std::time::Instant;

use super::*;
use super::pipelines::{
    BLIT_F16_WGSL, COMMON_WGSL, DEBUG_WGSL, EXPORT_WGSL, GUIDED_WGSL, HISTOGRAM_WGSL,
    LAPLACIAN_WGSL, MIP_WGSL, TONALITY_REDUCE_WGSL, VIEW_WGSL, with_rgba16f_storage,
};
use crate::optics::OPTICS_WGSL;
use crate::pointwise::POINTWISE_WGSL;
use crate::recipe::EditRecipe;
use crate::tiles::TileImage;

fn validate_wgsl(name: &str, src: &str) -> naga::Module {
    let module = naga::front::wgsl::parse_str(src)
        .unwrap_or_else(|e| panic!("{name}:\n{}", e.emit_to_string(src)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| panic!("{name}: {e:?}"));
    module
}

fn assert_wgsl_struct_size<T>(module_name: &str, module: &naga::Module, wgsl_struct_name: &str) {
    let mut layouter = naga::proc::Layouter::default();
    layouter
        .update(module.to_ctx())
        .unwrap_or_else(|e| panic!("{module_name}: Layouter::update failed: {e:?}"));

    let (handle, ty) = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some(wgsl_struct_name))
        .unwrap_or_else(|| {
            panic!("{module_name}: WGSL struct `{wgsl_struct_name}` not found in module")
        });

    let layout = layouter[handle];
    let naga::TypeInner::Struct { span, .. } = ty.inner else {
        panic!("{module_name}: `{wgsl_struct_name}` is not a WGSL struct");
    };

    let rust_size = std::mem::size_of::<T>();
    assert_eq!(
        rust_size, layout.size as usize,
        "{module_name}::{wgsl_struct_name}: Rust size_of ({rust_size}) != WGSL Layouter size ({})",
        layout.size
    );
    assert_eq!(
        rust_size, span as usize,
        "{module_name}::{wgsl_struct_name}: Rust size_of ({rust_size}) != WGSL struct span ({span})"
    );
    assert_eq!(
        rust_size,
        layout.to_stride() as usize,
        "{module_name}::{wgsl_struct_name}: Rust size_of ({rust_size}) != WGSL padded stride ({})",
        layout.to_stride()
    );
}

#[test]
fn all_develop_shaders_validate_with_naga() {
    validate_wgsl("mip", MIP_WGSL);
    validate_wgsl("debug", DEBUG_WGSL);
    validate_wgsl("guided", GUIDED_WGSL);
    validate_wgsl("laplacian", LAPLACIAN_WGSL);
    validate_wgsl("optics", crate::optics::OPTICS_WGSL);
    validate_wgsl("spatial", crate::spatial::SPATIAL_WGSL);
    validate_wgsl("spatial_r32f", &crate::spatial::spatial_wgsl_with_storage("r32float"));
    validate_wgsl("spatial_f16", &crate::spatial::spatial_wgsl_with_storage("rgba16float"));
    validate_wgsl("pointwise", crate::pointwise::POINTWISE_WGSL);
    validate_wgsl("brush", include_str!("../shaders/brush.wgsl"));
    validate_wgsl("masks", crate::masks::MASKS_WGSL);
    validate_wgsl("retouch", include_str!("../shaders/retouch.wgsl"));
    validate_wgsl("compositor", crate::compositor::COMPOSITOR_WGSL);
    validate_wgsl("compositor_blit_rgba16f", crate::compositor::BLIT_RGBA16F_WGSL);
    validate_wgsl("compositor_mask_to_r16f", crate::compositor::BLIT_MASK_TO_R16F_WGSL);
    validate_wgsl("compositor_atlas_to_r32f", crate::compositor::BLIT_ATLAS_SLICE_TO_R32F_WGSL);
    validate_wgsl("view", &format!("{COMMON_WGSL}\n{VIEW_WGSL}"));
    validate_wgsl("export", &format!("{COMMON_WGSL}\n{EXPORT_WGSL}"));
    validate_wgsl("export_f16", &with_rgba16f_storage(&format!("{COMMON_WGSL}\n{EXPORT_WGSL}")));
    validate_wgsl("optics_f16", &with_rgba16f_storage(OPTICS_WGSL));
    validate_wgsl("pointwise_f16", &with_rgba16f_storage(POINTWISE_WGSL));
    validate_wgsl("blit_f16", BLIT_F16_WGSL);
    validate_wgsl("tonality_reduce", TONALITY_REDUCE_WGSL);
    validate_wgsl("histogram", &format!("{COMMON_WGSL}\n{HISTOGRAM_WGSL}"));
}

#[test]
fn wgsl_uniform_layout_matches_rust_repr_c_structs() {
    // 1. Dynamically discover and parse+validate every .wgsl file in crates/develop/src/shaders/.
    let shaders_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/shaders");
    let mut wgsl_files: Vec<String> = std::fs::read_dir(&shaders_dir)
        .expect("read src/shaders")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension().and_then(|e| e.to_str()) == Some("wgsl"))
                .then(|| path.file_name().unwrap().to_string_lossy().into_owned())
        })
        .collect();
    wgsl_files.sort();
    assert!(
        !wgsl_files.is_empty(),
        "expected WGSL shaders in {}",
        shaders_dir.display()
    );

    let mut modules = HashMap::<String, naga::Module>::new();
    for file in &wgsl_files {
        let src = std::fs::read_to_string(shaders_dir.join(file))
            .unwrap_or_else(|e| panic!("read {file}: {e}"));
        let full_src = match file.as_str() {
            "view.wgsl" | "export.wgsl" | "histogram.wgsl" => format!("{COMMON_WGSL}\n{src}"),
            _ => src,
        };
        let module = validate_wgsl(file, &full_src);
        modules.insert(file.clone(), module);
    }

    // 2. Verify exact byte-size & stride parity between every Rust #[repr(C)] uniform/storage
    //    struct and its WGSL struct layout computed by `naga::proc::Layouter`.
    let view = &modules["view.wgsl"];
    assert_wgsl_struct_size::<crate::params::GpuLayer>("view.wgsl", view, "GpuLayer");
    assert_wgsl_struct_size::<crate::params::DevelopUniforms>(
        "view.wgsl",
        view,
        "DevelopUniforms",
    );

    let export = &modules["export.wgsl"];
    assert_wgsl_struct_size::<crate::params::DevelopUniforms>(
        "export.wgsl",
        export,
        "DevelopUniforms",
    );

    let histogram = &modules["histogram.wgsl"];
    assert_wgsl_struct_size::<crate::params::DevelopUniforms>(
        "histogram.wgsl",
        histogram,
        "DevelopUniforms",
    );

    let guided = &modules["guided.wgsl"];
    assert_wgsl_struct_size::<crate::params::GuidedUniforms>(
        "guided.wgsl",
        guided,
        "GuidedUniforms",
    );

    let laplacian = &modules["laplacian.wgsl"];
    assert_wgsl_struct_size::<crate::params::LaplacianUniforms>(
        "laplacian.wgsl",
        laplacian,
        "LapUniforms",
    );

    let optics = &modules["optics.wgsl"];
    assert_wgsl_struct_size::<crate::optics::OpticsUniforms>(
        "optics.wgsl",
        optics,
        "OpticsUniforms",
    );

    let spatial = &modules["spatial.wgsl"];
    assert_wgsl_struct_size::<crate::spatial::SpatialUniforms>(
        "spatial.wgsl",
        spatial,
        "SpatialUniforms",
    );

    let pointwise = &modules["pointwise.wgsl"];
    assert_wgsl_struct_size::<crate::lut::GpuLutSlot>("pointwise.wgsl", pointwise, "GpuLutSlot");
    assert_wgsl_struct_size::<crate::pointwise::PointwiseUniforms>(
        "pointwise.wgsl",
        pointwise,
        "PointwiseUniforms",
    );

    let brush = &modules["brush.wgsl"];
    assert_wgsl_struct_size::<crate::brush::BrushUniforms>("brush.wgsl", brush, "BrushUniforms");
    assert_wgsl_struct_size::<crate::brush::GpuBrushDab>("brush.wgsl", brush, "GpuBrushDab");

    let retouch = &modules["retouch.wgsl"];
    assert_wgsl_struct_size::<crate::retouch::RetouchUniforms>(
        "retouch.wgsl",
        retouch,
        "RetouchUniforms",
    );
    assert_wgsl_struct_size::<crate::retouch::BlurUniforms>(
        "retouch.wgsl",
        retouch,
        "BlurUniforms",
    );
    assert_wgsl_struct_size::<crate::retouch::ResampleUniforms>(
        "retouch.wgsl",
        retouch,
        "ResampleUniforms",
    );

    let masks = &modules["masks.wgsl"];
    assert_wgsl_struct_size::<crate::masks::ShapeUniforms>("masks.wgsl", masks, "ShapeUniforms");
    assert_wgsl_struct_size::<crate::masks::ComposeUniforms>(
        "masks.wgsl",
        masks,
        "ComposeUniforms",
    );
    assert_wgsl_struct_size::<crate::masks::GaussUniforms>("masks.wgsl", masks, "GaussUniforms");
    assert_wgsl_struct_size::<crate::masks::GuidedUpsampleUniforms>(
        "masks.wgsl",
        masks,
        "GuidedUpsampleUniforms",
    );
    assert_wgsl_struct_size::<crate::masks::RefPatchUniforms>(
        "masks.wgsl",
        masks,
        "RefPatchUniforms",
    );

    let compositor = &modules["compositor.wgsl"];
    assert_wgsl_struct_size::<crate::compositor::GpuLayerAdjust>(
        "compositor.wgsl",
        compositor,
        "GpuLayerAdjust",
    );
    assert_wgsl_struct_size::<crate::compositor::LayerDispatchUniforms>(
        "compositor.wgsl",
        compositor,
        "LayerDispatchUniforms",
    );

    let tonality = validate_wgsl("tonality_reduce", TONALITY_REDUCE_WGSL);
    assert_wgsl_struct_size::<TonalityReduceUniforms>(
        "tonality_reduce",
        &tonality,
        "TonalityReduceUniforms",
    );
}

#[test]
fn texture_pool_stage_caches_and_pure_gpu_tonality_extremes() {
    let gpu = match mirume_gpu::GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping pool/cache test: {e}");
            return;
        }
    };
    let (w, h) = (160u32, 128u32);
    let src = crate::cpu::generate_synthetic_target(w, h);
    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_rgba_f32(w, h, &src, 1);

    let mut recipe = EditRecipe {
        lens: Some(crate::recipe::LensCorrection {
            distortion: 8.0,
            red_cyan: -3.0,
            blue_yellow: 2.0,
            light_falloff: 10.0,
        }),
        noise_reduction: Some(crate::recipe::NoiseReduction {
            luminance: Some(35.0),
            color: Some(25.0),
            detail: Some(50.0),
        }),
        moire: Some(crate::recipe::Moire { amount: Some(20.0) }),
        exposure: Some(crate::recipe::Exposure {
            exposure: 0.2,
            contrast: 10.0,
            brightness: 0.0,
            saturation: 5.0,
        }),
        color_balance: Some(crate::recipe::ColorBalance {
            shadows: crate::recipe::ColorBalanceZone::new(220.0, 20.0, 0.0, 0.0),
            ..Default::default()
        }),
        protection: Some(crate::recipe::TonalityProtection::new(50.0, 60.0)),
        ..Default::default()
    };
    recipe.set_vignette_full(Some(crate::recipe::VignetteFull {
        amount: -35.0,
        midpoint: 45.0,
        roundness: 25.0,
        feather: 55.0,
        center_x: 5.0,
        center_y: -5.0,
    }));

    let fmt = wgpu::TextureFormat::Rgba16Float;

    // Frame 1: cold build populates Stage 1, Stage 2a, Stage 2b, Stage 2c, Stage 4c caches.
    engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    // Frame 2: drag Stage 3 ColorBalance once to warm ping-pong pool slot.
    recipe.color_balance.as_mut().unwrap().shadows.amount = 25.0;
    engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    let pool_warm = engine.texture_pool_stats();
    let cache_warm = engine.stage_cache_stats();
    assert!(cache_warm.stage2c_core_hits >= 1, "Stage 3 drag must hit Core cache: {cache_warm:?}");
    assert!(cache_warm.stage1_lens_hits >= 1, "Stage 3 drag must skip Stage 1 Lens: {cache_warm:?}");
    assert!(cache_warm.stage2a_nr_moire_hits >= 1, "Stage 3 drag must skip Stage 2a NR/Moire: {cache_warm:?}");

    // Frames 3..7: repeated Stage 3 (ColorBalance + TonalityProtection) drags must allocate ZERO new textures!
    for step in 0..5 {
        recipe.color_balance.as_mut().unwrap().shadows.amount = 30.0 + step as f64 * 4.0;
        engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    }
    let pool_after_s3 = engine.texture_pool_stats();
    let cache_after_s3 = engine.stage_cache_stats();
    assert_eq!(
        pool_after_s3.allocations, pool_warm.allocations,
        "steady-state Stage 3 drags must allocate 0 new textures: {pool_warm:?} -> {pool_after_s3:?}"
    );
    assert!(pool_after_s3.reuses > pool_warm.reuses, "texture pool must actively reuse intermediates");
    assert_eq!(cache_after_s3.stage2c_core_hits, cache_warm.stage2c_core_hits + 5);

    // Dragging Vignette (Finish stage) must hit Stage 4c pre-finish cache and allocate 0 new textures!
    let before_vig = engine.stage_cache_stats();
    for step in 0..4 {
        recipe.set_vignette_full(Some(crate::recipe::VignetteFull {
            amount: -40.0 - step as f64 * 5.0,
            midpoint: 45.0,
            roundness: 25.0,
            feather: 55.0,
            center_x: 5.0,
            center_y: -5.0,
        }));
        engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    }
    let after_vig = engine.stage_cache_stats();
    let pool_after_vig = engine.texture_pool_stats();
    assert_eq!(after_vig.stage4c_pre_finish_hits, before_vig.stage4c_pre_finish_hits + 4);
    assert_eq!(pool_after_vig.allocations, pool_after_s3.allocations);

    // Dragging Exposure must skip Stage 1 Lens + Stage 2a NR/Moire via Stage 2a cache
    // (and allocate 0 new textures on steady-state Exposure drags)!
    recipe.exposure.as_mut().unwrap().exposure = 0.3;
    engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    let pool_before_exp = engine.texture_pool_stats();
    let before_exp = engine.stage_cache_stats();
    for step in 0..3 {
        recipe.exposure.as_mut().unwrap().exposure = 0.45 + step as f64 * 0.15;
        engine.prepare_view(fmt, (320, 256), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    }
    let after_exp = engine.stage_cache_stats();
    let pool_after_exp = engine.texture_pool_stats();
    assert_eq!(after_exp.stage1_lens_hits, before_exp.stage1_lens_hits + 3);
    assert_eq!(after_exp.stage2a_nr_moire_hits, before_exp.stage2a_nr_moire_hits + 3);
    assert_eq!(
        pool_after_exp.allocations, pool_before_exp.allocations,
        "steady-state Exposure drags must allocate 0 new textures"
    );

    // Verify extended_cache output uses Rgba16Float (8 bytes/px, halving VRAM vs Rgba32Float).
    let ext_fmt = engine.active.as_ref().unwrap().extended_cache.as_ref().unwrap().texture.format();
    assert_eq!(ext_fmt, wgpu::TextureFormat::Rgba16Float);
}

#[test]
fn linear_gradient_layer_drag_hits_pre_compositor_mask_and_blur_caches_with_cpu_parity() {
    let gpu = match mirume_gpu::GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping linear gradient drag cache test: {e}");
            return;
        }
    };
    let (w, h) = (96u32, 72u32);
    let src = crate::cpu::generate_synthetic_target(w, h);
    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_rgba_f32(w, h, &src, 1);

    let linear_mask = crate::recipe::SwiftMask {
        components: vec![crate::recipe::MaskComponent::new(crate::recipe::MaskShape::Linear(
            crate::recipe::LinearGradient {
                start: crate::recipe::NormalizedPoint::new(0.5, 0.1),
                end: crate::recipe::NormalizedPoint::new(0.5, 0.75),
                tone: 0.0,
                color: 0.0,
            },
        ))],
        feather: 0.0,
    };
    let mut disabled_layer = crate::recipe::MaskLayer::new(
        "Disabled",
        linear_mask.clone(),
        EditRecipe {
            exposure: Some(crate::recipe::Exposure {
                exposure: 0.5,
                contrast: 0.0,
                brightness: 0.0,
                saturation: 0.0,
            }),
            ..Default::default()
        },
    );
    disabled_layer.is_enabled = false;

    let active_layer = crate::recipe::MaskLayer::new(
        "Sky Gradient",
        linear_mask,
        EditRecipe {
            exposure: Some(crate::recipe::Exposure {
                exposure: -0.4,
                contrast: 10.0,
                brightness: 0.0,
                saturation: 5.0,
            }),
            high_dynamic_range: Some(crate::recipe::HighDynamicRange {
                highlights: -15.0,
                shadows: 20.0,
                whites: 0.0,
                blacks: 0.0,
            }),
            ..Default::default()
        },
    );

    let mut recipe = EditRecipe {
        exposure: Some(crate::recipe::Exposure {
            exposure: 0.15,
            contrast: 8.0,
            brightness: 0.0,
            saturation: 0.0,
        }),
        color_balance: Some(crate::recipe::ColorBalance {
            midtones: crate::recipe::ColorBalanceZone::new(40.0, 12.0, 0.0, 0.0),
            ..Default::default()
        }),
        mask_layers: Some(vec![disabled_layer, active_layer]),
        ..Default::default()
    };

    // Raw index 1 maps to effective index 0 (because raw index 0 is disabled!).
    engine.set_active_layer_index(Some(1));
    let fmt = wgpu::TextureFormat::Rgba16Float;

    // Frame 1: cold pass populates Stage3bPreCompositor, MaskAtlas slot 0, and SpatialBlurCache.
    engine.prepare_view(fmt, (192, 144), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    let st1 = engine.last_compositor_stats().expect("compositor ran").clone();
    assert_eq!(st1.layers_total, 1);
    assert_eq!(st1.layers_executed, 1);
    assert_eq!(st1.mask_evaluations, 1);
    assert_eq!(st1.mask_cache_hits, 0);

    let pool_warm = engine.texture_pool_stats();
    let cache_warm = engine.stage_cache_stats();

    // Drag Exposure and Shadows on the Linear Gradient layer across 4 ticks:
    // MUST hit Stage3bPreCompositor, MaskAtlas cache, and SpatialBlurCache with 0 new pool allocations!
    for step in 1..=4 {
        let ml = &mut recipe.mask_layers.as_mut().unwrap()[1];
        ml.adjustments.exposure.as_mut().unwrap().exposure = -0.4 - 0.2 * step as f64;
        ml.adjustments.high_dynamic_range.as_mut().unwrap().shadows = 20.0 + 10.0 * step as f64;
        engine.prepare_view(fmt, (192, 144), DevelopView::Fit, &recipe, MomentsQuality::Drag);

        let cs = engine.last_compositor_stats().expect("compositor ran");
        assert_eq!(cs.mask_evaluations, 0, "drag tick {step} must NOT re-evaluate mask");
        assert_eq!(cs.mask_cache_hits, 1, "drag tick {step} must hit mask cache");
        assert_eq!(cs.spatial_blur_cache_hits, 1, "drag tick {step} must hit spatial blur cache");
    }

    let cache_after = engine.stage_cache_stats();
    let pool_after = engine.texture_pool_stats();
    assert_eq!(
        cache_after.stage3b_pre_compositor_hits,
        cache_warm.stage3b_pre_compositor_hits + 4,
        "every layer drag tick must hit Stage3bPreCompositor: {cache_warm:?} -> {cache_after:?}"
    );
    assert_eq!(
        pool_after.allocations, pool_warm.allocations,
        "steady-state Linear Gradient drags must allocate 0 new pooled textures: {pool_warm:?} -> {pool_after:?}"
    );

    // Verify GPU vs CPU parity (<= 1/255 in display sRGB) on the dragged state!
    let (gpu_tex, gw, gh) = engine.run_extended_gpu(&recipe).expect("extended gpu");
    assert_eq!((gw, gh), (w, h));
    let gpu_px = engine.readback_texture_rgba_f32(&gpu_tex, gw, gh).expect("readback");
    let (cpu_px, cw, ch) = crate::cpu::render_cpu_with_context(
        &src,
        w,
        h,
        &recipe,
        MomentsQuality::Full,
        crate::cpu::DevelopContext::default(),
    );
    assert_eq!((cw, ch), (w, h));
    let mut max_diff = 0.0f32;
    for (g, c) in gpu_px.iter().zip(&cpu_px) {
        let gd = crate::masks::encode_display_rgb([g[0].max(0.0), g[1].max(0.0), g[2].max(0.0)]);
        let cd = crate::masks::encode_display_rgb([c[0].max(0.0), c[1].max(0.0), c[2].max(0.0)]);
        for ch in 0..3 {
            max_diff = max_diff.max((gd[ch] - cd[ch]).abs());
        }
    }
    assert!(
        max_diff <= 1.0 / 255.0,
        "Linear Gradient Exposure/Shadows GPU vs CPU parity diff {max_diff} > 1/255"
    );

    // Toggle Red Mask Overlay (M) on raw index 1 (effective index 0): must hit Stage3bPreCompositor
    // and mask cache, and match CPU parity!
    let ov = MaskOverlayConfig { active_layer_index: Some(1), ..Default::default() };
    engine.set_mask_overlay(ov);
    let before_ov = engine.stage_cache_stats();
    let (gpu_ov_tex, _, _) = engine.run_extended_gpu(&recipe).expect("extended gpu overlay");
    let after_ov = engine.stage_cache_stats();
    assert_eq!(
        after_ov.stage3b_pre_compositor_hits,
        before_ov.stage3b_pre_compositor_hits + 1,
        "toggling Red Mask Overlay must hit Stage3bPreCompositor"
    );
    let gpu_ov_px = engine.readback_texture_rgba_f32(&gpu_ov_tex, w, h).expect("readback ov");
    let cpu_ctx = crate::cpu::DevelopContext { mask_overlay: ov, ..Default::default() };
    let (cpu_ov_px, _, _) = crate::cpu::render_cpu_with_context(&src, w, h, &recipe, MomentsQuality::Full, cpu_ctx);
    let mut ov_diff = 0.0f32;
    for (g, c) in gpu_ov_px.iter().zip(&cpu_ov_px) {
        let gd = crate::masks::encode_display_rgb([g[0].max(0.0), g[1].max(0.0), g[2].max(0.0)]);
        let cd = crate::masks::encode_display_rgb([c[0].max(0.0), c[1].max(0.0), c[2].max(0.0)]);
        for ch in 0..3 {
            ov_diff = ov_diff.max((gd[ch] - cd[ch]).abs());
        }
    }
    assert!(ov_diff <= 1.0 / 255.0, "Mapped overlay GPU vs CPU parity diff {ov_diff} > 1/255");

    // Editing global Exposure must invalidate Stage3bPreCompositor & spatial blur cache cleanly
    // (and still match CPU parity <= 1/255)!
    engine.set_mask_overlay(MaskOverlayConfig::default());
    recipe.exposure.as_mut().unwrap().exposure = 0.85;
    let (gpu_g_tex, _, _) = engine.run_extended_gpu(&recipe).expect("extended gpu global edit");
    let gpu_g_px = engine.readback_texture_rgba_f32(&gpu_g_tex, w, h).expect("readback global");
    let (cpu_g_px, _, _) = crate::cpu::render_cpu_with_context(
        &src,
        w,
        h,
        &recipe,
        MomentsQuality::Full,
        crate::cpu::DevelopContext::default(),
    );
    let mut g_diff = 0.0f32;
    for (g, c) in gpu_g_px.iter().zip(&cpu_g_px) {
        let gd = crate::masks::encode_display_rgb([g[0].max(0.0), g[1].max(0.0), g[2].max(0.0)]);
        let cd = crate::masks::encode_display_rgb([c[0].max(0.0), c[1].max(0.0), c[2].max(0.0)]);
        for ch in 0..3 {
            g_diff = g_diff.max((gd[ch] - cd[ch]).abs());
        }
    }
    assert!(g_diff <= 1.0 / 255.0, "Global edit after layer drag GPU vs CPU parity diff {g_diff} > 1/255");
}

#[test]
fn nr_model_cache_hits_and_host_readability_on_slider_drags() {
    let gpu = match mirume_gpu::GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping NR cache test: {e}");
            return;
        }
    };
    let (w, h) = (512u32, 384u32);
    let mut state = 0x517C_C1B7_2722_0A95u64;
    let mut uniform = || {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((state >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    };
    let mut src = Vec::with_capacity((w * h) as usize);
    for _y in 0..h {
        for x in 0..w {
            let level = 0.02 * 2f32.powi((x * 6 / w) as i32);
            let mut ch = |v: f32| {
                let g = (uniform() + uniform() + uniform() + uniform() - 2.0) * 3f32.sqrt();
                (v + (4e-4 * v).sqrt() * g).max(0.0)
            };
            src.push([ch(level), ch(level * 0.9), ch(level * 0.8), 1.0]);
        }
    }
    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_rgba_f32(w, h, &src, 1);

    let fmt = wgpu::TextureFormat::Rgba16Float;
    let mut recipe = EditRecipe {
        noise_reduction: Some(crate::recipe::NoiseReduction {
            luminance: Some(30.0),
            color: Some(50.0),
            detail: Some(50.0),
        }),
        ..Default::default()
    };

    // Frame 1: cold miss populates host-readable (NoiseModel, ChromaNoiseModel).
    engine.prepare_view(fmt, (256, 192), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    let st1 = engine.spatial_cache_stats();
    assert_eq!(st1.nr_luma_model_misses, 1);
    assert_eq!(st1.nr_chroma_model_misses, 1);
    assert_eq!(st1.nr_luma_model_hits, 0);
    assert_eq!(st1.nr_chroma_model_hits, 0);
    let (luma_m, chroma_m) = engine.cached_nr_models();
    assert!(luma_m.is_some() && chroma_m.is_some(), "both NR models must be host-readable");

    // Dragging Color NR alone hits BOTH cached NoiseModel and cached ChromaNoiseModel (0 re-measures).
    for c in [75.0, 25.0] {
        recipe.noise_reduction = Some(crate::recipe::NoiseReduction {
            luminance: Some(30.0),
            color: Some(c),
            detail: Some(50.0),
        });
        engine.prepare_view(fmt, (256, 192), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    }
    let st_color = engine.spatial_cache_stats();
    assert_eq!(st_color.nr_luma_model_misses, 1, "dragging Color NR must never re-measure luma model");
    assert_eq!(st_color.nr_chroma_model_misses, 1, "dragging Color NR must never re-measure chroma model");
    assert_eq!(st_color.nr_luma_model_hits, 2);
    assert_eq!(st_color.nr_chroma_model_hits, 2);
    assert_eq!(engine.cached_nr_models(), (luma_m, chroma_m));

    // Dragging Luminance NR or NR Detail hits the cached NoiseModel (luma), while re-measuring
    // ChromaNoiseModel on the new luma-denoised result so preview matches full-res export identically!
    for (l, c, d) in [(55.0, 25.0, 50.0), (55.0, 25.0, 20.0)] {
        recipe.noise_reduction = Some(crate::recipe::NoiseReduction {
            luminance: Some(l),
            color: Some(c),
            detail: Some(d),
        });
        engine.prepare_view(fmt, (256, 192), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    }
    let st_drag = engine.spatial_cache_stats();
    assert_eq!(st_drag.nr_luma_model_misses, 1, "dragging Luminance NR / Detail must hit cached luma model");
    assert_eq!(st_drag.nr_luma_model_hits, 4);
    assert_eq!(
        st_drag.nr_chroma_model_misses, 3,
        "dragging Luminance NR / Detail must re-measure ChromaNoiseModel"
    );
    assert_eq!(st_drag.nr_chroma_model_hits, 2);

    // Verify the cached preview matches a completely fresh full-res export bit-for-bit.
    let (preview_tiles, _) = engine.export_tiled(&recipe).expect("cached export");
    let mut fresh_engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    fresh_engine.load_rgba_f32(w, h, &src, 1);
    let (fresh_tiles, _) = fresh_engine.export_tiled(&recipe).expect("fresh export");
    assert_eq!(
        engine.cached_nr_models(),
        fresh_engine.cached_nr_models(),
        "re-measured ChromaNoiseModel must match fresh export identically"
    );
    assert_eq!(
        preview_tiles.to_rgba_f32(),
        fresh_tiles.to_rgba_f32(),
        "preview after Lum/Detail drag must match fresh full-res export identically"
    );

    // Upstream Stage 1 Lens edit changes s1_key -> cleanly invalidates and re-measures!
    let st_before_lens = engine.spatial_cache_stats();
    recipe.lens = Some(crate::recipe::LensCorrection {
        distortion: 6.0,
        ..Default::default()
    });
    engine.prepare_view(fmt, (256, 192), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    let st_lens = engine.spatial_cache_stats();
    assert_eq!(
        st_lens.nr_luma_model_misses,
        st_before_lens.nr_luma_model_misses + 1,
        "upstream Lens edit must invalidate luma NR model"
    );
    assert_eq!(
        st_lens.nr_chroma_model_misses,
        st_before_lens.nr_chroma_model_misses + 1,
        "upstream Lens edit must invalidate chroma NR model"
    );
}

#[test]
fn dehaze_airlight_cache_hits_on_slider_drags_with_cpu_parity() {
    let gpu = match mirume_gpu::GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping Dehaze cache test: {e}");
            return;
        }
    };
    let (w, h) = (160u32, 128u32);
    let src: Vec<[f32; 4]> = crate::cpu::generate_synthetic_target(w, h)
        .into_iter()
        .map(|p| {
            [
                half::f16::from_bits(f32_to_f16(p[0])).to_f32(),
                half::f16::from_bits(f32_to_f16(p[1])).to_f32(),
                half::f16::from_bits(f32_to_f16(p[2])).to_f32(),
                half::f16::from_bits(f32_to_f16(p[3])).to_f32(),
            ]
        })
        .collect();
    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_rgba_f32(w, h, &src, 1);

    let fmt = wgpu::TextureFormat::Rgba16Float;
    let mut recipe = EditRecipe {
        dehaze: Some(crate::recipe::Dehaze { amount: 30.0 }),
        ..Default::default()
    };
    engine.prepare_view(fmt, (160, 128), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    let st1 = engine.spatial_cache_stats();
    assert_eq!(st1.dehaze_airlight_misses, 1);
    assert_eq!(st1.dehaze_airlight_hits, 0);

    for amt in [55.0, 80.0, -40.0] {
        recipe.dehaze = Some(crate::recipe::Dehaze { amount: amt });
        engine.prepare_view(fmt, (160, 128), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    }
    let st2 = engine.spatial_cache_stats();
    assert_eq!(st2.dehaze_airlight_misses, 1, "dragging Dehaze must perform 0 extra airlight readbacks");
    assert_eq!(st2.dehaze_airlight_hits, 3);

    // Verify strict CPU/GPU parity <= 1/255 on a cache-hit dragged Dehaze state!
    recipe.dehaze = Some(crate::recipe::Dehaze { amount: 65.0 });
    let (gpu_tiles, _) = engine.export_tiled(&recipe).expect("dehaze export");
    let gpu_px = gpu_tiles.to_rgba_f32();
    let (cpu_px, _, _) = crate::cpu::render_cpu_with_context(
        &src,
        w,
        h,
        &recipe,
        MomentsQuality::Full,
        crate::cpu::DevelopContext::default(),
    );
    let mut max_diff = 0.0f32;
    for (g, c) in gpu_px.iter().zip(&cpu_px) {
        for ch in 0..3 {
            let gd = crate::tiles::linear_to_srgb(g[ch].clamp(0.0, 1.0));
            let cd = crate::tiles::linear_to_srgb(c[ch].clamp(0.0, 1.0));
            max_diff = max_diff.max((gd - cd).abs());
        }
    }
    assert!(max_diff <= 1.0 / 255.0, "cached Dehaze GPU/CPU diff {max_diff} > 1/255");
}

#[test]
fn load_rgba8_srgb_gpu_matches_cpu_srgb_to_linear_across_all_256_values() {
    let gpu = match mirume_gpu::GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping load_rgba8_srgb parity test: {e}");
            return;
        }
    };
    let (w, h) = (256u32, 4u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let r = x as u8;
            let g = (255 - x) as u8;
            let b = ((x * 3 + y * 17) & 255) as u8;
            let a = ((x + y * 63) & 255) as u8;
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }

    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_rgba8_srgb(w, h, &rgba, 1);
    let src_tex = &engine.active.as_ref().expect("active image").source;
    let gpu_px = engine.readback_texture_rgba_f32(src_tex, w, h).expect("readback source");

    let mut max_lin_diff = 0.0f32;
    let mut max_srgb_lsb = 0.0f32;
    let mut max_u8_diff = 0u8;
    for (i, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let expected = [
            half::f16::from_bits(f32_to_f16(crate::tiles::srgb_to_linear(f32::from(px[0]) / 255.0))).to_f32(),
            half::f16::from_bits(f32_to_f16(crate::tiles::srgb_to_linear(f32::from(px[1]) / 255.0))).to_f32(),
            half::f16::from_bits(f32_to_f16(crate::tiles::srgb_to_linear(f32::from(px[2]) / 255.0))).to_f32(),
            half::f16::from_bits(f32_to_f16(f32::from(px[3]) / 255.0)).to_f32(),
        ];
        let got = gpu_px[i];
        for c in 0..4 {
            max_lin_diff = max_lin_diff.max((got[c] - expected[c]).abs());
        }
        for c in 0..3 {
            let sg = crate::tiles::linear_to_srgb(got[c].clamp(0.0, 1.0)) * 255.0;
            let se = crate::tiles::linear_to_srgb(expected[c].clamp(0.0, 1.0)) * 255.0;
            max_srgb_lsb = max_srgb_lsb.max((sg - se).abs());
            let round_got = sg.round().clamp(0.0, 255.0) as u8;
            max_u8_diff = max_u8_diff.max(round_got.abs_diff(px[c]));
        }
    }
    assert!(
        max_lin_diff <= 1e-3 && max_srgb_lsb < 0.5 && max_u8_diff == 0,
        "GPU Rgba8UnormSrgb load mismatch: max_lin_diff={max_lin_diff}, max_srgb_lsb={max_srgb_lsb}, max_u8_diff={max_u8_diff}"
    );
}

#[test]
fn double_buffered_async_histogram_matches_sync_histogram() {
    let gpu = match mirume_gpu::GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping async histogram test: {e}");
            return;
        }
    };
    let (w, h) = (160u32, 128u32);
    let src = crate::cpu::generate_synthetic_target(w, h);
    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_rgba_f32(w, h, &src, 1);

    let recipes = [
        EditRecipe {
            exposure: Some(crate::recipe::Exposure { exposure: 0.4, ..Default::default() }),
            ..Default::default()
        },
        EditRecipe {
            color_balance: Some(crate::recipe::ColorBalance {
                midtones: crate::recipe::ColorBalanceZone::new(45.0, 30.0, 0.0, 0.0),
                ..Default::default()
            }),
            ..Default::default()
        },
    ];

    for (idx, recipe) in recipes.iter().enumerate() {
        let sync_h = engine.compute_histogram(recipe).expect("sync histogram");
        let tag = (idx as u64) + 1;
        assert!(engine.begin_histogram_readback(recipe, tag));
        assert!(engine.has_pending_histogram_readback());

        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let async_res = loop {
            if let Some(res) = engine.poll_histogram_readback() {
                break res;
            }
            assert!(Instant::now() < deadline, "async histogram never completed");
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(async_res.0, tag);
        assert_eq!(async_res.1.r, sync_h.r);
        assert_eq!(async_res.1.g, sync_h.g);
        assert_eq!(async_res.1.b, sync_h.b);
        assert_eq!(async_res.1.luma, sync_h.luma);
        assert!(!engine.has_pending_histogram_readback());
    }
}

#[test]
fn reload_rgba16f_texture_in_place_reuses_allocations_and_updates_pixels() {
    let gpu = match mirume_gpu::GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping in-place reload test: {e}");
            return;
        }
    };
    let (w, h) = (128u32, 96u32);
    let make_frame = |val: [f32; 4]| -> wgpu::Texture {
        let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("video frame f16"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let f16_px: Vec<u16> = (0..(w as usize * h as usize))
            .flat_map(|_| [f32_to_f16(val[0]), f32_to_f16(val[1]), f32_to_f16(val[2]), f32_to_f16(val[3])])
            .collect();
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&f16_px),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 8),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        tex
    };

    let frame1 = make_frame([0.10, 0.20, 0.30, 1.0]);
    let frame2 = make_frame([0.50, 0.25, 0.12, 1.0]);

    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.reload_rgba16f_texture_in_place(&frame1, w, h, 1);
    let src_tex_1 = engine.active.as_ref().expect("active").source.clone();
    let guided_tex_1 = engine.active.as_ref().expect("active").guided.textures[0].clone();
    let llap_tex_1 = engine.active.as_ref().expect("active").llap.collapse_pyr[0].clone();

    let recipe = EditRecipe {
        exposure: Some(crate::recipe::Exposure { exposure: 0.5, ..Default::default() }),
        ..Default::default()
    };
    let graded1 = engine
        .render_graded_frame_rgba16f(w, h, &recipe, MomentsQuality::Full)
        .expect("graded1")
        .clone();
    let px1 = engine.readback_texture_rgba_f32(&graded1, w, h).expect("rb1");

    // Reload frame 2 with identical dimensions: MUST reuse source, guided, and llap textures in-place!
    engine.reload_rgba16f_texture_in_place(&frame2, w, h, 1);
    assert_eq!(engine.active.as_ref().expect("active").source, src_tex_1);
    assert_eq!(engine.active.as_ref().expect("active").guided.textures[0], guided_tex_1);
    assert_eq!(engine.active.as_ref().expect("active").llap.collapse_pyr[0], llap_tex_1);

    let graded2 = engine
        .render_graded_frame_rgba16f(w, h, &recipe, MomentsQuality::Full)
        .expect("graded2")
        .clone();
    let px2 = engine.readback_texture_rgba_f32(&graded2, w, h).expect("rb2");

    // Frame 2 red channel (~0.5 * sqrt(2) = 0.707) must differ cleanly from frame 1 (~0.1 * sqrt(2) = 0.141).
    assert!((px1[0][0] - 0.10 * 0.5f32.exp2()).abs() < 0.01, "got {}", px1[0][0]);
    assert!((px2[0][0] - 0.50 * 0.5f32.exp2()).abs() < 0.01, "got {}", px2[0][0]);
}

#[test]
fn double_buffered_multi_chunk_export_tiled_matches_cpu_within_one_lsb() {
    let gpu = match mirume_gpu::GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping multi-chunk export test: {e}");
            return;
        }
    };
    // Width > 2048 forces at least 2 chunks, exercising the double-buffered staging overlap path!
    let (w, h) = (2100u32, 280u32);
    let src = crate::cpu::generate_synthetic_target(w, h);
    let tiles_in = TileImage::from_rgba_f32(w, h, &src);
    let recipe = EditRecipe {
        exposure: Some(crate::recipe::Exposure {
            exposure: 0.35,
            contrast: 15.0,
            brightness: 10.0,
            saturation: 12.0,
        }),
        ..Default::default()
    };

    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_rgba_f32(w, h, &src, 1);
    let (gpu_tiles, stats) = engine.export_tiled(&recipe).expect("gpu export_tiled");
    assert_eq!((gpu_tiles.width(), gpu_tiles.height()), (w, h));
    assert_eq!(stats.tiles as usize, gpu_tiles.tile_count());

    let cpu_tiles = crate::cpu::render_cpu_tiled(&tiles_in, &recipe, MomentsQuality::Full);
    let gpu_u8 = gpu_tiles.to_rgba8_srgb();
    let cpu_u8 = cpu_tiles.to_rgba8_srgb();
    let mut max_diff = 0u8;
    let mut worst = (0usize, 0usize, [0u8; 4], [0u8; 4]);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 4;
            for c in 0..4 {
                let d = gpu_u8[i + c].abs_diff(cpu_u8[i + c]);
                if d > max_diff {
                    max_diff = d;
                    worst = (
                        x,
                        y,
                        [gpu_u8[i], gpu_u8[i + 1], gpu_u8[i + 2], gpu_u8[i + 3]],
                        [cpu_u8[i], cpu_u8[i + 1], cpu_u8[i + 2], cpu_u8[i + 3]],
                    );
                }
            }
        }
    }
    assert!(
        max_diff <= 1,
        "double-buffered multi-chunk export max_diff={max_diff} > 1 LSB at ({}, {}): gpu={:?} cpu={:?}",
        worst.0,
        worst.1,
        worst.2,
        worst.3
    );
}

//! Parity unit, GPU, and macOS hardware export roundtrip tests for `mirume-video`:
//! - `orientation_from_affine` across all 8 EXIF orientations (+ scale / float epsilon).
//! - `ColorDesc::oriented_dimensions` / `display_dimensions` & `fit_even_dimensions`.
//! - `J / K / L` shuttle state machine (including fast-forward/reverse capability clamps & fallback).
//! - Metadata GPS stripping filter & export config policy.
//! - Display P3 linear primary matrix & full-range NV12 GPU shader accuracy.
//! - `VideoRenderer::render_to_linear_texture` upright portrait output & unclipped PQ HDR headroom.
//! - macOS synthetic rotated `.mov` roundtrip through `export_video_macos` (HEVC + GPS strip + develop hook + cancellation).

use mirume_gpu::{wgpu, GpuContext};
use mirume_video::{
    f16_to_f32, f32_to_f16, fit_even_dimensions, is_location_metadata,
    linear_f16_rgba_to_srgb_bgra8, linear_to_srgb_u8, orientation_from_affine,
    readback_rgba16f_texture, BitAlignment, ColorDesc, ColorHookParams, ColorMatrix,
    ColorPrimaries, ColorRange, ColorTransfer, CpuVideoFrame, PlaneLayout, ShuttleAction,
    ShuttleCapabilities, VideoExportCodec, VideoExportConfig, VideoExportMetadata, VideoRenderer,
};

#[test]
fn orientation_from_affine_all_eight_exif_transforms() {
    // 1: 0° identity
    assert_eq!(orientation_from_affine(1.0, 0.0, 0.0, 1.0), 1);
    // 2: horizontal flip
    assert_eq!(orientation_from_affine(-1.0, 0.0, 0.0, 1.0), 2);
    // 3: 180° rotation
    assert_eq!(orientation_from_affine(-1.0, 0.0, 0.0, -1.0), 3);
    // 4: vertical flip
    assert_eq!(orientation_from_affine(1.0, 0.0, 0.0, -1.0), 4);
    // 5: transpose (90° CW + horizontal flip)
    assert_eq!(orientation_from_affine(0.0, 1.0, 1.0, 0.0), 5);
    // 6: 90° CW (upright iPhone portrait)
    assert_eq!(orientation_from_affine(0.0, 1.0, -1.0, 0.0), 6);
    // 7: transverse (270° CW + horizontal flip)
    assert_eq!(orientation_from_affine(0.0, -1.0, -1.0, 0.0), 7);
    // 8: 270° CW / 90° CCW
    assert_eq!(orientation_from_affine(0.0, -1.0, 1.0, 0.0), 8);

    // Non-unit scale & floating-point epsilon from CGAffineTransformMakeRotation(±pi/2, pi)
    let eps = 6.123_233_995_736_766e-17;
    assert_eq!(orientation_from_affine(eps, 1.0, -1.0, eps), 6);
    assert_eq!(orientation_from_affine(eps, -1.0, 1.0, eps), 8);
    assert_eq!(orientation_from_affine(-1.0, eps, -eps, -1.0), 3);
    assert_eq!(orientation_from_affine(0.0, 2.0, -2.0, 0.0), 6);
    // Degenerate zero matrix falls back safely to 1.
    assert_eq!(orientation_from_affine(0.0, 0.0, 0.0, 0.0), 1);
}

#[test]
fn color_desc_oriented_dimensions_and_fit_even() {
    for orient in 1..=8u16 {
        let desc = ColorDesc { width: 1920, height: 1080, orientation: orient, ..ColorDesc::default() };
        let expected = if (5..=8).contains(&orient) { (1080, 1920) } else { (1920, 1080) };
        assert_eq!(desc.oriented_dimensions(1920, 1080), expected, "orient={orient}");
        assert_eq!(desc.display_dimensions(), expected, "orient={orient}");
    }

    assert_eq!(fit_even_dimensions(7680, 4320, 3840), (3840, 2160));
    assert_eq!(fit_even_dimensions(4320, 7680, 3840), (2160, 3840));
    assert_eq!(fit_even_dimensions(1080, 1920, 3840), (1080, 1920));
    assert_eq!(fit_even_dimensions(17, 13, 3840), (18, 14));
}

#[test]
fn shuttle_state_machine_forward_reverse_pause_and_fallbacks() {
    let full = ShuttleCapabilities::default();
    let no_ff = ShuttleCapabilities { can_play_fast_forward: false, ..full };
    let rev_1x_only = ShuttleCapabilities { can_play_fast_reverse: false, ..full };
    let long_gop = ShuttleCapabilities {
        can_play_fast_forward: false,
        can_play_reverse: false,
        can_play_fast_reverse: false,
    };

    // L ramp: paused -> +1 -> +2 -> +4 -> +8 -> +8
    assert_eq!(ShuttleAction::from_forward(0.0, false, full), ShuttleAction::SetRate(1.0));
    assert_eq!(ShuttleAction::from_forward(1.0, true, full), ShuttleAction::SetRate(2.0));
    assert_eq!(ShuttleAction::from_forward(2.0, true, full), ShuttleAction::SetRate(4.0));
    assert_eq!(ShuttleAction::from_forward(4.0, true, full), ShuttleAction::SetRate(8.0));
    assert_eq!(ShuttleAction::from_forward(8.0, true, full), ShuttleAction::SetRate(8.0));

    // Clamped to +2x when canPlayFastForward == false
    assert_eq!(ShuttleAction::from_forward(1.0, true, no_ff), ShuttleAction::SetRate(2.0));
    assert_eq!(ShuttleAction::from_forward(2.0, true, no_ff), ShuttleAction::SetRate(2.0));

    // Pressing L while reversing immediately switches to +1x
    assert_eq!(ShuttleAction::from_forward(-4.0, true, full), ShuttleAction::SetRate(1.0));

    // J ramp: paused -> -1 -> -2 -> -4 -> -8 -> -8
    assert_eq!(ShuttleAction::from_reverse(0.0, false, full), ShuttleAction::SetRate(-1.0));
    assert_eq!(ShuttleAction::from_reverse(2.0, true, full), ShuttleAction::SetRate(-1.0));
    assert_eq!(ShuttleAction::from_reverse(-1.0, true, full), ShuttleAction::SetRate(-2.0));
    assert_eq!(ShuttleAction::from_reverse(-2.0, true, full), ShuttleAction::SetRate(-4.0));
    assert_eq!(ShuttleAction::from_reverse(-4.0, true, full), ShuttleAction::SetRate(-8.0));
    assert_eq!(ShuttleAction::from_reverse(-8.0, true, full), ShuttleAction::SetRate(-8.0));

    // Reverse clamped to -1x when fast reverse unsupported
    assert_eq!(ShuttleAction::from_reverse(-1.0, true, rev_1x_only), ShuttleAction::SetRate(-1.0));

    // Long-GOP media without reverse playback falls back cleanly to -0.5 s step
    assert_eq!(
        ShuttleAction::from_reverse(1.0, true, long_gop),
        ShuttleAction::FallbackSeekDelta(-0.5)
    );
    assert_eq!(
        ShuttleAction::from_reverse(0.0, false, long_gop),
        ShuttleAction::FallbackSeekDelta(-0.5)
    );

    // K pauses
    assert_eq!(ShuttleAction::from_pause(), ShuttleAction::Pause);
}

#[test]
fn metadata_location_filter_and_pixel_conversion() {
    assert!(is_location_metadata(Some("location"), None));
    assert!(is_location_metadata(None, Some("mdta/com.apple.quicktime.location.ISO6709")));
    assert!(is_location_metadata(None, Some("udta/%A9xyz")));
    assert!(is_location_metadata(None, Some("udta/©xyz")));
    assert!(!is_location_metadata(Some("make"), Some("mdta/com.apple.quicktime.make")));
    assert!(!is_location_metadata(None, Some("mdta/com.apple.quicktime.software")));

    let cfg = VideoExportConfig { strip_gps: true, ..VideoExportConfig::default() };
    assert_eq!(cfg.effective_metadata(), VideoExportMetadata::NoGps);
    let cfg_none = VideoExportConfig {
        strip_gps: true,
        metadata: VideoExportMetadata::None,
        ..VideoExportConfig::default()
    };
    assert_eq!(cfg_none.effective_metadata(), VideoExportMetadata::None);

    // sRGB OETF and f16->BGRA conversion checks
    assert_eq!(linear_to_srgb_u8(0.0), 0);
    assert_eq!(linear_to_srgb_u8(1.0), 255);
    assert!((i32::from(linear_to_srgb_u8(0.18)) - 117).abs() <= 1);

    let f16_px = [f32_to_f16(1.0), f32_to_f16(0.0), f32_to_f16(0.18), f32_to_f16(1.0)];
    let mut bgra = [0u8; 4];
    linear_f16_rgba_to_srgb_bgra8(&f16_px, &mut bgra, 1, 1, 4).expect("convert");
    assert!((i32::from(bgra[0]) - 117).abs() <= 1); // B
    assert_eq!(bgra[1], 0); // G
    assert_eq!(bgra[2], 255); // R
    assert_eq!(bgra[3], 255); // A

    // HDR highlight shoulder rolloff (> 1.0): preserves midtones (<= 0.75) while
    // monotonically rolling off HDR values 1.0 < 2.0 < 6.0 without flat-clipping to 255.
    let hdr_f16 = [
        f32_to_f16(0.18), f32_to_f16(0.18), f32_to_f16(0.18), f32_to_f16(1.0),
        f32_to_f16(1.0),  f32_to_f16(1.0),  f32_to_f16(1.0),  f32_to_f16(1.0),
        f32_to_f16(2.0),  f32_to_f16(2.0),  f32_to_f16(2.0),  f32_to_f16(1.0),
        f32_to_f16(6.0),  f32_to_f16(6.0),  f32_to_f16(6.0),  f32_to_f16(1.0),
        f32_to_f16(3.2),  f32_to_f16(1.4),  f32_to_f16(0.3),  f32_to_f16(1.0),
    ];
    let mut hdr_bgra = [0u8; 20];
    linear_f16_rgba_to_srgb_bgra8(&hdr_f16, &mut hdr_bgra, 5, 1, 20).expect("convert hdr");
    assert!((i32::from(hdr_bgra[2]) - 117).abs() <= 1, "0.18 midtone preserved: {}", hdr_bgra[2]);
    let r_1 = hdr_bgra[4 + 2];
    let r_2 = hdr_bgra[8 + 2];
    let r_6 = hdr_bgra[12 + 2];
    assert!(
        r_1 < r_2 && r_2 < r_6 && r_1 >= 235,
        "expected smooth monotonic HDR highlight rolloff 1.0({r_1}) < 2.0({r_2}) < 6.0({r_6})"
    );
    // Warm HDR highlight (3.2, 1.4, 0.3) preserves R > G > B chromaticity instead of clipping to white.
    let (warm_b, warm_g, warm_r) = (hdr_bgra[16], hdr_bgra[17], hdr_bgra[18]);
    assert!(warm_r > warm_g && warm_g > warm_b, "hue preserved: R={warm_r}, G={warm_g}, B={warm_b}");
}

fn sample_rgba16f(pixels: &[u16], width: u32, x: u32, y: u32) -> [f32; 4] {
    let idx = ((y * width + x) * 4) as usize;
    [
        f16_to_f32(pixels[idx]),
        f16_to_f32(pixels[idx + 1]),
        f16_to_f32(pixels[idx + 2]),
        f16_to_f32(pixels[idx + 3]),
    ]
}

#[test]
fn display_p3_primaries_and_full_range_nv12_accuracy() {
    let gpu = GpuContext::new_headless().expect("gpu");
    let mut renderer = VideoRenderer::new(&gpu.device, &gpu.queue, wgpu::TextureFormat::Rgba16Float);

    // 1. Pure Display P3 red (255, 0, 0) -> linear Extended sRGB (1.22494, -0.04206, -0.01964)
    let w = 16u32;
    let h = 16u32;
    let mut red_rgba = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        red_rgba.extend_from_slice(&[255, 0, 0, 255]);
    }
    let p3_red = CpuVideoFrame {
        color: ColorDesc {
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Full,
            transfer: ColorTransfer::Bt709,
            primaries: ColorPrimaries::DisplayP3,
            layout: PlaneLayout::SingleRgba,
            alignment: BitAlignment::Unorm8,
            width: w,
            height: h,
            orientation: 1,
        },
        plane_y: red_rgba,
        stride_y: w * 4,
        plane_u: None,
        stride_u: 0,
        chroma_size: (0, 0),
        plane_v: None,
        stride_v: 0,
    };
    let uploaded = p3_red.upload(&gpu.device, &gpu.queue).expect("upload p3 red");
    let tex = renderer.render_to_linear_texture(
        &gpu.device,
        &gpu.queue,
        &uploaded,
        ColorHookParams::default(),
    );
    let data = readback_rgba16f_texture(&gpu.device, &gpu.queue, tex).expect("readback");
    let px = sample_rgba16f(&data, w, w / 2, h / 2);
    assert!((px[0] - 1.2249).abs() < 0.015, "P3 red R mismatch: {px:?}");
    assert!((px[1] - (-0.0421)).abs() < 0.015, "P3 red G mismatch: {px:?}");
    assert!((px[2] - (-0.0196)).abs() < 0.015, "P3 red B mismatch: {px:?}");

    // 2. Display P3 D65 white preserves neutral (1.0, 1.0, 1.0)
    let mut white_rgba = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        white_rgba.extend_from_slice(&[255, 255, 255, 255]);
    }
    let p3_white = CpuVideoFrame {
        plane_y: white_rgba,
        ..p3_red
    };
    let uploaded = p3_white.upload(&gpu.device, &gpu.queue).expect("upload p3 white");
    let tex = renderer.render_to_linear_texture(
        &gpu.device,
        &gpu.queue,
        &uploaded,
        ColorHookParams::default(),
    );
    let data = readback_rgba16f_texture(&gpu.device, &gpu.queue, tex).expect("readback");
    let px = sample_rgba16f(&data, w, w / 2, h / 2);
    for c in &px[..3] {
        assert!((*c - 1.0).abs() < 0.015, "P3 white mismatch: {px:?}");
    }

    // 3. Full-range NV12 (Y=255, Cb=128, Cr=128 -> ~1.0; Y=0 -> 0.0)
    let full_nv12 = CpuVideoFrame {
        color: ColorDesc {
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Full,
            transfer: ColorTransfer::Bt709,
            primaries: ColorPrimaries::Bt709,
            layout: PlaneLayout::SemiPlanar2,
            alignment: BitAlignment::Unorm8,
            width: w,
            height: h,
            orientation: 1,
        },
        plane_y: vec![255u8; (w * h) as usize],
        stride_y: w,
        plane_u: Some(vec![128u8; (w / 2 * h / 2 * 2) as usize]),
        stride_u: w,
        chroma_size: (w / 2, h / 2),
        plane_v: None,
        stride_v: 0,
    };
    let uploaded = full_nv12.upload(&gpu.device, &gpu.queue).expect("upload full nv12");
    let tex = renderer.render_to_linear_texture(
        &gpu.device,
        &gpu.queue,
        &uploaded,
        ColorHookParams::default(),
    );
    let data = readback_rgba16f_texture(&gpu.device, &gpu.queue, tex).expect("readback");
    let px = sample_rgba16f(&data, w, w / 2, h / 2);
    for c in &px[..3] {
        assert!((*c - 1.0).abs() < 0.02, "full-range NV12 white mismatch: {px:?}");
    }
}

#[test]
fn render_to_linear_texture_orients_portrait_nv12_and_preserves_hdr() {
    let gpu = GpuContext::new_headless().expect("gpu");
    // Construct renderer with SDR target format to also verify linear_pipeline fallback works!
    let mut renderer = VideoRenderer::new(&gpu.device, &gpu.queue, wgpu::TextureFormat::Bgra8UnormSrgb);

    // Coded landscape 32x16 NV12: left half (x < 16) = white (Y=235), right half (x >= 16) = black (Y=16).
    let coded_w = 32u32;
    let coded_h = 16u32;
    let mut plane_y = vec![0u8; (coded_w * coded_h) as usize];
    for y in 0..coded_h {
        for x in 0..coded_w {
            plane_y[(y * coded_w + x) as usize] = if x < coded_w / 2 { 235 } else { 16 };
        }
    }
    let plane_u = vec![128u8; ((coded_w / 2) * (coded_h / 2) * 2) as usize];

    // EXIF orientation 6 (90° CW): left half of coded frame rotates to TOP half of upright 16x32 frame!
    let frame_cw = CpuVideoFrame {
        color: ColorDesc {
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Limited,
            transfer: ColorTransfer::Bt709,
            primaries: ColorPrimaries::Bt709,
            layout: PlaneLayout::SemiPlanar2,
            alignment: BitAlignment::Unorm8,
            width: coded_w,
            height: coded_h,
            orientation: 6,
        },
        plane_y: plane_y.clone(),
        stride_y: coded_w,
        plane_u: Some(plane_u.clone()),
        stride_u: coded_w,
        chroma_size: (coded_w / 2, coded_h / 2),
        plane_v: None,
        stride_v: 0,
    };
    let gpu_cw = frame_cw.upload(&gpu.device, &gpu.queue).expect("upload cw");
    assert_eq!(gpu_cw.display_dimensions(), (16, 32));
    let tex = renderer.render_to_linear_texture(
        &gpu.device,
        &gpu.queue,
        &gpu_cw,
        ColorHookParams::default(),
    );
    assert_eq!(tex.format(), wgpu::TextureFormat::Rgba16Float);
    assert_eq!((tex.width(), tex.height()), (16, 32));

    let pixels = readback_rgba16f_texture(&gpu.device, &gpu.queue, tex).expect("readback cw");
    let top = sample_rgba16f(&pixels, 16, 8, 4);
    let bottom = sample_rgba16f(&pixels, 16, 8, 28);
    assert!(top[0] > 0.95 && top[1] > 0.95 && top[2] > 0.95, "orient=6 top expected white, got {top:?}");
    assert!(bottom[0] < 0.05 && bottom[1] < 0.05 && bottom[2] < 0.05, "orient=6 bottom expected black, got {bottom:?}");

    // EXIF orientation 8 (90° CCW / 270° CW): left half rotates to BOTTOM half of upright 16x32 frame!
    let frame_ccw = CpuVideoFrame {
        color: ColorDesc { orientation: 8, ..frame_cw.color },
        ..frame_cw
    };
    let gpu_ccw = frame_ccw.upload(&gpu.device, &gpu.queue).expect("upload ccw");
    let tex = renderer.render_to_linear_texture(
        &gpu.device,
        &gpu.queue,
        &gpu_ccw,
        ColorHookParams::default(),
    );
    assert_eq!((tex.width(), tex.height()), (16, 32));
    let pixels = readback_rgba16f_texture(&gpu.device, &gpu.queue, tex).expect("readback ccw");
    let top = sample_rgba16f(&pixels, 16, 8, 4);
    let bottom = sample_rgba16f(&pixels, 16, 8, 28);
    assert!(top[0] < 0.05, "orient=8 top expected black, got {top:?}");
    assert!(bottom[0] > 0.95, "orient=8 bottom expected white, got {bottom:?}");

    // Verify HDR headroom survives even when caller passes tone_map_sdr = true!
    if gpu.device.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) {
        let w = 16u32;
        let h = 16u32;
        let y16 = (723u16 << 6).to_le_bytes(); // ~1000 nits PQ -> ~4.93 linear
        let uv16 = (512u16 << 6).to_le_bytes();
        let mut py = Vec::with_capacity((w * h * 2) as usize);
        for _ in 0..(w * h) {
            py.extend_from_slice(&y16);
        }
        let mut pu = Vec::with_capacity((w / 2 * h / 2 * 4) as usize);
        for _ in 0..(w / 2 * h / 2 * 2) {
            pu.extend_from_slice(&uv16);
        }
        let hdr = CpuVideoFrame {
            color: ColorDesc {
                matrix: ColorMatrix::Bt2020Ncl,
                range: ColorRange::Limited,
                transfer: ColorTransfer::Pq,
                primaries: ColorPrimaries::Bt2020,
                layout: PlaneLayout::SemiPlanar2,
                alignment: BitAlignment::Bits10Msb,
                width: w,
                height: h,
                orientation: 1,
            },
            plane_y: py,
            stride_y: w * 2,
            plane_u: Some(pu),
            stride_u: w * 2,
            chroma_size: (w / 2, h / 2),
            plane_v: None,
            stride_v: 0,
        };
        let uploaded = hdr.upload(&gpu.device, &gpu.queue).expect("upload hdr");
        let hooks = ColorHookParams { tone_map_sdr: true, ..ColorHookParams::default() };
        let tex = renderer.render_to_linear_texture(&gpu.device, &gpu.queue, &uploaded, hooks);
        let pixels = readback_rgba16f_texture(&gpu.device, &gpu.queue, tex).expect("readback hdr");
        let px = sample_rgba16f(&pixels, w, w / 2, h / 2);
        assert!(
            px[0] > 4.5 && px[0] < 5.4,
            "render_to_linear_texture must force tone_map_sdr=false (got {px:?})"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
#[allow(deprecated)]
fn macos_synthetic_rotated_mov_roundtrip_export_and_cancel() {
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    use block2::RcBlock;
    use mirume_fsio::write::WriteGate;
    use mirume_video::export_video_macos;
    use objc2::runtime::AnyObject;
    use objc2_av_foundation::{
        AVAsset, AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor,
        AVAssetWriterStatus, AVFileTypeQuickTimeMovie, AVMediaTypeVideo, AVMetadataItem,
        AVMetadataIdentifierQuickTimeMetadataLocationISO6709,
        AVMetadataIdentifierQuickTimeMetadataMake, AVMutableMetadataItem, AVURLAsset,
        AVVideoCodecKey, AVVideoCodecTypeHEVC, AVVideoHeightKey, AVVideoWidthKey,
    };
    use objc2_core_foundation::{CFDictionary, CFRetained, CGAffineTransform};
    use objc2_core_media::CMTime;
    use objc2_core_video::{
        kCVPixelFormatType_32BGRA, kCVReturnSuccess, CVPixelBuffer, CVPixelBufferCreate,
        CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress,
        CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    };
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSURL};

    let temp = tempfile::tempdir().expect("tempdir");
    let src_dir = temp.path().join("source");
    let out_dir = temp.path().join("exports");
    std::fs::create_dir_all(&src_dir).expect("mkdir src");
    std::fs::create_dir_all(&out_dir).expect("mkdir exports");
    let src_path = src_dir.join("source_rotated.mov");
    let dst_path = out_dir.join("exported_upright.mov");
    let cancel_path = out_dir.join("cancelled.mov");
    let forbidden_path = src_dir.join("inside_protected.mov");

    let gate = WriteGate::new();
    gate.protect(&src_dir).expect("protect source");
    gate.allow(&out_dir).expect("allow exports");

    // 1. Synthesize a 64x32 coded .mov with a 90° CW preferredTransform (portrait 32x64 display)
    //    plus a GPS ISO6709 location item and a Make item.
    let coded_w = 64u32;
    let coded_h = 32u32;
    let frame_count = 6u64;
    {
        let src_url = NSURL::fileURLWithPath(&NSString::from_str(src_path.to_str().expect("utf8")));
        let file_type = unsafe { AVFileTypeQuickTimeMovie }.expect("mov type");
        let writer = unsafe { AVAssetWriter::assetWriterWithURL_fileType_error(&src_url, file_type) }
            .expect("create synthetic writer");

        // Attach GPS + Make metadata to source
        let gps_item = unsafe { AVMutableMetadataItem::metadataItem() };
        if let Some(id) = unsafe { AVMetadataIdentifierQuickTimeMetadataLocationISO6709 } {
            unsafe { gps_item.setIdentifier(Some(id)) };
        }
        let gps_val = NSString::from_str("+37.3349-122.0090/");
        unsafe { gps_item.setValue(Some(gps_val.as_ref())) };
        let utf8 = NSString::from_str("com.apple.metadata.datatype.UTF-8");
        unsafe { gps_item.setDataType(Some(&utf8)) };

        let make_item = unsafe { AVMutableMetadataItem::metadataItem() };
        if let Some(id) = unsafe { AVMetadataIdentifierQuickTimeMetadataMake } {
            unsafe { make_item.setIdentifier(Some(id)) };
        }
        let make_val = NSString::from_str("MirumeTestCam");
        unsafe { make_item.setValue(Some(make_val.as_ref())) };
        unsafe { make_item.setDataType(Some(&utf8)) };

        let gps_base: &AVMetadataItem = &gps_item;
        let make_base: &AVMetadataItem = &make_item;
        let meta = NSArray::from_slice(&[gps_base, make_base]);
        unsafe { writer.setMetadata(&meta) };

        let video_type = unsafe { AVMediaTypeVideo }.expect("video type");
        let codec_key = unsafe { AVVideoCodecKey }.expect("codec key");
        let width_key = unsafe { AVVideoWidthKey }.expect("width key");
        let height_key = unsafe { AVVideoHeightKey }.expect("height key");
        let codec_val = unsafe { AVVideoCodecTypeHEVC }.expect("hevc");
        let w_num = NSNumber::new_u32(coded_w);
        let h_num = NSNumber::new_u32(coded_h);
        let keys: [&NSString; 3] = [codec_key, width_key, height_key];
        let vals: [&AnyObject; 3] = [codec_val.as_ref(), w_num.as_ref(), h_num.as_ref()];
        let settings = NSDictionary::from_slices(&keys, &vals);

        let input = unsafe {
            AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(video_type, Some(&settings))
        };
        unsafe {
            input.setExpectsMediaDataInRealTime(false);
            // 90° CW portrait preferredTransform (EXIF orientation 6)
            input.setTransform(CGAffineTransform {
                a: 0.0,
                b: 1.0,
                c: -1.0,
                d: 0.0,
                tx: f64::from(coded_h),
                ty: 0.0,
            });
            writer.addInput(&input);
        }

        let fmt_key = NSString::from_str("PixelFormatType");
        let bgra_num = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let a_keys: [&NSString; 1] = [&fmt_key];
        let a_vals: [&AnyObject; 1] = [bgra_num.as_ref()];
        let a_attrs = NSDictionary::from_slices(&a_keys, &a_vals);
        let adaptor = unsafe {
            AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                &input,
                Some(&a_attrs),
            )
        };

        assert!(unsafe { writer.startWriting() }, "synthetic startWriting failed");
        let zero = unsafe { CMTime::with_seconds(0.0, 600) };
        unsafe { writer.startSessionAtSourceTime(zero) };

        let io_key = NSString::from_str("IOSurfaceProperties");
        let empty = NSDictionary::<NSString, AnyObject>::new();
        let pb_keys: [&NSString; 1] = [&io_key];
        let pb_vals: [&AnyObject; 1] = [empty.as_ref()];
        let pb_attrs = NSDictionary::from_slices(&pb_keys, &pb_vals);
        let cf_attrs: &CFDictionary =
            unsafe { &*((&*pb_attrs as *const NSDictionary<_, _>).cast()) };

        for i in 0..frame_count {
            while !unsafe { input.isReadyForMoreMediaData() } {
                std::thread::sleep(Duration::from_millis(1));
            }
            let mut pb_ptr: *mut CVPixelBuffer = std::ptr::null_mut();
            let status = unsafe {
                CVPixelBufferCreate(
                    None,
                    coded_w as usize,
                    coded_h as usize,
                    kCVPixelFormatType_32BGRA,
                    Some(cf_attrs),
                    NonNull::from(&mut pb_ptr),
                )
            };
            assert_eq!(status, kCVReturnSuccess);
            let pb = unsafe { CFRetained::from_raw(NonNull::new_unchecked(pb_ptr)) };
            unsafe {
                assert_eq!(CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags(0)), kCVReturnSuccess);
                let base = CVPixelBufferGetBaseAddress(&pb) as *mut u8;
                let stride = CVPixelBufferGetBytesPerRow(&pb);
                for y in 0..(coded_h as usize) {
                    let row = std::slice::from_raw_parts_mut(base.add(y * stride), (coded_w * 4) as usize);
                    for x in 0..(coded_w as usize) {
                        let v = if x < (coded_w / 2) as usize { 220u8 } else { 20u8 };
                        row[x * 4] = v;
                        row[x * 4 + 1] = v;
                        row[x * 4 + 2] = v;
                        row[x * 4 + 3] = 255;
                    }
                }
                assert_eq!(CVPixelBufferUnlockBaseAddress(&pb, CVPixelBufferLockFlags(0)), kCVReturnSuccess);
            }
            let pts = unsafe { CMTime::with_seconds(i as f64 / 24.0, 600) };
            assert!(unsafe { adaptor.appendPixelBuffer_withPresentationTime(&pb, pts) });
        }
        unsafe { input.markAsFinished() };
        let (tx, rx) = mpsc::channel();
        let blk = RcBlock::new(move || {
            let _ = tx.send(());
        });
        unsafe { writer.finishWritingWithCompletionHandler(&blk) };
        rx.recv().expect("finish synthetic");
        assert_eq!(unsafe { writer.status() }, AVAssetWriterStatus::Completed);
    }

    // 2. Run `export_video_macos` with GPS stripping and a custom develop callback.
    let gpu = GpuContext::new_headless().expect("gpu");
    let cfg = VideoExportConfig {
        codec: VideoExportCodec::Hevc,
        max_long_edge: 3840,
        strip_gps: true,
        metadata: VideoExportMetadata::All,
        log_profile: None,
        color_hook: ColorHookParams::default(),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let mut progress_calls = 0u64;
    let mut develop_calls = 0u64;
    let mut develop = |device: &wgpu::Device,
                       queue: &wgpu::Queue,
                       tex: &wgpu::Texture,
                       _pts: f64|
     -> Result<Vec<u16>, String> {
        develop_calls += 1;
        assert_eq!((tex.width(), tex.height()), (32, 64), "develop input must be upright 32x64");
        let mut f16s = readback_rgba16f_texture(device, queue, tex)?;
        // Halve RGB intensity to verify custom develop hook output is encoded.
        for px in f16s.as_chunks_mut::<4>().0 {
            for ch in &mut px[..3] {
                *ch = f32_to_f16(f16_to_f32(*ch) * 0.5);
            }
        }
        Ok(f16s)
    };

    let report = export_video_macos(
        &src_path,
        &dst_path,
        &gate,
        &cfg,
        &gpu.device,
        &gpu.queue,
        Some(&mut develop),
        &cancel,
        |done, total| {
            assert!(done <= total);
            progress_calls += 1;
        },
    )
    .expect("export_video_macos");

    assert_eq!(report.frames_written, frame_count);
    assert_eq!((report.width, report.height), (32, 64));
    assert_eq!(develop_calls, frame_count);
    assert_eq!(progress_calls, frame_count);
    assert!(dst_path.exists());

    // 3. Inspect exported .mov: upright 32x64 naturalSize and zero location metadata.
    let dst_url = NSURL::fileURLWithPath(&NSString::from_str(dst_path.to_str().expect("utf8")));
    let out_asset = unsafe { AVURLAsset::URLAssetWithURL_options(&dst_url, None) };
    let base_asset: &AVAsset = &out_asset;
    let video_type = unsafe { AVMediaTypeVideo }.expect("video type");
    let out_tracks = unsafe { base_asset.tracksWithMediaType(video_type) };
    let out_track = out_tracks.firstObject().expect("exported video track");
    let nat = unsafe { out_track.naturalSize() };
    assert_eq!((nat.width.round() as u32, nat.height.round() as u32), (32, 64));

    let out_meta = unsafe { base_asset.metadata() };
    for item in out_meta.iter() {
        let common = unsafe { item.commonKey() }.map(|k| k.to_string());
        let ident = unsafe { item.identifier() }.map(|i| i.to_string());
        assert!(
            !is_location_metadata(common.as_deref(), ident.as_deref()),
            "GPS/location metadata leaked into export: common={common:?}, ident={ident:?}"
        );
    }

    // 4. Verify WriteGate blocks writing into protected source root, and cancellation leaves no partial file.
    let protected_res = export_video_macos(
        &src_path,
        &forbidden_path,
        &gate,
        &cfg,
        &gpu.device,
        &gpu.queue,
        None,
        &cancel,
        |_, _| {},
    );
    assert!(protected_res.is_err(), "WriteGate must refuse writing video export inside protected source root");
    assert!(!forbidden_path.exists());

    let pre_cancelled = Arc::new(AtomicBool::new(true));
    let res = export_video_macos(
        &src_path,
        &cancel_path,
        &gate,
        &cfg,
        &gpu.device,
        &gpu.queue,
        None,
        &pre_cancelled,
        |_, _| {},
    );
    assert!(res.is_err());
    assert!(!cancel_path.exists());
    assert!(pre_cancelled.load(Ordering::Acquire));

    // 5. Verify paused open / seek / step_frames arm `VideoFrameSource::needs_poll` for async frame wakeup.
    if objc2::MainThreadMarker::new().is_some()
        && let Ok(mut player) = mirume_video::VideoPlayer::open(&dst_path)
    {
        let src = player.frame_source();
        assert!(!src.is_playing());
        assert!(src.needs_poll(), "newly opened paused video must poll for initial preroll frame");
        player.seek_secs(0.05);
        assert!(src.needs_poll(), "paused seek must arm needs_poll");
        player.step_frames(1);
        assert!(src.needs_poll(), "paused frame step must arm needs_poll");
    }
}

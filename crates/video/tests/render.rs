//! GPU integration tests for `mirume-video`:
//! - 8-bit NV12 BT.709 decode into `Rgba16Float`.
//! - 10-bit MSB P010 BT.2020 PQ HDR unclipped EDR values (> 1.0 on `Rgba16Float`).
//! - Display-only 3D LOG LUT (Sony S-Log3 & Apple Log) 18% middle-grey mapping.
//! - macOS zero-copy `IOSurface`-backed `CVPixelBuffer` -> Metal -> `wgpu` import.

use mirume_gpu::{wgpu, GpuContext};
use mirume_media::log_color::{LogCurve, LogProfile};
use mirume_video::{
    BitAlignment, ColorDesc, ColorHookParams, ColorMatrix, ColorPrimaries, ColorRange,
    ColorTransfer, CpuVideoFrame, PlaneLayout, VideoRenderer,
};

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);
    let f32_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | (0xff << 23) | (mant << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(f32_bits)
}

fn render_and_sample_center(
    gpu: &GpuContext,
    renderer: &mut VideoRenderer,
    frame: &mirume_video::GpuVideoFrame,
    hook: &ColorHookParams,
) -> [f32; 4] {
    let w = 64u32;
    let h = 64u32;
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("video test target"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let bind = renderer.prepare_bind_group(frame, hook, (w, h), None);

    let bpp = 8u32;
    let unpadded = w * bpp;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded = unpadded.div_ceil(align) * align;
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("video readback"),
        size: u64::from(padded) * u64::from(h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut enc = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("video test") });
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("video pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        renderer.draw(&mut pass, &bind);
    }
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([enc.finish()]);

    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().expect("map recv").expect("map ok");

    let data = slice.get_mapped_range().expect("mapped");
    let cx = (w / 2) as usize;
    let cy = (h / 2) as usize;
    let off = cy * padded as usize + cx * 8;
    let px = [
        f16_to_f32(u16::from_le_bytes([data[off], data[off + 1]])),
        f16_to_f32(u16::from_le_bytes([data[off + 2], data[off + 3]])),
        f16_to_f32(u16::from_le_bytes([data[off + 4], data[off + 5]])),
        f16_to_f32(u16::from_le_bytes([data[off + 6], data[off + 7]])),
    ];
    drop(data);
    staging.unmap();
    px
}

#[test]
fn nv12_bt709_renders_neutral_white() {
    let gpu = GpuContext::new_headless().expect("gpu");
    let mut renderer = VideoRenderer::new(&gpu.device, &gpu.queue, wgpu::TextureFormat::Rgba16Float);

    let w = 16u32;
    let h = 16u32;
    // Limited-range 8-bit white: Y=235, Cb=128, Cr=128 -> linear (1.0, 1.0, 1.0).
    let frame = CpuVideoFrame {
        color: ColorDesc {
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Limited,
            transfer: ColorTransfer::Bt709,
            primaries: ColorPrimaries::Bt709,
            layout: PlaneLayout::SemiPlanar2,
            alignment: BitAlignment::Unorm8,
            width: w,
            height: h,
            orientation: 1,
        },
        plane_y: vec![235u8; (w * h) as usize],
        stride_y: w,
        plane_u: Some(vec![128u8; (w / 2 * h / 2 * 2) as usize]),
        stride_u: w,
        chroma_size: (w / 2, h / 2),
        plane_v: None,
        stride_v: 0,
    };
    let uploaded = frame.upload(&gpu.device, &gpu.queue).expect("upload nv12");
    let px = render_and_sample_center(&gpu, &mut renderer, &uploaded, &ColorHookParams::default());
    for c in &px[..3] {
        assert!((*c - 1.0).abs() < 0.02, "expected white ~1.0, got {px:?}");
    }
}

#[test]
fn p010_pq_hdr_preserves_unclipped_edr_headroom() {
    let gpu = GpuContext::new_headless().expect("gpu");
    if !gpu.device.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) {
        return;
    }
    let mut renderer = VideoRenderer::new(&gpu.device, &gpu.queue, wgpu::TextureFormat::Rgba16Float);

    // 1000 nits in PQ ST 2084 is code value ~0.7518 -> 10-bit limited Y = round(64 + 876 * 0.7518) = 723.
    // Normalized to diffuse white (203 nits = 1.0), 1000 nits => ~4.926 linear!
    let w = 16u32;
    let h = 16u32;
    let y16 = (723u16 << 6).to_le_bytes();
    let uv16 = (512u16 << 6).to_le_bytes();
    let mut plane_y = Vec::with_capacity((w * h * 2) as usize);
    for _ in 0..(w * h) {
        plane_y.extend_from_slice(&y16);
    }
    let mut plane_u = Vec::with_capacity((w / 2 * h / 2 * 4) as usize);
    for _ in 0..(w / 2 * h / 2 * 2) {
        plane_u.extend_from_slice(&uv16);
    }

    let frame = CpuVideoFrame {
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
        plane_y,
        stride_y: w * 2,
        plane_u: Some(plane_u),
        stride_u: w * 2,
        chroma_size: (w / 2, h / 2),
        plane_v: None,
        stride_v: 0,
    };
    let uploaded = frame.upload(&gpu.device, &gpu.queue).expect("upload p010");
    let px = render_and_sample_center(&gpu, &mut renderer, &uploaded, &ColorHookParams::default());
    // Must exceed SDR 1.0 and land near 1000/203 = 4.926.
    for c in &px[..3] {
        assert!(*c > 4.5 && *c < 5.4, "expected 1000-nit PQ EDR ~4.93, got {px:?}");
    }
}

#[test]
fn display_only_log_3d_lut_maps_middle_grey() {
    let gpu = GpuContext::new_headless().expect("gpu");
    let mut renderer = VideoRenderer::new(&gpu.device, &gpu.queue, wgpu::TextureFormat::Rgba16Float);

    for (profile, curve) in [
        (LogProfile::SonySLog3, LogCurve::SonySLog3),
        (LogProfile::AppleLog, LogCurve::AppleLog),
    ] {
        // 18% reflectance encoded in this vendor's LOG curve.
        let code = curve.code_value(0.18, 10) as f32;
        let code8 = (code * 255.0).round().clamp(0.0, 255.0) as u8;

        let w = 16u32;
        let h = 16u32;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            rgba.extend_from_slice(&[code8, code8, code8, 255]);
        }
        let frame = CpuVideoFrame {
            color: ColorDesc {
                matrix: ColorMatrix::Bt709,
                range: ColorRange::Full,
                transfer: ColorTransfer::Bt709,
                primaries: ColorPrimaries::Bt709,
                layout: PlaneLayout::SingleRgba,
                alignment: BitAlignment::Unorm8,
                width: w,
                height: h,
                orientation: 1,
            },
            plane_y: rgba,
            stride_y: w * 4,
            plane_u: None,
            stride_u: 0,
            chroma_size: (0, 0),
            plane_v: None,
            stride_v: 0,
        };
        let uploaded = frame.upload(&gpu.device, &gpu.queue).expect("upload rgba");
        let hook = ColorHookParams { log_profile: Some(profile), ..Default::default() };
        let px = render_and_sample_center(&gpu, &mut renderer, &uploaded, &hook);
        for c in &px[..3] {
            assert!(
                (*c - 0.18).abs() < 0.025,
                "{profile:?}: 18% grey LOG code {code:.4} mapped to {px:?}, expected ~0.18"
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_iosurface_cvpixelbuffer_imports_zero_copy() {
    use std::ptr::NonNull;

    use mirume_video::metal_import::MetalZeroCopyImporter;
    use objc2::runtime::AnyObject;
    use objc2_core_foundation::{CFDictionary, CFRetained};
    use objc2_core_video::{
        kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange, kCVReturnSuccess, CVPixelBuffer,
        CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
        CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    };
    use objc2_foundation::{NSDictionary, NSNumber, NSString};

    let gpu = GpuContext::new_headless().expect("gpu");
    let mut importer = MetalZeroCopyImporter::new(&gpu.device).expect("metal importer");
    let mut renderer = VideoRenderer::new(&gpu.device, &gpu.queue, wgpu::TextureFormat::Rgba16Float);

    // Create a real IOSurface-backed 10-bit x420 CVPixelBuffer (just like VideoToolbox produces).
    let w = 32usize;
    let h = 32usize;
    let io_key = NSString::from_str("IOSurfaceProperties");
    let metal_key = NSString::from_str("MetalCompatibility");
    let empty_dict = NSDictionary::<NSString, AnyObject>::new();
    let yes = NSNumber::new_bool(true);
    let keys: [&NSString; 2] = [&io_key, &metal_key];
    let vals: [&AnyObject; 2] = [empty_dict.as_ref(), yes.as_ref()];
    let attrs = NSDictionary::from_slices(&keys, &vals);
    let cf_attrs: &CFDictionary = unsafe { &*((&*attrs as *const NSDictionary<_, _>).cast()) };

    let mut pb_ptr: *mut CVPixelBuffer = std::ptr::null_mut();
    let status = unsafe {
        CVPixelBufferCreate(
            None,
            w,
            h,
            kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
            Some(cf_attrs),
            NonNull::from(&mut pb_ptr),
        )
    };
    assert_eq!(status, kCVReturnSuccess, "CVPixelBufferCreate failed: {status}");
    let pb = unsafe { CFRetained::from_raw(NonNull::new_unchecked(pb_ptr)) };

    // Fill with 10-bit limited-range white (Y=940 << 6, Cb=Cr=512 << 6) to populate test data.
    unsafe {
        assert_eq!(CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags(0)), kCVReturnSuccess);
        let y_ptr = CVPixelBufferGetBaseAddressOfPlane(&pb, 0) as *mut u8;
        let y_stride = CVPixelBufferGetBytesPerRowOfPlane(&pb, 0);
        let y_val = 940u16 << 6;
        for row in 0..h {
            let row_slice = std::slice::from_raw_parts_mut(y_ptr.add(row * y_stride) as *mut u16, w);
            row_slice.fill(y_val);
        }
        let uv_ptr = CVPixelBufferGetBaseAddressOfPlane(&pb, 1) as *mut u8;
        let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(&pb, 1);
        let uv_val = 512u16 << 6;
        for row in 0..(h / 2) {
            let row_slice = std::slice::from_raw_parts_mut(uv_ptr.add(row * uv_stride) as *mut u16, w);
            row_slice.fill(uv_val);
        }
        assert_eq!(CVPixelBufferUnlockBaseAddress(&pb, CVPixelBufferLockFlags(0)), kCVReturnSuccess);
    }

    // Zero-copy import (never locks CPU memory).
    let desc = ColorDesc {
        matrix: ColorMatrix::Bt709,
        range: ColorRange::Limited,
        transfer: ColorTransfer::Bt709,
        primaries: ColorPrimaries::Bt709,
        layout: PlaneLayout::SemiPlanar2,
        alignment: BitAlignment::Bits10Msb,
        width: w as u32,
        height: h as u32,
        orientation: 1,
    };
    let imported = importer.import_pixel_buffer(&gpu.device, pb, desc).expect("zero-copy import");
    assert!(imported.iosurface_backed, "expected IOSurface-backed zero-copy CVPixelBuffer");
    assert_eq!(imported.pixel_format_fourcc, "x420");

    let px = render_and_sample_center(&gpu, &mut renderer, &imported, &ColorHookParams::default());
    for c in &px[..3] {
        assert!((*c - 1.0).abs() < 0.02, "expected zero-copy white ~1.0, got {px:?}");
    }
}

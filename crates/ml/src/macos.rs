//! macOS native Vision backend built on `objc2-vision`, `objc2-core-graphics`,
//! and `objc2-core-video`.
//!
//! All Objective-C and CoreGraphics/CoreVideo calls run inside autorelease pools
//! with documented `// SAFETY:` invariants and convert runtime `NSError`s into
//! [`MlError::Vision`] without panicking.

use std::ptr::NonNull;

use half::f16;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{AnyThread, ClassType, msg_send};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_OneComponent8, kCVPixelFormatType_OneComponent16,
    kCVPixelFormatType_OneComponent16Half, kCVPixelFormatType_OneComponent32Float,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSIndexSet};
use objc2_vision::{
    VNDetectFaceLandmarksRequest, VNDetectFaceLandmarksRequestRevision3, VNDetectHorizonRequest,
    VNElementType, VNFaceLandmarkRegion2D, VNGenerateForegroundInstanceMaskRequest,
    VNGenerateImageFeaturePrintRequest, VNGenerateImageFeaturePrintRequestRevision2,
    VNGeneratePersonSegmentationRequest, VNGeneratePersonSegmentationRequestQualityLevel,
    VNImageOption, VNImageRequestHandler, VNInstanceMaskObservation, VNRequest,
    VNRequestFaceLandmarksConstellation, VNRequestRevisionProviding,
};

use crate::error::{MlError, MlResult};
use crate::traits::{
    FaceLandmarkProvider, FeaturePrintProvider, HorizonProvider, SegmentationProvider,
};
use crate::types::{
    DetectedFaceLandmarks, FeaturePrint768, InstanceSegmentation, R8Mask, Rgba8ImageView,
    complete_face_oval, salient_region_fallback, vision_bbox_to_top_left,
    vision_landmark_point_to_top_left,
};

/// Quality preset for macOS `VNGeneratePersonSegmentationRequest`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PersonSegmentationQuality {
    Fast,
    Balanced,
    #[default]
    Accurate,
}

impl PersonSegmentationQuality {
    fn to_vn(self) -> VNGeneratePersonSegmentationRequestQualityLevel {
        match self {
            Self::Fast => VNGeneratePersonSegmentationRequestQualityLevel::Fast,
            Self::Balanced => VNGeneratePersonSegmentationRequestQualityLevel::Balanced,
            Self::Accurate => VNGeneratePersonSegmentationRequestQualityLevel::Accurate,
        }
    }
}

/// Native macOS Apple Vision provider (`Send + Sync`).
///
/// Each method builds an isolated `CGImage` and `VNImageRequestHandler` inside an
/// Objective-C autorelease pool, making concurrent calls across worker threads safe.
#[derive(Clone, Copy, Debug, Default)]
pub struct MacVisionProvider {
    pub person_quality: PersonSegmentationQuality,
}

impl MacVisionProvider {
    pub const fn new() -> Self {
        Self { person_quality: PersonSegmentationQuality::Accurate }
    }

    pub const fn with_person_quality(person_quality: PersonSegmentationQuality) -> Self {
        Self { person_quality }
    }
}

fn ns_error_string(err: &NSError) -> String {
    err.localizedDescription().to_string()
}

/// Builds an immutable sRGB `CGImage` copying the bytes of `img` into a `CFData`.
fn cg_image_from_rgba8(img: &Rgba8ImageView<'_>) -> MlResult<CFRetained<CGImage>> {
    img.validate()?;
    let w = img.width as usize;
    let h = img.height as usize;
    let bytes_per_row = w
        .checked_mul(4)
        .ok_or_else(|| MlError::InvalidImage("row stride overflow".into()))?;

    let cf_data = CFData::from_bytes(img.data);
    let provider = CGDataProvider::with_cf_data(Some(&cf_data))
        .ok_or_else(|| MlError::Vision("failed to create CGDataProvider from RGBA8 bytes".into()))?;

    // SAFETY: `kCGColorSpaceSRGB` is an immutable system CFString constant exported by CoreGraphics.
    let srgb_name = unsafe { kCGColorSpaceSRGB };
    let color_space = CGColorSpace::with_name(Some(srgb_name))
        .or_else(CGColorSpace::new_device_rgb)
        .ok_or_else(|| MlError::Vision("failed to create sRGB CGColorSpace".into()))?;

    let bitmap_info = CGBitmapInfo(CGImageAlphaInfo::Last.0 | CGImageByteOrderInfo::OrderDefault.0);

    // SAFETY: `provider` owns a `CFData` copy of `img.data` with exact length `bytes_per_row * h`,
    // `decode` is null (standard 0..1 component range), and `color_space` is a valid RGB space.
    unsafe {
        CGImage::new(
            w,
            h,
            8,
            32,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
    .ok_or_else(|| MlError::Vision("CGImageCreate returned null".into()))
}

fn new_request_handler(cg_image: &CGImage) -> objc2::rc::Retained<VNImageRequestHandler> {
    let options: objc2::rc::Retained<NSDictionary<VNImageOption, AnyObject>> = NSDictionary::new();
    // SAFETY: `cg_image` is an immutable `CGImage` retained by `VNImageRequestHandler`
    // for its lifetime, and `options` is an empty `NSDictionary`.
    unsafe {
        VNImageRequestHandler::initWithCGImage_options(
            VNImageRequestHandler::alloc(),
            cg_image,
            &options,
        )
    }
}

/// RAII guard guaranteeing `CVPixelBufferUnlockBaseAddress` runs even on early error return.
struct PixelBufferReadLock<'a>(&'a CVPixelBuffer);

impl<'a> PixelBufferReadLock<'a> {
    fn lock(pb: &'a CVPixelBuffer) -> MlResult<Self> {
        // SAFETY: `pb` is a valid retained `CVPixelBuffer`; we pair this lock with
        // an identical `ReadOnly` unlock in `Drop`.
        let status = unsafe { CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) };
        if status != 0 {
            return Err(MlError::Vision(format!(
                "CVPixelBufferLockBaseAddress failed with status {status}"
            )));
        }
        Ok(Self(pb))
    }
}

impl Drop for PixelBufferReadLock<'_> {
    fn drop(&mut self) {
        // SAFETY: Matches the successful `CVPixelBufferLockBaseAddress(..., ReadOnly)` in `lock`.
        let _ = unsafe { CVPixelBufferUnlockBaseAddress(self.0, CVPixelBufferLockFlags::ReadOnly) };
    }
}

/// Extracts a single-channel `R8Mask` from a Vision `CVPixelBuffer` (`OneComponent8`,
/// `OneComponent32Float`, `OneComponent16Half`, or `OneComponent16`).
fn r8_mask_from_pixel_buffer(pb: &CVPixelBuffer) -> MlResult<R8Mask> {
    let _guard = PixelBufferReadLock::lock(pb)?;
    let w = CVPixelBufferGetWidth(pb);
    let h = CVPixelBufferGetHeight(pb);
    let bytes_per_row = CVPixelBufferGetBytesPerRow(pb);
    let format = CVPixelBufferGetPixelFormatType(pb);
    let base = CVPixelBufferGetBaseAddress(pb);

    if base.is_null() || w == 0 || h == 0 {
        return Err(MlError::Vision("CVPixelBuffer has null base address or zero dimensions".into()));
    }

    let width = u32::try_from(w)
        .map_err(|_| MlError::Vision("CVPixelBuffer width exceeds u32".into()))?;
    let height = u32::try_from(h)
        .map_err(|_| MlError::Vision("CVPixelBuffer height exceeds u32".into()))?;
    let mut pixels = vec![0u8; w * h];

    let base_bytes = base.cast::<u8>();

    if format == kCVPixelFormatType_OneComponent8 {
        if bytes_per_row < w {
            return Err(MlError::Vision("CVPixelBuffer stride smaller than width".into()));
        }
        for y in 0..h {
            // SAFETY: buffer is read-locked; row `y` begins at `y * bytes_per_row` and has
            // at least `w` valid `u8` bytes.
            let src_row =
                unsafe { std::slice::from_raw_parts(base_bytes.add(y * bytes_per_row), w) };
            pixels[y * w..(y + 1) * w].copy_from_slice(src_row);
        }
    } else if format == kCVPixelFormatType_OneComponent32Float {
        if bytes_per_row < w * std::mem::size_of::<f32>() {
            return Err(MlError::Vision("CVPixelBuffer f32 stride smaller than width".into()));
        }
        for y in 0..h {
            // SAFETY: buffer is read-locked; row `y` has `w * 4` valid bytes. We read via
            // `from_ne_bytes` from a byte slice to avoid any alignment UB.
            let src_row =
                unsafe { std::slice::from_raw_parts(base_bytes.add(y * bytes_per_row), w * 4) };
            let dst_row = &mut pixels[y * w..(y + 1) * w];
            for (dst, chunk) in dst_row.iter_mut().zip(src_row.as_chunks::<4>().0.iter()) {
                let v = f32::from_ne_bytes(*chunk);
                let clamped = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
                *dst = (clamped * 255.0).round() as u8;
            }
        }
    } else if format == kCVPixelFormatType_OneComponent16Half {
        if bytes_per_row < w * 2 {
            return Err(MlError::Vision("CVPixelBuffer f16 stride smaller than width".into()));
        }
        for y in 0..h {
            // SAFETY: buffer is read-locked; row `y` has `w * 2` valid bytes.
            let src_row =
                unsafe { std::slice::from_raw_parts(base_bytes.add(y * bytes_per_row), w * 2) };
            let dst_row = &mut pixels[y * w..(y + 1) * w];
            for (dst, chunk) in dst_row.iter_mut().zip(src_row.as_chunks::<2>().0.iter()) {
                let v = f16::from_ne_bytes(*chunk).to_f32();
                let clamped = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
                *dst = (clamped * 255.0).round() as u8;
            }
        }
    } else if format == kCVPixelFormatType_OneComponent16 {
        if bytes_per_row < w * 2 {
            return Err(MlError::Vision("CVPixelBuffer u16 stride smaller than width".into()));
        }
        for y in 0..h {
            // SAFETY: buffer is read-locked; row `y` has `w * 2` valid bytes.
            let src_row =
                unsafe { std::slice::from_raw_parts(base_bytes.add(y * bytes_per_row), w * 2) };
            let dst_row = &mut pixels[y * w..(y + 1) * w];
            for (dst, chunk) in dst_row.iter_mut().zip(src_row.as_chunks::<2>().0.iter()) {
                let v = u16::from_ne_bytes(*chunk);
                *dst = (v >> 8) as u8;
            }
        }
    } else {
        return Err(MlError::Vision(format!(
            "unsupported CVPixelBuffer pixel format: 0x{format:08x}"
        )));
    }

    Ok(R8Mask { width, height, pixels })
}

fn collect_index_set(set: &NSIndexSet) -> Vec<usize> {
    let count = set.count();
    if count == 0 {
        return Vec::new();
    }
    let mut out = vec![0usize; count];
    if let Some(ptr) = NonNull::new(out.as_mut_ptr()) {
        // SAFETY: `ptr` points to `count` writable `usize` slots (`NSUInteger`) and
        // `null_mut()` requests enumeration across the full index set.
        let written = unsafe { set.getIndexes_maxCount_inIndexRange(ptr, count, std::ptr::null_mut()) };
        out.truncate(written);
    }
    out
}

/// Dynamically probes `VNGeneratePersonInstanceMaskRequest` (macOS 15+) via the
/// Objective-C runtime and returns either the combined all-people mask or individual
/// per-person masks when available and non-empty.
fn try_person_instance_observation(
    handler: &VNImageRequestHandler,
) -> Option<Retained<VNInstanceMaskObservation>> {
    let cls = AnyClass::get(c"VNGeneratePersonInstanceMaskRequest")?;
    // SAFETY: `cls` is `VNGeneratePersonInstanceMaskRequest`, a subclass of `VNRequest`
    // supporting standard `+new` initialization.
    let request: Retained<VNRequest> = unsafe { msg_send![cls, new] };
    let requests = NSArray::from_slice(&[&*request]);
    handler.performRequests_error(&requests).ok()?;
    // SAFETY: `results` on `VNGeneratePersonInstanceMaskRequest` returns
    // `NSArray<VNInstanceMaskObservation>*` after `performRequests_error` succeeds.
    let results: Option<Retained<NSArray<VNInstanceMaskObservation>>> =
        unsafe { msg_send![&request, results] };
    results?.firstObject()
}

fn mask_iou_high(a: &R8Mask, b: &R8Mask) -> bool {
    if a.width != b.width || a.height != b.height || a.pixels.is_empty() {
        return false;
    }
    let mut inter = 0usize;
    let mut union = 0usize;
    for (&pa, &pb) in a.pixels.iter().zip(b.pixels.iter()) {
        let ha = pa >= 96;
        let hb = pb >= 96;
        if ha && hb {
            inter += 1;
        }
        if ha || hb {
            union += 1;
        }
    }
    union > 0 && (inter as f32 / union as f32) >= 0.88
}

fn extract_landmark_region(
    region: Option<&VNFaceLandmarkRegion2D>,
    face_bbox_vision: [f32; 4],
) -> Vec<[f32; 2]> {
    let Some(region) = region else {
        return Vec::new();
    };
    // SAFETY: `region` is a valid retained `VNFaceLandmarkRegion2D`; `normalizedPoints`
    // returns a pointer owned by `region` of length `pointCount` valid while `region` is alive.
    let (count, ptr) = unsafe { (region.pointCount(), region.normalizedPoints()) };
    if count == 0 || ptr.is_null() {
        return Vec::new();
    }
    // SAFETY: `ptr` is non-null and points to `count` contiguous `CGPoint` structs owned by `region`.
    let points = unsafe { std::slice::from_raw_parts(ptr, count) };
    points
        .iter()
        .map(|p| vision_landmark_point_to_top_left(face_bbox_vision, [p.x as f32, p.y as f32]))
        .collect()
}

impl SegmentationProvider for MacVisionProvider {
    fn segment_subject(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        autoreleasepool(|_| {
            let cg_image = cg_image_from_rgba8(img)?;
            let handler = new_request_handler(&cg_image);

            // SAFETY: Standard Objective-C `+new` constructor for `VNGenerateForegroundInstanceMaskRequest`.
            let request = unsafe { VNGenerateForegroundInstanceMaskRequest::new() };
            let vn_req: &VNRequest = request.as_super().as_super();
            let requests = NSArray::from_slice(&[vn_req]);

            handler
                .performRequests_error(&requests)
                .map_err(|e| MlError::Vision(format!("foreground instance mask failed: {}", ns_error_string(&e))))?;

            // SAFETY: `results` is populated after `performRequests_error` succeeds.
            let Some(results) = (unsafe { request.results() }) else {
                return Ok(R8Mask::empty(img.width, img.height));
            };
            let Some(obs) = results.firstObject() else {
                return Ok(R8Mask::empty(img.width, img.height));
            };

            // SAFETY: `allInstances` returns a retained `NSIndexSet` on the valid observation.
            let all_instances = unsafe { obs.allInstances() };
            if all_instances.count() == 0 {
                return Ok(R8Mask::empty(img.width, img.height));
            }

            // Prefer full-resolution scaled mask; fall back to native low-res mask if needed.
            // SAFETY: `all_instances` and `handler` are valid Objective-C objects from the same request.
            let pb = unsafe {
                obs.generateScaledMaskForImageForInstances_fromRequestHandler_error(
                    &all_instances,
                    &handler,
                )
            }
            .or_else(|_| {
                // SAFETY: `all_instances` is a valid `NSIndexSet` for this observation.
                unsafe { obs.generateMaskForInstances_error(&all_instances) }
            })
            .map_err(|e| MlError::Vision(format!("generateMaskForInstances failed: {}", ns_error_string(&e))))?;

            r8_mask_from_pixel_buffer(&pb)
        })
    }

    fn segment_people(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        autoreleasepool(|_| {
            let cg_image = cg_image_from_rgba8(img)?;
            let handler = new_request_handler(&cg_image);

            // On macOS 15+, prefer `VNGeneratePersonInstanceMaskRequest` for sharp
            // instance-level person mattes; fall back to `.Accurate` person segmentation
            // if the class is unavailable or returns no person instances.
            if let Some(obs) = try_person_instance_observation(&handler) {
                // SAFETY: `allInstances` returns a retained `NSIndexSet` on `obs`.
                let all_instances = unsafe { obs.allInstances() };
                if all_instances.count() > 0 {
                    let pb_res = unsafe {
                        obs.generateScaledMaskForImageForInstances_fromRequestHandler_error(
                            &all_instances,
                            &handler,
                        )
                    }
                    .or_else(|_| {
                        // SAFETY: `all_instances` is valid for `obs`.
                        unsafe { obs.generateMaskForInstances_error(&all_instances) }
                    });
                    if let Ok(pb) = pb_res
                        && let Ok(mask) = r8_mask_from_pixel_buffer(&pb)
                        && !mask.is_empty()
                    {
                        return Ok(mask);
                    }
                }
            }

            // SAFETY: Standard Objective-C constructor and property setters on `VNGeneratePersonSegmentationRequest`.
            let request = unsafe {
                let req = VNGeneratePersonSegmentationRequest::new();
                req.setQualityLevel(self.person_quality.to_vn());
                req.setOutputPixelFormat(kCVPixelFormatType_OneComponent8);
                req
            };
            let vn_req: &VNRequest = request.as_super().as_super().as_super();
            let requests = NSArray::from_slice(&[vn_req]);

            handler
                .performRequests_error(&requests)
                .map_err(|e| MlError::Vision(format!("person segmentation failed: {}", ns_error_string(&e))))?;

            // SAFETY: `results` is valid after `performRequests_error`.
            let Some(results) = (unsafe { request.results() }) else {
                return Ok(R8Mask::empty(img.width, img.height));
            };
            let Some(obs) = results.firstObject() else {
                return Ok(R8Mask::empty(img.width, img.height));
            };

            // SAFETY: `pixelBuffer` returns a retained `CVPixelBuffer` owned by the observation.
            let pb = unsafe { obs.pixelBuffer() };
            r8_mask_from_pixel_buffer(&pb)
        })
    }

    fn segment_instances(&self, img: &Rgba8ImageView<'_>) -> MlResult<InstanceSegmentation> {
        autoreleasepool(|_| {
            let cg_image = cg_image_from_rgba8(img)?;
            let handler = new_request_handler(&cg_image);

            // SAFETY: Standard Objective-C constructor for `VNGenerateForegroundInstanceMaskRequest`.
            let request = unsafe { VNGenerateForegroundInstanceMaskRequest::new() };
            let vn_req: &VNRequest = request.as_super().as_super();
            let requests = NSArray::from_slice(&[vn_req]);

            handler
                .performRequests_error(&requests)
                .map_err(|e| MlError::Vision(format!("instance segmentation failed: {}", ns_error_string(&e))))?;

            let mut per_instance: Vec<(u32, R8Mask)> = Vec::new();
            let mut next_id = 1u32;

            // SAFETY: `results` is populated after `performRequests_error`.
            if let Some(results) = unsafe { request.results() }
                && let Some(obs) = results.firstObject()
            {
                // SAFETY: `allInstances` returns a valid `NSIndexSet`.
                let all_instances = unsafe { obs.allInstances() };
                for inst_id in collect_index_set(&all_instances) {
                    let single = NSIndexSet::indexSetWithIndex(inst_id);
                    // SAFETY: `single` contains a valid instance index reported by `allInstances`.
                    let pb_res = unsafe {
                        obs.generateScaledMaskForImageForInstances_fromRequestHandler_error(
                            &single,
                            &handler,
                        )
                    }
                    .or_else(|_| {
                        // SAFETY: fallback to native resolution mask for this instance index.
                        unsafe { obs.generateMaskForInstances_error(&single) }
                    });
                    if let Ok(pb) = pb_res
                        && let Ok(mask) = r8_mask_from_pixel_buffer(&pb)
                    {
                        let id_u32 = u32::try_from(inst_id).unwrap_or(next_id);
                        next_id = next_id.max(id_u32.saturating_add(1));
                        per_instance.push((id_u32, mask));
                    }
                }
            }

            // Augment with per-person instances from `VNGeneratePersonInstanceMaskRequest`
            // on macOS 15+ when distinct person sub-instances are present (e.g. separating
            // two people grouped together by general foreground segmentation).
            if let Some(p_obs) = try_person_instance_observation(&handler) {
                // SAFETY: `allInstances` returns a valid `NSIndexSet` on `p_obs`.
                let p_all = unsafe { p_obs.allInstances() };
                for p_inst in collect_index_set(&p_all) {
                    let single = NSIndexSet::indexSetWithIndex(p_inst);
                    let pb_res = unsafe {
                        p_obs.generateScaledMaskForImageForInstances_fromRequestHandler_error(
                            &single,
                            &handler,
                        )
                    }
                    .or_else(|_| unsafe { p_obs.generateMaskForInstances_error(&single) });
                    if let Ok(pb) = pb_res
                        && let Ok(mask) = r8_mask_from_pixel_buffer(&pb)
                        && !mask.is_empty()
                        && !per_instance.iter().any(|(_, existing)| mask_iou_high(existing, &mask))
                    {
                        let id = next_id;
                        next_id = next_id.saturating_add(1);
                        per_instance.push((id, mask));
                    }
                }
            }

            if per_instance.is_empty() {
                return Ok(InstanceSegmentation::empty(img.width, img.height));
            }
            Ok(InstanceSegmentation::from_masks(img.width, img.height, per_instance))
        })
    }

    fn segment_selection(
        &self,
        img: &Rgba8ImageView<'_>,
        positive_pts: &[[f32; 2]],
        negative_pts: &[[f32; 2]],
        bbox: Option<[f32; 4]>,
    ) -> MlResult<R8Mask> {
        img.validate()?;
        if let Ok(instances) = self.segment_instances(img) {
            if let Some(mask) = instances.select_with_prompts(positive_pts, negative_pts, bbox) {
                return Ok(mask);
            }
            // If both positive and negative points fell inside the same single undivided
            // foreground instance, refine within that foreground mask via perceptual affinity.
            if !positive_pts.is_empty() && !negative_pts.is_empty() && !instances.instances.is_empty() {
                let pos_only = instances.select_with_prompts(positive_pts, &[], bbox);
                if let Some(fg_mask) = pos_only {
                    let refined = salient_region_fallback(img, positive_pts, negative_pts, bbox)?;
                    let clipped = fg_mask.intersect(&refined);
                    if !clipped.is_empty() {
                        return Ok(clipped);
                    }
                }
            }
        }
        // Salient-region fallback when no foreground instance contains the click points.
        salient_region_fallback(img, positive_pts, negative_pts, bbox)
    }
}

impl FaceLandmarkProvider for MacVisionProvider {
    fn detect_faces(&self, img: &Rgba8ImageView<'_>) -> MlResult<Vec<DetectedFaceLandmarks>> {
        autoreleasepool(|_| {
            let cg_image = cg_image_from_rgba8(img)?;
            let handler = new_request_handler(&cg_image);

            // SAFETY: Standard Objective-C constructor and revision/constellation configuration
            // on `VNDetectFaceLandmarksRequest`.
            let request = unsafe {
                let req = VNDetectFaceLandmarksRequest::new();
                let supported: Retained<NSIndexSet> =
                    msg_send![VNDetectFaceLandmarksRequest::class(), supportedRevisions];
                if supported.containsIndex(VNDetectFaceLandmarksRequestRevision3) {
                    req.setRevision(VNDetectFaceLandmarksRequestRevision3);
                    if VNDetectFaceLandmarksRequest::revision_supportsConstellation(
                        VNDetectFaceLandmarksRequestRevision3,
                        VNRequestFaceLandmarksConstellation::Constellation76Points,
                    ) {
                        req.setConstellation(
                            VNRequestFaceLandmarksConstellation::Constellation76Points,
                        );
                    }
                }
                req
            };
            let vn_req: &VNRequest = request.as_super().as_super();
            let requests = NSArray::from_slice(&[vn_req]);

            handler
                .performRequests_error(&requests)
                .map_err(|e| MlError::Vision(format!("face landmark detection failed: {}", ns_error_string(&e))))?;

            // SAFETY: `results` is populated after `performRequests_error`.
            let Some(results) = (unsafe { request.results() }) else {
                return Ok(Vec::new());
            };

            let mut faces = Vec::with_capacity(results.count());
            for obs in results.iter() {
                // SAFETY: `obs` is a valid retained `VNFaceObservation`.
                let (bbox_cg, roll_rad, yaw_rad, landmarks) = unsafe {
                    let bbox = obs.boundingBox();
                    let roll = obs.roll().map(|n| n.floatValue());
                    let yaw = obs.yaw().map(|n| n.floatValue());
                    let lm = obs.landmarks();
                    (bbox, roll, yaw, lm)
                };

                let bbox_vision = [
                    bbox_cg.origin.x as f32,
                    bbox_cg.origin.y as f32,
                    bbox_cg.size.width as f32,
                    bbox_cg.size.height as f32,
                ];
                let bbox_top_left = vision_bbox_to_top_left(
                    bbox_vision[0],
                    bbox_vision[1],
                    bbox_vision[2],
                    bbox_vision[3],
                );

                let (
                    raw_contour,
                    left_eyebrow,
                    right_eyebrow,
                    left_eye,
                    right_eye,
                    left_pupil,
                    right_pupil,
                    nose,
                    nose_crest,
                    outer_lips,
                    inner_lips,
                ) = if let Some(lm) = landmarks.as_deref() {
                    // SAFETY: `lm` is a valid `VNFaceLandmarks2D` returned by Vision.
                    unsafe {
                        (
                            extract_landmark_region(lm.faceContour().as_deref(), bbox_vision),
                            extract_landmark_region(lm.leftEyebrow().as_deref(), bbox_vision),
                            extract_landmark_region(lm.rightEyebrow().as_deref(), bbox_vision),
                            extract_landmark_region(lm.leftEye().as_deref(), bbox_vision),
                            extract_landmark_region(lm.rightEye().as_deref(), bbox_vision),
                            extract_landmark_region(lm.leftPupil().as_deref(), bbox_vision),
                            extract_landmark_region(lm.rightPupil().as_deref(), bbox_vision),
                            extract_landmark_region(lm.nose().as_deref(), bbox_vision),
                            extract_landmark_region(lm.noseCrest().as_deref(), bbox_vision),
                            extract_landmark_region(lm.outerLips().as_deref(), bbox_vision),
                            extract_landmark_region(lm.innerLips().as_deref(), bbox_vision),
                        )
                    }
                } else {
                    (
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                    )
                };

                let face_contour =
                    complete_face_oval(&raw_contour, bbox_top_left, &left_eyebrow, &right_eyebrow);

                faces.push(DetectedFaceLandmarks {
                    bounding_box: bbox_top_left,
                    face_contour,
                    left_eyebrow,
                    right_eyebrow,
                    left_eye,
                    right_eye,
                    left_pupil,
                    right_pupil,
                    nose,
                    nose_crest,
                    outer_lips,
                    inner_lips,
                    roll_rad,
                    yaw_rad,
                });
            }

            Ok(faces)
        })
    }
}

impl FeaturePrintProvider for MacVisionProvider {
    fn extract_feature_print(&self, img: &Rgba8ImageView<'_>) -> MlResult<FeaturePrint768> {
        autoreleasepool(|_| {
            let cg_image = cg_image_from_rgba8(img)?;
            let handler = new_request_handler(&cg_image);

            // SAFETY: Standard Objective-C constructor and revision configuration for
            // `VNGenerateImageFeaturePrintRequest` revision 2 (768-d LookMatch embedding).
            let (request, configured_rev) = unsafe {
                let req = VNGenerateImageFeaturePrintRequest::new();
                let supported: Retained<NSIndexSet> =
                    msg_send![VNGenerateImageFeaturePrintRequest::class(), supportedRevisions];
                if supported.containsIndex(VNGenerateImageFeaturePrintRequestRevision2) {
                    req.setRevision(VNGenerateImageFeaturePrintRequestRevision2);
                    (req, VNGenerateImageFeaturePrintRequestRevision2 as u32)
                } else {
                    let rev = req.revision() as u32;
                    (req, rev)
                }
            };
            let vn_req: &VNRequest = request.as_super().as_super();
            let requests = NSArray::from_slice(&[vn_req]);

            handler
                .performRequests_error(&requests)
                .map_err(|e| MlError::Vision(format!("feature print failed: {}", ns_error_string(&e))))?;

            // SAFETY: `results` is populated after `performRequests_error`.
            let results = unsafe { request.results() }
                .ok_or_else(|| MlError::Vision("feature print returned no results".into()))?;
            let obs = results
                .firstObject()
                .ok_or_else(|| MlError::Vision("feature print returned empty results".into()))?;

            // SAFETY: `obs` is a valid retained `VNFeaturePrintObservation`.
            let (elem_type, elem_count, ns_data, obs_rev) = unsafe {
                (
                    obs.elementType(),
                    obs.elementCount(),
                    obs.data(),
                    obs.requestRevision() as u32,
                )
            };
            let bytes = ns_data.to_vec();
            let raw_floats = decode_feature_print_bytes(&bytes, elem_type, elem_count)?;
            let revision = if obs_rev > 0 { obs_rev } else { configured_rev };

            Ok(FeaturePrint768::from_slice_adapted(&raw_floats, revision))
        })
    }
}

fn decode_feature_print_bytes(
    bytes: &[u8],
    elem_type: VNElementType,
    elem_count: usize,
) -> MlResult<Vec<f32>> {
    if elem_count == 0 || bytes.is_empty() {
        return Err(MlError::Vision("feature print observation had zero elements".into()));
    }

    let bytes_per_elem = bytes.len() / elem_count;
    let mut out = Vec::with_capacity(elem_count);

    if elem_type == VNElementType::Float && bytes_per_elem == 4 {
        for chunk in bytes.as_chunks::<4>().0.iter().take(elem_count) {
            out.push(f32::from_le_bytes(*chunk));
        }
    } else if elem_type == VNElementType::Double && bytes_per_elem == 8 {
        for chunk in bytes.as_chunks::<8>().0.iter().take(elem_count) {
            out.push(f64::from_le_bytes(*chunk) as f32);
        }
    } else if bytes_per_elem == 2 {
        // Handle 16-bit IEEE 754 half-float representations gracefully.
        for chunk in bytes.as_chunks::<2>().0.iter().take(elem_count) {
            out.push(f16::from_le_bytes(*chunk).to_f32());
        }
    } else if bytes_per_elem == 4 {
        for chunk in bytes.as_chunks::<4>().0.iter().take(elem_count) {
            out.push(f32::from_le_bytes(*chunk));
        }
    } else if bytes_per_elem == 8 {
        for chunk in bytes.as_chunks::<8>().0.iter().take(elem_count) {
            out.push(f64::from_le_bytes(*chunk) as f32);
        }
    } else {
        return Err(MlError::Vision(format!(
            "unsupported feature print buffer layout: elementType={:?}, count={elem_count}, bytes={}",
            elem_type,
            bytes.len()
        )));
    }

    Ok(out)
}

impl HorizonProvider for MacVisionProvider {
    fn detect_horizon_angle_deg(&self, img: &Rgba8ImageView<'_>) -> MlResult<Option<f64>> {
        autoreleasepool(|_| {
            let cg_image = cg_image_from_rgba8(img)?;
            let handler = new_request_handler(&cg_image);

            // SAFETY: Standard Objective-C constructor for `VNDetectHorizonRequest`.
            let request = unsafe { VNDetectHorizonRequest::new() };
            let vn_req: &VNRequest = request.as_super().as_super();
            let requests = NSArray::from_slice(&[vn_req]);

            handler
                .performRequests_error(&requests)
                .map_err(|e| MlError::Vision(format!("horizon detection failed: {}", ns_error_string(&e))))?;

            // SAFETY: `results` is populated after `performRequests_error`.
            let Some(results) = (unsafe { request.results() }) else {
                return Ok(None);
            };
            let Some(obs) = results.firstObject() else {
                return Ok(None);
            };

            // SAFETY: `angle` returns the horizon tilt in radians as `CGFloat`.
            let angle_rad = unsafe { obs.angle() };
            if angle_rad.is_finite() {
                Ok(Some(angle_rad.to_degrees()))
            } else {
                Ok(None)
            }
        })
    }
}

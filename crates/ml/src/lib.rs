//! Cross-platform ML & Vision traits (`SegmentationProvider`, `FaceLandmarkProvider`,
//! `FeaturePrintProvider`, `HorizonProvider`), macOS `objc2-vision` backend,
//! deterministic mock providers, and `thumbs.sqlite` `ai_mask_cache` persistence.

pub mod cache;
pub mod error;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod mock;
pub mod traits;
pub mod types;

pub use cache::{
    AiMaskCache, CachedVisionService, DEFAULT_CACHE_MAX_BYTES, DEFAULT_MEMORY_LRU_CAPACITY,
    MaskKind, VisionCacheStats, build_cache_key, decode_r8_pixels, encode_r8_pixels,
    hash_selection_prompt,
};
pub use error::{MlError, MlResult};
#[cfg(target_os = "macos")]
pub use macos::{MacVisionProvider, PersonSegmentationQuality};
pub use mock::{DeterministicMockVision, FallbackVisionProvider, MockVisionProvider};
pub use traits::{
    FaceLandmarkProvider, FeaturePrintProvider, HorizonProvider, SegmentationProvider,
    VisionBackend,
};
pub use types::{
    DEFAULT_VISION_MAX_EDGE, DetectedFaceLandmarks, FEATURE_PRINT_DIM, FeaturePrint768,
    InstanceSegmentation, MaskInstance, R8Mask, Rgba8Image, Rgba8ImageView, complete_face_oval,
    linear_to_srgb_u8, salient_region_fallback, vision_bbox_to_top_left,
    vision_landmark_point_to_top_left,
};

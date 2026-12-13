//! Cross-platform vision provider traits and the unified [`VisionBackend`].

use std::sync::Arc;

use crate::error::MlResult;
use crate::mock::{DeterministicMockVision, FallbackVisionProvider};
use crate::types::{
    DetectedFaceLandmarks, FeaturePrint768, InstanceSegmentation, R8Mask, Rgba8ImageView,
};

#[cfg(target_os = "macos")]
use crate::macos::MacVisionProvider;

/// Foreground subject, people, multi-instance, and interactive selection masking.
pub trait SegmentationProvider: Send + Sync {
    /// Generates a foreground subject alpha mask (all salient foreground instances).
    fn segment_subject(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask>;

    /// Generates a person segmentation alpha mask.
    fn segment_people(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask>;

    /// Segments individual foreground instances so interactive clicks resolve without
    /// re-running neural inference.
    fn segment_instances(&self, img: &Rgba8ImageView<'_>) -> MlResult<InstanceSegmentation>;

    /// Resolves an interactive `AiSelection` prompt (positive points, negative points,
    /// optional normalized top-left bounding box `[x, y, w, h]`) to an `R8Mask`.
    fn segment_selection(
        &self,
        img: &Rgba8ImageView<'_>,
        positive_pts: &[[f32; 2]],
        negative_pts: &[[f32; 2]],
        bbox: Option<[f32; 4]>,
    ) -> MlResult<R8Mask>;
}

/// Face detection and normalized top-left facial contour landmark extraction.
pub trait FaceLandmarkProvider: Send + Sync {
    fn detect_faces(&self, img: &Rgba8ImageView<'_>) -> MlResult<Vec<DetectedFaceLandmarks>>;
}

/// 768-d image feature print extraction (Vision revision 2 compatible).
pub trait FeaturePrintProvider: Send + Sync {
    fn extract_feature_print(&self, img: &Rgba8ImageView<'_>) -> MlResult<FeaturePrint768>;
}

/// Automatic horizon tilt estimation in degrees.
pub trait HorizonProvider: Send + Sync {
    fn detect_horizon_angle_deg(&self, img: &Rgba8ImageView<'_>) -> MlResult<Option<f64>>;
}

/// Unified handle to the active vision providers.
///
/// Defaults to [`MacVisionProvider`] on macOS and [`FallbackVisionProvider`] on
/// non-macOS targets; tests can construct [`VisionBackend::mock`] for deterministic
/// cross-platform behavior.
#[derive(Clone)]
pub struct VisionBackend {
    pub segmentation: Arc<dyn SegmentationProvider>,
    pub face_landmarks: Arc<dyn FaceLandmarkProvider>,
    pub feature_print: Arc<dyn FeaturePrintProvider>,
    pub horizon: Arc<dyn HorizonProvider>,
}

impl VisionBackend {
    /// Builds a `VisionBackend` backed by a single provider implementing all four traits.
    pub fn from_unified<P>(provider: Arc<P>) -> Self
    where
        P: SegmentationProvider
            + FaceLandmarkProvider
            + FeaturePrintProvider
            + HorizonProvider
            + 'static,
    {
        Self {
            segmentation: provider.clone(),
            face_landmarks: provider.clone(),
            feature_print: provider.clone(),
            horizon: provider,
        }
    }

    /// Returns the platform's default vision backend (`MacVisionProvider` on macOS,
    /// `FallbackVisionProvider` elsewhere).
    pub fn platform_default() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::from_unified(Arc::new(MacVisionProvider::new()))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::from_unified(Arc::new(FallbackVisionProvider::new()))
        }
    }

    /// Returns a deterministic cross-platform mock backend suitable for tests and CI.
    pub fn mock() -> Self {
        Self::from_unified(Arc::new(DeterministicMockVision::new()))
    }

    /// Returns a fallback backend that reports [`crate::MlError::Unsupported`].
    pub fn fallback() -> Self {
        Self::from_unified(Arc::new(FallbackVisionProvider::new()))
    }

    pub fn segment_subject(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        self.segmentation.segment_subject(img)
    }

    pub fn segment_people(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        self.segmentation.segment_people(img)
    }

    pub fn segment_instances(&self, img: &Rgba8ImageView<'_>) -> MlResult<InstanceSegmentation> {
        self.segmentation.segment_instances(img)
    }

    pub fn segment_selection(
        &self,
        img: &Rgba8ImageView<'_>,
        positive_pts: &[[f32; 2]],
        negative_pts: &[[f32; 2]],
        bbox: Option<[f32; 4]>,
    ) -> MlResult<R8Mask> {
        self.segmentation.segment_selection(img, positive_pts, negative_pts, bbox)
    }

    pub fn detect_faces(&self, img: &Rgba8ImageView<'_>) -> MlResult<Vec<DetectedFaceLandmarks>> {
        self.face_landmarks.detect_faces(img)
    }

    pub fn extract_feature_print(&self, img: &Rgba8ImageView<'_>) -> MlResult<FeaturePrint768> {
        self.feature_print.extract_feature_print(img)
    }

    pub fn detect_horizon_angle_deg(&self, img: &Rgba8ImageView<'_>) -> MlResult<Option<f64>> {
        self.horizon.detect_horizon_angle_deg(img)
    }
}

impl Default for VisionBackend {
    fn default() -> Self {
        Self::platform_default()
    }
}

impl SegmentationProvider for VisionBackend {
    fn segment_subject(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        self.segmentation.segment_subject(img)
    }

    fn segment_people(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        self.segmentation.segment_people(img)
    }

    fn segment_instances(&self, img: &Rgba8ImageView<'_>) -> MlResult<InstanceSegmentation> {
        self.segmentation.segment_instances(img)
    }

    fn segment_selection(
        &self,
        img: &Rgba8ImageView<'_>,
        positive_pts: &[[f32; 2]],
        negative_pts: &[[f32; 2]],
        bbox: Option<[f32; 4]>,
    ) -> MlResult<R8Mask> {
        self.segmentation.segment_selection(img, positive_pts, negative_pts, bbox)
    }
}

impl FaceLandmarkProvider for VisionBackend {
    fn detect_faces(&self, img: &Rgba8ImageView<'_>) -> MlResult<Vec<DetectedFaceLandmarks>> {
        self.face_landmarks.detect_faces(img)
    }
}

impl FeaturePrintProvider for VisionBackend {
    fn extract_feature_print(&self, img: &Rgba8ImageView<'_>) -> MlResult<FeaturePrint768> {
        self.feature_print.extract_feature_print(img)
    }
}

impl HorizonProvider for VisionBackend {
    fn detect_horizon_angle_deg(&self, img: &Rgba8ImageView<'_>) -> MlResult<Option<f64>> {
        self.horizon.detect_horizon_angle_deg(img)
    }
}

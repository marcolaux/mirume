//! Export plan types: formats, color spaces, scaling, sharpening, borders,
//! metadata policy, built-in presets, preset library, settings store, and plan records.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_fsio::write::WriteGate;
use mirume_raw::{RawFrame, RawRenderParams};
use mirume_video::{VideoExportConfig, VideoExportReport};
use moxcms::{
    CicpColorPrimaries, CicpProfile, ColorProfile, MatrixCoefficients, TransferCharacteristics,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::export::{ExportDevelopContext, ExportError};
use crate::recipe::EditRecipe;
use crate::tiles::TileImage;

use super::template::TemplateValues;

/// Per-item develop context alias for [`ExportPlan::execute_with_resolvers`] and
/// [`ExportPlan::execute_with_contexts`].
pub type ItemExportContext = ExportDevelopContext;

/// Maximum pixels permitted when upscaling an export (`200 MP`, matching `ExportRenderer.swift`).
pub const MAXIMUM_EXPORT_PIXELS: u64 = 200_000_000;

// ============================================================================
// 1. Format, Color Space, Scale, Sharpening, Border, Metadata Policy
// ============================================================================

/// Export file format for a multi-recipe [`ExportPreset`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ExportRecipeFormat {
    Jpeg { quality: u8 },
    Heic8 { quality: u8 },
    Heic10 { quality: u8 },
    Heic10Hdr { quality: u8 },
    Png8,
    Png16,
    Tiff8,
    Tiff16,
}

impl ExportRecipeFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg { .. } => "jpg",
            Self::Heic8 { .. } | Self::Heic10 { .. } | Self::Heic10Hdr { .. } => "heic",
            Self::Png8 | Self::Png16 => "png",
            Self::Tiff8 | Self::Tiff16 => "tif",
        }
    }

    pub fn is_heic(self) -> bool {
        matches!(self, Self::Heic8 { .. } | Self::Heic10 { .. } | Self::Heic10Hdr { .. })
    }
}

/// Target color space & ICC profile generated via `moxcms`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExportColorSpace {
    #[default]
    Srgb,
    DisplayP3,
    AdobeRgb1998,
    Rec2020Linear,
}

impl ExportColorSpace {
    /// Builds the exact `moxcms::ColorProfile` for this target space.
    pub fn moxcms_profile(self) -> ColorProfile {
        match self {
            Self::Srgb => ColorProfile::new_srgb(),
            Self::DisplayP3 => ColorProfile::new_display_p3(),
            Self::AdobeRgb1998 => ColorProfile::new_adobe_rgb(),
            Self::Rec2020Linear => ColorProfile::new_from_cicp(CicpProfile {
                color_primaries: CicpColorPrimaries::Bt2020,
                transfer_characteristics: TransferCharacteristics::Linear,
                matrix_coefficients: MatrixCoefficients::Identity,
                full_range: true,
            }),
        }
    }

    /// Generates standard ICC v2/v4 profile bytes via `moxcms`.
    pub fn icc_profile_bytes(self) -> Result<Vec<u8>, ExportError> {
        self.moxcms_profile()
            .encode()
            .map_err(|e| ExportError::Encode(format!("moxcms ICC encode failed for {self:?}: {e:?}")))
    }

    /// EXIF ColorSpace tag value (`1` = sRGB, `65535` = uncalibrated / ICC profile authoritative).
    pub fn exif_color_space_tag(self) -> u16 {
        match self {
            Self::Srgb => 1,
            Self::DisplayP3 | Self::AdobeRgb1998 | Self::Rec2020Linear => 65535,
        }
    }
}

/// Output sizing constraint applied in scene-linear float before OETF encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum ExportScale {
    #[default]
    Original,
    LongEdge(u32),
    ShortEdge(u32),
    Width(u32),
    Height(u32),
    Dimensions { width: u32, height: u32 },
    Percentage(f32),
}

impl ExportScale {
    /// Computes the `(target_width, target_height)` for a developed `(src_w, src_h)` image.
    pub fn target_dimensions(self, src_w: u32, src_h: u32, never_enlarge: bool) -> (u32, u32) {
        if src_w == 0 || src_h == 0 {
            return (1, 1);
        }
        let sw = f64::from(src_w);
        let sh = f64::from(src_h);
        let long = sw.max(sh);
        let short = sw.min(sh);
        let mut factor = match self {
            Self::Original => 1.0,
            Self::LongEdge(px) => f64::from(px.max(1)) / long,
            Self::ShortEdge(px) => f64::from(px.max(1)) / short,
            Self::Width(px) => f64::from(px.max(1)) / sw,
            Self::Height(px) => f64::from(px.max(1)) / sh,
            Self::Dimensions { width, height } => {
                (f64::from(width.max(1)) / sw).min(f64::from(height.max(1)) / sh)
            }
            Self::Percentage(pct) => f64::from(pct.clamp(1.0, 400.0)) / 100.0,
        };
        if never_enlarge {
            factor = factor.min(1.0);
        }
        let est_pixels = sw * sh * factor * factor;
        if est_pixels > MAXIMUM_EXPORT_PIXELS as f64 {
            factor *= (MAXIMUM_EXPORT_PIXELS as f64 / est_pixels).sqrt();
        }
        let tw = (sw * factor).round().max(1.0) as u32;
        let th = (sh * factor).round().max(1.0) as u32;
        (tw, th)
    }
}

/// Linear resampling filter kernel matching `Resampling.swift`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResampleKernel {
    #[default]
    Lanczos3,
    CatmullRom,
}

/// Output sharpening applied after resampling (in scene-linear light).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputSharpening {
    #[default]
    None,
    Screen,
    MattePrint,
    GlossyPrint,
}

/// Unit for [`ExportBorder::thickness_percent_or_px`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BorderUnit {
    #[default]
    PercentLongEdge,
    Pixels,
}

/// Optional solid gallery mount border added outside the sized picture.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportBorder {
    pub enabled: bool,
    /// Border thickness in either `%` of long edge (`0.5..=25.0`) or absolute pixels.
    pub thickness_percent_or_px: f32,
    #[serde(default)]
    pub unit: BorderUnit,
    /// Solid border color in 8-bit sRGB (`[255, 255, 255]` white, `[0, 0, 0]` black).
    pub color_srgb: [u8; 3],
}

impl Default for ExportBorder {
    fn default() -> Self {
        Self {
            enabled: false,
            thickness_percent_or_px: 4.0,
            unit: BorderUnit::PercentLongEdge,
            color_srgb: [255, 255, 255],
        }
    }
}

impl ExportBorder {
    pub fn white_percent(percent: f32) -> Self {
        Self {
            enabled: true,
            thickness_percent_or_px: percent,
            unit: BorderUnit::PercentLongEdge,
            color_srgb: [255, 255, 255],
        }
    }

    pub fn black_pixels(px: u32) -> Self {
        Self {
            enabled: true,
            thickness_percent_or_px: px as f32,
            unit: BorderUnit::Pixels,
            color_srgb: [0, 0, 0],
        }
    }

    pub fn border_pixels(&self, width: u32, height: u32) -> u32 {
        if !self.enabled || !self.thickness_percent_or_px.is_finite() || self.thickness_percent_or_px <= 0.0 {
            return 0;
        }
        match self.unit {
            BorderUnit::PercentLongEdge => {
                let pct = self.thickness_percent_or_px.clamp(0.5, 25.0) / 100.0;
                ((width.max(height) as f32) * pct).round().max(1.0) as u32
            }
            BorderUnit::Pixels => self.thickness_percent_or_px.round().max(1.0) as u32,
        }
    }
}

/// EXIF/GPS/XMP metadata filtering policy for exported stills.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExportMetadataPolicy {
    /// Keep all EXIF, TIFF, GPS, and camera tags (rewriting Orientation = 1).
    #[default]
    All,
    /// Keep camera/exposure/copyright/EXIF tags while stripping GPS IFD (`0x8825`) and location XMP.
    StripGps,
    /// Keep only copyright, artist, and camera/exposure metadata (strips GPS & extraneous IFD0 tags).
    CopyrightAndCameraOnly,
    /// Strip all EXIF/XMP metadata (only ICC profile and encoder defaults remain).
    None,
}

// ============================================================================
// 2. Presets, Built-in Library (6 Presets), Preset Groups & Settings Store
// ============================================================================

/// Where a preset writes its exported files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "base", rename_all = "camelCase")]
pub enum ExportLocationBase {
    ChosenWhenExporting,
    NextToOriginal,
    Folder { path: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportLocation {
    pub base: ExportLocationBase,
    /// Subfolder template relative to `base` (e.g. `"{preset}"` or `"export/{year}"`).
    #[serde(default)]
    pub subfolder: String,
}

impl Default for ExportLocation {
    fn default() -> Self {
        Self {
            base: ExportLocationBase::ChosenWhenExporting,
            subfolder: String::new(),
        }
    }
}

/// Stable identifiers for the 6 shipped Capture One–style presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BuiltInExportPreset {
    JpegFullSize,
    JpegWeb2048,
    HeicShare10Bit,
    HeicHdr10Bit,
    Tiff16Archival,
    Png16Lossless,
}

impl BuiltInExportPreset {
    pub const ALL: [Self; 6] = [
        Self::JpegFullSize,
        Self::JpegWeb2048,
        Self::HeicShare10Bit,
        Self::HeicHdr10Bit,
        Self::Tiff16Archival,
        Self::Png16Lossless,
    ];

    pub fn id(self) -> Uuid {
        let idx = match self {
            Self::JpegFullSize => 1,
            Self::JpegWeb2048 => 2,
            Self::HeicShare10Bit => 3,
            Self::HeicHdr10Bit => 4,
            Self::Tiff16Archival => 5,
            Self::Png16Lossless => 6,
        };
        Uuid::from_bytes([0x1F, 0x3A, 0x6C, 0x52, 0x9D, 0x04, 0x4E, 0x7B, 0xA1, 0x58, 0x2C, 0x00, 0x00, 0x00, 0x00, idx])
    }

    pub fn default_name(self) -> &'static str {
        match self {
            Self::JpegFullSize => "JPEG — Full Size",
            Self::JpegWeb2048 => "JPEG — Web 2048 px",
            Self::HeicShare10Bit => "HEIC — Share 10-bit",
            Self::HeicHdr10Bit => "HEIC — HDR 10-bit",
            Self::Tiff16Archival => "TIFF — 16-bit Archival",
            Self::Png16Lossless => "PNG — 16-bit Lossless",
        }
    }

    pub fn file_tag(self) -> &'static str {
        match self {
            Self::JpegFullSize => "jpeg-full",
            Self::JpegWeb2048 => "web-2048",
            Self::HeicShare10Bit => "heic-10bit",
            Self::HeicHdr10Bit => "heic-hdr",
            Self::Tiff16Archival => "tiff-16bit",
            Self::Png16Lossless => "png-16bit",
        }
    }

    pub fn preset(self) -> ExportPreset {
        let (format, scale, color_space, metadata, sharpening) = match self {
            Self::JpegFullSize => (
                ExportRecipeFormat::Jpeg { quality: 92 },
                ExportScale::Original,
                ExportColorSpace::Srgb,
                ExportMetadataPolicy::All,
                OutputSharpening::None,
            ),
            Self::JpegWeb2048 => (
                ExportRecipeFormat::Jpeg { quality: 85 },
                ExportScale::LongEdge(2048),
                ExportColorSpace::Srgb,
                ExportMetadataPolicy::StripGps,
                OutputSharpening::Screen,
            ),
            Self::HeicShare10Bit => (
                ExportRecipeFormat::Heic10 { quality: 88 },
                ExportScale::Original,
                ExportColorSpace::DisplayP3,
                ExportMetadataPolicy::All,
                OutputSharpening::None,
            ),
            Self::HeicHdr10Bit => (
                ExportRecipeFormat::Heic10Hdr { quality: 88 },
                ExportScale::Original,
                ExportColorSpace::DisplayP3,
                ExportMetadataPolicy::All,
                OutputSharpening::None,
            ),
            Self::Tiff16Archival => (
                ExportRecipeFormat::Tiff16,
                ExportScale::Original,
                ExportColorSpace::AdobeRgb1998,
                ExportMetadataPolicy::All,
                OutputSharpening::None,
            ),
            Self::Png16Lossless => (
                ExportRecipeFormat::Png16,
                ExportScale::Original,
                ExportColorSpace::Srgb,
                ExportMetadataPolicy::All,
                OutputSharpening::None,
            ),
        };
        ExportPreset {
            id: self.id(),
            name: self.default_name().to_owned(),
            file_tag: self.file_tag().to_owned(),
            format,
            color_space,
            scale,
            never_enlarge: true,
            kernel: ResampleKernel::Lanczos3,
            sharpening,
            border: ExportBorder::default(),
            metadata,
            naming_template: "{filename}{copy}".to_owned(),
            location: ExportLocation {
                base: ExportLocationBase::ChosenWhenExporting,
                subfolder: "{preset}".to_owned(),
            },
            built_in: Some(self),
        }
    }
}

mod serde_uuid {
    use serde::{Deserialize, Deserializer, Serializer};
    use uuid::Uuid;

    pub fn serialize<S: Serializer>(u: &Uuid, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&u.hyphenated().to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Uuid, D::Error> {
        let s = String::deserialize(d)?;
        Uuid::parse_str(&s).map_err(serde::de::Error::custom)
    }
}

mod serde_uuid_vec {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use uuid::Uuid;

    pub fn serialize<S: Serializer>(v: &[Uuid], s: S) -> Result<S::Ok, S::Error> {
        let strs: Vec<String> = v.iter().map(|u| u.hyphenated().to_string()).collect();
        strs.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Uuid>, D::Error> {
        let strs = Vec::<String>::deserialize(d)?;
        strs.into_iter()
            .map(|s| Uuid::parse_str(&s).map_err(serde::de::Error::custom))
            .collect()
    }
}

mod serde_uuid_set {
    use std::collections::BTreeSet;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use uuid::Uuid;

    pub fn serialize<S: Serializer>(v: &BTreeSet<Uuid>, s: S) -> Result<S::Ok, S::Error> {
        let strs: Vec<String> = v.iter().map(|u| u.hyphenated().to_string()).collect();
        strs.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeSet<Uuid>, D::Error> {
        let strs = Vec::<String>::deserialize(d)?;
        strs.into_iter()
            .map(|s| Uuid::parse_str(&s).map_err(serde::de::Error::custom))
            .collect()
    }
}

/// One Capture One–style export recipe (multiple can be checked simultaneously in a batch).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportPreset {
    #[serde(with = "serde_uuid")]
    pub id: Uuid,
    pub name: String,
    pub file_tag: String,
    pub format: ExportRecipeFormat,
    #[serde(default)]
    pub color_space: ExportColorSpace,
    #[serde(default)]
    pub scale: ExportScale,
    #[serde(default = "default_true")]
    pub never_enlarge: bool,
    #[serde(default)]
    pub kernel: ResampleKernel,
    #[serde(default)]
    pub sharpening: OutputSharpening,
    #[serde(default)]
    pub border: ExportBorder,
    #[serde(default)]
    pub metadata: ExportMetadataPolicy,
    #[serde(default = "default_naming_template")]
    pub naming_template: String,
    #[serde(default)]
    pub location: ExportLocation,
    #[serde(default)]
    pub built_in: Option<BuiltInExportPreset>,
}

fn default_true() -> bool {
    true
}

fn default_naming_template() -> String {
    "{filename}{copy}".to_owned()
}

/// Named group of presets by UUID reference. Ticking a group ticks all its members.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportPresetGroup {
    #[serde(with = "serde_uuid")]
    pub id: Uuid,
    pub name: String,
    #[serde(with = "serde_uuid_vec")]
    pub members: Vec<Uuid>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupCheckState {
    None,
    Some,
    All,
}

/// Complete collection of export presets, preset groups, and currently checked presets.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportPresetLibrary {
    pub presets: Vec<ExportPreset>,
    #[serde(default)]
    pub groups: Vec<ExportPresetGroup>,
    #[serde(default, with = "serde_uuid_set")]
    pub checked: BTreeSet<Uuid>,
    #[serde(default)]
    pub last_folder: Option<String>,
}

impl ExportPresetLibrary {
    /// Seeds a first-run library with all 6 built-in presets (first preset checked by default).
    pub fn seeded() -> Self {
        let presets: Vec<ExportPreset> = BuiltInExportPreset::ALL.into_iter().map(BuiltInExportPreset::preset).collect();
        let mut checked = BTreeSet::new();
        if let Some(first) = presets.first() {
            checked.insert(first.id);
        }
        Self { presets, groups: Vec::new(), checked, last_folder: None }
    }

    pub fn preset(&self, id: Uuid) -> Option<&ExportPreset> {
        self.presets.iter().find(|p| p.id == id)
    }

    pub fn group(&self, id: Uuid) -> Option<&ExportPresetGroup> {
        self.groups.iter().find(|g| g.id == id)
    }

    /// Currently checked presets in list order.
    pub fn checked_presets(&self) -> Vec<ExportPreset> {
        self.presets.iter().filter(|p| self.checked.contains(&p.id)).cloned().collect()
    }

    pub fn set_checked(&mut self, id: Uuid, is_checked: bool) {
        if is_checked && self.preset(id).is_some() {
            self.checked.insert(id);
        } else {
            self.checked.remove(&id);
        }
    }

    pub fn check_state_of_group(&self, group_id: Uuid) -> GroupCheckState {
        let Some(group) = self.group(group_id) else {
            return GroupCheckState::None;
        };
        let valid: Vec<Uuid> = group.members.iter().copied().filter(|id| self.preset(*id).is_some()).collect();
        if valid.is_empty() {
            return GroupCheckState::None;
        }
        let ticked = valid.iter().filter(|id| self.checked.contains(id)).count();
        if ticked == 0 {
            GroupCheckState::None
        } else if ticked == valid.len() {
            GroupCheckState::All
        } else {
            GroupCheckState::Some
        }
    }

    pub fn toggle_group(&mut self, group_id: Uuid) {
        let Some(members) = self.group(group_id).map(|g| g.members.clone()) else {
            return;
        };
        let tick = self.check_state_of_group(group_id) != GroupCheckState::All;
        for m in members {
            self.set_checked(m, tick);
        }
    }

    pub fn add_preset(&mut self, preset: ExportPreset) -> Uuid {
        let id = preset.id;
        self.presets.push(preset);
        id
    }

    pub fn add_group(&mut self, name: impl Into<String>, members: Vec<Uuid>) -> Uuid {
        let valid: Vec<Uuid> = members.into_iter().filter(|id| self.preset(*id).is_some()).collect();
        let group = ExportPresetGroup { id: Uuid::new_v4(), name: name.into(), members: valid };
        let id = group.id;
        self.groups.push(group);
        id
    }

    pub fn delete_preset(&mut self, id: Uuid) {
        self.presets.retain(|p| p.id != id);
        for g in &mut self.groups {
            g.members.retain(|m| *m != id);
        }
        self.checked.remove(&id);
    }

    pub fn restore_built_ins(&mut self) {
        for built_in in BuiltInExportPreset::ALL {
            let shipped = built_in.preset();
            if let Some(slot) = self.presets.iter_mut().find(|p| p.id == shipped.id) {
                *slot = shipped;
            } else {
                self.presets.push(shipped);
            }
        }
    }
}

/// Versioned JSON serialization for [`ExportPresetLibrary`] (mirrors `ExportSettingsStore.swift`).
pub struct ExportSettingsStore;

#[derive(Serialize, Deserialize)]
struct SettingsEnvelope {
    version: u32,
    library: ExportPresetLibrary,
}

impl ExportSettingsStore {
    pub const SCHEMA_VERSION: u32 = 1;

    pub fn to_json_pretty(library: &ExportPresetLibrary) -> Result<String, ExportError> {
        let env = SettingsEnvelope { version: Self::SCHEMA_VERSION, library: library.clone() };
        serde_json::to_string_pretty(&env).map_err(|e| ExportError::Encode(e.to_string()))
    }

    pub fn from_json(json: &str) -> Result<ExportPresetLibrary, ExportError> {
        let env: SettingsEnvelope = serde_json::from_str(json).map_err(|e| ExportError::Encode(e.to_string()))?;
        if env.version != Self::SCHEMA_VERSION {
            return Err(ExportError::Encode(format!("unsupported export settings version {}", env.version)));
        }
        let mut lib = env.library;
        let ids: HashSet<Uuid> = lib.presets.iter().map(|p| p.id).collect();
        lib.checked.retain(|id| ids.contains(id));
        for g in &mut lib.groups {
            g.members.retain(|m| ids.contains(m));
        }
        Ok(lib)
    }

    pub fn save_to_path(library: &ExportPresetLibrary, path: &Path, gate: &WriteGate) -> Result<(), ExportError> {
        let json = Self::to_json_pretty(library)?;
        gate.replace_own(path, json.as_bytes())?;
        Ok(())
    }
}

// ============================================================================
// 3. ExportSource, Plan Items, Plan Entries & Execution Report
// ============================================================================

/// Lazy loader closure producing a full-resolution unpacked [`RawFrame`] on demand.
pub type LazyRawLoader = Arc<dyn Fn() -> Result<RawFrame, String> + Send + Sync>;

/// Lazy loader closure producing `(linear_tiles, exif_orientation)` on demand.
pub type LazyImageLoader = Arc<dyn Fn() -> Result<(TileImage, u16), String> + Send + Sync>;

/// Source pixel or media input for an [`ExportPlanItem`].
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
pub enum ExportSource {
    /// Already decoded scene-linear 256² copy-on-write tiles.
    LinearTiles { tiles: TileImage, orientation: u16 },
    /// Full-resolution 16-bit linear float RAW source via `mirume-raw`
    /// (`RawGpuPipeline` when GPU is available, `mirume_raw::render_cpu` fallback).
    RawFile {
        path: PathBuf,
        frame: Option<RawFrame>,
        params: Option<RawRenderParams>,
    },
    /// Streaming/lazy RAW loader invoked only when its item is developed and dropped
    /// immediately after encoding that item's presets (keeps batch RAM O(1) across 50+ RAWs).
    LazyRaw(LazyRawLoader),
    /// Streaming/lazy linear still loader returning `(tiles, orientation)` on demand.
    LazyImage(LazyImageLoader),
    /// Flat row-major scene-linear RGBA `f32` buffer (`width * height * 4` floats).
    RasterRgbaF32 {
        width: u32,
        height: u32,
        pixels: Vec<f32>,
        orientation: u16,
    },
    /// Video clip dispatched through `mirume-video::export_video` gated by [`WriteGate`].
    VideoFile {
        path: PathBuf,
        video_config: VideoExportConfig,
    },
}

impl std::fmt::Debug for ExportSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LinearTiles { tiles, orientation } => f
                .debug_struct("LinearTiles")
                .field("tiles", tiles)
                .field("orientation", orientation)
                .finish(),
            Self::RawFile { path, frame, params } => f
                .debug_struct("RawFile")
                .field("path", path)
                .field("has_frame", &frame.is_some())
                .field("params", params)
                .finish(),
            Self::LazyRaw(_) => f.write_str("LazyRaw(<closure>)"),
            Self::LazyImage(_) => f.write_str("LazyImage(<closure>)"),
            Self::RasterRgbaF32 { width, height, pixels, orientation } => f
                .debug_struct("RasterRgbaF32")
                .field("width", width)
                .field("height", height)
                .field("floats", &pixels.len())
                .field("orientation", orientation)
                .finish(),
            Self::VideoFile { path, video_config } => f
                .debug_struct("VideoFile")
                .field("path", path)
                .field("video_config", video_config)
                .finish(),
        }
    }
}

/// One asset (or virtual copy) to export across all checked presets in an [`ExportPlan`].
#[derive(Clone, Debug)]
pub struct ExportPlanItem {
    pub source: ExportSource,
    pub recipe: EditRecipe,
    /// Original file path (used for `NextToOriginal` base folder and optional EXIF source).
    pub source_path: Option<PathBuf>,
    /// Optional pre-loaded EXIF bytes (JPEG/PNG/TIFF) copied & filtered per preset policy.
    pub source_exif_bytes: Option<Vec<u8>>,
    pub template_values: TemplateValues,
}

/// One planned output file in an [`ExportPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportPlanEntry {
    pub item_index: usize,
    pub preset_id: Uuid,
    pub preset_name: String,
    pub destination_path: PathBuf,
    pub is_video: bool,
}

/// A batch plan pairing every [`ExportPlanItem`] with every checked [`ExportPreset`],
/// with pre-resolved collision-safe destination paths.
#[derive(Clone, Debug)]
pub struct ExportPlan {
    pub items: Vec<ExportPlanItem>,
    pub presets: Vec<ExportPreset>,
    pub entries: Vec<ExportPlanEntry>,
}

/// Outcome of one written file in [`ExportPlanReport`].
#[derive(Clone, Debug)]
pub struct ExportEntryOutcome {
    pub item_index: usize,
    pub preset_id: Uuid,
    pub output_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub bytes_written: usize,
    pub used_gpu: bool,
    pub video_report: Option<VideoExportReport>,
}

/// Summary of executing an [`ExportPlan`].
#[derive(Clone, Debug, Default)]
pub struct ExportPlanReport {
    pub outcomes: Vec<ExportEntryOutcome>,
}

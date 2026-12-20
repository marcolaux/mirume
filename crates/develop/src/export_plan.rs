//! Capture One–style Multi-Recipe `ExportPlan` (6 built-in presets, Preset Groups,
//! full-res `mirume-raw` 16-bit float source hook, linear resampling, `moxcms`
//! sRGB / Display P3 / Adobe RGB / Rec.2020 Linear ICC embedding, macOS ImageIO
//! HEIF 8/10/10-bit HDR, `img-parts` EXIF/GPS-strip metadata copy, border frame,
//! token naming, virtual-copy batch export, and `mirume-video` dispatch).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use fast_image_resize::images::{Image as FirImage, ImageRef as FirImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::ImageEncoder;
use img_parts::jpeg::Jpeg;
use img_parts::png::Png;
use img_parts::{Bytes, DynImage, ImageEXIF, ImageICC};
use mirume_fsio::write::{WriteError, WriteGate};
use mirume_gpu::GpuContext;
use mirume_raw::{RawFrame, RawGpuPipeline, RawRenderParams, render_cpu as render_raw_cpu};
use mirume_video::{
    Rgba16fReadbackScratch, VideoExportConfig, VideoExportReport, export_video, readback_rgba16f_texture,
};
use moxcms::{
    CicpColorPrimaries, CicpProfile, ColorProfile, Layout as CmsLayout, MatrixCoefficients, RenderingIntent,
    TransferCharacteristics, TransformOptions,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use crate::export::ExportDevelopContext;
use crate::export::{
    ExportError, develop_rgba16f_texture_with_engine, develop_upright_tiles_with_context,
    develop_upright_tiles_with_engine, orient_rgba_f32,
};
use crate::gpu::DevelopEngine;
use crate::lut::{FilmLutRegistry, LutResolver, bundled_film_luts};
use crate::recipe::EditRecipe;
use crate::tiles::{TileImage, srgb_to_linear};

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
// 3. Naming Templates, Subfolder Safety & Collision-Safe Destination Resolution
// ============================================================================

/// Token values substituted into [`ExportTemplate`] file names and subfolders.
#[derive(Clone, Debug, Default)]
pub struct TemplateValues {
    /// Original filename stem without extension.
    pub filename: String,
    /// Capture date `(year, month, day)` if known.
    pub capture_date: Option<(i32, u32, u32)>,
    /// Export date `(year, month, day)`.
    pub today: Option<(i32, u32, u32)>,
    /// Camera model name (e.g. `"ILCE-7M4"`).
    pub camera: Option<String>,
    /// Star rating `0..=5`.
    pub rating: Option<u8>,
    /// 1-based item index in the export batch.
    pub counter: usize,
    /// Preset file tag (`"web-2048"`, `"tiff-16bit"`).
    pub preset: String,
    /// Optional virtual copy suffix (e.g. `"_copy2"`, or `""` for master).
    pub copy_suffix: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderTemplateProblem {
    Absolute,
    RelativeStep,
    EmptyPart,
}

/// Token expander for file names and subfolder paths.
///
/// Supported tokens: `{filename}`, `{name}`, `{date}`, `{year}`, `{month}`, `{day}`,
/// `{today}`, `{camera}`, `{rating}`, `{counter}`, `{seq:N}` (e.g. `{seq:4}`),
/// `{preset}`, `{copy}`.
pub struct ExportTemplate;

impl ExportTemplate {
    pub fn expand_name(template: &str, values: &TemplateValues) -> String {
        let substituted = substitute_tokens(template, values);
        let cleaned = sanitize_component(&substituted);
        if cleaned.is_empty() {
            let fallback = sanitize_component(&values.filename);
            if fallback.is_empty() { "export".to_owned() } else { fallback }
        } else {
            cleaned
        }
    }

    pub fn validate_folder_template(template: &str) -> Option<FolderTemplateProblem> {
        let trimmed = template.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('/') || trimmed.starts_with('~') || trimmed.starts_with('\\') {
            return Some(FolderTemplateProblem::Absolute);
        }
        let mut parts: Vec<&str> = trimmed.split('/').collect();
        if parts.last().is_some_and(|p| p.is_empty()) {
            parts.pop();
        }
        for part in parts {
            let name = part.trim();
            if name.is_empty() {
                return Some(FolderTemplateProblem::EmptyPart);
            }
            if name == "." || name == ".." {
                return Some(FolderTemplateProblem::RelativeStep);
            }
        }
        None
    }

    /// Expands a subfolder template into safe relative path components.
    /// Returns `Err` if the template attempts path traversal (`..`, `.`, leading `/`).
    pub fn expand_folder(template: &str, values: &TemplateValues) -> Result<Vec<String>, FolderTemplateProblem> {
        if let Some(problem) = Self::validate_folder_template(template) {
            return Err(problem);
        }
        let trimmed = template.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for part in trimmed.split('/').filter(|s| !s.is_empty()) {
            let expanded = sanitize_component(&substitute_tokens(part, values));
            out.push(if expanded.is_empty() { "_".to_owned() } else { expanded });
        }
        Ok(out)
    }

    /// Converts a human-readable preset name into a safe lowercase ASCII tag.
    pub fn tag_from_name(name: &str) -> String {
        let mut out = String::new();
        let mut pending_dash = false;
        for ch in name.chars() {
            if ch.is_ascii_alphanumeric() {
                if pending_dash && !out.is_empty() {
                    out.push('-');
                }
                out.push(ch.to_ascii_lowercase());
                pending_dash = false;
            } else {
                pending_dash = true;
            }
        }
        if out.is_empty() { "export".to_owned() } else { out }
    }
}

fn substitute_tokens(template: &str, values: &TemplateValues) -> String {
    let (date_str, year_str, month_str, day_str) = match values.capture_date {
        Some((y, m, d)) => (
            format!("{y:04}-{m:02}-{d:02}"),
            format!("{y:04}"),
            format!("{m:02}"),
            format!("{d:02}"),
        ),
        None => ("undated".into(), "undated".into(), "undated".into(), "undated".into()),
    };
    let today_str = match values.today {
        Some((y, m, d)) => format!("{y:04}-{m:02}-{d:02}"),
        None => "today".into(),
    };
    let camera_str = values.camera.as_deref().unwrap_or("unknown");
    let rating_str = values.rating.map(|r| r.to_string()).unwrap_or_else(|| "0".into());
    let counter_str = format!("{:03}", values.counter);

    let mut out = template
        .replace("{filename}", &values.filename)
        .replace("{name}", &values.filename)
        .replace("{date}", &date_str)
        .replace("{year}", &year_str)
        .replace("{month}", &month_str)
        .replace("{day}", &day_str)
        .replace("{today}", &today_str)
        .replace("{camera}", camera_str)
        .replace("{rating}", &rating_str)
        .replace("{counter}", &counter_str)
        .replace("{preset}", &values.preset)
        .replace("{copy}", &values.copy_suffix);

    // Expand `{seq:N}` width-formatted sequence tokens (e.g. `{seq:4}` -> `0001`).
    while let Some(start) = out.find("{seq:") {
        let rest = &out[start + 5..];
        let Some(end_rel) = rest.find('}') else {
            break;
        };
        let width_str = &rest[..end_rel];
        let width: usize = width_str.parse().unwrap_or(4).clamp(1, 12);
        let formatted = format!("{:0width$}", values.counter, width = width);
        out.replace_range(start..start + 5 + end_rel + 1, &formatted);
    }
    out
}

fn sanitize_component(text: &str) -> String {
    let mut s: String = text
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '\0') { '-' } else { c })
        .collect();
    s = s.trim().to_owned();
    while s.starts_with('.') {
        s.remove(0);
    }
    s.trim().to_owned()
}

/// Resolves a collision-safe output path inside `folder` as `<stem>.<ext>`,
/// `<stem>_1.<ext>`, `<stem>_2.<ext>`, ... checking BOTH existing files on disk
/// AND paths already reserved earlier in the same batch (`reserved`).
pub fn resolve_collision_safe_path(
    folder: &Path,
    stem: &str,
    ext: &str,
    reserved: &mut HashSet<PathBuf>,
) -> Result<PathBuf, ExportError> {
    let clean_stem = sanitize_component(stem);
    let clean_stem = if clean_stem.is_empty() { "export".to_owned() } else { clean_stem };
    for n in 0u32..100_000 {
        let filename = if n == 0 {
            format!("{clean_stem}.{ext}")
        } else {
            format!("{clean_stem}_{n}.{ext}")
        };
        let candidate = folder.join(filename);
        let key = candidate.clone();
        if !reserved.contains(&key) && !candidate.exists() {
            reserved.insert(key);
            return Ok(candidate);
        }
    }
    Err(ExportError::Encode(format!(
        "exhausted collision-safe filenames for {clean_stem}.{ext} in {}",
        folder.display()
    )))
}

// ============================================================================
// 4. Linear Resampling, Output Sharpening, Border, Color Space & Encoding
// ============================================================================

/// Resamples a scene-linear RGBA `f32` buffer (`src_w × src_h`) to `(dst_w × dst_h)`
/// in **scene-linear float** using `fast_image_resize` (`Lanczos3` or `CatmullRom`).
pub fn resample_linear_rgba(
    src: &[[f32; 4]],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    kernel: ResampleKernel,
) -> Result<Vec<[f32; 4]>, ExportError> {
    if src_w == dst_w && src_h == dst_h {
        return Ok(src.to_vec());
    }
    let src_bytes: &[u8] = bytemuck::cast_slice(src);
    let src_img = FirImageRef::new(src_w, src_h, src_bytes, PixelType::F32x4)
        .map_err(|e| ExportError::Encode(format!("resample src image error: {e}")))?;
    let mut dst_img = FirImage::new(dst_w, dst_h, PixelType::F32x4);
    let filter = match kernel {
        ResampleKernel::Lanczos3 => FilterType::Lanczos3,
        ResampleKernel::CatmullRom => FilterType::CatmullRom,
    };
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter));
    let mut resizer = Resizer::new();
    resizer
        .resize(&src_img, &mut dst_img, &options)
        .map_err(|e| ExportError::Encode(format!("resample failed: {e}")))?;
    let dst_pixels: &[[f32; 4]] = bytemuck::cast_slice(dst_img.buffer());
    Ok(dst_pixels.to_vec())
}

/// Applies optional linear-light output sharpening (unsharp mask) after resampling.
pub fn apply_output_sharpening(pixels: &mut [[f32; 4]], w: u32, h: u32, mode: OutputSharpening) {
    let amount = match mode {
        OutputSharpening::None => return,
        OutputSharpening::Screen => 0.25f32,
        OutputSharpening::MattePrint => 0.55f32,
        OutputSharpening::GlossyPrint => 0.40f32,
    };
    let (wu, hu) = (w as usize, h as usize);
    if w == 0 || h == 0 || wu < 3 || hu < 3 || pixels.len() < wu * hu {
        return;
    }
    let orig = pixels.to_vec();
    pixels[wu..(hu - 1) * wu]
        .par_chunks_mut(wu)
        .enumerate()
        .for_each(|(row_idx, dst_row)| {
            let y = row_idx + 1;
            let base = y * wu;
            for (x, dst_px) in dst_row.iter_mut().enumerate().take(wu - 1).skip(1) {
                let idx = base + x;
                let c = orig[idx];
                let l = orig[idx - 1];
                let r = orig[idx + 1];
                let t = orig[idx - wu];
                let b = orig[idx + wu];
                let mut out = c;
                for ch in 0..3 {
                    let blur = (c[ch] * 4.0 + l[ch] + r[ch] + t[ch] + b[ch]) * 0.125;
                    out[ch] = (c[ch] + amount * (c[ch] - blur)).max(0.0);
                }
                *dst_px = out;
            }
        });
}

/// Adds a solid border frame around a scene-linear RGBA buffer.
pub fn apply_border_linear(
    pixels: &[[f32; 4]],
    w: u32,
    h: u32,
    border: &ExportBorder,
) -> (u32, u32, Vec<[f32; 4]>) {
    let pad = border.border_pixels(w, h);
    if pad == 0 {
        return (w, h, pixels.to_vec());
    }
    let nw = w + 2 * pad;
    let nh = h + 2 * pad;
    let fill = [
        srgb_to_linear(f32::from(border.color_srgb[0]) / 255.0),
        srgb_to_linear(f32::from(border.color_srgb[1]) / 255.0),
        srgb_to_linear(f32::from(border.color_srgb[2]) / 255.0),
        1.0,
    ];
    let mut out = vec![fill; nw as usize * nh as usize];
    for y in 0..h as usize {
        let src_row = &pixels[y * w as usize..(y + 1) * w as usize];
        let dst_start = (y + pad as usize) * nw as usize + pad as usize;
        out[dst_start..dst_start + w as usize].copy_from_slice(src_row);
    }
    (nw, nh, out)
}

/// Transforms scene-linear sRGB RGBA floats into the target [`ExportColorSpace`]'s
/// encoded float RGB (`[0.0, 1.0]` for SDR or extended for HDR) using `moxcms`.
pub fn transform_linear_srgb_to_space(
    linear_rgba: &[[f32; 4]],
    target: ExportColorSpace,
    preserve_hdr: bool,
) -> Result<Vec<[f32; 3]>, ExportError> {
    if linear_rgba.is_empty() {
        return Ok(Vec::new());
    }
    let src_profile = ColorProfile::new_from_cicp(CicpProfile {
        color_primaries: CicpColorPrimaries::Bt709,
        transfer_characteristics: TransferCharacteristics::Linear,
        matrix_coefficients: MatrixCoefficients::Identity,
        full_range: true,
    });
    let dst_profile = target.moxcms_profile();
    let transform = src_profile
        .create_transform_f32(
            CmsLayout::Rgb,
            &dst_profile,
            CmsLayout::Rgb,
            TransformOptions {
                rendering_intent: RenderingIntent::RelativeColorimetric,
                ..TransformOptions::default()
            },
        )
        .map_err(|e| ExportError::Encode(format!("moxcms transform creation failed: {e:?}")))?;

    const CHUNK_PX: usize = 16_384;
    let mut out = vec![[0.0f32; 3]; linear_rgba.len()];
    out.par_chunks_mut(CHUNK_PX)
        .enumerate()
        .try_for_each(|(chunk_idx, dst_chunk)| -> Result<(), ExportError> {
            let start = chunk_idx * CHUNK_PX;
            let src_chunk = &linear_rgba[start..start + dst_chunk.len()];
            let mut src_rgb = Vec::with_capacity(src_chunk.len() * 3);
            for px in src_chunk {
                if preserve_hdr {
                    src_rgb.push(px[0].max(0.0));
                    src_rgb.push(px[1].max(0.0));
                    src_rgb.push(px[2].max(0.0));
                } else {
                    src_rgb.push(px[0].clamp(0.0, 1.0));
                    src_rgb.push(px[1].clamp(0.0, 1.0));
                    src_rgb.push(px[2].clamp(0.0, 1.0));
                }
            }
            let mut dst_rgb = vec![0.0f32; src_rgb.len()];
            transform
                .transform(&src_rgb, &mut dst_rgb)
                .map_err(|e| ExportError::Encode(format!("moxcms transform failed: {e:?}")))?;
            for (dst_px, c) in dst_chunk.iter_mut().zip(dst_rgb.as_chunks::<3>().0.iter()) {
                *dst_px = if preserve_hdr {
                    [c[0].max(0.0), c[1].max(0.0), c[2].max(0.0)]
                } else {
                    [c[0].clamp(0.0, 1.0), c[1].clamp(0.0, 1.0), c[2].clamp(0.0, 1.0)]
                };
            }
            Ok(())
        })?;
    Ok(out)
}

// ============================================================================
// 5. EXIF / GPS-Strip Metadata Filtering & Container Injection
// ============================================================================

/// Extracts clean, compact TIFF EXIF (+ optional IPTC/GPS) bytes from a JPEG, PNG, TIFF,
/// DNG, ARW, NEF, RW2, ORF, CR3, RAF, or HEIC source byte slice (if any).
///
/// - For TIFF-based RAWs (`.DNG`, `.ARW`, `.NEF`), strips all raw sensor strip/tile/SubIFD
///   and DNG data tags (`0x0111, 0x0117, 0x0142..=0x0145, 0x014A, 0xC612..=0xC7B5`, etc.)
///   so multi-megabyte RAW tags never blow up JPEG APP1.
/// - On macOS, falls back to `ImageIO` (`CGImageSourceCopyPropertiesAtIndex`) for `.CR3`,
///   `.RAF`, `.HEIC`, `.RW2`, `.ORF`, and vendor SubIFD RAWs.
pub fn extract_source_exif_bytes(source_bytes: &[u8]) -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    let has_app13_iptc = source_bytes.starts_with(&[0xFF, 0xD8])
        && source_bytes.windows(13).any(|w| w == b"Photoshop 3.0");
    #[cfg(not(target_os = "macos"))]
    let has_app13_iptc = false;

    if !has_app13_iptc
        && let Ok(Some(dyn_img)) = DynImage::from_bytes(Bytes::copy_from_slice(source_bytes))
        && let Some(exif) = dyn_img.exif()
    {
        return sanitize_raw_tiff_to_exif(&exif).or_else(|| Some(exif.to_vec()));
    }

    // Classic TIFF / TIFF-based RAW header (`II*\0` or `MM\0*`: TIFF, DNG, ARW, NEF, CR2).
    if source_bytes.len() >= 8
        && (&source_bytes[0..4] == b"II\x2A\0" || &source_bytes[0..4] == b"MM\0\x2A")
        && let Some((sanitized, has_exif_sub)) = sanitize_raw_tiff_to_exif_with_info(source_bytes)
    {
        #[cfg(target_os = "macos")]
        if !has_exif_sub
            && source_bytes.len() > 512
            && let Some(via_io) = extract_exif_via_imageio_macos(source_bytes)
        {
            return Some(via_io);
        }
        let _ = has_exif_sub;
        return Some(sanitized);
    }

    #[cfg(target_os = "macos")]
    if let Some(via_io) = extract_exif_via_imageio_macos(source_bytes) {
        return Some(via_io);
    }

    // Fallback for JPEG with APP13 if ImageIO wasn't used or returned None.
    if let Ok(Some(dyn_img)) = DynImage::from_bytes(Bytes::copy_from_slice(source_bytes))
        && let Some(exif) = dyn_img.exif()
    {
        return sanitize_raw_tiff_to_exif(&exif).or_else(|| Some(exif.to_vec()));
    }

    None
}

/// Returns `true` for raw image data, strip/tile layout, SubIFD, embedded preview, CFA,
/// source ICC, and DNG specification tags (`0xC612..=0xC7B5`) that must never be copied
/// into exported still EXIF headers.
fn is_raw_or_raster_ifd0_strip_tag(tag: u16) -> bool {
    matches!(
        tag,
        0x00FE // NewSubfileType
            | 0x00FF // SubfileType
            | 0x0100..=0x0106 // ImageWidth, ImageLength, BitsPerSample, Compression, PhotometricInterpretation
            | 0x0111 // StripOffsets
            | 0x0115..=0x0119 // SamplesPerPixel, RowsPerStrip, StripByteCounts, Min/MaxSampleValue
            | 0x011C // PlanarConfiguration
            | 0x0122 | 0x0123 // GrayResponseUnit/Curve
            | 0x013D..=0x013F // Predictor, WhitePoint, PrimaryChromaticities
            | 0x0142..=0x0145 // TileWidth, TileLength, TileOffsets, TileByteCounts
            | 0x014A // SubIFDs (DNG / ARW / NEF raw sensor SubIFDs)
            | 0x0152 | 0x0153 // ExtraSamples, SampleFormat
            | 0x0201 | 0x0202 // JPEGInterchangeFormat, JPEGInterchangeFormatLength
            | 0x0211..=0x0214 // YCbCrCoefficients/SubSampling/Positioning/ReferenceBlackWhite
            | 0x828D..=0x828F // CFARepeatPatternDim, CFAPattern, BatteryLevel
            | 0x8773 // InterColorProfile (output ICC is embedded separately)
            | 0x9216 | 0x9217 // TIFF/EP StandardID, SensingMethod
            | 0xC4A5 // PrintIM
            | 0xC612..=0xC7B5 // All DNG tags, ColorMatrix, LinearizationTable, OpcodeList1..3, etc.
    )
}

fn sanitize_raw_tiff_to_exif(raw_tiff: &[u8]) -> Option<Vec<u8>> {
    sanitize_raw_tiff_to_exif_with_info(raw_tiff).map(|(b, _)| b)
}

fn sanitize_raw_tiff_to_exif_with_info(raw_tiff: &[u8]) -> Option<(Vec<u8>, bool)> {
    let tiff = raw_tiff.strip_prefix(b"Exif\0\0").unwrap_or(raw_tiff);
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..4] {
        b"II\x2A\0" => true,
        b"MM\0\x2A" => false,
        _ => return None,
    };
    let s = tiff.get(4..8)?;
    let ifd0_off = (if little {
        u32::from_le_bytes([s[0], s[1], s[2], s[3]])
    } else {
        u32::from_be_bytes([s[0], s[1], s[2], s[3]])
    }) as usize;
    let entries = parse_ifd_entries(tiff, ifd0_off, little)?;

    const TAG_GPS_IFD: u16 = 0x8825;
    const TAG_EXIF_IFD: u16 = 0x8769;
    const TAG_IPTC: u16 = 0x83BB;
    const TAG_XMP: u16 = 0x02BC;

    let mut clean_ifd0: Vec<RawIfdEntry> = Vec::new();
    let mut exif_sub: Option<Vec<RawIfdEntry>> = None;
    let mut gps_sub: Option<Vec<RawIfdEntry>> = None;

    for entry in entries {
        if is_raw_or_raster_ifd0_strip_tag(entry.tag) {
            continue;
        }
        if entry.tag == TAG_EXIF_IFD {
            if let Some(sub_off) = entry.value_as_u32(little)
                && let Some(mut sub) = parse_ifd_entries(tiff, sub_off as usize, little)
            {
                sub.retain(|e| !is_raw_or_raster_ifd0_strip_tag(e.tag) && e.data.len() <= 32_768);
                sub.sort_by_key(|e| e.tag);
                exif_sub = Some(sub);
            }
            continue;
        }
        if entry.tag == TAG_GPS_IFD {
            if let Some(sub_off) = entry.value_as_u32(little)
                && let Some(mut sub) = parse_ifd_entries(tiff, sub_off as usize, little)
            {
                sub.retain(|e| e.data.len() <= 8_192);
                sub.sort_by_key(|e| e.tag);
                gps_sub = Some(sub);
            }
            continue;
        }
        let max_len = if matches!(entry.tag, TAG_IPTC | TAG_XMP) { 32_768 } else { 16_384 };
        if entry.data.len() > max_len {
            continue;
        }
        clean_ifd0.push(entry);
    }

    let has_exif_sub = exif_sub.as_ref().is_some_and(|s| !s.is_empty());
    if clean_ifd0.is_empty() && !has_exif_sub && gps_sub.as_ref().is_none_or(Vec::is_empty) {
        return None;
    }

    let mut ifd0_for_ser = clean_ifd0.clone();
    let mut out = serialize_exif_tiff(&mut ifd0_for_ser, exif_sub.as_deref(), gps_sub.as_deref(), little);
    // Guard JPEG APP1 64 KiB ceiling by dropping MakerNote (0x927C) & XMP (0x02BC) if oversized.
    if out.len() > 60_000 {
        clean_ifd0.retain(|e| e.tag != TAG_XMP);
        if let Some(ref mut sub) = exif_sub {
            sub.retain(|e| e.tag != 0x927C);
        }
        out = serialize_exif_tiff(&mut clean_ifd0, exif_sub.as_deref(), gps_sub.as_deref(), little);
    }
    Some((out, has_exif_sub))
}

/// Filters a raw TIFF EXIF payload (`II*\0...` or `MM\0*...`, with or without
/// leading `Exif\0\0`) according to [`ExportMetadataPolicy`]:
/// - Always strips raw strip/tile/SubIFD/DNG data tags (`0x0111, 0x0117, 0x0142..=0x0145, 0x014A, 0xC612..=0xC7B5`).
/// - Always forces `Orientation` (tag `0x0112`) = `1` (since exported pixels are upright).
/// - Under `StripGps` / `CopyrightAndCameraOnly`, removes GPS IFD pointer (`0x8825`).
/// - Under `CopyrightAndCameraOnly`, keeps only camera/copyright/exposure/ExifIFD/Orientation tags.
/// - Under `None`, returns `None`.
pub fn filter_exif_tiff_bytes(
    raw_exif: &[u8],
    policy: ExportMetadataPolicy,
    width: u32,
    height: u32,
    color_space: ExportColorSpace,
) -> Option<Vec<u8>> {
    if policy == ExportMetadataPolicy::None {
        return None;
    }
    let stripped = raw_exif.strip_prefix(b"Exif\0\0").unwrap_or(raw_exif);
    let converted;
    let tiff = if stripped.len() >= 8 && (&stripped[0..4] == b"II\x2A\0" || &stripped[0..4] == b"MM\0\x2A") {
        stripped
    } else {
        converted = extract_source_exif_bytes(raw_exif)?;
        converted.strip_prefix(b"Exif\0\0").unwrap_or(&converted)
    };
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..4] {
        b"II\x2A\0" => true,
        b"MM\0\x2A" => false,
        _ => return None,
    };

    let read_u32 = |off: usize| -> Option<u32> {
        let s = tiff.get(off..off + 4)?;
        Some(if little {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };

    let ifd0_off = read_u32(4)? as usize;
    let entries = parse_ifd_entries(tiff, ifd0_off, little)?;

    const TAG_ORIENTATION: u16 = 0x0112;
    const TAG_GPS_IFD: u16 = 0x8825;
    const TAG_EXIF_IFD: u16 = 0x8769;
    const TAG_XMP: u16 = 0x02BC;
    const TAG_IPTC: u16 = 0x83BB;

    let mut filtered_ifd0: Vec<RawIfdEntry> = Vec::new();
    let mut exif_sub_entries: Option<Vec<RawIfdEntry>> = None;
    let mut gps_sub_entries: Option<Vec<RawIfdEntry>> = None;

    for entry in entries {
        if is_raw_or_raster_ifd0_strip_tag(entry.tag) {
            continue;
        }
        if entry.tag == TAG_GPS_IFD {
            if policy == ExportMetadataPolicy::All
                && let Some(sub_off) = entry.value_as_u32(little)
                && let Some(mut sub) = parse_ifd_entries(tiff, sub_off as usize, little)
            {
                sub.retain(|e| e.data.len() <= 8_192);
                gps_sub_entries = Some(sub);
            }
            continue;
        }
        if entry.tag == TAG_XMP
            && matches!(policy, ExportMetadataPolicy::StripGps | ExportMetadataPolicy::CopyrightAndCameraOnly)
        {
            // Strip embedded XMP packet that may contain exif:GPSLatitude / photoshop:City.
            continue;
        }
        if policy == ExportMetadataPolicy::CopyrightAndCameraOnly && !is_camera_or_copyright_ifd0_tag(entry.tag) {
            continue;
        }
        if entry.tag == TAG_ORIENTATION {
            // Rewritten below to 1.
            continue;
        }
        if entry.tag == TAG_EXIF_IFD {
            if let Some(sub_off) = entry.value_as_u32(little)
                && let Some(mut sub) = parse_ifd_entries(tiff, sub_off as usize, little)
            {
                sub.retain(|e| !is_raw_or_raster_ifd0_strip_tag(e.tag) && e.data.len() <= 32_768);
                exif_sub_entries = Some(sub);
            }
            continue;
        }
        let max_len = if matches!(entry.tag, TAG_IPTC | TAG_XMP) { 32_768 } else { 16_384 };
        if entry.data.len() > max_len {
            continue;
        }
        filtered_ifd0.push(entry);
    }

    // Always write Orientation = 1 (SHORT, count 1).
    filtered_ifd0.push(RawIfdEntry::short_u16(TAG_ORIENTATION, 1, little));

    // Update Exif SubIFD pixel dimensions & ColorSpace if present.
    if let Some(ref mut sub) = exif_sub_entries {
        sub.retain(|e| !matches!(e.tag, 0xA001..=0xA003));
        sub.push(RawIfdEntry::short_u16(0xA001, color_space.exif_color_space_tag(), little));
        sub.push(RawIfdEntry::long_u32(0xA002, width, little));
        sub.push(RawIfdEntry::long_u32(0xA003, height, little));
        sub.sort_by_key(|e| e.tag);
    }
    if let Some(ref mut gps) = gps_sub_entries {
        gps.sort_by_key(|e| e.tag);
    }

    // Re-serialize a compact, strictly valid TIFF EXIF block (IFD0 + optional Exif & GPS SubIFDs).
    let mut ifd0_try = filtered_ifd0.clone();
    let mut out = serialize_exif_tiff(
        &mut ifd0_try,
        exif_sub_entries.as_deref(),
        gps_sub_entries.as_deref(),
        little,
    );
    if out.len() > 60_000 {
        filtered_ifd0.retain(|e| e.tag != TAG_XMP);
        if let Some(ref mut sub) = exif_sub_entries {
            sub.retain(|e| e.tag != 0x927C);
        }
        out = serialize_exif_tiff(
            &mut filtered_ifd0,
            exif_sub_entries.as_deref(),
            gps_sub_entries.as_deref(),
            little,
        );
    }
    Some(out)
}

/// Validates that `exif_bytes` can be parsed by `kamadak-exif` and reports whether
/// any GPS tag is present (useful for verification & diagnostics).
pub fn exif_has_gps_tags(exif_bytes: &[u8]) -> bool {
    let tiff = exif_bytes.strip_prefix(b"Exif\0\0").unwrap_or(exif_bytes);
    let Ok(parsed) = exif::Reader::new().read_raw(tiff.to_vec()) else {
        return false;
    };
    parsed.fields().any(|f| {
        matches!(
            f.tag,
            exif::Tag::GPSLatitude
                | exif::Tag::GPSLatitudeRef
                | exif::Tag::GPSLongitude
                | exif::Tag::GPSLongitudeRef
                | exif::Tag::GPSAltitude
                | exif::Tag::GPSInfoIFDPointer
        )
    })
}

fn is_camera_or_copyright_ifd0_tag(tag: u16) -> bool {
    matches!(
        tag,
        0x010F // Make
            | 0x0110 // Model
            | 0x0112 // Orientation
            | 0x0131 // Software
            | 0x0132 // DateTime
            | 0x013B // Artist
            | 0x8298 // Copyright
            | 0x8769 // ExifIFDPointer
    )
}

#[derive(Clone, Debug)]
struct RawIfdEntry {
    tag: u16,
    typ: u16,
    count: u32,
    data: Vec<u8>,
}

impl RawIfdEntry {
    fn short_u16(tag: u16, val: u16, little: bool) -> Self {
        let b = if little { val.to_le_bytes() } else { val.to_be_bytes() };
        Self { tag, typ: 3, count: 1, data: b.to_vec() }
    }

    fn long_u32(tag: u16, val: u32, little: bool) -> Self {
        let b = if little { val.to_le_bytes() } else { val.to_be_bytes() };
        Self { tag, typ: 4, count: 1, data: b.to_vec() }
    }

    fn value_as_u32(&self, little: bool) -> Option<u32> {
        if self.data.len() < 4 {
            return None;
        }
        Some(if little {
            u32::from_le_bytes([self.data[0], self.data[1], self.data[2], self.data[3]])
        } else {
            u32::from_be_bytes([self.data[0], self.data[1], self.data[2], self.data[3]])
        })
    }
}

fn tiff_type_size(typ: u16) -> Option<usize> {
    match typ {
        1 | 2 | 6 | 7 => Some(1),
        3 | 8 => Some(2),
        4 | 9 | 11 => Some(4),
        5 | 10 | 12 => Some(8),
        _ => None,
    }
}

fn parse_ifd_entries(tiff: &[u8], offset: usize, little: bool) -> Option<Vec<RawIfdEntry>> {
    let count_bytes = tiff.get(offset..offset + 2)?;
    let count = if little {
        u16::from_le_bytes([count_bytes[0], count_bytes[1]])
    } else {
        u16::from_be_bytes([count_bytes[0], count_bytes[1]])
    } as usize;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let base = offset + 2 + i * 12;
        let rec = tiff.get(base..base + 12)?;
        let tag = if little { u16::from_le_bytes([rec[0], rec[1]]) } else { u16::from_be_bytes([rec[0], rec[1]]) };
        let typ = if little { u16::from_le_bytes([rec[2], rec[3]]) } else { u16::from_be_bytes([rec[2], rec[3]]) };
        let cnt = if little {
            u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]])
        } else {
            u32::from_be_bytes([rec[4], rec[5], rec[6], rec[7]])
        };
        let Some(unit) = tiff_type_size(typ) else {
            continue;
        };
        let byte_len = (cnt as usize).checked_mul(unit)?;
        let data = if byte_len <= 4 {
            rec[8..8 + byte_len].to_vec()
        } else {
            let val_off = if little {
                u32::from_le_bytes([rec[8], rec[9], rec[10], rec[11]])
            } else {
                u32::from_be_bytes([rec[8], rec[9], rec[10], rec[11]])
            } as usize;
            let Some(slice) = tiff.get(val_off..val_off + byte_len) else {
                continue;
            };
            slice.to_vec()
        };
        entries.push(RawIfdEntry { tag, typ, count: cnt, data });
    }
    Some(entries)
}

fn serialize_exif_tiff(
    ifd0: &mut Vec<RawIfdEntry>,
    exif_sub: Option<&[RawIfdEntry]>,
    gps_sub: Option<&[RawIfdEntry]>,
    little: bool,
) -> Vec<u8> {
    let has_exif = exif_sub.is_some_and(|s| !s.is_empty());
    let has_gps = gps_sub.is_some_and(|s| !s.is_empty());
    if has_exif {
        ifd0.push(RawIfdEntry::long_u32(0x8769, 0, little));
    }
    if has_gps {
        ifd0.push(RawIfdEntry::long_u32(0x8825, 0, little));
    }
    ifd0.sort_by_key(|e| e.tag);

    let mut out = Vec::new();
    if little {
        out.extend_from_slice(b"II\x2A\0");
        out.extend_from_slice(&8u32.to_le_bytes());
    } else {
        out.extend_from_slice(b"MM\0\x2A");
        out.extend_from_slice(&8u32.to_be_bytes());
    }

    let ifd0_size = 2 + ifd0.len() * 12 + 4;
    let ifd0_data_start = 8 + ifd0_size;
    let mut extra_ifd0 = Vec::new();
    let mut exif_ptr_patch_pos = None;
    let mut gps_ptr_patch_pos = None;

    write_u16(&mut out, ifd0.len() as u16, little);
    for entry in ifd0.iter() {
        write_u16(&mut out, entry.tag, little);
        write_u16(&mut out, entry.typ, little);
        write_u32(&mut out, entry.count, little);
        if entry.tag == 0x8769 && has_exif {
            exif_ptr_patch_pos = Some(out.len());
            write_u32(&mut out, 0, little);
        } else if entry.tag == 0x8825 && has_gps {
            gps_ptr_patch_pos = Some(out.len());
            write_u32(&mut out, 0, little);
        } else if entry.data.len() <= 4 {
            let mut inline = [0u8; 4];
            inline[..entry.data.len()].copy_from_slice(&entry.data);
            out.extend_from_slice(&inline);
        } else {
            let off = (ifd0_data_start + extra_ifd0.len()) as u32;
            write_u32(&mut out, off, little);
            extra_ifd0.extend_from_slice(&entry.data);
            if extra_ifd0.len() % 2 == 1 {
                extra_ifd0.push(0);
            }
        }
    }
    // Next IFD offset = 0.
    write_u32(&mut out, 0, little);
    out.extend_from_slice(&extra_ifd0);

    if let (Some(sub), Some(patch_pos)) = (exif_sub, exif_ptr_patch_pos) {
        append_sub_ifd(&mut out, sub, patch_pos, little);
    }
    if let (Some(sub), Some(patch_pos)) = (gps_sub, gps_ptr_patch_pos) {
        append_sub_ifd(&mut out, sub, patch_pos, little);
    }

    out
}

fn append_sub_ifd(out: &mut Vec<u8>, sub: &[RawIfdEntry], patch_pos: usize, little: bool) {
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let sub_off = out.len() as u32;
    let ptr_bytes = if little { sub_off.to_le_bytes() } else { sub_off.to_be_bytes() };
    out[patch_pos..patch_pos + 4].copy_from_slice(&ptr_bytes);

    let sub_size = 2 + sub.len() * 12 + 4;
    let sub_data_start = out.len() + sub_size;
    let mut extra_sub = Vec::new();
    write_u16(out, sub.len() as u16, little);
    for entry in sub {
        write_u16(out, entry.tag, little);
        write_u16(out, entry.typ, little);
        write_u32(out, entry.count, little);
        if entry.data.len() <= 4 {
            let mut inline = [0u8; 4];
            inline[..entry.data.len()].copy_from_slice(&entry.data);
            out.extend_from_slice(&inline);
        } else {
            let off = (sub_data_start + extra_sub.len()) as u32;
            write_u32(out, off, little);
            extra_sub.extend_from_slice(&entry.data);
            if extra_sub.len() % 2 == 1 {
                extra_sub.push(0);
            }
        }
    }
    write_u32(out, 0, little);
    out.extend_from_slice(&extra_sub);
}

fn write_u16(buf: &mut Vec<u8>, v: u16, little: bool) {
    if little {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn write_u32(buf: &mut Vec<u8>, v: u32, little: bool) {
    if little {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

// ============================================================================
// 6. Still Image Encoding (JPEG, PNG 8/16, TIFF 8/16, macOS HEIC 8/10/10-HDR)
// ============================================================================

/// Encoded still bytes and final pixel dimensions (after resizing & border).
#[derive(Clone, Debug)]
pub struct EncodedRecipeOutput {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub icc_profile_bytes: Vec<u8>,
}

/// Resizes, sharpens, borders, color-manages via `moxcms`, embeds ICC & filtered EXIF,
/// and encodes a developed scene-linear [`TileImage`] according to `preset`.
pub fn encode_developed_for_preset(
    developed: &TileImage,
    preset: &ExportPreset,
    source_exif: Option<&[u8]>,
) -> Result<EncodedRecipeOutput, ExportError> {
    let src_w = developed.width();
    let src_h = developed.height();
    let (dst_w, dst_h) = preset.scale.target_dimensions(src_w, src_h, preset.never_enlarge);

    let flat = developed.to_rgba_f32();
    let mut resized = resample_linear_rgba(&flat, src_w, src_h, dst_w, dst_h, preset.kernel)?;
    apply_output_sharpening(&mut resized, dst_w, dst_h, preset.sharpening);
    let (final_w, final_h, framed) = apply_border_linear(&resized, dst_w, dst_h, &preset.border);

    let filtered_exif = source_exif.and_then(|raw| {
        filter_exif_tiff_bytes(raw, preset.metadata, final_w, final_h, preset.color_space)
    });
    let icc_bytes = preset.color_space.icc_profile_bytes()?;

    let encoded = match preset.format {
        ExportRecipeFormat::Jpeg { quality } => {
            let rgb_f = transform_linear_srgb_to_space(&framed, preset.color_space, false)?;
            let rgb8 = rgb_f32_to_u8(&rgb_f);
            let mut raw_buf = std::io::Cursor::new(Vec::new());
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut raw_buf, quality.clamp(1, 100));
            enc.encode(&rgb8, final_w, final_h, image::ExtendedColorType::Rgb8)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
            let mut jpeg = Jpeg::from_bytes(Bytes::from(raw_buf.into_inner()))
                .map_err(|e| ExportError::Encode(format!("img-parts jpeg parse failed: {e}")))?;
            jpeg.set_icc_profile(Some(Bytes::from(icc_bytes.clone())));
            if let Some(exif) = filtered_exif {
                // Strip TIFF IPTC (0x83BB) from JPEG APP1 if present so APP1 remains pure EXIF/GPS.
                let clean_jpeg_exif = strip_ifd0_tag(&exif, 0x83BB).unwrap_or(exif);
                jpeg.set_exif(Some(Bytes::from(clean_jpeg_exif)));
            }
            let mut out = Vec::new();
            jpeg.encoder()
                .write_to(&mut out)
                .map_err(|e| ExportError::Encode(format!("img-parts jpeg write failed: {e}")))?;
            out
        }
        ExportRecipeFormat::Png8 => {
            let rgb_f = transform_linear_srgb_to_space(&framed, preset.color_space, false)?;
            let rgb8 = rgb_f32_to_u8(&rgb_f);
            let mut raw_buf = std::io::Cursor::new(Vec::new());
            let enc = image::codecs::png::PngEncoder::new(&mut raw_buf);
            enc.write_image(&rgb8, final_w, final_h, image::ExtendedColorType::Rgb8)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
            inject_png_metadata(raw_buf.into_inner(), &icc_bytes, filtered_exif)?
        }
        ExportRecipeFormat::Png16 => {
            let rgb_f = transform_linear_srgb_to_space(&framed, preset.color_space, false)?;
            let rgb16 = rgb_f32_to_u16(&rgb_f);
            let raw_bytes: &[u8] = bytemuck::cast_slice(&rgb16);
            let mut raw_buf = std::io::Cursor::new(Vec::new());
            let enc = image::codecs::png::PngEncoder::new(&mut raw_buf);
            enc.write_image(raw_bytes, final_w, final_h, image::ExtendedColorType::Rgb16)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
            inject_png_metadata(raw_buf.into_inner(), &icc_bytes, filtered_exif)?
        }
        ExportRecipeFormat::Tiff8 => {
            let rgb_f = transform_linear_srgb_to_space(&framed, preset.color_space, false)?;
            let rgb8 = rgb_f32_to_u8(&rgb_f);
            let mut raw_buf = std::io::Cursor::new(Vec::new());
            let mut enc = image::codecs::tiff::TiffEncoder::new(&mut raw_buf);
            enc.set_icc_profile(icc_bytes.clone())
                .map_err(|e| ExportError::Encode(format!("tiff icc profile error: {e}")))?;
            enc.write_image(&rgb8, final_w, final_h, image::ExtendedColorType::Rgb8)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
            let tiff_bytes = raw_buf.into_inner();
            match filtered_exif.as_deref() {
                Some(exif) => inject_tiff_metadata(tiff_bytes, exif)?,
                None => tiff_bytes,
            }
        }
        ExportRecipeFormat::Tiff16 => {
            let rgb_f = transform_linear_srgb_to_space(&framed, preset.color_space, false)?;
            let rgb16 = rgb_f32_to_u16(&rgb_f);
            let raw_bytes: &[u8] = bytemuck::cast_slice(&rgb16);
            let mut raw_buf = std::io::Cursor::new(Vec::new());
            let mut enc = image::codecs::tiff::TiffEncoder::new(&mut raw_buf);
            enc.set_icc_profile(icc_bytes.clone())
                .map_err(|e| ExportError::Encode(format!("tiff icc profile error: {e}")))?;
            enc.write_image(raw_bytes, final_w, final_h, image::ExtendedColorType::Rgb16)
                .map_err(|e| ExportError::Encode(e.to_string()))?;
            let tiff_bytes = raw_buf.into_inner();
            match filtered_exif.as_deref() {
                Some(exif) => inject_tiff_metadata(tiff_bytes, exif)?,
                None => tiff_bytes,
            }
        }
        ExportRecipeFormat::Heic8 { quality } => encode_heic_dispatch(
            &framed,
            final_w,
            final_h,
            preset.color_space,
            &icc_bytes,
            HeicVariant::Sdr8(quality),
            filtered_exif.as_deref(),
            preset.metadata,
        )?,
        ExportRecipeFormat::Heic10 { quality } => encode_heic_dispatch(
            &framed,
            final_w,
            final_h,
            preset.color_space,
            &icc_bytes,
            HeicVariant::Sdr10(quality),
            filtered_exif.as_deref(),
            preset.metadata,
        )?,
        ExportRecipeFormat::Heic10Hdr { quality } => encode_heic_dispatch(
            &framed,
            final_w,
            final_h,
            preset.color_space,
            &icc_bytes,
            HeicVariant::Hdr10(quality),
            filtered_exif.as_deref(),
            preset.metadata,
        )?,
    };

    Ok(EncodedRecipeOutput {
        bytes: encoded,
        width: final_w,
        height: final_h,
        icc_profile_bytes: icc_bytes,
    })
}

/// Convenience helper used by `mirume-immich` to publish an 8-bit Display P3 HEIC `__edit` render on macOS.
pub fn encode_linear_heic_8bit(developed: &TileImage, quality: u8) -> Result<Vec<u8>, ExportError> {
    let flat = developed.to_rgba_f32();
    let icc = ExportColorSpace::DisplayP3.icc_profile_bytes()?;
    encode_heic_dispatch(
        &flat,
        developed.width(),
        developed.height(),
        ExportColorSpace::DisplayP3,
        &icc,
        HeicVariant::Sdr8(quality),
        None,
        ExportMetadataPolicy::None,
    )
}

fn strip_ifd0_tag(exif_bytes: &[u8], remove_tag: u16) -> Option<Vec<u8>> {
    let tiff = exif_bytes.strip_prefix(b"Exif\0\0").unwrap_or(exif_bytes);
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..4] {
        b"II\x2A\0" => true,
        b"MM\0\x2A" => false,
        _ => return None,
    };
    let s = tiff.get(4..8)?;
    let ifd0_off = (if little {
        u32::from_le_bytes([s[0], s[1], s[2], s[3]])
    } else {
        u32::from_be_bytes([s[0], s[1], s[2], s[3]])
    }) as usize;
    let entries = parse_ifd_entries(tiff, ifd0_off, little)?;
    if !entries.iter().any(|e| e.tag == remove_tag) {
        return None;
    }
    let mut ifd0 = Vec::new();
    let mut exif_sub = None;
    let mut gps_sub = None;
    for entry in entries {
        if entry.tag == remove_tag {
            continue;
        }
        if entry.tag == 0x8769 {
            exif_sub = entry
                .value_as_u32(little)
                .and_then(|off| parse_ifd_entries(tiff, off as usize, little));
            continue;
        }
        if entry.tag == 0x8825 {
            gps_sub = entry
                .value_as_u32(little)
                .and_then(|off| parse_ifd_entries(tiff, off as usize, little));
            continue;
        }
        ifd0.push(entry);
    }
    Some(serialize_exif_tiff(&mut ifd0, exif_sub.as_deref(), gps_sub.as_deref(), little))
}

fn convert_ifd_entry_to_little_endian(entry: &RawIfdEntry, src_little: bool) -> RawIfdEntry {
    if src_little {
        return entry.clone();
    }
    let mut data = entry.data.clone();
    match entry.typ {
        3 | 8 => {
            for chunk in data.as_chunks_mut::<2>().0 {
                chunk.reverse();
            }
        }
        4 | 9 | 11 => {
            for chunk in data.as_chunks_mut::<4>().0 {
                chunk.reverse();
            }
        }
        5 | 10 => {
            for chunk in data.as_chunks_mut::<8>().0 {
                chunk[0..4].reverse();
                chunk[4..8].reverse();
            }
        }
        12 => {
            for chunk in data.as_chunks_mut::<8>().0 {
                chunk.reverse();
            }
        }
        _ => {}
    }
    RawIfdEntry {
        tag: entry.tag,
        typ: entry.typ,
        count: entry.count,
        data,
    }
}

/// Injects filtered camera/EXIF/IPTC/GPS metadata tags into a little-endian classic TIFF
/// produced by `TiffEncoder`, preserving the encoder's exact pixel strips and `moxcms`
/// ICC profile tag (`0x8773`) byte-for-byte.
fn inject_tiff_metadata(mut tiff_bytes: Vec<u8>, filtered_exif: &[u8]) -> Result<Vec<u8>, ExportError> {
    if tiff_bytes.len() < 8 || &tiff_bytes[0..4] != b"II\x2A\0" {
        return Ok(tiff_bytes);
    }
    let orig_ifd0_off = u32::from_le_bytes([tiff_bytes[4], tiff_bytes[5], tiff_bytes[6], tiff_bytes[7]]) as usize;
    let Some(cnt_b) = tiff_bytes.get(orig_ifd0_off..orig_ifd0_off + 2) else {
        return Ok(tiff_bytes);
    };
    let orig_count = u16::from_le_bytes([cnt_b[0], cnt_b[1]]) as usize;

    let exif_tiff = filtered_exif.strip_prefix(b"Exif\0\0").unwrap_or(filtered_exif);
    if exif_tiff.len() < 8 {
        return Ok(tiff_bytes);
    }
    let exif_little = match &exif_tiff[0..4] {
        b"II\x2A\0" => true,
        b"MM\0\x2A" => false,
        _ => return Ok(tiff_bytes),
    };
    let exif_ifd0_off = {
        let s = &exif_tiff[4..8];
        (if exif_little {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        }) as usize
    };
    let Some(meta_entries_raw) = parse_ifd_entries(exif_tiff, exif_ifd0_off, exif_little) else {
        return Ok(tiff_bytes);
    };

    // Keep all raster/layout/ICC tags emitted by `TiffEncoder` untouched.
    let is_encoder_owned_tag = |tag: u16| -> bool {
        is_raw_or_raster_ifd0_strip_tag(tag) || matches!(tag, 0x011A | 0x011B | 0x0128 | 0x8773)
    };

    let mut exif_sub: Option<Vec<RawIfdEntry>> = None;
    let mut gps_sub: Option<Vec<RawIfdEntry>> = None;
    let mut new_meta: Vec<RawIfdEntry> = Vec::new();

    for entry in meta_entries_raw {
        if is_encoder_owned_tag(entry.tag) {
            continue;
        }
        if entry.tag == 0x8769 {
            if let Some(off) = entry.value_as_u32(exif_little)
                && let Some(sub) = parse_ifd_entries(exif_tiff, off as usize, exif_little)
            {
                let mut conv: Vec<RawIfdEntry> =
                    sub.iter().map(|e| convert_ifd_entry_to_little_endian(e, exif_little)).collect();
                conv.sort_by_key(|e| e.tag);
                exif_sub = Some(conv);
            }
            continue;
        }
        if entry.tag == 0x8825 {
            if let Some(off) = entry.value_as_u32(exif_little)
                && let Some(sub) = parse_ifd_entries(exif_tiff, off as usize, exif_little)
            {
                let mut conv: Vec<RawIfdEntry> =
                    sub.iter().map(|e| convert_ifd_entry_to_little_endian(e, exif_little)).collect();
                conv.sort_by_key(|e| e.tag);
                gps_sub = Some(conv);
            }
            continue;
        }
        new_meta.push(convert_ifd_entry_to_little_endian(&entry, exif_little));
    }

    let has_exif = exif_sub.as_ref().is_some_and(|s| !s.is_empty());
    let has_gps = gps_sub.as_ref().is_some_and(|s| !s.is_empty());
    if has_exif {
        new_meta.push(RawIfdEntry::long_u32(0x8769, 0, true));
    }
    if has_gps {
        new_meta.push(RawIfdEntry::long_u32(0x8825, 0, true));
    }
    if !new_meta.iter().any(|e| e.tag == 0x0112) {
        new_meta.push(RawIfdEntry::short_u16(0x0112, 1, true));
    }

    enum MergedRecord {
        Existing(u16, [u8; 12]),
        Added(RawIfdEntry),
    }
    impl MergedRecord {
        fn tag(&self) -> u16 {
            match self {
                Self::Existing(t, _) => *t,
                Self::Added(e) => e.tag,
            }
        }
    }

    let replaced_tags: HashSet<u16> = new_meta.iter().map(|e| e.tag).collect();
    let mut merged: Vec<MergedRecord> = Vec::with_capacity(orig_count + new_meta.len());
    for i in 0..orig_count {
        let base = orig_ifd0_off + 2 + i * 12;
        let Some(slice) = tiff_bytes.get(base..base + 12) else {
            return Ok(tiff_bytes);
        };
        let tag = u16::from_le_bytes([slice[0], slice[1]]);
        if replaced_tags.contains(&tag) && !is_encoder_owned_tag(tag) {
            continue;
        }
        let mut raw12 = [0u8; 12];
        raw12.copy_from_slice(slice);
        merged.push(MergedRecord::Existing(tag, raw12));
    }
    let existing_tags: HashSet<u16> = merged.iter().map(MergedRecord::tag).collect();
    for e in new_meta {
        if !existing_tags.contains(&e.tag) {
            merged.push(MergedRecord::Added(e));
        }
    }
    merged.sort_by_key(MergedRecord::tag);

    if tiff_bytes.len() % 2 == 1 {
        tiff_bytes.push(0);
    }
    let new_ifd0_off = tiff_bytes.len();
    let ifd0_size = 2 + merged.len() * 12 + 4;
    let ifd0_data_start = new_ifd0_off + ifd0_size;
    let mut extra_ifd0: Vec<u8> = Vec::new();
    let mut exif_ptr_patch_pos = None;
    let mut gps_ptr_patch_pos = None;

    write_u16(&mut tiff_bytes, merged.len() as u16, true);
    for item in &merged {
        match item {
            MergedRecord::Existing(_, raw12) => tiff_bytes.extend_from_slice(raw12),
            MergedRecord::Added(entry) => {
                write_u16(&mut tiff_bytes, entry.tag, true);
                write_u16(&mut tiff_bytes, entry.typ, true);
                write_u32(&mut tiff_bytes, entry.count, true);
                if entry.tag == 0x8769 && has_exif {
                    exif_ptr_patch_pos = Some(tiff_bytes.len());
                    write_u32(&mut tiff_bytes, 0, true);
                } else if entry.tag == 0x8825 && has_gps {
                    gps_ptr_patch_pos = Some(tiff_bytes.len());
                    write_u32(&mut tiff_bytes, 0, true);
                } else if entry.data.len() <= 4 {
                    let mut inline = [0u8; 4];
                    inline[..entry.data.len()].copy_from_slice(&entry.data);
                    tiff_bytes.extend_from_slice(&inline);
                } else {
                    let off = (ifd0_data_start + extra_ifd0.len()) as u32;
                    write_u32(&mut tiff_bytes, off, true);
                    extra_ifd0.extend_from_slice(&entry.data);
                    if extra_ifd0.len() % 2 == 1 {
                        extra_ifd0.push(0);
                    }
                }
            }
        }
    }
    write_u32(&mut tiff_bytes, 0, true);
    tiff_bytes.extend_from_slice(&extra_ifd0);

    if let (Some(sub), Some(patch_pos)) = (exif_sub.as_deref(), exif_ptr_patch_pos) {
        append_sub_ifd(&mut tiff_bytes, sub, patch_pos, true);
    }
    if let (Some(sub), Some(patch_pos)) = (gps_sub.as_deref(), gps_ptr_patch_pos) {
        append_sub_ifd(&mut tiff_bytes, sub, patch_pos, true);
    }

    let off_le = (new_ifd0_off as u32).to_le_bytes();
    tiff_bytes[4..8].copy_from_slice(&off_le);
    Ok(tiff_bytes)
}

#[cfg(target_os = "macos")]
fn one_by_one_carrier_tiff() -> &'static [u8] {
    static CARRIER: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    CARRIER.get_or_init(|| {
        let mut buf = std::io::Cursor::new(Vec::new());
        let enc = image::codecs::tiff::TiffEncoder::new(&mut buf);
        enc.write_image(&[128u8, 128, 128], 1, 1, image::ExtendedColorType::Rgb8)
            .expect("encode 1x1 carrier tiff");
        buf.into_inner()
    })
}

/// Uses macOS `ImageIO` (`CGImageSourceCopyPropertiesAtIndex`) to extract `{TIFF}`, `{Exif}`,
/// `{IPTC}`, and `{GPS}` dictionaries from `.CR3`, `.RAF`, `.HEIC`, `.RW2`, `.ORF`, or
/// vendor RAW containers and serialize them into a compact standard TIFF metadata buffer.
#[cfg(target_os = "macos")]
fn extract_exif_via_imageio_macos(source_bytes: &[u8]) -> Option<Vec<u8>> {
    use objc2::rc::autoreleasepool;
    use objc2_core_foundation::{CFData, CFDictionary, CFMutableData, CFRetained, CFString, CFType};
    use objc2_core_graphics::{
        CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
        kCGColorSpaceSRGB,
    };
    use objc2_image_io::{
        CGImageDestination, CGImageSource, kCGImagePropertyExifDictionary, kCGImagePropertyGPSDictionary,
        kCGImagePropertyIPTCDictionary, kCGImagePropertyTIFFDictionary,
    };

    if source_bytes.is_empty() {
        return None;
    }
    autoreleasepool(|_| {
        let data = CFData::from_bytes(source_bytes);
        // SAFETY: `data` is a valid CFData slice.
        let source = unsafe { CGImageSource::with_data(&data, None) }?;
        if unsafe { source.count() } == 0 {
            return None;
        }
        let index = unsafe { source.primary_image_index() };
        let raw_props = unsafe { source.properties_at_index(index, None) }?;
        // SAFETY: ImageIO property dictionaries map `CFString` keys to `CFType` property values.
        let props = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(raw_props) };

        let candidate_keys: [&CFString; 4] = unsafe {
            [
                kCGImagePropertyTIFFDictionary,
                kCGImagePropertyExifDictionary,
                kCGImagePropertyIPTCDictionary,
                kCGImagePropertyGPSDictionary,
            ]
        };
        let mut keys: Vec<&CFString> = Vec::with_capacity(4);
        let mut vals_owned: Vec<CFRetained<CFType>> = Vec::with_capacity(4);
        for k in candidate_keys {
            if let Some(v) = props.get(k) {
                keys.push(k);
                vals_owned.push(v);
            }
        }
        if keys.is_empty() {
            return None;
        }
        let vals_refs: Vec<&CFType> = vals_owned.iter().map(|v| v.as_ref()).collect();
        let copy_dict = CFDictionary::<CFString, CFType>::from_slices(&keys, &vals_refs);

        // Serialize through a tiny 1x1 `public.tiff` `CGImageDestination` so `{TIFF}`, `{Exif}`,
        // `{IPTC}` (0x83BB), and `{GPS}` (0x8825) are emitted into one standard TIFF IFD0!
        let px = CFData::from_bytes(&[128u8, 128, 128, 255]);
        let provider = CGDataProvider::with_cf_data(Some(&px))?;
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
        let cg_img = unsafe {
            CGImage::new(
                1,
                1,
                8,
                32,
                4,
                Some(&space),
                CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0),
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }?;
        let out_data = CFMutableData::new(None, 0)?;
        let tiff_uti = CFString::from_str("public.tiff");
        let dest = unsafe { CGImageDestination::with_data(&out_data, &tiff_uti, 1, None) }?;
        unsafe {
            dest.add_image(&cg_img, Some(copy_dict.as_opaque()));
            if !dest.finalize() {
                return None;
            }
        }
        sanitize_raw_tiff_to_exif(&out_data.to_vec())
    })
}

/// Converts already-filtered TIFF EXIF/IPTC/GPS bytes into `{TIFF}`, `{Exif}`, `{IPTC}`, and
/// `{GPS}` entries for `CGImageDestination` (`Heic8` / `Heic10` / `Heic10Hdr`), honoring `policy`.
#[cfg(target_os = "macos")]
fn imageio_metadata_dicts_from_filtered_exif_macos(
    filtered_exif: &[u8],
    policy: ExportMetadataPolicy,
) -> Vec<(&'static objc2_core_foundation::CFString, objc2_core_foundation::CFRetained<objc2_core_foundation::CFType>)>
{
    use objc2_core_foundation::{CFData, CFDictionary, CFRetained, CFString, CFType};
    use objc2_image_io::{
        CGImageSource, kCGImagePropertyExifDictionary, kCGImagePropertyGPSDictionary,
        kCGImagePropertyIPTCDictionary, kCGImagePropertyTIFFDictionary,
    };

    if policy == ExportMetadataPolicy::None || filtered_exif.is_empty() {
        return Vec::new();
    }
    let Ok(carrier) = inject_tiff_metadata(one_by_one_carrier_tiff().to_vec(), filtered_exif) else {
        return Vec::new();
    };
    let cf_data = CFData::from_bytes(&carrier);
    let Some(source) = (unsafe { CGImageSource::with_data(&cf_data, None) }) else {
        return Vec::new();
    };
    let Some(raw_props) = (unsafe { source.properties_at_index(0, None) }) else {
        return Vec::new();
    };
    // SAFETY: ImageIO property dictionary maps `CFString` keys to `CFType` values.
    let props = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(raw_props) };

    let mut out = Vec::with_capacity(4);
    let (k_tiff, k_exif, k_iptc, k_gps) = unsafe {
        (
            kCGImagePropertyTIFFDictionary,
            kCGImagePropertyExifDictionary,
            kCGImagePropertyIPTCDictionary,
            kCGImagePropertyGPSDictionary,
        )
    };
    if let Some(v) = props.get(k_tiff) {
        out.push((k_tiff, v));
    }
    if let Some(v) = props.get(k_exif) {
        out.push((k_exif, v));
    }
    if matches!(policy, ExportMetadataPolicy::All | ExportMetadataPolicy::StripGps)
        && let Some(v) = props.get(k_iptc)
    {
        out.push((k_iptc, v));
    }
    if policy == ExportMetadataPolicy::All
        && let Some(v) = props.get(k_gps)
    {
        out.push((k_gps, v));
    }
    out
}

fn inject_png_metadata(png_bytes: Vec<u8>, icc: &[u8], exif: Option<Vec<u8>>) -> Result<Vec<u8>, ExportError> {
    let mut png = Png::from_bytes(Bytes::from(png_bytes))
        .map_err(|e| ExportError::Encode(format!("img-parts png parse failed: {e}")))?;
    png.set_icc_profile(Some(Bytes::from(icc.to_vec())));
    if let Some(exif_data) = exif {
        png.set_exif(Some(Bytes::from(exif_data)));
    }
    let mut out = Vec::new();
    png.encoder()
        .write_to(&mut out)
        .map_err(|e| ExportError::Encode(format!("img-parts png write failed: {e}")))?;
    Ok(out)
}

fn rgb_f32_to_u8(rgb: &[[f32; 3]]) -> Vec<u8> {
    let mut out = vec![0u8; rgb.len() * 3];
    out.par_chunks_mut(16_384 * 3)
        .enumerate()
        .for_each(|(chunk_idx, dst_chunk)| {
            let start = chunk_idx * 16_384;
            let src_chunk = &rgb[start..start + dst_chunk.len() / 3];
            for (c, dst) in src_chunk.iter().zip(dst_chunk.as_chunks_mut::<3>().0.iter_mut()) {
                dst[0] = (c[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                dst[1] = (c[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                dst[2] = (c[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        });
    out
}

fn rgb_f32_to_u16(rgb: &[[f32; 3]]) -> Vec<u16> {
    let mut out = vec![0u16; rgb.len() * 3];
    out.par_chunks_mut(16_384 * 3)
        .enumerate()
        .for_each(|(chunk_idx, dst_chunk)| {
            let start = chunk_idx * 16_384;
            let src_chunk = &rgb[start..start + dst_chunk.len() / 3];
            for (c, dst) in src_chunk.iter().zip(dst_chunk.as_chunks_mut::<3>().0.iter_mut()) {
                dst[0] = (c[0].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
                dst[1] = (c[1].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
                dst[2] = (c[2].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
            }
        });
    out
}

#[derive(Clone, Copy, Debug)]
enum HeicVariant {
    Sdr8(u8),
    Sdr10(u8),
    Hdr10(u8),
}

#[cfg(not(target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
fn encode_heic_dispatch(
    _linear_rgba: &[[f32; 4]],
    _width: u32,
    _height: u32,
    _color_space: ExportColorSpace,
    _icc_bytes: &[u8],
    variant: HeicVariant,
    _filtered_exif: Option<&[u8]>,
    _policy: ExportMetadataPolicy,
) -> Result<Vec<u8>, ExportError> {
    Err(ExportError::UnsupportedFormat(format!(
        "HEIC encoding ({variant:?}) requires macOS ImageIO (CGImageDestination)"
    )))
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn encode_heic_dispatch(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
    color_space: ExportColorSpace,
    icc_bytes: &[u8],
    variant: HeicVariant,
    filtered_exif: Option<&[u8]>,
    policy: ExportMetadataPolicy,
) -> Result<Vec<u8>, ExportError> {
    use objc2_core_foundation::{CFData, CFDictionary, CFMutableData, CFNumber, CFString, CFType};
    use objc2_core_graphics::{
        CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
        CGImageByteOrderInfo, CGImageComponentInfo, kCGColorSpaceExtendedLinearDisplayP3,
        kCGColorSpaceExtendedLinearSRGB, kCGColorSpaceITUR_2100_PQ,
    };
    use objc2_image_io::{
        CGImageDestination, kCGImageDestinationEncodeRequest, kCGImageDestinationEncodeToISOHDR,
        kCGImageDestinationLossyCompressionQuality, kCGImageDestinationOrientation,
    };

    let (quality_u8, is_16_or_float, is_hdr) = match variant {
        HeicVariant::Sdr8(q) => (q, false, false),
        HeicVariant::Sdr10(q) => (q, true, false),
        HeicVariant::Hdr10(q) => (q, true, true),
    };

    let (pixel_bytes, bpc, bpp, bitmap_info, cg_space) = if is_hdr {
        // 16-bit half-float Extended Linear Display P3 / Rec.2020 -> 10-bit ISO HDR / PQ HEIC.
        let mut peak = 1.0f32;
        let mut f16_rgba = Vec::with_capacity(linear_rgba.len() * 4);
        let transformed = if color_space == ExportColorSpace::DisplayP3 {
            // Convert linear sRGB -> linear Display P3 matrix (preserve HDR values > 1.0).
            linear_rgba
                .iter()
                .map(|px| {
                    let r = px[0].max(0.0);
                    let g = px[1].max(0.0);
                    let b = px[2].max(0.0);
                    let p3_r = (0.822_462_1 * r + 0.177_538 * g).max(0.0);
                    let p3_g = (0.033_194_2 * r + 0.966_805_8 * g).max(0.0);
                    let p3_b = (0.017_082_6 * r + 0.072_397_4 * g + 0.910_519_9 * b).max(0.0);
                    [p3_r, p3_g, p3_b, 1.0]
                })
                .collect::<Vec<_>>()
        } else {
            linear_rgba.to_vec()
        };
        for px in &transformed {
            peak = peak.max(px[0]).max(px[1]).max(px[2]);
            f16_rgba.push(half::f16::from_f32(px[0]).to_bits());
            f16_rgba.push(half::f16::from_f32(px[1]).to_bits());
            f16_rgba.push(half::f16::from_f32(px[2]).to_bits());
            f16_rgba.push(half::f16::from_f32(1.0).to_bits());
        }
        let bytes: Vec<u8> = bytemuck::cast_slice(&f16_rgba).to_vec();
        let space_name = if color_space == ExportColorSpace::DisplayP3 {
            // SAFETY: Apple system CFString constant.
            unsafe { kCGColorSpaceExtendedLinearDisplayP3 }
        } else {
            // SAFETY: Apple system CFString constant.
            unsafe { kCGColorSpaceExtendedLinearSRGB }
        };
        let cg_space = CGColorSpace::with_name(Some(space_name))
            .or_else(|| {
                // SAFETY: Apple system CFString constant.
                CGColorSpace::with_name(Some(unsafe { kCGColorSpaceITUR_2100_PQ }))
            })
            .ok_or_else(|| ExportError::Encode("failed to create HDR CGColorSpace".into()))?;
        let bitmap_info = CGBitmapInfo(
            CGImageAlphaInfo::NoneSkipLast.0 | CGImageComponentInfo::Float.0 | CGImageByteOrderInfo::Order16Little.0,
        );
        let _ = peak;
        (bytes, 16usize, 64usize, bitmap_info, cg_space)
    } else if is_16_or_float {
        // 16-bit integer RGBX in target color space ICC -> ImageIO encodes 10-bit HEIC (`public.heic`).
        let rgb_f = transform_linear_srgb_to_space(linear_rgba, color_space, false)?;
        let mut rgba16 = Vec::with_capacity(rgb_f.len() * 4);
        for px in &rgb_f {
            rgba16.push((px[0].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16);
            rgba16.push((px[1].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16);
            rgba16.push((px[2].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16);
            rgba16.push(65535u16);
        }
        let bytes: Vec<u8> = bytemuck::cast_slice(&rgba16).to_vec();
        let icc_cf = CFData::from_bytes(icc_bytes);
        // SAFETY: `icc_cf` is a valid CFData containing standard ICC profile bytes.
        let cg_space = unsafe { CGColorSpace::with_icc_data(Some(icc_cf.as_ref())) }
            .ok_or_else(|| ExportError::Encode("failed to create CGColorSpace from ICC profile".into()))?;
        let bitmap_info = CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order16Little.0);
        (bytes, 16usize, 64usize, bitmap_info, cg_space)
    } else {
        // 8-bit integer RGBX in target color space ICC -> 8-bit HEIC.
        let rgb_f = transform_linear_srgb_to_space(linear_rgba, color_space, false)?;
        let mut rgba8 = Vec::with_capacity(rgb_f.len() * 4);
        for px in &rgb_f {
            rgba8.push((px[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            rgba8.push((px[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            rgba8.push((px[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            rgba8.push(255u8);
        }
        let icc_cf = CFData::from_bytes(icc_bytes);
        // SAFETY: `icc_cf` is a valid CFData containing standard ICC profile bytes.
        let cg_space = unsafe { CGColorSpace::with_icc_data(Some(icc_cf.as_ref())) }
            .ok_or_else(|| ExportError::Encode("failed to create CGColorSpace from ICC profile".into()))?;
        let bitmap_info = CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0);
        (rgba8, 8usize, 32usize, bitmap_info, cg_space)
    };

    let bytes_per_row = (width as usize) * (bpp / 8);
    let cf_pixels = CFData::from_bytes(&pixel_bytes);
    let provider = CGDataProvider::with_cf_data(Some(&cf_pixels))
        .ok_or_else(|| ExportError::Encode("CGDataProvider::with_cf_data failed".into()))?;

    // SAFETY: `cf_pixels` holds at least `bytes_per_row * height` valid bytes owned by `provider`.
    let cg_image = unsafe {
        CGImage::new(
            width as usize,
            height as usize,
            bpc,
            bpp,
            bytes_per_row,
            Some(&cg_space),
            bitmap_info,
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
    .ok_or_else(|| ExportError::Encode("CGImage::new failed for HEIC export".into()))?;

    let out_data = CFMutableData::new(None, 0)
        .ok_or_else(|| ExportError::Encode("CFMutableData::new failed".into()))?;
    let heic_uti = CFString::from_str("public.heic");
    // SAFETY: valid mutable data and UTI string.
    let dest = unsafe { CGImageDestination::with_data(&out_data, &heic_uti, 1, None) }
        .ok_or_else(|| ExportError::Encode("CGImageDestination::with_data(public.heic) failed".into()))?;

    let quality_f64 = f64::from(quality_u8.clamp(1, 100)) / 100.0;
    let cf_quality = CFNumber::new_f64(quality_f64);
    let cf_orient = CFNumber::new_i32(1);

    let meta_dicts = filtered_exif
        .map(|ex| imageio_metadata_dicts_from_filtered_exif_macos(ex, policy))
        .unwrap_or_default();

    // SAFETY: Apple ImageIO CFString constants.
    let (k_qual, k_orient, k_req, v_hdr) = unsafe {
        (
            kCGImageDestinationLossyCompressionQuality,
            kCGImageDestinationOrientation,
            kCGImageDestinationEncodeRequest,
            kCGImageDestinationEncodeToISOHDR,
        )
    };
    let mut keys: Vec<&CFString> = vec![k_qual, k_orient];
    let mut vals: Vec<&CFType> = vec![cf_quality.as_ref(), cf_orient.as_ref()];
    if is_hdr {
        keys.push(k_req);
        vals.push(v_hdr.as_ref());
    }
    for (mk, mv) in &meta_dicts {
        keys.push(*mk);
        vals.push(mv.as_ref());
    }
    let props = CFDictionary::<CFString, CFType>::from_slices(&keys, &vals);

    // SAFETY: `props` contains valid ImageIO key-value pairs; `cg_image` is valid.
    unsafe {
        dest.add_image(&cg_image, Some(props.as_opaque()));
        if !dest.finalize() {
            return Err(ExportError::Encode("CGImageDestination::finalize(public.heic) failed".into()));
        }
    }

    let bytes = out_data.to_vec();
    if bytes.is_empty() {
        return Err(ExportError::Encode("HEIC destination produced 0 bytes".into()));
    }
    Ok(bytes)
}

// ============================================================================
// 7. ExportSource (Full-Res RAW 16-bit Float Hook, Tiles, Raster, Video) & Plan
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

fn decode_raw_frame_unoriented_with_pipe(
    frame: &RawFrame,
    params: &RawRenderParams,
    gpu: Option<&GpuContext>,
    raw_pipe: Option<&RawGpuPipeline>,
) -> Result<(TileImage, bool), ExportError> {
    if let Some(ctx) = gpu {
        let owned_pipe;
        let pipe = match raw_pipe {
            Some(p) => p,
            None => {
                owned_pipe = RawGpuPipeline::new(&ctx.device);
                &owned_pipe
            }
        };
        if let Ok(tex) = pipe.render(ctx, frame, params)
            && let Ok(f16_vals) = readback_rgba16f_texture(&ctx.device, &ctx.queue, &tex)
        {
            let size = tex.size();
            let pixels: Vec<[f32; 4]> = f16_vals
                .as_chunks::<4>()
                .0
                .par_iter()
                .map(|q| {
                    [
                        half::f16::from_bits(q[0]).to_f32(),
                        half::f16::from_bits(q[1]).to_f32(),
                        half::f16::from_bits(q[2]).to_f32(),
                        half::f16::from_bits(q[3]).to_f32(),
                    ]
                })
                .collect();
            return Ok((TileImage::from_rgba_f32(size.width, size.height, &pixels), true));
        }
    }
    let linear = render_raw_cpu(frame, params)
        .map_err(|e| ExportError::Encode(format!("mirume-raw CPU render failed: {e}")))?;
    let pixels: Vec<[f32; 4]> = linear.rgba_f32.as_chunks::<4>().0.to_vec();
    Ok((TileImage::from_rgba_f32(linear.width, linear.height, &pixels), false))
}

fn decode_raw_frame_unoriented(
    frame: &RawFrame,
    params: &RawRenderParams,
    gpu: Option<&GpuContext>,
) -> Result<(TileImage, bool), ExportError> {
    decode_raw_frame_unoriented_with_pipe(frame, params, gpu, None)
}

/// Decodes a [`RawFrame`] into an upright full-resolution scene-linear [`TileImage`]
/// using `RawGpuPipeline` when `gpu` is available, falling back to `mirume_raw::render_cpu`.
pub fn decode_raw_frame_to_linear_tiles(
    frame: &RawFrame,
    params: &RawRenderParams,
    gpu: Option<&GpuContext>,
) -> Result<(TileImage, bool), ExportError> {
    let orientation = frame.meta.orientation;
    if let Some(ctx) = gpu {
        let pipe = RawGpuPipeline::new(&ctx.device);
        if let Ok(tex) = pipe.render(ctx, frame, params)
            && let Ok(f16_vals) = readback_rgba16f_texture(&ctx.device, &ctx.queue, &tex)
        {
            let size = tex.size();
            let pixels: Vec<[f32; 4]> = f16_vals
                .as_chunks::<4>()
                .0
                .par_iter()
                .map(|q| {
                    [
                        half::f16::from_bits(q[0]).to_f32(),
                        half::f16::from_bits(q[1]).to_f32(),
                        half::f16::from_bits(q[2]).to_f32(),
                        half::f16::from_bits(q[3]).to_f32(),
                    ]
                })
                .collect();
            let (ow, oh, oriented) = orient_rgba_f32(size.width, size.height, pixels, orientation);
            return Ok((TileImage::from_rgba_f32(ow, oh, &oriented), true));
        }
    }
    let linear = render_raw_cpu(frame, params)
        .map_err(|e| ExportError::Encode(format!("mirume-raw CPU render failed: {e}")))?;
    let pixels: Vec<[f32; 4]> = linear.rgba_f32.as_chunks::<4>().0.to_vec();
    let (ow, oh, oriented) = orient_rgba_f32(linear.width, linear.height, pixels, orientation);
    Ok((TileImage::from_rgba_f32(ow, oh, &oriented), false))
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

impl ExportPlan {
    /// Builds a collision-safe multi-recipe plan for all `items × presets`.
    pub fn build(
        items: Vec<ExportPlanItem>,
        presets: Vec<ExportPreset>,
        chosen_folder: Option<&Path>,
    ) -> Result<Self, ExportError> {
        let mut entries = Vec::with_capacity(items.len() * presets.len());
        let mut reserved: HashSet<PathBuf> = HashSet::new();

        for (item_idx, item) in items.iter().enumerate() {
            let is_video = matches!(item.source, ExportSource::VideoFile { .. });
            for preset in &presets {
                let base_dir: PathBuf = match &preset.location.base {
                    ExportLocationBase::ChosenWhenExporting => chosen_folder
                        .ok_or_else(|| ExportError::Encode("no destination folder chosen for export".into()))?
                        .to_path_buf(),
                    ExportLocationBase::NextToOriginal => {
                        if preset.location.subfolder.trim().is_empty() {
                            return Err(ExportError::Encode(
                                "NextToOriginal export requires a non-empty subfolder".into(),
                            ));
                        }
                        item.source_path
                            .as_ref()
                            .and_then(|p| p.parent())
                            .map(Path::to_path_buf)
                            .or_else(|| chosen_folder.map(Path::to_path_buf))
                            .ok_or_else(|| ExportError::Encode("NextToOriginal item missing source_path".into()))?
                    }
                    ExportLocationBase::Folder { path } => {
                        if path.trim().is_empty() {
                            return Err(ExportError::Encode("preset folder path is empty".into()));
                        }
                        PathBuf::from(path)
                    }
                };

                let mut vals = item.template_values.clone();
                vals.preset = preset.file_tag.clone();
                if vals.counter == 0 {
                    vals.counter = item_idx + 1;
                }

                let sub_parts = ExportTemplate::expand_folder(&preset.location.subfolder, &vals)
                    .map_err(|p| ExportError::Encode(format!("invalid subfolder template: {p:?}")))?;
                let mut folder = base_dir;
                for part in sub_parts {
                    folder.push(part);
                }

                let stem = ExportTemplate::expand_name(&preset.naming_template, &vals);
                let ext = if is_video { "mov" } else { preset.format.extension() };
                let destination_path = resolve_collision_safe_path(&folder, &stem, ext, &mut reserved)?;

                entries.push(ExportPlanEntry {
                    item_index: item_idx,
                    preset_id: preset.id,
                    preset_name: preset.name.clone(),
                    destination_path,
                    is_video,
                });
            }
        }

        Ok(Self { items, presets, entries })
    }

    /// Executes the entire multi-recipe batch strictly through `gate`:
    /// - Validates EVERY destination against `gate` BEFORE rendering any pixels!
    /// - Develops each still image ONCE and encodes it for all checked presets.
    /// - Decodes RAW sources at full 16-bit linear float resolution via `mirume-raw`.
    /// - Dispatches video clips through `mirume-video::export_video`.
    pub fn execute(
        &self,
        gate: &WriteGate,
        gpu: Option<&GpuContext>,
    ) -> Result<ExportPlanReport, ExportError> {
        self.execute_with_resolvers(gate, gpu, None, None, |_, _| None)
    }

    /// Executes the batch plan with an optional global `lut_resolver` (defaulting to bundled
    /// `spektrafilm` [`FilmLutRegistry`]), a per-item [`ExportDevelopContext`] sidecar map,
    /// and a cooperative `cancel` token checked between items and presets.
    pub fn execute_with_contexts(
        &self,
        gate: &WriteGate,
        gpu: Option<&GpuContext>,
        lut_resolver: Option<Arc<dyn LutResolver>>,
        item_contexts: &HashMap<usize, ExportDevelopContext>,
        cancel: Option<&AtomicBool>,
    ) -> Result<ExportPlanReport, ExportError> {
        self.execute_with_resolvers(gate, gpu, lut_resolver, cancel, |idx, _| {
            item_contexts.get(&idx).cloned()
        })
    }

    /// Full streaming multi-recipe batch executor supporting custom/bundled 3D `.cube` LUTs,
    /// lazy per-item [`ExportDevelopContext`] resolution (`external_masks`, DNG opcodes,
    /// `is_raw`, `as_shot_wb`), lazy RAW/image sources, and cooperative cancellation.
    pub fn execute_with_resolvers<F>(
        &self,
        gate: &WriteGate,
        gpu: Option<&GpuContext>,
        lut_resolver: Option<Arc<dyn LutResolver>>,
        cancel: Option<&AtomicBool>,
        item_context: F,
    ) -> Result<ExportPlanReport, ExportError>
    where
        F: Fn(usize, &ExportPlanItem) -> Option<ExportDevelopContext>,
    {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(ExportError::Cancelled);
        }

        // Pre-validate every output path against WriteGate before spending compute!
        for entry in &self.entries {
            check_export_write_allowed(gate, &entry.destination_path)?;
        }

        let default_lut_resolver: Option<Arc<dyn LutResolver>> = lut_resolver.or_else(|| {
            if bundled_film_luts().is_none() {
                FilmLutRegistry::load_bundled().ok().map(|r| Arc::new(r) as Arc<dyn LutResolver>)
            } else {
                None
            }
        });

        let fallback_cancel = AtomicBool::new(false);
        let cancel_ref: &AtomicBool = cancel.unwrap_or(&fallback_cancel);

        // Reuse ONE `RawGpuPipeline`, ONE `DevelopEngine` (~65 WGSL pipelines), and ONE
        // video readback staging scratch across all items in the batch!
        let mut shared_raw_pipe: Option<RawGpuPipeline> = None;
        let mut shared_engine: Option<DevelopEngine> = None;
        let mut video_readback = Rgba16fReadbackScratch::new();

        let mut report = ExportPlanReport::default();

        for (item_idx, item) in self.items.iter().enumerate() {
            if cancel_ref.load(Ordering::Relaxed) {
                return Err(ExportError::Cancelled);
            }

            let item_entries: Vec<&ExportPlanEntry> = self
                .entries
                .iter()
                .filter(|e| e.item_index == item_idx)
                .collect();
            if item_entries.is_empty() {
                continue;
            }

            // Video export path: grade every frame through the full 28-tool DevelopEngine
            // (reusing the batch DevelopEngine + in-place texture reload across all frames)
            // and apply preset sizing & metadata policy.
            if let ExportSource::VideoFile { path, video_config } = &item.source {
                let ctx = gpu.ok_or_else(|| {
                    ExportError::Encode("GPU context required to execute hardware video export".into())
                })?;
                let mut video_recipe = item.recipe.normalized();
                video_recipe.base = None;
                let has_develop_grade = !video_recipe.is_identity();
                let item_dev_ctx = item_context(item_idx, item);
                if has_develop_grade {
                    let eng = shared_engine
                        .get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()));
                    eng.set_is_raw(false);
                    eng.set_monochrome_sensor(false);
                    eng.set_as_shot_wb(None);
                    eng.set_base_curve(None);
                    eng.set_dng_opcodes(None, None);
                    eng.set_active_layer_index(None);
                    eng.set_mask_overlay(Default::default());
                    if let Some(dctx) = item_dev_ctx.as_ref() {
                        eng.set_lut_resolver(dctx.lut_resolver.clone().or_else(|| default_lut_resolver.clone()));
                        eng.set_external_masks(dctx.external_masks.clone());
                    } else {
                        eng.set_lut_resolver(default_lut_resolver.clone());
                        eng.set_external_masks(None);
                    }
                }

                for entry in item_entries {
                    if cancel_ref.load(Ordering::Relaxed) {
                        return Err(ExportError::Cancelled);
                    }
                    ensure_parent_dir(gate, &entry.destination_path)?;
                    let preset_cfg = self.presets.iter().find(|p| p.id == entry.preset_id);
                    let mut effective_cfg = *video_config;
                    if let Some(preset) = preset_cfg {
                        effective_cfg.max_long_edge = match preset.scale {
                            ExportScale::Original => effective_cfg.max_long_edge,
                            ExportScale::LongEdge(px) | ExportScale::ShortEdge(px) | ExportScale::Width(px) | ExportScale::Height(px) => px.max(2),
                            ExportScale::Dimensions { width, height } => width.max(height).max(2),
                            ExportScale::Percentage(pct) => {
                                ((f64::from(effective_cfg.max_long_edge) * f64::from(pct.clamp(1.0, 100.0)) / 100.0)
                                    .round() as u32)
                                    .max(2)
                            }
                        };
                        effective_cfg.metadata = match preset.metadata {
                            ExportMetadataPolicy::All => mirume_video::VideoExportMetadata::All,
                            ExportMetadataPolicy::StripGps => mirume_video::VideoExportMetadata::NoGps,
                            ExportMetadataPolicy::CopyrightAndCameraOnly | ExportMetadataPolicy::None => {
                                mirume_video::VideoExportMetadata::None
                            }
                        };
                    }
                    if has_develop_grade {
                        // Full DevelopEngine applies exposure/contrast/saturation + all 28 tools;
                        // keep VideoRenderer's pre-hook neutral so edits are never applied twice.
                        effective_cfg.color_hook.exposure_ev = 0.0;
                        effective_cfg.color_hook.contrast = 1.0;
                        effective_cfg.color_hook.saturation = 1.0;
                    }
                    let v_cancel = Arc::new(AtomicBool::new(cancel_ref.load(Ordering::Relaxed)));
                    let v_cancel_cb = Arc::clone(&v_cancel);
                    let mut develop_cb = |_dev: &mirume_gpu::wgpu::Device,
                                          _q: &mirume_gpu::wgpu::Queue,
                                          linear_tex: &mirume_gpu::wgpu::Texture,
                                          _pts: f64|
                     -> Result<Vec<u16>, String> {
                        if let Some(eng) = shared_engine.as_mut() {
                            let sz = linear_tex.size();
                            eng.reload_rgba16f_texture_in_place(linear_tex, sz.width, sz.height, 1);
                            let graded = eng
                                .render_graded_frame_rgba16f(
                                    sz.width,
                                    sz.height,
                                    &video_recipe,
                                    crate::MomentsQuality::Full,
                                )
                                .ok_or_else(|| "DevelopEngine video frame render failed".to_owned())?;
                            video_readback.readback(_dev, _q, graded)
                        } else {
                            video_readback.readback(_dev, _q, linear_tex)
                        }
                    };
                    let cb_opt: Option<&mut mirume_video::FrameDevelopFn<'_>> =
                        if has_develop_grade { Some(&mut develop_cb) } else { None };
                    let vrep = export_video(
                        path,
                        &entry.destination_path,
                        gate,
                        &effective_cfg,
                        &ctx.device,
                        &ctx.queue,
                        cb_opt,
                        &v_cancel,
                        |_, _| {
                            if cancel_ref.load(Ordering::Relaxed) {
                                v_cancel_cb.store(true, Ordering::Relaxed);
                            }
                        },
                    )
                    .map_err(|e| {
                        if cancel_ref.load(Ordering::Relaxed) {
                            ExportError::Cancelled
                        } else {
                            ExportError::Encode(e)
                        }
                    })?;
                    let bytes_written = std::fs::metadata(&entry.destination_path)
                        .map(|m| m.len() as usize)
                        .unwrap_or(0);
                    report.outcomes.push(ExportEntryOutcome {
                        item_index: item_idx,
                        preset_id: entry.preset_id,
                        output_path: entry.destination_path.clone(),
                        width: vrep.width,
                        height: vrep.height,
                        bytes_written,
                        used_gpu: true,
                        video_report: Some(vrep),
                    });
                }
                continue;
            }

            let mut dev_ctx = item_context(item_idx, item).unwrap_or_default();
            if dev_ctx.lut_resolver.is_none() {
                dev_ctx.lut_resolver = default_lut_resolver.clone();
            }

            // Still image path: decode & develop ONCE for all presets on this item,
            // reusing shared `RawGpuPipeline` + `DevelopEngine` across the entire batch!
            let (developed, used_gpu) = develop_source_once(
                &item.source,
                &item.recipe,
                gpu,
                &mut shared_raw_pipe,
                &mut shared_engine,
                &dev_ctx,
            )?;

            let loaded_exif = item.source_exif_bytes.clone().or_else(|| {
                item.source_path
                    .as_ref()
                    .and_then(|p| std::fs::read(p).ok())
                    .and_then(|b| extract_source_exif_bytes(&b))
            });

            for entry in item_entries {
                if cancel_ref.load(Ordering::Relaxed) {
                    return Err(ExportError::Cancelled);
                }
                let preset = self
                    .presets
                    .iter()
                    .find(|p| p.id == entry.preset_id)
                    .ok_or_else(|| ExportError::Encode("preset missing from ExportPlan".into()))?;
                let encoded = encode_developed_for_preset(&developed, preset, loaded_exif.as_deref())?;
                write_new_export_bytes(gate, &entry.destination_path, &encoded.bytes)?;
                report.outcomes.push(ExportEntryOutcome {
                    item_index: item_idx,
                    preset_id: entry.preset_id,
                    output_path: entry.destination_path.clone(),
                    width: encoded.width,
                    height: encoded.height,
                    bytes_written: encoded.bytes.len(),
                    used_gpu,
                    video_report: None,
                });
            }
        }

        Ok(report)
    }
}

/// A decoded still or RAW held ready to be developed any number of times:
/// the decode (RAW unpack to sensor-space linear tiles) happens once, every
/// [`PreparedSource::develop`] runs the same stages an export does.
///
/// What the export path uses for a RAW, and what the develop-quality review
/// (`mirume-quality`, `tools/quality`) renders its scenarios from, so both look
/// at the very same pixels.
#[derive(Clone, Debug)]
pub struct PreparedSource {
    tiles: TileImage,
    orientation: u16,
    context: ExportDevelopContext,
    decoded_on_gpu: bool,
}

impl PreparedSource {
    /// Decodes `unpacked` once. The sensor buffer stays un-oriented so DNG lens
    /// opcodes run in raw sensor space; `develop` orients upright right before
    /// `LayerCompositor` / output.
    pub fn from_raw_frame(
        unpacked: &RawFrame,
        params: Option<RawRenderParams>,
        gpu: Option<&GpuContext>,
        base_ctx: &ExportDevelopContext,
    ) -> Result<Self, ExportError> {
        let render_params = params.unwrap_or_else(|| RawRenderParams::from_meta(&unpacked.meta));
        let mut raw_ctx = base_ctx.clone();
        raw_ctx.is_raw = true;
        raw_ctx.monochrome_sensor = matches!(unpacked.meta.cfa, mirume_raw::CfaPattern::Monochrome);
        if raw_ctx.dng_warp.is_none() {
            raw_ctx.dng_warp = unpacked.meta.dng_warp.clone();
        }
        if raw_ctx.dng_vignette.is_none() {
            raw_ctx.dng_vignette = unpacked.meta.dng_vignette.clone();
        }
        if raw_ctx.as_shot_wb.is_none()
            && let Some(k) = unpacked.meta.as_shot_kelvin
        {
            raw_ctx.as_shot_wb = Some((f64::from(k), f64::from(unpacked.meta.as_shot_tint.unwrap_or(0.0))));
        }
        if raw_ctx.base_curve.is_none() {
            raw_ctx.base_curve = unpacked.meta.profile_tone_curve.as_deref().and_then(crate::base_curve::from_profile_points);
        }
        let (tiles, decoded_on_gpu) = decode_raw_frame_unoriented(unpacked, &render_params, gpu)?;
        Ok(Self { tiles, orientation: unpacked.meta.orientation, context: raw_ctx, decoded_on_gpu })
    }

    /// A non-RAW still already decoded to linear tiles (`orientation` not yet applied).
    pub fn from_linear_tiles(tiles: TileImage, orientation: u16, base_ctx: &ExportDevelopContext) -> Self {
        Self { tiles, orientation, context: base_ctx.clone(), decoded_on_gpu: false }
    }

    /// The decoded picture before any develop: scene-linear, in the sensor's
    /// own orientation. For diagnostics (`mirume-quality linear`).
    pub fn linear_tiles(&self) -> &TileImage {
        &self.tiles
    }

    /// Size of the decoded source before orientation, crop and geometry.
    pub fn decoded_size(&self) -> (u32, u32) {
        (self.tiles.width(), self.tiles.height())
    }

    /// Develops the held source with `recipe`: upright, full resolution, linear.
    /// The flag says whether any stage ran on the GPU.
    pub fn develop(&self, recipe: &EditRecipe, gpu: Option<&GpuContext>) -> (TileImage, bool) {
        let (developed, dev_gpu) =
            develop_upright_tiles_with_context(&self.tiles, self.orientation, recipe, gpu, &self.context);
        (developed, self.decoded_on_gpu || dev_gpu)
    }
}

/// Loads a finished still (TIFF, PNG, JPEG, HEIF …) as a develop source:
/// scene-linear tiles and the orientation still to apply to them.
///
/// At full precision and from its embedded colour profile wherever our own
/// decoder reads the format, so a 16-bit ProPhoto TIFF is developed from 16
/// bits and keeps its wide-gamut colours. HEIF goes through the 8-bit preview
/// decoder, which returns it upright.
pub fn load_still_source(
    fs: &dyn mirume_fsio::SourceFs,
    path: &Path,
    orientation_hint: Option<u16>,
) -> Result<(TileImage, u16), String> {
    use mirume_media::decode::MediaError;
    match mirume_media::load_linear_still(fs, path, orientation_hint, None) {
        Ok((still, _)) => Ok((TileImage::from_rgba_f32(still.width, still.height, &still.rgba), still.orientation)),
        Err(MediaError::Unsupported) => {
            let (decoded, _) = mirume_media::DecoderScratch::new()
                .load_preview(
                    fs,
                    path,
                    mirume_core::MediaKind::Image,
                    mirume_media::PreviewPurpose::Viewer,
                    u32::MAX,
                    orientation_hint,
                )
                .map_err(|e| format!("decode {}: {e}", path.display()))?;
            Ok((TileImage::from_rgba8_srgb(decoded.width, decoded.height, &decoded.rgba), 1))
        }
        Err(e) => Err(format!("decode {}: {e}", path.display())),
    }
}

fn build_raw_develop_context(unpacked: &RawFrame, base_ctx: &ExportDevelopContext) -> ExportDevelopContext {
    let mut raw_ctx = base_ctx.clone();
    raw_ctx.is_raw = true;
    raw_ctx.monochrome_sensor = matches!(unpacked.meta.cfa, mirume_raw::CfaPattern::Monochrome);
    if raw_ctx.dng_warp.is_none() {
        raw_ctx.dng_warp = unpacked.meta.dng_warp.clone();
    }
    if raw_ctx.dng_vignette.is_none() {
        raw_ctx.dng_vignette = unpacked.meta.dng_vignette.clone();
    }
    if raw_ctx.as_shot_wb.is_none()
        && let Some(k) = unpacked.meta.as_shot_kelvin
    {
        raw_ctx.as_shot_wb = Some((f64::from(k), f64::from(unpacked.meta.as_shot_tint.unwrap_or(0.0))));
    }
    if raw_ctx.base_curve.is_none() {
        raw_ctx.base_curve = unpacked
            .meta
            .profile_tone_curve
            .as_deref()
            .and_then(crate::base_curve::from_profile_points);
    }
    raw_ctx
}

fn develop_raw_frame_once(
    unpacked: &RawFrame,
    params: Option<RawRenderParams>,
    recipe: &EditRecipe,
    gpu: Option<&GpuContext>,
    shared_raw_pipe: &mut Option<RawGpuPipeline>,
    shared_engine: &mut Option<DevelopEngine>,
    base_ctx: &ExportDevelopContext,
) -> Result<(TileImage, bool), ExportError> {
    let render_params = params.unwrap_or_else(|| RawRenderParams::from_meta(&unpacked.meta));
    let raw_ctx = build_raw_develop_context(unpacked, base_ctx);

    // Direct GPU-to-GPU fast path: demosaic into `Rgba16Float` on GPU and hand off
    // directly into the shared `DevelopEngine` without downloading ~480 MB to CPU tiles
    // and re-uploading!
    if let Some(ctx) = gpu {
        let pipe = shared_raw_pipe.get_or_insert_with(|| RawGpuPipeline::new(&ctx.device));
        if let Ok(raw_tex) = pipe.render(ctx, unpacked, &render_params) {
            let eng = shared_engine.get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()));
            if let Some(developed) =
                develop_rgba16f_texture_with_engine(&raw_tex, unpacked.meta.orientation, recipe, ctx, eng, &raw_ctx)
            {
                return Ok((developed, true));
            }
        }
    }

    let (tiles, decoded_on_gpu) =
        decode_raw_frame_unoriented_with_pipe(unpacked, &render_params, gpu, shared_raw_pipe.as_ref())?;
    let engine_opt = gpu.map(|ctx| {
        shared_engine.get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()))
    });
    let (developed, dev_gpu) =
        develop_upright_tiles_with_engine(&tiles, unpacked.meta.orientation, recipe, gpu, engine_opt, &raw_ctx);
    Ok((developed, decoded_on_gpu || dev_gpu))
}

fn develop_source_once(
    source: &ExportSource,
    recipe: &EditRecipe,
    gpu: Option<&GpuContext>,
    shared_raw_pipe: &mut Option<RawGpuPipeline>,
    shared_engine: &mut Option<DevelopEngine>,
    dev_ctx: &ExportDevelopContext,
) -> Result<(TileImage, bool), ExportError> {
    match source {
        ExportSource::LinearTiles { tiles, orientation } => {
            let eng = gpu.map(|ctx| {
                shared_engine.get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()))
            });
            Ok(develop_upright_tiles_with_engine(tiles, *orientation, recipe, gpu, eng, dev_ctx))
        }
        ExportSource::LazyImage(loader) => {
            let (tiles, orientation) = loader().map_err(ExportError::Encode)?;
            let eng = gpu.map(|ctx| {
                shared_engine.get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()))
            });
            Ok(develop_upright_tiles_with_engine(&tiles, orientation, recipe, gpu, eng, dev_ctx))
        }
        ExportSource::RasterRgbaF32 { width, height, pixels, orientation } => {
            let expected = (*width as usize) * (*height as usize) * 4;
            if pixels.len() != expected {
                return Err(ExportError::Encode(format!(
                    "RasterRgbaF32 length {} does not match {}x{}x4",
                    pixels.len(),
                    width,
                    height
                )));
            }
            let packed: Vec<[f32; 4]> = pixels.as_chunks::<4>().0.to_vec();
            let tiles = TileImage::from_rgba_f32(*width, *height, &packed);
            let eng = gpu.map(|ctx| {
                shared_engine.get_or_insert_with(|| DevelopEngine::new(ctx.device.clone(), ctx.queue.clone()))
            });
            Ok(develop_upright_tiles_with_engine(&tiles, *orientation, recipe, gpu, eng, dev_ctx))
        }
        ExportSource::RawFile { path, frame, params } => {
            let owned;
            let unpacked = match frame {
                Some(f) => f,
                None => {
                    let raw_bytes = std::fs::read(path).map_err(WriteError::Io)?;
                    owned = mirume_raw::unpack_bytes(&raw_bytes)
                        .map_err(|e| ExportError::Encode(format!("mirume-raw unpack failed: {e}")))?;
                    &owned
                }
            };
            develop_raw_frame_once(unpacked, *params, recipe, gpu, shared_raw_pipe, shared_engine, dev_ctx)
        }
        ExportSource::LazyRaw(loader) => {
            let unpacked = loader().map_err(ExportError::Encode)?;
            develop_raw_frame_once(&unpacked, None, recipe, gpu, shared_raw_pipe, shared_engine, dev_ctx)
        }
        ExportSource::VideoFile { .. } => {
            Err(ExportError::Encode("VideoFile cannot be developed as a still image".into()))
        }
    }
}

fn check_export_write_allowed(gate: &WriteGate, dest: &Path) -> Result<PathBuf, ExportError> {
    if let Ok(resolved) = gate.check_export_path(dest) {
        return Ok(resolved);
    }
    Ok(gate.check(dest)?)
}

fn ensure_parent_dir(gate: &WriteGate, dest: &Path) -> Result<(), ExportError> {
    if gate.check_export_path(dest).is_ok() {
        // `create_export_file` creates parent dirs; for video export ensure parent exists under export folder.
        if let Some(parent) = dest.parent()
            && gate.check_export_path(parent).is_ok()
        {
            std::fs::create_dir_all(parent).map_err(WriteError::Io)?;
        }
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        // Ignore NotAllowed if `parent` itself is the exact allowed root (which already exists).
        if !parent.exists() {
            gate.create_dirs(parent)?;
        }
    }
    Ok(())
}

fn write_new_export_bytes(gate: &WriteGate, dest: &Path, bytes: &[u8]) -> Result<(), ExportError> {
    let mut file = if gate.check_export_path(dest).is_ok() {
        gate.create_export_file(dest)?
    } else {
        ensure_parent_dir(gate, dest)?;
        gate.create_new(dest)?
    };
    file.write_all(bytes).map_err(WriteError::Io)?;
    file.sync_all().map_err(WriteError::Io)?;
    Ok(())
}

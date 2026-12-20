//! Capture One–style Multi-Recipe `ExportPlan` (6 built-in presets, Preset Groups,
//! full-res `mirume-raw` 16-bit float source hook, linear resampling, `moxcms`
//! sRGB / Display P3 / Adobe RGB / Rec.2020 Linear ICC embedding, macOS ImageIO
//! HEIF 8/10/10-bit HDR, `img-parts` EXIF/GPS-strip metadata copy, border frame,
//! token naming, virtual-copy batch export, and `mirume-video` dispatch).

mod encode;
mod metadata;
mod runner;
mod template;
mod types;

#[cfg(test)]
mod tests;

pub use crate::export::ExportDevelopContext;
pub use encode::{
    EncodedRecipeOutput, apply_border_linear, apply_output_sharpening, encode_developed_for_preset,
    encode_linear_heic_8bit, resample_linear_rgba, transform_linear_srgb_to_space,
};
pub use metadata::{exif_has_gps_tags, extract_source_exif_bytes, filter_exif_tiff_bytes};
pub use runner::{PreparedSource, decode_raw_frame_to_linear_tiles, load_still_source};
pub use template::{ExportTemplate, FolderTemplateProblem, TemplateValues, resolve_collision_safe_path};
pub use types::{
    BorderUnit, BuiltInExportPreset, ExportBorder, ExportColorSpace, ExportEntryOutcome, ExportLocation,
    ExportLocationBase, ExportMetadataPolicy, ExportPlan, ExportPlanEntry, ExportPlanItem, ExportPlanReport,
    ExportPreset, ExportPresetGroup, ExportPresetLibrary, ExportRecipeFormat, ExportScale, ExportSettingsStore,
    ExportSource, GroupCheckState, ItemExportContext, LazyImageLoader, LazyRawLoader, MAXIMUM_EXPORT_PIXELS,
    OutputSharpening, ResampleKernel,
};

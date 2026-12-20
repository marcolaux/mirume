//! Develop: non-destructive scene-linear edit engine with 100% Swift-compatible
//! [`EditRecipe`] schema, `.mirumestyle` codec, and Lightroom `crs:` importer.
//!
//! - **Guided-base + Fast Local Laplacian clarity:** self-guided filter
//!   (He, Sun & Tang 2013 / He & Sun 2015) plus Aubry et al. 2014 Fast Local
//!   Laplacian on a level-4 proxy, with cached full-resolution moments and a
//!   mip-level-1 drag preview during white-balance drags.
//! - **Versioned processing (Design Rule 6):** every [`EditRecipe`] records
//!   its [`ProcessVersion`] and encodes to Swift-compatible canonical JSON.
//! - **Copy-on-write 256² tiles (Design Rule 4):** [`TileImage`] and
//!   [`TileMask`] share untouched tiles via `Arc` for O(1) snapshots and
//!   arbitrary-resolution tiled export.
//! - **GPU/CPU parity (Design Rule 5):** [`DevelopUniforms`] and parameter
//!   baking are shared by `gpu::DevelopEngine` and `cpu::render_cpu`, verified
//!   within `1/255`.

pub mod base_curve;
pub mod brush;
pub mod color_math;
pub mod compositor;
pub mod cpu;
pub mod crs_import;
pub mod export;
pub mod export_plan;
pub mod gpu;
pub mod look_match;
pub mod lut;
pub mod masks;
pub mod optics;
pub mod params;
pub mod pointwise;
pub mod portrait;
pub mod recipe;
pub mod retouch;
pub mod solvers;
pub mod spatial;
pub mod style_file;
pub mod tiles;

pub use cpu::{
    Histogram, MomentsQuality, choose_proxy_level, compute_histogram_cpu, generate_synthetic_target,
    render_cpu, render_cpu_tiled, render_cpu_tiled_with_context,
};
pub use crs_import::{
    CrsValues, DevelopState, XmpValue, canonical_crs, crs_hash, crs_values_from_recipe, develop_state,
    extract_crs_settings, hsl_hue_from_oklch, oklch_hue_from_hsl, recipe_from_crs,
};
pub use export::{
    ExportDevelopContext, ExportError, ExportFormat, ExportOptions, ExportOutcome,
    develop_upright_tiles, develop_upright_tiles_with_context, export_tiled_image,
    export_tiled_image_with_context,
};
pub use gpu::{DevelopEngine, DevelopPipelines, DevelopView, ExportStats, PrepareStats};
pub use params::{
    DevelopPlan, DevelopUniforms, GpuLayer, GuidedUniforms, LaplacianUniforms, apply_levels_channel, bake_curve_lut,
    bake_tone_lut, effective_base_characteristics, wb_multipliers, wb_multipliers_relative,
};
pub use pointwise::render_toning_swatch_rgba8;
pub use recipe::{
    AdaptiveTone, AiSelection, BaseCharacteristics, BaseToneCurve, BlackAndWhite, BrushPressure, BrushStroke,
    BrushStrokes, BurnEdge, BurnEdges, BwFilmStock, Clarity, ClarityMethod, ClarityMode, ColorAdjustment,
    ColorBalance, ColorBalanceZone, ColorBand, ColorEditor, ColorEditorRange, ColorFilter, ColorRange, CurvePoint,
    Curves, CurvesExtra, Dehaze, EditHistory, EditRecipe, Exposure, FacePart, FaceRegion, Geometry, Grain, GrainFull,
    GrainKind, GrainStyle, HighDynamicRange, Keystone, Layer, LayerAdjustments, LensCorrection, Levels,
    LevelsChannel, LinearGradient, LogInterpretation, LookMatch, LookMatchProvenance, LuminanceRange, Lut,
    LutDomain, LutEntry, Mask, MaskComponent, MaskComponentMode, MaskLayer, MaskShape, Moire, Monochrome,
    MonochromeStyle, NoiseReduction, NormalizedPoint, NormalizedRect, ProcessVersion, PurpleFringe, RadialFalloff,
    RadialGradient, Retouch, RetouchMode, Sharpening, SkinTone, Smoothing, SwiftMask, TonalityProtection,
    ToneCurve, Toning, ToningPreset, Tool, Vignette, VignetteFull, VignetteGeometry, WhiteBalance,
};
pub use solvers::{
    LinearPixelSlice, estimate_auto_wb_relative, pick_white_balance, pick_white_balance_checked,
    pick_white_balance_checked_relative, pick_white_balance_relative, solve_auto_light,
};
pub use style_file::{EditStyle, StyleFile, StyleFileError, StyleKind};
pub use tiles::{MaskTile, RgbaTile, TILE_SIZE, TileImage, TileMask, TileRect};

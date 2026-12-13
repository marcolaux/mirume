//! Develop (M4): non-destructive scene-linear edit engine.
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

pub mod cpu;
pub mod export;
pub mod gpu;
pub mod params;
pub mod recipe;
pub mod tiles;

pub use cpu::{
    Histogram, MomentsQuality, choose_proxy_level, compute_histogram_cpu, generate_synthetic_target,
    render_cpu, render_cpu_tiled,
};
pub use export::{ExportError, ExportFormat, ExportOptions, ExportOutcome, export_tiled_image};
pub use gpu::{DevelopEngine, DevelopPipelines, DevelopView, ExportStats, PrepareStats};
pub use params::{DevelopPlan, DevelopUniforms, GpuLayer, GuidedUniforms, LaplacianUniforms, wb_multipliers};
pub use recipe::{
    BlackAndWhite, Clarity, ClarityMode, CurvePoint, Dehaze, EditHistory, EditRecipe, Exposure, Grain,
    HighDynamicRange, Layer, LayerAdjustments, Levels, Mask, ProcessVersion, ToneCurve, Vignette,
    WhiteBalance,
};
pub use tiles::{MaskTile, RgbaTile, TILE_SIZE, TileImage, TileMask, TileRect};

//! RAW rendering pipeline: LibRaw unpack-only sandboxed worker, GPU
//! RCD/X-Trans/Monochrome demosaic, DNG colour matrices, pre-matrix WB,
//! neutral highlight reconstruction, and CPU reference parity.

pub mod color;
pub mod cpu;
pub mod gpu_pipe;
pub mod highlights;
pub mod meta;
pub mod vendor_lens;
pub mod worker;

pub use color::estimate_auto_wb;
pub use cpu::{render_cpu, render_cpu_thumbnail, LinearImage};
pub use gpu_pipe::RawGpuPipeline;
pub use highlights::HighlightGuide;
pub use meta::{
    CfaPattern, DngFixVignetteRadial, DngWarpPlane, DngWarpRectilinear, HighlightMode, RawFrame,
    RawMeta, RawRenderParams, CH_B, CH_G, CH_R,
};
pub use vendor_lens::vendor_warp;
pub use worker::{libraw_version, unpack_bytes, RawError, RawWorker};

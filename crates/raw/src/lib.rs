//! RAW rendering pipeline: LibRaw unpack-only sandboxed worker, GPU
//! RCD/X-Trans/Monochrome demosaic, DNG colour matrices, pre-matrix WB,
//! neutral highlight reconstruction, and CPU reference parity.

pub mod color;
pub mod cpu;
pub mod gpu_pipe;
pub mod meta;
pub mod worker;

pub use cpu::{render_cpu, LinearImage};
pub use gpu_pipe::RawGpuPipeline;
pub use meta::{CfaPattern, HighlightMode, RawFrame, RawMeta, RawRenderParams, CH_B, CH_G, CH_R};
pub use worker::{libraw_version, unpack_bytes, RawError, RawWorker};

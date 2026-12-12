//! Hardware-decoded video into wgpu 31 (macOS zero-copy VideoToolbox spike).

pub mod color;
pub mod decoder;
#[cfg(target_os = "macos")]
pub mod metal_import;
pub mod renderer;
pub mod upload;

pub use color::{
    BitAlignment, ColorDesc, ColorHookParams, ColorMatrix, ColorPrimaries, ColorRange,
    ColorTransfer, PlaneLayout,
};
pub use decoder::{AvFrame, DecodeCounters, DecodeMode, StreamInfo, VideoDecoder};
#[cfg(target_os = "macos")]
pub use metal_import::{ImportedGpuFrame, MetalZeroCopyImporter, fourcc_string};
pub use renderer::VideoRenderer;
pub use upload::CpuUploader;

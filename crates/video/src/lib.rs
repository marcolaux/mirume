//! Zero-copy hardware video playback and GPU YCbCr / HDR / display-only LOG
//! rendering onto Mirume's `Rgba16Float` surface.

pub mod color;
#[cfg(target_os = "macos")]
pub mod mac_player;
#[cfg(target_os = "macos")]
pub mod metal_import;
pub mod player;
pub mod renderer;
pub mod upload;

pub use color::{
    BitAlignment, ColorDesc, ColorHookParams, ColorMatrix, ColorPrimaries, ColorRange,
    ColorTransfer, PlaneLayout,
};
pub use player::{VideoFrameSource, VideoPlayer, VideoTransportState};
pub use renderer::{VideoRenderer, DEFAULT_LOG_LUT_SIZE};
pub use upload::{CpuVideoFrame, GpuVideoFrame, LogLutTexture};

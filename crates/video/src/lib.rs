//! Zero-copy hardware video playback, GPU YCbCr / HDR / Display P3 / EXIF
//! orientation / display-only LOG rendering onto `Rgba16Float`, and hardware
//! video export.

pub mod color;
pub mod export;
#[cfg(target_os = "macos")]
pub mod mac_player;
#[cfg(target_os = "macos")]
pub mod metal_import;
pub mod player;
pub mod renderer;
pub mod upload;

pub use color::{
    f16_to_f32, f32_to_f16, orientation_from_affine, BitAlignment, ColorDesc, ColorHookParams,
    ColorMatrix, ColorPrimaries, ColorRange, ColorTransfer, PlaneLayout,
};
#[cfg(target_os = "macos")]
pub use export::export_video_macos;
pub use export::{
    export_video, is_location_metadata, linear_f16_rgba_to_srgb_bgra8, linear_to_srgb_u8,
    readback_rgba16f_texture, FrameDevelopFn, Rgba16fReadbackScratch, VideoExportCodec,
    VideoExportConfig, VideoExportMetadata, VideoExportReport,
};
pub use player::{
    ShuttleAction, ShuttleCapabilities, VideoFrameSource, VideoPlayer, VideoTransportState,
};
pub use renderer::{
    fit_even_dimensions, VideoRenderer, DEFAULT_LOG_LUT_SIZE, MAX_LINEAR_RENDER_EDGE,
};
pub use upload::{CpuVideoFrame, GpuVideoFrame, LogLutTexture};

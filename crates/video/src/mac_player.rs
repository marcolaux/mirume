//! Native macOS hardware video playback (`AVPlayer` + `AVPlayerItemVideoOutput`).
//!
//! Uses VideoToolbox hardware decoding, native CoreAudio A/V sync, warm-session
//! frame-accurate seeking (`seekToTime:toleranceBefore:toleranceAfter:`), and
//! zero-copy `CVPixelBuffer` (`IOSurface`) handoff to the GPU render thread.

#![cfg(target_os = "macos")]

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_av_foundation::{AVPlayer, AVPlayerItem, AVPlayerItemVideoOutput};
use objc2_core_foundation::CFRetained;
use objc2_core_media::CMTime;
use objc2_core_video::{
    kCVImageBufferColorPrimariesKey, kCVImageBufferTransferFunctionKey,
    kCVImageBufferYCbCrMatrixKey, kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
    CVAttachmentMode, CVPixelBuffer,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use objc2_quartz_core::CACurrentMediaTime;

use crate::color::{ColorDesc, ColorMatrix, ColorPrimaries, ColorTransfer};

/// Thread-safe handle polled by the GPU render thread to acquire zero-copy
/// `CVPixelBuffer` frames from the active `AVPlayer`.
#[derive(Clone)]
pub struct MacFramePuller {
    output: Retained<AVPlayerItemVideoOutput>,
    playing: Arc<AtomicBool>,
}

// SAFETY: `AVPlayerItemVideoOutput` is explicitly documented by Apple for
// polling from a display-link / render thread and implements `Send + Sync` in
// `objc2-av-foundation`.
unsafe impl Send for MacFramePuller {}
unsafe impl Sync for MacFramePuller {}

impl MacFramePuller {
    /// True while playback is running (so the render thread stays awake at display cadence).
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    /// Polls for a new zero-copy `CVPixelBuffer` at the current media host time.
    pub fn poll_frame(&self) -> Option<(CFRetained<CVPixelBuffer>, ColorDesc)> {
        let host_time = CACurrentMediaTime();
        // SAFETY: `output` is a valid `AVPlayerItemVideoOutput`.
        let item_time = unsafe { self.output.itemTimeForHostTime(host_time) };
        if !unsafe { self.output.hasNewPixelBufferForItemTime(item_time) } {
            return None;
        }
        let pb = unsafe {
            self.output
                .copyPixelBufferForItemTime_itemTimeForDisplay(item_time, std::ptr::null_mut())
        }?;
        let color = color_desc_from_attachments(&pb);
        Some((pb.into(), color))
    }
}

/// Main-thread owner of an `AVPlayer` session (transport, audio, warm seeking).
pub struct MacVideoPlayer {
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    puller: MacFramePuller,
}

impl MacVideoPlayer {
    /// Opens `path` read-only via `AVPlayer` with a Metal-compatible 10-bit
    /// `AVPlayerItemVideoOutput` attached. Must be called on the main thread.
    pub fn open(path: &Path) -> Result<Self, String> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| "MacVideoPlayer::open must run on the main thread".to_string())?;
        let path_str = path.to_str().ok_or_else(|| "non-UTF8 video path".to_string())?;
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);

        // Request 10-bit 4:2:0 biplanar (`x420`, VideoToolbox native HDR/LOG/SDR)
        // with Metal compatibility; VideoToolbox delivers IOSurface-backed buffers.
        let fmt_key = NSString::from_str("PixelFormatType");
        let metal_key = NSString::from_str("MetalCompatibility");
        let fmt_val = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange);
        let metal_val = NSNumber::new_bool(true);
        let keys: [&NSString; 2] = [&fmt_key, &metal_key];
        let vals: [&AnyObject; 2] = [fmt_val.as_ref(), metal_val.as_ref()];
        let attrs = NSDictionary::from_slices(&keys, &vals);

        // SAFETY: `attrs` keys/values match CoreVideo's pixel buffer attribute dictionary.
        let output = unsafe {
            AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
                AVPlayerItemVideoOutput::alloc(),
                Some(&attrs),
            )
        };
        // SAFETY: `url` is a valid file URL; `output` is a live `AVPlayerItemVideoOutput`.
        let item = unsafe { AVPlayerItem::playerItemWithURL(&url, mtm) };
        unsafe { item.addOutput(&output) };
        let player = unsafe { AVPlayer::playerWithPlayerItem(Some(&item), mtm) };
        unsafe { player.pause() };

        let playing = Arc::new(AtomicBool::new(false));
        let puller = MacFramePuller { output, playing };
        Ok(Self { player, item, puller })
    }

    pub fn frame_puller(&self) -> MacFramePuller {
        self.puller.clone()
    }

    pub fn play(&mut self) {
        // SAFETY: `player` is owned on the main thread.
        unsafe { self.player.play() };
        self.puller.playing.store(true, Ordering::Release);
    }

    pub fn pause(&mut self) {
        // SAFETY: `player` is owned on the main thread.
        unsafe { self.player.pause() };
        self.puller.playing.store(false, Ordering::Release);
    }

    pub fn is_playing(&self) -> bool {
        self.puller.is_playing()
    }

    pub fn set_muted(&mut self, muted: bool) {
        // SAFETY: `player` is owned on the main thread.
        unsafe { self.player.setMuted(muted) };
    }

    pub fn set_volume(&mut self, volume: f32) {
        // SAFETY: `player` is owned on the main thread.
        unsafe { self.player.setVolume(volume.clamp(0.0, 1.0)) };
    }

    /// Frame-accurate seek reusing the warm decoder session.
    pub fn seek_secs(&mut self, secs: f64) {
        // SAFETY: `CMTime::with_seconds` constructs a value type; `seekToTime` runs on main thread.
        let target = unsafe { CMTime::with_seconds(secs.max(0.0), 600) };
        let zero = unsafe { CMTime::with_seconds(0.0, 600) };
        unsafe {
            self.player
                .seekToTime_toleranceBefore_toleranceAfter(target, zero, zero);
        }
    }

    pub fn current_time_secs(&self) -> f64 {
        // SAFETY: `player` is owned on the main thread.
        let t = unsafe { self.player.currentTime() };
        let s = unsafe { t.seconds() };
        if s.is_finite() && s >= 0.0 { s } else { 0.0 }
    }

    pub fn duration_secs(&self) -> f64 {
        // SAFETY: `item` is owned on the main thread.
        let d = unsafe { self.item.duration() };
        let s = unsafe { d.seconds() };
        if s.is_finite() && s > 0.0 { s } else { 0.0 }
    }
}

impl Drop for MacVideoPlayer {
    fn drop(&mut self) {
        self.pause();
    }
}

/// Inspects CoreVideo's color matrix, transfer function, and primaries attachments.
fn color_desc_from_attachments(pb: &CVPixelBuffer) -> ColorDesc {
    let mut desc = ColorDesc::default();

    let read_str = |key: &objc2_core_foundation::CFString| -> Option<String> {
        let mut mode = CVAttachmentMode(0);
        // SAFETY: `pb` and `key` are valid CoreFoundation references.
        let val = unsafe { pb.attachment(key, &mut mode) }?;
        let cf_str = val.downcast::<objc2_core_foundation::CFString>().ok()?;
        Some(cf_str.to_string())
    };

    // SAFETY: Apple's CoreVideo extern CFString keys are static globals.
    if let Some(m) = read_str(unsafe { kCVImageBufferYCbCrMatrixKey }) {
        if m.contains("2020") {
            desc.matrix = ColorMatrix::Bt2020Ncl;
        } else if m.contains("601") {
            desc.matrix = ColorMatrix::Bt601;
        } else {
            desc.matrix = ColorMatrix::Bt709;
        }
    }
    if let Some(t) = read_str(unsafe { kCVImageBufferTransferFunctionKey }) {
        if t.contains("2084") || t.contains("PQ") {
            desc.transfer = ColorTransfer::Pq;
        } else if t.contains("HLG") || t.contains("ARIB") {
            desc.transfer = ColorTransfer::Hlg;
        } else {
            desc.transfer = ColorTransfer::Bt709;
        }
    }
    if let Some(p) = read_str(unsafe { kCVImageBufferColorPrimariesKey }) {
        if p.contains("2020") {
            desc.primaries = ColorPrimaries::Bt2020;
        } else {
            desc.primaries = ColorPrimaries::Bt709;
        }
    }
    desc
}

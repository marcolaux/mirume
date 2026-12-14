//! Native macOS hardware video playback (`AVPlayer` + `AVPlayerItemVideoOutput`).
//!
//! Uses VideoToolbox hardware decoding, native CoreAudio A/V sync, warm-session
//! frame-accurate seeking (`seekToTime:toleranceBefore:toleranceAfter:`),
//! `preferredTransform` portrait orientation, EOF idle notification observer,
//! `J/K/L` shuttle, exact single-frame stepping, and zero-copy `CVPixelBuffer`
//! (`IOSurface`) handoff to the GPU render thread.

#![cfg(target_os = "macos")]

use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker};
use objc2_av_foundation::{
    AVAsset, AVMediaTypeVideo, AVPlayer, AVPlayerActionAtItemEnd, AVPlayerItem,
    AVPlayerItemDidPlayToEndTimeNotification, AVPlayerItemVideoOutput,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::CMTime;
use objc2_core_video::{
    kCVImageBufferColorPrimariesKey, kCVImageBufferColorPrimaries_P3_D65,
    kCVImageBufferTransferFunctionKey, kCVImageBufferYCbCrMatrixKey,
    kCVPixelFormatType_420YpCbCr10BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8PlanarFullRange, CVAttachmentMode, CVPixelBuffer,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
};
use objc2_foundation::{
    NSDictionary, NSNotification, NSNotificationCenter, NSNumber, NSObjectProtocol, NSString,
    NSURL,
};
use objc2_quartz_core::CACurrentMediaTime;

use crate::color::{
    orientation_from_affine, ColorDesc, ColorMatrix, ColorPrimaries, ColorRange, ColorTransfer,
};
use crate::player::{ShuttleAction, ShuttleCapabilities};

const FOURCC_420F: u32 = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange;
const FOURCC_XF20: u32 = kCVPixelFormatType_420YpCbCr10BiPlanarFullRange;
const FOURCC_F420: u32 = kCVPixelFormatType_420YpCbCr8PlanarFullRange;
const FOURCC_422F: u32 = u32::from_be_bytes(*b"422f");
const FOURCC_XF22: u32 = u32::from_be_bytes(*b"xf22");
const FOURCC_XF44: u32 = u32::from_be_bytes(*b"xf44");
const FOURCC_LOSSLESS_8F: u32 = u32::from_be_bytes(*b"&8f0");
const FOURCC_LOSSLESS_10F: u32 = u32::from_be_bytes(*b"&xf0");
const FOURCC_LOSSY_8F: u32 = u32::from_be_bytes(*b"-8f0");
const FOURCC_LOSSY_10F: u32 = u32::from_be_bytes(*b"-xf0");

/// Returns true when a CoreVideo pixel format `OSType` carries full-range YCbCr (`0..255` / `0..1023`).
pub(crate) fn is_full_range_pixel_format(pix_fmt: u32) -> bool {
    matches!(
        pix_fmt,
        FOURCC_420F
            | FOURCC_XF20
            | FOURCC_F420
            | FOURCC_422F
            | FOURCC_XF22
            | FOURCC_XF44
            | FOURCC_LOSSLESS_8F
            | FOURCC_LOSSLESS_10F
            | FOURCC_LOSSY_8F
            | FOURCC_LOSSY_10F
    )
}

const PENDING_WAKE_MS: u64 = 400;

/// Thread-safe handle polled by the GPU render thread to acquire zero-copy
/// `CVPixelBuffer` frames from the active `AVPlayer`.
#[derive(Clone)]
pub struct MacFramePuller {
    output: Retained<AVPlayerItemVideoOutput>,
    playing: Arc<AtomicBool>,
    shuttle_rate_bits: Arc<AtomicU32>,
    orientation: Arc<AtomicU16>,
    nominal_fps_bits: Arc<AtomicU32>,
    epoch: Instant,
    pending_until_ms: Arc<AtomicU64>,
}

// SAFETY: `AVPlayerItemVideoOutput` is explicitly documented by Apple for
// polling from a display-link / render thread and implements `Send + Sync` in
// `objc2-av-foundation`.
unsafe impl Send for MacFramePuller {}
unsafe impl Sync for MacFramePuller {}

impl MacFramePuller {
    /// True while playback or forward/reverse shuttle is active (so the render
    /// thread stays awake at display cadence; drops to `false` at pause or EOF).
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
            || f32::from_bits(self.shuttle_rate_bits.load(Ordering::Acquire)) != 0.0
    }

    /// True while playing/shuttling OR within 400 ms of `open`, `seek_secs`, or
    /// `step_frames` so asynchronous VideoToolbox frames land on screen while paused.
    pub fn needs_poll(&self) -> bool {
        self.is_playing()
            || (self.epoch.elapsed().as_millis() as u64) < self.pending_until_ms.load(Ordering::Acquire)
    }

    /// Nominal frame rate of the active video track, or `None` when unknown.
    pub fn nominal_fps(&self) -> Option<f32> {
        let fps = f32::from_bits(self.nominal_fps_bits.load(Ordering::Acquire));
        (fps.is_finite() && fps > 0.0).then_some(fps)
    }

    pub(crate) fn mark_pending(&self) {
        let target = (self.epoch.elapsed().as_millis() as u64).saturating_add(PENDING_WAKE_MS);
        self.pending_until_ms.fetch_max(target, Ordering::AcqRel);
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
        let orient = self.orientation.load(Ordering::Acquire);
        let color = color_desc_from_attachments(&pb, orient);
        Some((pb.into(), color))
    }
}

/// Video track geometry and timing metadata extracted from an `AVAsset`.
pub(crate) struct TrackInfo {
    pub orientation: u16,
    pub coded_dimensions: Option<(u32, u32)>,
    pub nominal_fps: f32,
}

/// Reads orientation (`preferredTransform`), coded natural size, and nominal
/// frame rate from the first video track of `asset`.
#[allow(deprecated)]
pub(crate) fn inspect_video_track(asset: &AVAsset) -> TrackInfo {
    let mut info = TrackInfo { orientation: 1, coded_dimensions: None, nominal_fps: 0.0 };
    // SAFETY: `AVMediaTypeVideo` is a static Foundation string constant.
    let Some(video_type) = (unsafe { AVMediaTypeVideo }) else {
        return info;
    };
    // SAFETY: `asset` is a valid `AVAsset` and `video_type` is a valid media type.
    let tracks = unsafe { asset.tracksWithMediaType(video_type) };
    if let Some(track) = tracks.firstObject() {
        // SAFETY: `track` is a live `AVAssetTrack`.
        let tf = unsafe { track.preferredTransform() };
        info.orientation = orientation_from_affine(tf.a, tf.b, tf.c, tf.d);
        let nat = unsafe { track.naturalSize() };
        let w = nat.width.abs().round();
        let h = nat.height.abs().round();
        if w >= 1.0 && h >= 1.0 {
            info.coded_dimensions = Some((w as u32, h as u32));
        }
        let fps = unsafe { track.nominalFrameRate() };
        if fps.is_finite() && fps > 0.0 {
            info.nominal_fps = fps;
        }
    } else {
        // Fallback to asset-level preferredTransform if tracks are not yet populated.
        let tf = unsafe { asset.preferredTransform() };
        info.orientation = orientation_from_affine(tf.a, tf.b, tf.c, tf.d);
    }
    info
}

/// Main-thread owner of an `AVPlayer` session (transport, audio, warm seeking,
/// EOF notification, J/K/L shuttle, and single-frame stepping).
pub struct MacVideoPlayer {
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    puller: MacFramePuller,
    reached_end: Arc<AtomicBool>,
    eof_observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    coded_dimensions: Option<(u32, u32)>,
    nominal_fps: f32,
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

        let asset = unsafe { item.asset() };
        let track_info = inspect_video_track(&asset);

        let player = unsafe { AVPlayer::playerWithPlayerItem(Some(&item), mtm) };
        unsafe {
            player.setActionAtItemEnd(AVPlayerActionAtItemEnd::Pause);
            player.pause();
        }

        let playing = Arc::new(AtomicBool::new(false));
        let reached_end = Arc::new(AtomicBool::new(false));
        let shuttle_rate_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let orientation = Arc::new(AtomicU16::new(track_info.orientation));

        let playing_eof = Arc::clone(&playing);
        let reached_eof = Arc::clone(&reached_end);
        let rate_eof = Arc::clone(&shuttle_rate_bits);
        let block = RcBlock::new(move |_note: NonNull<NSNotification>| {
            playing_eof.store(false, Ordering::Release);
            reached_eof.store(true, Ordering::Release);
            rate_eof.store(0.0f32.to_bits(), Ordering::Release);
        });

        let center = NSNotificationCenter::defaultCenter();
        let item_obj: &AnyObject = item.as_ref();
        // SAFETY: `AVPlayerItemDidPlayToEndTimeNotification` is a static name,
        // `item_obj` scopes notifications to this item only, and `block` only
        // mutates thread-safe atomics.
        let eof_observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(AVPlayerItemDidPlayToEndTimeNotification),
                Some(item_obj),
                None,
                &block,
            )
        };

        let epoch = Instant::now();
        let pending_until_ms = Arc::new(AtomicU64::new(PENDING_WAKE_MS));
        let nominal_fps_bits = Arc::new(AtomicU32::new(track_info.nominal_fps.to_bits()));
        let puller = MacFramePuller {
            output,
            playing,
            shuttle_rate_bits,
            orientation,
            nominal_fps_bits,
            epoch,
            pending_until_ms,
        };
        Ok(Self {
            player,
            item,
            puller,
            reached_end,
            eof_observer,
            coded_dimensions: track_info.coded_dimensions,
            nominal_fps: track_info.nominal_fps,
        })
    }

    pub fn frame_puller(&self) -> MacFramePuller {
        self.puller.clone()
    }

    /// Upright presentation dimensions `(width, height)` after `preferredTransform`.
    pub fn display_dimensions(&self) -> Option<(u32, u32)> {
        let (w, h) = self.coded_dimensions?;
        let orient = self.puller.orientation.load(Ordering::Acquire);
        if (5..=8).contains(&orient) {
            Some((h, w))
        } else {
            Some((w, h))
        }
    }

    /// Track orientation (`1..=8`) derived from `preferredTransform`.
    pub fn orientation(&self) -> u16 {
        self.puller.orientation.load(Ordering::Acquire)
    }

    /// Nominal frame rate of the active video track, or `None` when unknown.
    pub fn nominal_fps(&self) -> Option<f32> {
        (self.nominal_fps.is_finite() && self.nominal_fps > 0.0).then_some(self.nominal_fps)
    }

    /// Belt-and-suspenders EOF check in addition to `AVPlayerItemDidPlayToEndTimeNotification`:
    /// if the player reached the end and stopped with `rate == 0.0`, mark idle.
    fn sync_eof(&self) {
        let rate = self.shuttle_rate();
        if !self.puller.playing.load(Ordering::Acquire) && rate == 0.0 {
            return;
        }
        // SAFETY: `player` and `item` are owned on the main thread.
        let native_rate = unsafe { self.player.rate() };
        if native_rate != 0.0 {
            return;
        }
        let duration = self.duration_secs();
        let current = self.current_time_secs();
        if rate > 0.0 && duration > 0.05 && current >= duration - 0.01 {
            self.puller.playing.store(false, Ordering::Release);
            self.puller.shuttle_rate_bits.store(0.0f32.to_bits(), Ordering::Release);
            self.reached_end.store(true, Ordering::Release);
        } else if rate < 0.0 && current <= 0.01 {
            // Reversed all the way to the beginning of the clip.
            self.puller.playing.store(false, Ordering::Release);
            self.puller.shuttle_rate_bits.store(0.0f32.to_bits(), Ordering::Release);
        }
    }

    pub fn play(&mut self) {
        if self.reached_end.swap(false, Ordering::AcqRel) {
            self.seek_secs(0.0);
        }
        self.puller.shuttle_rate_bits.store(1.0f32.to_bits(), Ordering::Release);
        self.puller.playing.store(true, Ordering::Release);
        // SAFETY: `player` is owned on the main thread.
        unsafe { self.player.setRate(1.0) };
    }

    pub fn pause(&mut self) {
        // SAFETY: `player` is owned on the main thread.
        unsafe { self.player.pause() };
        self.puller.shuttle_rate_bits.store(0.0f32.to_bits(), Ordering::Release);
        self.puller.playing.store(false, Ordering::Release);
    }

    pub fn is_playing(&self) -> bool {
        self.sync_eof();
        self.puller.is_playing()
    }

    pub fn reached_end(&self) -> bool {
        self.sync_eof();
        self.reached_end.load(Ordering::Acquire)
    }

    pub fn shuttle_rate(&self) -> f32 {
        f32::from_bits(self.puller.shuttle_rate_bits.load(Ordering::Acquire))
    }

    fn shuttle_capabilities(&self) -> ShuttleCapabilities {
        // SAFETY: `item` is owned on the main thread.
        unsafe {
            ShuttleCapabilities {
                can_play_fast_forward: self.item.canPlayFastForward(),
                can_play_reverse: self.item.canPlayReverse(),
                can_play_fast_reverse: self.item.canPlayFastReverse(),
            }
        }
    }

    /// `L` key: start at `+1×` or double forward speed (`+1 -> +2 -> +4 -> +8×`).
    pub fn shuttle_forward(&mut self) {
        self.sync_eof();
        if self.reached_end.swap(false, Ordering::AcqRel) {
            self.seek_secs(0.0);
        }
        let caps = self.shuttle_capabilities();
        let action = ShuttleAction::from_forward(self.shuttle_rate(), self.puller.is_playing(), caps);
        self.apply_shuttle_action(action);
    }

    /// `J` key: start at `-1×` or double reverse speed (`-1 -> -2 -> -4 -> -8×`).
    /// Falls back to a `-0.5 s` step when long-GOP media cannot play in reverse.
    pub fn shuttle_reverse(&mut self) {
        self.sync_eof();
        self.reached_end.store(false, Ordering::Release);
        let caps = self.shuttle_capabilities();
        let action = ShuttleAction::from_reverse(self.shuttle_rate(), self.puller.is_playing(), caps);
        self.apply_shuttle_action(action);
    }

    /// `K` key: pause and reset shuttle rate to `0.0`.
    pub fn shuttle_pause(&mut self) {
        self.pause();
    }

    fn apply_shuttle_action(&mut self, action: ShuttleAction) {
        match action {
            ShuttleAction::SetRate(rate) => {
                self.puller.shuttle_rate_bits.store(rate.to_bits(), Ordering::Release);
                self.puller.playing.store(true, Ordering::Release);
                // SAFETY: `player` is owned on the main thread.
                unsafe { self.player.setRate(rate) };
            }
            ShuttleAction::Pause => {
                self.pause();
            }
            ShuttleAction::FallbackSeekDelta(delta) => {
                self.pause();
                let next = (self.current_time_secs() + delta).max(0.0);
                self.seek_secs(next);
            }
        }
    }

    /// `<` / `>` single-frame (or multi-frame) step. Pauses playback, clears EOF,
    /// and uses `AVPlayerItem::stepByCount` when supported, falling back to an
    /// exact seek by `count / nominal_fps.max(24.0)`.
    pub fn step_frames(&mut self, count: i32) {
        if count == 0 {
            return;
        }
        self.pause();
        self.reached_end.store(false, Ordering::Release);
        // SAFETY: `item` is owned on the main thread.
        let can_step = unsafe {
            if count > 0 {
                self.item.canStepForward()
            } else {
                self.item.canStepBackward()
            }
        };
        if can_step {
            // SAFETY: `item` is paused and supports stepping in this direction.
            unsafe { self.item.stepByCount(count as isize) };
            self.puller.mark_pending();
        } else {
            let fps = f64::from(self.nominal_fps).max(24.0);
            let duration = self.duration_secs();
            let target = self.current_time_secs() + f64::from(count) / fps;
            let clamped = if duration > 0.0 { target.clamp(0.0, duration) } else { target.max(0.0) };
            self.seek_secs(clamped);
        }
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
        self.reached_end.store(false, Ordering::Release);
        self.puller.mark_pending();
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
        let center = NSNotificationCenter::defaultCenter();
        let obs: &AnyObject = self.eof_observer.as_ref();
        // SAFETY: `eof_observer` is the opaque observer token returned by `NSNotificationCenter`.
        unsafe { center.removeObserver(obs) };
    }
}

/// Inspects CoreVideo's color matrix, transfer function, primaries, and
/// full-vs-video range attachments on `pb`, preserving `orientation`.
pub(crate) fn color_desc_from_attachments(pb: &CVPixelBuffer, orientation: u16) -> ColorDesc {
    let mut desc = ColorDesc {
        width: CVPixelBufferGetWidth(pb) as u32,
        height: CVPixelBufferGetHeight(pb) as u32,
        orientation: orientation.clamp(1, 8),
        ..ColorDesc::default()
    };

    let pix_fmt = CVPixelBufferGetPixelFormatType(pb);
    desc.range = if is_full_range_pixel_format(pix_fmt) {
        ColorRange::Full
    } else {
        ColorRange::Limited
    };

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
        let p3_d65 = unsafe { kCVImageBufferColorPrimaries_P3_D65 }.to_string();
        if p == p3_d65 || p.contains("P3_D65") || p.contains("P3") {
            desc.primaries = ColorPrimaries::DisplayP3;
        } else if p.contains("2020") {
            desc.primaries = ColorPrimaries::Bt2020;
        } else {
            desc.primaries = ColorPrimaries::Bt709;
        }
    }
    desc
}

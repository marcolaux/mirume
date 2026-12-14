//! Cross-platform video playback facade (`VideoPlayer`, `VideoFrameSource`,
//! and the pure-Rust `J / K / L` shuttle state machine).

use std::path::Path;

use mirume_media::log_color::LogProfile;

/// Platform playback capabilities queried before raising shuttle speed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShuttleCapabilities {
    /// True when the clip supports forward playback faster than `2.0×`.
    pub can_play_fast_forward: bool,
    /// True when the clip supports `-1.0×` reverse playback.
    pub can_play_reverse: bool,
    /// True when the clip supports reverse playback faster than `-1.0×`.
    pub can_play_fast_reverse: bool,
}

impl Default for ShuttleCapabilities {
    fn default() -> Self {
        Self {
            can_play_fast_forward: true,
            can_play_reverse: true,
            can_play_fast_reverse: true,
        }
    }
}

/// Output of the pure-Rust `J / K / L` shuttle state machine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShuttleAction {
    /// Play at the given non-zero speed (`±1, ±2, ±4, ±8`).
    SetRate(f32),
    /// Pause and reset shuttle rate to `0.0`.
    Pause,
    /// Reverse playback unsupported by this media; jump backward by `delta_secs`.
    FallbackSeekDelta(f64),
}

impl ShuttleAction {
    /// `L` key transition:
    /// - If paused or moving in reverse (`rate <= 0`), start at `+1.0×`.
    /// - Otherwise double `+1 -> +2 -> +4 -> +8×`, clamping to `+2.0×` when
    ///   `can_play_fast_forward` is false.
    pub fn from_forward(current_rate: f32, playing: bool, caps: ShuttleCapabilities) -> Self {
        if !playing || current_rate <= 0.0 {
            return Self::SetRate(1.0);
        }
        let next = (current_rate * 2.0).min(8.0);
        let max_rate = if caps.can_play_fast_forward { 8.0 } else { 2.0 };
        Self::SetRate(next.min(max_rate))
    }

    /// `J` key transition:
    /// - If paused or moving forward (`rate >= 0`), start at `-1.0×` when
    ///   `can_play_reverse` is true, or fall back to a `-0.5 s` jump.
    /// - Otherwise double `-1 -> -2 -> -4 -> -8×`, clamping to `-1.0×` when
    ///   `can_play_fast_reverse` is false.
    pub fn from_reverse(current_rate: f32, playing: bool, caps: ShuttleCapabilities) -> Self {
        if !caps.can_play_reverse {
            return Self::FallbackSeekDelta(-0.5);
        }
        if !playing || current_rate >= 0.0 {
            return Self::SetRate(-1.0);
        }
        let next = (current_rate * 2.0).max(-8.0);
        let min_rate = if caps.can_play_fast_reverse { -8.0 } else { -1.0 };
        Self::SetRate(next.max(min_rate))
    }

    /// `K` key transition: pause and reset shuttle rate to `0.0`.
    pub fn from_pause() -> Self {
        Self::Pause
    }
}

/// Snapshot of video transport state for UI chrome and viewer HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoTransportState {
    pub playing: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub muted: bool,
    pub log_profile: Option<LogProfile>,
    pub shuttle_rate: f32,
    pub reached_end: bool,
    pub nominal_fps: Option<f32>,
}

/// Thread-safe frame puller passed to the GPU render thread.
#[derive(Clone)]
pub struct VideoFrameSource {
    #[cfg(target_os = "macos")]
    pub(crate) mac: crate::mac_player::MacFramePuller,
    #[cfg(not(target_os = "macos"))]
    _private: (),
}

impl VideoFrameSource {
    pub fn is_playing(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.mac.is_playing()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// True while playing/shuttling OR within 400 ms of `open`, `seek_secs`, or
    /// `step_frames` so asynchronous VideoToolbox preroll/scrub frames are polled
    /// until displayed even while paused.
    pub fn needs_poll(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.mac.needs_poll()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Nominal frame rate of the active video track, or `None` when unknown.
    pub fn nominal_fps(&self) -> Option<f32> {
        #[cfg(target_os = "macos")]
        {
            self.mac.nominal_fps()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }
}

/// Active video player handle owned on the UI / main thread.
pub struct VideoPlayer {
    #[cfg(target_os = "macos")]
    mac: crate::mac_player::MacVideoPlayer,
    muted: bool,
    log_profile: Option<LogProfile>,
}

impl VideoPlayer {
    pub fn open(path: &Path) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        {
            let mac = crate::mac_player::MacVideoPlayer::open(path)?;
            Ok(Self { mac, muted: false, log_profile: None })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = path;
            Err("native OS video playback is not yet wired on this platform (planned for M5)".into())
        }
    }

    pub fn frame_source(&self) -> VideoFrameSource {
        #[cfg(target_os = "macos")]
        {
            VideoFrameSource { mac: self.mac.frame_puller() }
        }
        #[cfg(not(target_os = "macos"))]
        {
            VideoFrameSource { _private: () }
        }
    }

    /// Upright presentation dimensions `(width, height)` after `preferredTransform`.
    pub fn display_dimensions(&self) -> Option<(u32, u32)> {
        #[cfg(target_os = "macos")]
        {
            self.mac.display_dimensions()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    /// Alias for [`Self::display_dimensions`].
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.display_dimensions()
    }

    /// Track EXIF orientation `1..=8` derived from `preferredTransform`.
    pub fn orientation(&self) -> u16 {
        #[cfg(target_os = "macos")]
        {
            self.mac.orientation()
        }
        #[cfg(not(target_os = "macos"))]
        {
            1
        }
    }

    /// Nominal frame rate of the active video track, or `None` when unknown.
    pub fn nominal_fps(&self) -> Option<f32> {
        #[cfg(target_os = "macos")]
        {
            self.mac.nominal_fps()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    pub fn play(&mut self) {
        #[cfg(target_os = "macos")]
        self.mac.play();
    }

    pub fn pause(&mut self) {
        #[cfg(target_os = "macos")]
        self.mac.pause();
    }

    pub fn toggle_play(&mut self) {
        if self.is_playing() {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn is_playing(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.mac.is_playing()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// `L` shuttle: play at `+1×` or double forward speed (`+1 -> +2 -> +4 -> +8×`).
    pub fn shuttle_forward(&mut self) {
        #[cfg(target_os = "macos")]
        self.mac.shuttle_forward();
    }

    /// `J` shuttle: play at `-1×` or double reverse speed (`-1 -> -2 -> -4 -> -8×`),
    /// falling back to a `-0.5 s` seek if reverse playback is unsupported.
    pub fn shuttle_reverse(&mut self) {
        #[cfg(target_os = "macos")]
        self.mac.shuttle_reverse();
    }

    /// `K` shuttle: pause and reset `shuttle_rate` to `0.0`.
    pub fn shuttle_pause(&mut self) {
        #[cfg(target_os = "macos")]
        self.mac.shuttle_pause();
    }

    /// Current shuttle rate (`0.0` when paused, `±1, ±2, ±4, ±8` while playing/shuttling).
    pub fn shuttle_rate(&self) -> f32 {
        #[cfg(target_os = "macos")]
        {
            self.mac.shuttle_rate()
        }
        #[cfg(not(target_os = "macos"))]
        {
            0.0
        }
    }

    /// `<` / `>` single-frame step (pauses, clears EOF, uses `stepByCount` or
    /// nominal-FPS seek fallback).
    pub fn step_frames(&mut self, count: i32) {
        #[cfg(target_os = "macos")]
        self.mac.step_frames(count);
        #[cfg(not(target_os = "macos"))]
        let _ = count;
    }

    pub fn seek_secs(&mut self, secs: f64) {
        #[cfg(target_os = "macos")]
        self.mac.seek_secs(secs);
        #[cfg(not(target_os = "macos"))]
        let _ = secs;
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        #[cfg(target_os = "macos")]
        self.mac.set_muted(muted);
    }

    pub fn set_volume(&mut self, volume: f32) {
        #[cfg(target_os = "macos")]
        self.mac.set_volume(volume);
        #[cfg(not(target_os = "macos"))]
        let _ = volume;
    }

    pub fn set_log_profile(&mut self, profile: Option<LogProfile>) {
        self.log_profile = profile;
    }

    pub fn state(&self) -> VideoTransportState {
        #[cfg(target_os = "macos")]
        let (position_secs, duration_secs, shuttle_rate, reached_end) = (
            self.mac.current_time_secs(),
            self.mac.duration_secs(),
            self.mac.shuttle_rate(),
            self.mac.reached_end(),
        );
        #[cfg(not(target_os = "macos"))]
        let (position_secs, duration_secs, shuttle_rate, reached_end) = (0.0, 0.0, 0.0, false);

        VideoTransportState {
            playing: self.is_playing(),
            position_secs,
            duration_secs,
            muted: self.muted,
            log_profile: self.log_profile,
            shuttle_rate,
            reached_end,
            nominal_fps: self.nominal_fps(),
        }
    }
}

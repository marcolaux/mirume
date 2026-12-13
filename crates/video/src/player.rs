//! Cross-platform video playback facade (`VideoPlayer` + `VideoFrameSource`).

use std::path::Path;

use mirume_media::log_color::LogProfile;

/// Snapshot of video transport state for UI chrome and viewer HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoTransportState {
    pub playing: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub muted: bool,
    pub log_profile: Option<LogProfile>,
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
        let (position_secs, duration_secs) = (self.mac.current_time_secs(), self.mac.duration_secs());
        #[cfg(not(target_os = "macos"))]
        let (position_secs, duration_secs) = (0.0, 0.0);

        VideoTransportState {
            playing: self.is_playing(),
            position_secs,
            duration_secs,
            muted: self.muted,
            log_profile: self.log_profile,
        }
    }
}

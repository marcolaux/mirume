//! Cross-platform OS battery saver detection and adaptive frame-rate policy.

/// Maximum UI/render frame rate when OS battery saver / Low Power Mode is active
/// and no higher-frame-rate video is playing.
pub const BATTERY_SAVER_FPS: f32 = 30.0;

/// Video frame-rate threshold above which battery saver yields to the display's
/// native refresh rate so 48/50/59.94/60/120 fps playback stays smooth.
const HIGH_FPS_VIDEO_THRESHOLD: f32 = 30.5;

/// Returns `true` when the host OS currently has Battery Saver / Low Power Mode enabled.
pub fn is_battery_saver_enabled() -> bool {
    #[cfg(target_os = "macos")]
    {
        objc2_foundation::NSProcessInfo::processInfo().isLowPowerModeEnabled()
    }

    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct SystemPowerStatus {
            ac_line_status: u8,
            battery_flag: u8,
            battery_life_percent: u8,
            system_status_flag: u8,
            battery_life_time: u32,
            battery_full_life_time: u32,
        }

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
        }

        let mut status = SystemPowerStatus {
            ac_line_status: 0,
            battery_flag: 0,
            battery_life_percent: 0,
            system_status_flag: 0,
            battery_life_time: 0,
            battery_full_life_time: 0,
        };
        // SAFETY: `status` is an initialized, properly aligned `SYSTEM_POWER_STATUS`
        // buffer matching the Win32 `GetSystemPowerStatus` ABI.
        let ok = unsafe { GetSystemPowerStatus(std::ptr::from_mut(&mut status)) };
        ok != 0 && status.system_status_flag == 1
    }

    #[cfg(target_os = "linux")]
    {
        let platform_profile = std::fs::read_to_string("/sys/firmware/acpi/platform_profile").ok();
        let epp = if platform_profile
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        {
            None
        } else {
            std::fs::read_to_string(
                "/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference",
            )
            .ok()
        };
        parse_linux_power_saver(platform_profile.as_deref(), epp.as_deref())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

/// Pure helper interpreting Linux sysfs power-profile files:
/// checks `/sys/firmware/acpi/platform_profile` (`"low-power"`) first, and falls
/// back to `/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference`
/// (`"power"`) when `platform_profile` is absent or empty.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_linux_power_saver(platform_profile: Option<&str>, epp: Option<&str>) -> bool {
    if let Some(profile) = platform_profile.map(str::trim).filter(|s| !s.is_empty()) {
        return profile == "low-power";
    }
    epp.map(str::trim).is_some_and(|s| s == "power")
}

/// Returns the effective maximum frame-rate cap (`Some(fps)`), or `None` to run
/// at the display's native refresh rate via VSync (`PresentMode::Fifo`).
///
/// - When `battery_saver` is `false`, always returns `None`.
/// - When `battery_saver` is `true`, returns `None` if an actively playing video
///   has a finite nominal frame rate above `30.5` fps; otherwise returns
///   `Some(BATTERY_SAVER_FPS)` (`Some(30.0)`).
pub fn effective_max_fps(battery_saver: bool, playing_video_fps: Option<f32>) -> Option<f32> {
    if !battery_saver {
        return None;
    }
    if playing_video_fps.is_some_and(|fps| fps.is_finite() && fps > HIGH_FPS_VIDEO_THRESHOLD) {
        return None;
    }
    Some(BATTERY_SAVER_FPS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_saver_off_always_uses_display_refresh() {
        assert_eq!(effective_max_fps(false, None), None);
        assert_eq!(effective_max_fps(false, Some(24.0)), None);
        assert_eq!(effective_max_fps(false, Some(30.0)), None);
        assert_eq!(effective_max_fps(false, Some(60.0)), None);
        assert_eq!(effective_max_fps(false, Some(120.0)), None);
    }

    #[test]
    fn battery_saver_on_without_video_caps_to_30_fps() {
        assert_eq!(effective_max_fps(true, None), Some(BATTERY_SAVER_FPS));
    }

    #[test]
    fn battery_saver_on_with_30_or_lower_fps_video_caps_to_30_fps() {
        for fps in [0.0, -1.0, f32::NAN, f32::INFINITY, 23.976, 24.0, 25.0, 29.97, 30.0, 30.5] {
            assert_eq!(
                effective_max_fps(true, Some(fps)),
                Some(BATTERY_SAVER_FPS),
                "expected 30 Hz cap for playing_video_fps={fps}"
            );
        }
    }

    #[test]
    fn battery_saver_on_with_high_fps_video_uses_display_refresh() {
        for fps in [30.6, 48.0, 50.0, 59.94, 60.0, 120.0] {
            assert_eq!(
                effective_max_fps(true, Some(fps)),
                None,
                "expected display refresh rate for playing_video_fps={fps}"
            );
        }
    }

    #[test]
    fn parse_linux_power_saver_prefers_platform_profile_then_epp() {
        assert!(parse_linux_power_saver(Some("low-power\n"), None));
        assert!(parse_linux_power_saver(Some("  low-power  "), Some("performance")));
        assert!(!parse_linux_power_saver(Some("balanced\n"), None));
        assert!(!parse_linux_power_saver(Some("performance\n"), Some("power\n")));

        // Fallback to energy_performance_preference when platform_profile is absent or empty.
        assert!(parse_linux_power_saver(None, Some("power\n")));
        assert!(parse_linux_power_saver(Some("   \n"), Some(" power ")));
        assert!(!parse_linux_power_saver(None, Some("balance_power\n")));
        assert!(!parse_linux_power_saver(None, Some("balance_performance\n")));
        assert!(!parse_linux_power_saver(None, Some("performance\n")));
        assert!(!parse_linux_power_saver(None, None));
    }
}

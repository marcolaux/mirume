//! Cross-platform auto-updater for Mirume:
//!
//! - **macOS**: Sparkle 2 (`Contents/Frameworks/Sparkle.framework` loaded
//!   dynamically via `NSBundle` + `objc2` `SPUStandardUpdaterController`),
//!   matching the Swift app's bundle ID (`wtf.laux.Mirume`), appcast URL, and
//!   EdDSA public key so updates upgrade straight over Swift v0.1.4.
//! - **Windows**: Native HTTPS JSON feed (`latest-windows.json`) over GitHub
//!   Releases, streaming download with SHA-256 + PE header verification, and
//!   silent NSIS installer handoff (`/S /LAUNCH`) for installed builds (or
//!   release-page handoff for portable ZIPs).
//! - **Linux AppImage**: Native HTTPS JSON feed (`latest-linux.json`),
//!   same-directory staged download with SHA-256 + ELF header verification,
//!   `chmod 0755`, atomic `rename(2)` over `$APPIMAGE`, and clean relaunch.
//! - **Linux Flatpak**: Detects `FLATPAK_ID` and reports updates as managed by
//!   Flatpak (`flatpak update wtf.laux.Mirume` from
//!   `https://mirume.miniml.net/flatpak/repo/`), never attempting an in-place
//!   overwrite inside the read-only `/app` sandbox.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_ui::chrome::{UpdateChannelUi, UpdatePhaseUi, UpdateUiState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Production macOS bundle identifier & Flatpak/Linux application ID.
pub const APP_ID: &str = "wtf.laux.Mirume";
/// Alias retained for Swift-channel parity tests.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const SWIFT_BUNDLE_ID: &str = APP_ID;
/// Production Sparkle appcast URL (macOS).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const SPARKLE_FEED_URL: &str = "https://github.com/marcolaux/mirume/releases/latest/download/appcast.xml";
/// Production Sparkle EdDSA public key (macOS).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const SPARKLE_PUBLIC_ED_KEY: &str = "bzTDpZkT98/YeAzK3/HTLWqr3sekC9MTvV7SnuavsAM=";
/// Production Windows update manifest URL (GitHub Releases).
#[allow(dead_code)]
pub const WINDOWS_FEED_URL: &str = "https://github.com/marcolaux/mirume/releases/latest/download/latest-windows.json";
/// Production Linux update manifest URL (GitHub Releases).
#[allow(dead_code)]
pub const LINUX_FEED_URL: &str = "https://github.com/marcolaux/mirume/releases/latest/download/latest-linux.json";
/// GitHub Releases page fallback.
#[allow(dead_code)]
pub const RELEASES_PAGE_URL: &str = "https://github.com/marcolaux/mirume/releases/latest";

/// Compile-time numeric build number exported by `crates/app/build.rs`.
pub const BUILD_NUMBER: &str = env!("MIRUME_BUILD_NUMBER");

/// Callback invoked from background updater threads whenever UI state changes.
pub type WakeFn = Arc<dyn Fn() + Send + Sync + 'static>;

/// Single downloadable release artifact described in `latest-{windows,linux}.json`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAsset {
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

/// Per-platform JSON update feed uploaded to GitHub Releases by CI.
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub build: Option<u64>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub release_notes_url: Option<String>,
    #[serde(default)]
    pub installer: Option<UpdateAsset>,
    #[serde(default)]
    pub portable: Option<UpdateAsset>,
    #[serde(default)]
    pub appimage: Option<UpdateAsset>,
    #[serde(default)]
    pub tarball: Option<UpdateAsset>,
}

/// Snapshot consumed by `mirume-app` and synced into every window's `WindowUi`.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdaterState {
    pub available: bool,
    pub can_check: bool,
    pub auto_checks: bool,
    pub auto_downloads: bool,
    pub version_description: String,
    pub feed_url: Option<String>,
    pub channel: UpdateChannelUi,
    pub phase: UpdatePhaseUi,
    pub preflight_warning: Option<String>,
}

impl Default for UpdaterState {
    fn default() -> Self {
        Self {
            available: false,
            can_check: false,
            auto_checks: true,
            auto_downloads: false,
            version_description: default_version_description(),
            feed_url: None,
            channel: UpdateChannelUi::Disabled,
            phase: UpdatePhaseUi::Idle,
            preflight_warning: None,
        }
    }
}

impl UpdaterState {
    pub fn to_ui_state(&self, dialog_open: bool) -> UpdateUiState {
        UpdateUiState {
            channel: self.channel,
            phase: self.phase.clone(),
            preflight_warning: self.preflight_warning.clone(),
            dialog_open,
        }
    }
}

pub fn default_version_description() -> String {
    let ver = env!("CARGO_PKG_VERSION");
    if BUILD_NUMBER.is_empty() || BUILD_NUMBER == ver {
        format!("Version {ver}")
    } else {
        format!("Version {ver} ({BUILD_NUMBER})")
    }
}

/// Parsed `major.minor.patch` tuple for deterministic version comparisons.
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let core = trimmed.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        Some(Self { major, minor, patch })
    }
}

/// Returns `true` when `candidate` is strictly newer than `current`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn is_newer_version(
    current_ver: &str,
    current_build: u64,
    candidate_ver: &str,
    candidate_build: Option<u64>,
) -> bool {
    let (Some(cur), Some(cand)) = (SemVer::parse(current_ver), SemVer::parse(candidate_ver)) else {
        return false;
    };
    if cand != cur {
        return cand > cur;
    }
    candidate_build.is_some_and(|b| b > current_build)
}

/// Validates a download URL before streaming any update bytes.
/// Allows official HTTPS hosts (`github.com`, GitHub release CDN, `mirume.miniml.net`),
/// plus `http://127.0.0.1` / `http://localhost` ONLY when `allow_local_override` is true.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn validate_download_url(url: &str, allow_local_override: bool) -> Result<(), String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| "Update URL is missing a scheme".to_owned())?;
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority.split('@').next_back().unwrap_or("").split(':').next().unwrap_or("");
    let host_lc = host.to_ascii_lowercase();

    if scheme.eq_ignore_ascii_case("https") {
        let allowed = host_lc == "github.com"
            || host_lc == "mirume.miniml.net"
            || host_lc == "objects.githubusercontent.com"
            || host_lc == "release-assets.githubusercontent.com"
            || host_lc.ends_with(".githubusercontent.com");
        if allowed || allow_local_override {
            return Ok(());
        }
        return Err(format!("Refusing update download from untrusted host '{host}'"));
    }
    if allow_local_override
        && scheme.eq_ignore_ascii_case("http")
        && (host_lc == "127.0.0.1" || host_lc == "localhost")
    {
        return Ok(());
    }
    Err(format!("Refusing non-HTTPS update URL '{url}'"))
}

/// Validates a 64-character hex SHA-256 digest and verifies `actual` matches `expected`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn verify_sha256_hex(expected: &str, actual_bytes: &[u8]) -> Result<(), String> {
    let expected = expected.trim();
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("Update manifest contains an invalid SHA-256 checksum".to_owned());
    }
    let mut actual_hex = String::with_capacity(64);
    for b in actual_bytes {
        use std::fmt::Write;
        let _ = write!(&mut actual_hex, "{b:02x}");
    }
    if actual_hex.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(format!("SHA-256 mismatch (expected {expected}, got {actual_hex})"))
    }
}

/// Computes SHA-256 of a file on disk (used in unit tests & verification helpers).
#[allow(dead_code)]
pub fn sha256_file(path: &Path) -> Result<[u8; 32], String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

/// Classifies the update channel on Linux from environment variables (pure helper for tests).
#[allow(dead_code)]
pub fn detect_linux_channel(flatpak_id: Option<&str>, appimage: Option<&str>) -> (UpdateChannelUi, Option<PathBuf>) {
    if flatpak_id.is_some_and(|v| !v.trim().is_empty()) {
        return (UpdateChannelUi::LinuxFlatpak, None);
    }
    if let Some(path) = appimage.map(str::trim).filter(|v| !v.is_empty()) {
        return (UpdateChannelUi::LinuxAppImage, Some(PathBuf::from(path)));
    }
    (UpdateChannelUi::LinuxManual, None)
}

/// Checks whether a macOS executable path is running from App Translocation or a read-only mount.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn macos_preflight_warning(exe_path: &Path) -> Option<String> {
    let text = exe_path.to_string_lossy();
    if text.contains("/AppTranslocation/") {
        return Some("Move Mirume to /Applications before installing updates.".to_owned());
    }
    if text.starts_with("/Volumes/") && !is_dir_writable(exe_path.parent().unwrap_or(exe_path)) {
        return Some("Mirume is running from a read-only disk image. Copy it to /Applications to update.".to_owned());
    }
    None
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".mirume-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

// ============================================================================
// macOS — Sparkle 2 bridge
// ============================================================================

#[cfg(target_os = "macos")]
mod imp {
    use std::ptr;

    use mirume_ui::chrome::{UpdateChannelUi, UpdatePhaseUi};
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSBundle, NSString, ns_string};

    use super::{
        SPARKLE_FEED_URL, SPARKLE_PUBLIC_ED_KEY, SWIFT_BUNDLE_ID, UpdaterState, WakeFn, macos_preflight_warning,
    };

    pub struct Updater {
        controller: Option<Retained<AnyObject>>,
        started: bool,
        state: UpdaterState,
    }

    impl Updater {
        pub fn new(_auto_check_pref: bool, _wake: WakeFn) -> Self {
            let bundle = NSBundle::mainBundle();
            let info = bundle.infoDictionary();
            let string_key = |key: &NSString| -> Option<String> {
                let dict = info.as_ref()?;
                let val = dict.objectForKey(key)?;
                val.downcast::<NSString>().ok().map(|s| s.to_string())
            };

            let short = string_key(ns_string!("CFBundleShortVersionString"))
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
            let build = string_key(ns_string!("CFBundleVersion"));
            let version_description = match build {
                Some(b) if b != short => format!("Version {short} ({b})"),
                _ => format!("Version {short}"),
            };
            let bundle_id = string_key(ns_string!("CFBundleIdentifier"));
            let feed_override = std::env::var("MIRUME_SPARKLE_FEED_URL").ok().filter(|s| !s.is_empty());
            let feed_url = feed_override.clone().or_else(|| string_key(ns_string!("SUFeedURL")));
            let public_ed_key = string_key(ns_string!("SUPublicEDKey"));
            let preflight_warning = std::env::current_exe().ok().and_then(|p| macos_preflight_warning(&p));

            let mut state = UpdaterState {
                available: false,
                can_check: false,
                auto_checks: true,
                auto_downloads: false,
                version_description,
                feed_url: feed_url.clone(),
                channel: UpdateChannelUi::Disabled,
                phase: UpdatePhaseUi::Idle,
                preflight_warning,
            };

            let sparkle_loaded = load_sparkle_framework(&bundle);
            if !sparkle_loaded || feed_url.is_none() || public_ed_key.is_none() {
                return Self { controller: None, started: false, state };
            }

            let official_channel = bundle_id.as_deref() == Some(SWIFT_BUNDLE_ID)
                && (feed_override.is_some() || feed_url.as_deref() == Some(SPARKLE_FEED_URL))
                && public_ed_key.as_deref() == Some(SPARKLE_PUBLIC_ED_KEY);
            let start_immediately = !cfg!(debug_assertions) && official_channel;
            let controller = create_controller(start_immediately);
            if controller.is_some() {
                state.available = true;
                state.channel = UpdateChannelUi::Sparkle;
            }
            let mut this = Self { controller, started: start_immediately, state };
            this.sync_from_updater();
            this
        }

        pub fn state(&self) -> UpdaterState {
            self.state.clone()
        }

        /// Returns `false` on macOS (Sparkle presents its own native update window).
        pub fn check_for_updates(&mut self, _interactive: bool) -> bool {
            let Some(ref ctrl) = self.controller else { return false };
            // SAFETY: `ctrl` is a valid `SPUStandardUpdaterController` on the main thread.
            unsafe {
                if !self.started {
                    let _: () = msg_send![&**ctrl, startUpdater];
                    self.started = true;
                }
                let _: () = msg_send![&**ctrl, checkForUpdates: ptr::null::<AnyObject>()];
            }
            self.sync_from_updater();
            false
        }

        pub fn set_auto_checks(&mut self, enabled: bool) {
            if let Some(updater) = self.updater_obj() {
                // SAFETY: `updater` is `SPUUpdater`, property `automaticallyChecksForUpdates` takes BOOL.
                unsafe {
                    let _: () = msg_send![&*updater, setAutomaticallyChecksForUpdates: Bool::new(enabled)];
                }
            }
            self.sync_from_updater();
        }

        pub fn start_download(&mut self) {}

        pub fn install_and_relaunch(&mut self) -> Result<bool, String> {
            Ok(false)
        }

        fn updater_obj(&self) -> Option<Retained<AnyObject>> {
            let ctrl = self.controller.as_ref()?;
            // SAFETY: `SPUStandardUpdaterController.updater` returns an `SPUUpdater`.
            unsafe { msg_send![&**ctrl, updater] }
        }

        fn sync_from_updater(&mut self) {
            let Some(updater) = self.updater_obj() else {
                self.state.can_check = false;
                return;
            };
            // SAFETY: reading standard Sparkle 2 `SPUUpdater` BOOL properties.
            unsafe {
                let can_check: Bool = msg_send![&*updater, canCheckForUpdates];
                let auto_checks: Bool = msg_send![&*updater, automaticallyChecksForUpdates];
                let auto_downloads: Bool = msg_send![&*updater, automaticallyDownloadsUpdates];
                self.state.can_check = if self.started { can_check.as_bool() } else { true };
                self.state.auto_checks = auto_checks.as_bool();
                self.state.auto_downloads = auto_downloads.as_bool();
            }
        }
    }

    fn load_sparkle_framework(main_bundle: &NSBundle) -> bool {
        if AnyClass::get(c"SPUStandardUpdaterController").is_some() {
            return true;
        }
        let Some(fw_dir) = main_bundle.privateFrameworksPath() else {
            return false;
        };
        let sparkle_path = NSString::from_str(&format!("{fw_dir}/Sparkle.framework"));
        let Some(fw_bundle) = NSBundle::bundleWithPath(&sparkle_path) else {
            return false;
        };
        // SAFETY: loading an embedded framework from the app's own Frameworks directory.
        let loaded = unsafe { fw_bundle.load() };
        loaded && AnyClass::get(c"SPUStandardUpdaterController").is_some()
    }

    fn create_controller(starting_updater: bool) -> Option<Retained<AnyObject>> {
        let cls = AnyClass::get(c"SPUStandardUpdaterController")?;
        // SAFETY: standard Sparkle 2 `alloc` + `initWithStartingUpdater:...` on main thread.
        unsafe {
            let alloc: *mut AnyObject = msg_send![cls, alloc];
            if alloc.is_null() {
                return None;
            }
            let init: *mut AnyObject = msg_send![
                alloc,
                initWithStartingUpdater: Bool::new(starting_updater),
                updaterDelegate: ptr::null::<AnyObject>(),
                userDriverDelegate: ptr::null::<AnyObject>()
            ];
            Retained::from_raw(init)
        }
    }
}

// ============================================================================
// Windows & Linux — Native HTTPS + SHA-256 updater (NSIS / AppImage / Flatpak)
// ============================================================================

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use mirume_ui::chrome::{UpdateChannelUi, UpdatePhaseUi};
    use sha2::{Digest, Sha256};

    use super::{
        BUILD_NUMBER, LINUX_FEED_URL, RELEASES_PAGE_URL, UpdateAsset, UpdateManifest, UpdaterState, WINDOWS_FEED_URL,
        WakeFn, detect_linux_channel, is_dir_writable, is_newer_version, validate_download_url, verify_sha256_hex,
    };

    #[derive(Clone, Debug)]
    struct PendingUpdate {
        version: String,
        asset: Option<UpdateAsset>,
        staged_path: Option<PathBuf>,
    }

    struct Shared {
        state: UpdaterState,
        pending: Option<PendingUpdate>,
        appimage_path: Option<PathBuf>,
        feed_override: bool,
        in_flight: bool,
    }

    pub struct Updater {
        shared: Arc<Mutex<Shared>>,
        wake: WakeFn,
    }

    impl Updater {
        pub fn new(auto_check_pref: bool, wake: WakeFn) -> Self {
            let feed_override_val = std::env::var("MIRUME_UPDATE_FEED_URL").ok().filter(|s| !s.is_empty());
            let feed_override = feed_override_val.is_some();

            let (channel, appimage_path, feed_url, preflight_warning) = detect_platform_channel(feed_override_val);
            let managed = channel == UpdateChannelUi::LinuxFlatpak;
            let available = !managed;

            let state = UpdaterState {
                available,
                can_check: available,
                auto_checks: if managed { false } else { auto_check_pref },
                auto_downloads: false,
                version_description: super::default_version_description(),
                feed_url,
                channel,
                phase: UpdatePhaseUi::Idle,
                preflight_warning,
            };

            let shared = Arc::new(Mutex::new(Shared {
                state,
                pending: None,
                appimage_path,
                feed_override,
                in_flight: false,
            }));

            let this = Self { shared, wake };
            // Schedule a single silent background check shortly after launch in release builds
            // (or whenever an explicit feed override is configured for testing).
            let should_auto_check = available && auto_check_pref && (!cfg!(debug_assertions) || feed_override);
            if should_auto_check {
                this.spawn_check(false, Duration::from_secs(5));
            }
            this
        }

        pub fn state(&self) -> UpdaterState {
            self.shared
                .lock()
                .map(|g| g.state.clone())
                .unwrap_or_default()
        }

        /// Triggers an asynchronous update check. Returns `true` when the app should open the
        /// in-app Update sheet (always `true` for interactive Windows/Linux checks).
        pub fn check_for_updates(&mut self, interactive: bool) -> bool {
            let managed = self
                .shared
                .lock()
                .map(|g| g.state.channel == UpdateChannelUi::LinuxFlatpak)
                .unwrap_or(false);
            if managed {
                return interactive;
            }
            self.spawn_check(interactive, Duration::ZERO);
            interactive
        }

        pub fn set_auto_checks(&mut self, enabled: bool) {
            if let Ok(mut g) = self.shared.lock()
                && g.state.channel != UpdateChannelUi::LinuxFlatpak
            {
                g.state.auto_checks = enabled;
            }
        }

        pub fn start_download(&mut self) {
            let (channel, asset, version, appimage_path, allow_local) = {
                let Ok(mut g) = self.shared.lock() else { return };
                if g.in_flight {
                    return;
                }
                let Some(pending) = g.pending.clone() else { return };
                let Some(asset) = pending.asset else { return };
                if g.state.preflight_warning.is_some() {
                    g.state.phase = UpdatePhaseUi::Error(
                        g.state.preflight_warning.clone().unwrap_or_default(),
                    );
                    return;
                }
                g.in_flight = true;
                g.state.phase = UpdatePhaseUi::Downloading { version: pending.version.clone(), progress: 0.0 };
                (g.state.channel, asset, pending.version, g.appimage_path.clone(), g.feed_override)
            };
            (self.wake)();

            let shared = Arc::clone(&self.shared);
            let wake = Arc::clone(&self.wake);
            std::thread::spawn(move || {
                let res = download_and_verify(
                    channel,
                    &asset,
                    &version,
                    appimage_path.as_deref(),
                    allow_local,
                    |progress| {
                        if let Ok(mut g) = shared.lock() {
                            g.state.phase = UpdatePhaseUi::Downloading { version: version.clone(), progress };
                        }
                        wake();
                    },
                );
                if let Ok(mut g) = shared.lock() {
                    g.in_flight = false;
                    match res {
                        Ok(staged_path) => {
                            if let Some(p) = g.pending.as_mut() {
                                p.staged_path = Some(staged_path);
                            }
                            g.state.phase = UpdatePhaseUi::ReadyToInstall { version };
                        }
                        Err(err) => {
                            g.state.phase = UpdatePhaseUi::Error(err);
                        }
                    }
                }
                wake();
            });
        }

        /// Applies a verified downloaded update and spawns the new version.
        /// Returns `Ok(true)` when the caller should exit the current process cleanly.
        pub fn install_and_relaunch(&mut self) -> Result<bool, String> {
            let (channel, staged_path, appimage_path) = {
                let g = self.shared.lock().map_err(|_| "updater lock poisoned".to_owned())?;
                let staged = g
                    .pending
                    .as_ref()
                    .and_then(|p| p.staged_path.clone())
                    .ok_or_else(|| "No downloaded update is ready to install".to_owned())?;
                (g.state.channel, staged, g.appimage_path.clone())
            };

            if !staged_path.is_file() {
                return Err("Downloaded update file is no longer present".to_owned());
            }

            let res = match channel {
                UpdateChannelUi::WindowsInstaller => install_windows_nsis(&staged_path),
                UpdateChannelUi::LinuxAppImage => {
                    let target = appimage_path.ok_or_else(|| "APPIMAGE path is missing".to_owned())?;
                    install_linux_appimage(&staged_path, &target)
                }
                _ => Err("Automatic installation is not supported on this channel".to_owned()),
            };

            if let Err(ref err) = res
                && let Ok(mut g) = self.shared.lock()
            {
                g.state.phase = UpdatePhaseUi::Error(err.clone());
            }
            res
        }

        fn spawn_check(&self, interactive: bool, delay: Duration) {
            let (feed_url, channel, allow_local) = {
                let Ok(mut g) = self.shared.lock() else { return };
                if g.in_flight {
                    return;
                }
                let Some(url) = g.state.feed_url.clone() else { return };
                g.in_flight = true;
                if interactive {
                    g.state.phase = UpdatePhaseUi::Checking;
                }
                (url, g.state.channel, g.feed_override)
            };
            if interactive {
                (self.wake)();
            }

            let shared = Arc::clone(&self.shared);
            let wake = Arc::clone(&self.wake);
            std::thread::spawn(move || {
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                let outcome = fetch_manifest(&feed_url, allow_local);
                if let Ok(mut g) = shared.lock() {
                    g.in_flight = false;
                    match outcome {
                        Ok(manifest) => {
                            let cur_ver = env!("CARGO_PKG_VERSION");
                            let cur_build = BUILD_NUMBER.parse::<u64>().unwrap_or(0);
                            if is_newer_version(cur_ver, cur_build, &manifest.version, manifest.build) {
                                let (asset, can_self_install) = select_asset_for_channel(channel, &manifest);
                                let release_notes_url = manifest
                                    .release_notes_url
                                    .clone()
                                    .or_else(|| {
                                        manifest
                                            .tag
                                            .as_ref()
                                            .map(|t| format!("https://github.com/marcolaux/mirume/releases/tag/{t}"))
                                    })
                                    .or_else(|| Some(RELEASES_PAGE_URL.to_owned()));
                                g.pending = Some(PendingUpdate {
                                    version: manifest.version.clone(),
                                    asset,
                                    staged_path: None,
                                });
                                g.state.phase = UpdatePhaseUi::Available {
                                    version: manifest.version,
                                    release_notes_url,
                                    can_self_install,
                                };
                            } else if interactive {
                                g.state.phase = UpdatePhaseUi::UpToDate;
                            }
                        }
                        Err(err) => {
                            if interactive {
                                g.state.phase = UpdatePhaseUi::Error(err);
                            }
                        }
                    }
                }
                wake();
            });
        }
    }

    fn detect_platform_channel(
        feed_override: Option<String>,
    ) -> (UpdateChannelUi, Option<PathBuf>, Option<String>, Option<String>) {
        #[cfg(target_os = "windows")]
        {
            let installed = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("uninstall.exe").is_file()))
                .unwrap_or(false);
            let channel = if installed {
                UpdateChannelUi::WindowsInstaller
            } else {
                UpdateChannelUi::WindowsPortable
            };
            let feed = feed_override.unwrap_or_else(|| WINDOWS_FEED_URL.to_owned());
            (channel, None, Some(feed), None)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let flatpak_id = std::env::var("FLATPAK_ID").ok();
            let appimage = std::env::var("APPIMAGE").ok();
            let (channel, appimage_path) = detect_linux_channel(flatpak_id.as_deref(), appimage.as_deref());
            if channel == UpdateChannelUi::LinuxFlatpak {
                return (channel, None, None, None);
            }
            let preflight = appimage_path.as_deref().and_then(|p| {
                let parent = p.parent()?;
                if is_dir_writable(parent) {
                    None
                } else {
                    Some(format!(
                        "AppImage directory '{}' is not writable; move the AppImage to a writable folder to auto-update.",
                        parent.display()
                    ))
                }
            });
            let feed = feed_override.unwrap_or_else(|| LINUX_FEED_URL.to_owned());
            (channel, appimage_path, Some(feed), preflight)
        }
    }

    fn select_asset_for_channel(
        channel: UpdateChannelUi,
        manifest: &UpdateManifest,
    ) -> (Option<UpdateAsset>, bool) {
        match channel {
            UpdateChannelUi::WindowsInstaller => {
                let a = manifest.installer.clone();
                let ok = a.is_some();
                (a, ok)
            }
            UpdateChannelUi::LinuxAppImage => {
                let a = manifest.appimage.clone();
                let ok = a.is_some();
                (a, ok)
            }
            UpdateChannelUi::WindowsPortable | UpdateChannelUi::LinuxManual => (None, false),
            _ => (None, false),
        }
    }

    fn fetch_manifest(url: &str, allow_local: bool) -> Result<UpdateManifest, String> {
        validate_download_url(url, allow_local)?;
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(Duration::from_secs(20)))
            .build()
            .new_agent();
        let mut resp = agent
            .get(url)
            .header("User-Agent", &format!("Mirume/{}", env!("CARGO_PKG_VERSION")))
            .call()
            .map_err(|e| format!("Could not check for updates: {e}"))?;
        let body = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("Could not read update feed: {e}"))?;
        serde_json::from_str::<UpdateManifest>(&body).map_err(|e| format!("Invalid update feed: {e}"))
    }

    fn download_and_verify(
        channel: UpdateChannelUi,
        asset: &UpdateAsset,
        version: &str,
        appimage_path: Option<&Path>,
        allow_local: bool,
        mut on_progress: impl FnMut(f32),
    ) -> Result<PathBuf, String> {
        validate_download_url(&asset.url, allow_local)?;

        let (part_path, final_path) = match channel {
            UpdateChannelUi::WindowsInstaller => {
                let dir = update_staging_dir()?;
                std::fs::create_dir_all(&dir).map_err(|e| format!("create update dir: {e}"))?;
                let final_p = dir.join(format!("Mirume-{version}-windows-x64-setup.exe"));
                let part_p = dir.join(format!("Mirume-{version}-windows-x64-setup.exe.part"));
                (part_p, final_p)
            }
            UpdateChannelUi::LinuxAppImage => {
                let target = appimage_path.ok_or_else(|| "APPIMAGE path is missing".to_owned())?;
                let dir = target
                    .parent()
                    .ok_or_else(|| "Invalid APPIMAGE parent directory".to_owned())?;
                let pid = std::process::id();
                let part_p = dir.join(format!(".Mirume-{version}.AppImage.part.{pid}"));
                let final_p = dir.join(format!(".Mirume-{version}.AppImage.ready.{pid}"));
                (part_p, final_p)
            }
            _ => return Err("Channel does not support direct downloads".to_owned()),
        };

        let _ = std::fs::remove_file(&part_path);
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_body(Some(Duration::from_secs(600)))
            .build()
            .new_agent();
        let resp = agent
            .get(&asset.url)
            .header("User-Agent", &format!("Mirume/{}", env!("CARGO_PKG_VERSION")))
            .call()
            .map_err(|e| format!("Download failed: {e}"))?;

        let content_len = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0)
            .or_else(|| (asset.size > 0).then_some(asset.size));

        let mut reader = resp.into_body().into_reader();
        let mut file =
            std::fs::File::create(&part_path).map_err(|e| format!("create {}: {e}", part_path.display()))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut total: u64 = 0;
        let mut magic = [0u8; 4];
        let mut magic_len = 0usize;
        let mut last_pct: i32 = -1;

        let result: Result<(), String> = (|| {
            loop {
                let n = reader.read(&mut buf).map_err(|e| format!("download read error: {e}"))?;
                if n == 0 {
                    break;
                }
                if magic_len < 4 {
                    let take = (4 - magic_len).min(n);
                    magic[magic_len..magic_len + take].copy_from_slice(&buf[..take]);
                    magic_len += take;
                }
                file.write_all(&buf[..n]).map_err(|e| format!("write error: {e}"))?;
                hasher.update(&buf[..n]);
                total += n as u64;
                if let Some(expected_len) = content_len {
                    let frac = (total as f32 / expected_len as f32).clamp(0.0, 0.99);
                    let pct = (frac * 100.0) as i32;
                    if pct != last_pct {
                        last_pct = pct;
                        on_progress(frac);
                    }
                }
            }
            file.flush().map_err(|e| format!("flush error: {e}"))?;
            drop(file);

            if asset.size > 0 && total != asset.size {
                return Err(format!("Downloaded size mismatch (expected {} bytes, got {total})", asset.size));
            }
            let digest = hasher.finalize();
            verify_sha256_hex(&asset.sha256, &digest)?;

            // Verify binary magic bytes before staging as executable.
            match channel {
                UpdateChannelUi::WindowsInstaller => {
                    if magic_len < 2 || &magic[..2] != b"MZ" {
                        return Err("Downloaded installer is not a valid Windows executable".to_owned());
                    }
                }
                UpdateChannelUi::LinuxAppImage => {
                    if magic_len < 4 || &magic[..4] != b"\x7fELF" {
                        return Err("Downloaded AppImage is not a valid ELF binary".to_owned());
                    }
                }
                _ => {}
            }

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&part_path, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| format!("chmod failed: {e}"))?;
            }

            std::fs::rename(&part_path, &final_path).map_err(|e| format!("stage rename failed: {e}"))?;
            on_progress(1.0);
            Ok(())
        })();

        if let Err(err) = result {
            let _ = std::fs::remove_file(&part_path);
            let _ = std::fs::remove_file(&final_path);
            return Err(err);
        }
        Ok(final_path)
    }

    fn update_staging_dir() -> Result<PathBuf, String> {
        #[cfg(target_os = "windows")]
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            return Ok(PathBuf::from(base).join("Mirume").join("updates"));
        }
        Ok(std::env::temp_dir().join("mirume-updates"))
    }

    #[cfg(target_os = "windows")]
    fn install_windows_nsis(installer_path: &Path) -> Result<bool, String> {
        Command::new(installer_path)
            .args(["/S", "/LAUNCH"])
            .spawn()
            .map_err(|e| format!("Failed to start installer: {e}"))?;
        Ok(true)
    }

    #[cfg(not(target_os = "windows"))]
    fn install_windows_nsis(_installer_path: &Path) -> Result<bool, String> {
        Err("Windows installer is only available on Windows".to_owned())
    }

    #[cfg(unix)]
    fn install_linux_appimage(staged_path: &Path, target_appimage: &Path) -> Result<bool, String> {
        // Atomic same-filesystem swap: POSIX rename(2) replaces the directory entry
        // safely even while the currently executing AppImage is mounted.
        std::fs::rename(staged_path, target_appimage)
            .map_err(|e| format!("Failed to replace AppImage '{}': {e}", target_appimage.display()))?;

        // Launch the updated AppImage cleanly without inheriting the old AppImage's mount env.
        let mut cmd = Command::new(target_appimage);
        cmd.env_remove("APPIMAGE")
            .env_remove("APPDIR")
            .env_remove("OWD")
            .env_remove("ARGV0");
        cmd.spawn()
            .map_err(|e| format!("Updated AppImage written, but relaunch failed: {e}"))?;
        Ok(true)
    }

    #[cfg(not(unix))]
    fn install_linux_appimage(_staged_path: &Path, _target_appimage: &Path) -> Result<bool, String> {
        Err("AppImage self-update is only available on Linux".to_owned())
    }
}

pub use imp::Updater;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_swift_release_channel() {
        assert_eq!(SWIFT_BUNDLE_ID, "wtf.laux.Mirume");
        assert_eq!(
            SPARKLE_FEED_URL,
            "https://github.com/marcolaux/mirume/releases/latest/download/appcast.xml"
        );
        assert_eq!(SPARKLE_PUBLIC_ED_KEY, "bzTDpZkT98/YeAzK3/HTLWqr3sekC9MTvV7SnuavsAM=");
        let updater = Updater::new(true, Arc::new(|| {}));
        assert!(!updater.state().version_description.is_empty());
    }

    #[test]
    fn semver_and_build_comparison() {
        assert!(is_newer_version("0.2.0", 10, "0.2.1", Some(11)));
        assert!(is_newer_version("0.2.0", 10, "v0.3.0", None));
        assert!(is_newer_version("0.2.0", 10, "0.2.0", Some(11)));
        assert!(!is_newer_version("0.2.0", 10, "0.2.0", Some(10)));
        assert!(!is_newer_version("0.2.0", 10, "0.1.9", Some(99)));
    }

    #[test]
    fn download_url_security_policy() {
        assert!(validate_download_url(
            "https://github.com/marcolaux/mirume/releases/download/v0.2.1/Mirume.exe",
            false
        )
        .is_ok());
        assert!(validate_download_url("https://objects.githubusercontent.com/abc", false).is_ok());
        assert!(validate_download_url("https://mirume.miniml.net/latest.json", false).is_ok());
        assert!(validate_download_url("http://github.com/marcolaux/mirume/foo", false).is_err());
        assert!(validate_download_url("https://evil.example.com/Mirume.exe", false).is_err());
        assert!(validate_download_url("http://127.0.0.1:8080/latest.json", false).is_err());
        assert!(validate_download_url("http://127.0.0.1:8080/latest.json", true).is_ok());
    }

    #[test]
    fn sha256_verification_round_trip() {
        let digest = Sha256::digest(b"mirume-update-test");
        let hex = "3573790665107381845661483034729268436947119069630381373380473149";
        // Compute exact expected hex dynamically via formatter to test matching & mismatch.
        let mut expected = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write;
            let _ = write!(&mut expected, "{b:02x}");
        }
        assert!(verify_sha256_hex(&expected, &digest).is_ok());
        assert!(verify_sha256_hex(&expected.to_ascii_uppercase(), &digest).is_ok());
        assert!(verify_sha256_hex(hex, &digest).is_err());
        assert!(verify_sha256_hex("too-short", &digest).is_err());
    }

    #[test]
    fn linux_channel_detection_respects_flatpak_and_appimage() {
        assert_eq!(
            detect_linux_channel(Some("wtf.laux.Mirume"), Some("/tmp/Mirume.AppImage")),
            (UpdateChannelUi::LinuxFlatpak, None)
        );
        assert_eq!(
            detect_linux_channel(None, Some("/home/user/Mirume.AppImage")),
            (UpdateChannelUi::LinuxAppImage, Some(PathBuf::from("/home/user/Mirume.AppImage")))
        );
        assert_eq!(detect_linux_channel(None, None), (UpdateChannelUi::LinuxManual, None));
    }

    #[test]
    fn manifest_json_round_trip() {
        let json = r#"{
            "version": "0.2.1",
            "build": 11,
            "tag": "v0.2.1",
            "release_notes_url": "https://github.com/marcolaux/mirume/releases/tag/v0.2.1",
            "appimage": {
                "url": "https://github.com/marcolaux/mirume/releases/download/v0.2.1/Mirume-0.2.1-linux-x86_64.AppImage",
                "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                "size": 42000000
            }
        }"#;
        let m: UpdateManifest = serde_json::from_str(json).expect("valid manifest");
        assert_eq!(m.version, "0.2.1");
        assert_eq!(m.build, Some(11));
        assert!(m.appimage.is_some());
        assert!(m.installer.is_none());
    }
}

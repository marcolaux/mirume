//! Sparkle 2 update channel bridge over the Swift app (`wtf.laux.Mirume`).
//!
//! On macOS, loads `Contents/Frameworks/Sparkle.framework` dynamically at
//! runtime via Cocoa's `NSBundle` and interacts with
//! `SPUStandardUpdaterController` through `objc2` message dispatch (zero
//! link-time dependency so dev/CI/preview builds without Sparkle compile and
//! run cleanly). Matches Swift's `UpdateController.swift`:
//! - Release channel bundle (`wtf.laux.Mirume` with `SUFeedURL`) starts
//!   Sparkle automatically on launch.
//! - Debug / preview bundles defer `startUpdater()` until the user triggers
//!   `Mirume ▸ Check for Updates…`.

/// Production macOS bundle identifier shared with the Swift app.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const SWIFT_BUNDLE_ID: &str = "wtf.laux.Mirume";
/// Production Sparkle appcast URL shared with the Swift app.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const SPARKLE_FEED_URL: &str = "https://github.com/marcolaux/mirume/releases/latest/download/appcast.xml";
/// Production Sparkle EdDSA public key shared with the Swift app.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const SPARKLE_PUBLIC_ED_KEY: &str = "bzTDpZkT98/YeAzK3/HTLWqr3sekC9MTvV7SnuavsAM=";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdaterState {
    pub available: bool,
    pub can_check: bool,
    pub auto_checks: bool,
    pub auto_downloads: bool,
    pub version_description: String,
    pub feed_url: Option<String>,
}

impl Default for UpdaterState {
    fn default() -> Self {
        Self {
            available: false,
            can_check: false,
            auto_checks: true,
            auto_downloads: false,
            version_description: format!("Version {}", env!("CARGO_PKG_VERSION")),
            feed_url: None,
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ptr;

    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSBundle, NSString, ns_string};

    use super::{SPARKLE_FEED_URL, SPARKLE_PUBLIC_ED_KEY, SWIFT_BUNDLE_ID, UpdaterState};

    pub struct Updater {
        controller: Option<Retained<AnyObject>>,
        started: bool,
        state: UpdaterState,
    }

    impl Updater {
        pub fn new() -> Self {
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
            let feed_url = string_key(ns_string!("SUFeedURL"));
            let public_ed_key = string_key(ns_string!("SUPublicEDKey"));

            let mut state = UpdaterState {
                available: false,
                can_check: false,
                auto_checks: true,
                auto_downloads: false,
                version_description,
                feed_url: feed_url.clone(),
            };

            // Only attempt to load Sparkle.framework if bundled in Contents/Frameworks
            // and both feed URL and EdDSA signing key are configured in Info.plist.
            let sparkle_loaded = load_sparkle_framework(&bundle);
            if !sparkle_loaded || feed_url.is_none() || public_ed_key.is_none() {
                return Self { controller: None, started: false, state };
            }

            let official_channel = bundle_id.as_deref() == Some(SWIFT_BUNDLE_ID)
                && feed_url.as_deref() == Some(SPARKLE_FEED_URL)
                && public_ed_key.as_deref() == Some(SPARKLE_PUBLIC_ED_KEY);
            let start_immediately = !cfg!(debug_assertions) && official_channel;
            let controller = create_controller(start_immediately);
            if controller.is_some() {
                state.available = true;
            }
            let mut this = Self { controller, started: start_immediately, state };
            this.sync_from_updater();
            this
        }

        pub fn state(&self) -> &UpdaterState {
            &self.state
        }

        pub fn check_for_updates(&mut self) {
            let Some(ref ctrl) = self.controller else { return };
            // SAFETY: `ctrl` is a valid `SPUStandardUpdaterController` instance on the main thread.
            unsafe {
                if !self.started {
                    let _: () = msg_send![&**ctrl, startUpdater];
                    self.started = true;
                }
                let _: () = msg_send![&**ctrl, checkForUpdates: ptr::null::<AnyObject>()];
            }
            self.sync_from_updater();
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

        fn updater_obj(&self) -> Option<Retained<AnyObject>> {
            let ctrl = self.controller.as_ref()?;
            // SAFETY: `SPUStandardUpdaterController.updater` returns a retained/autoreleased `SPUUpdater`.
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
        // SAFETY: standard Sparkle 2 `alloc` + `initWithStartingUpdater:...` on main thread
        // returns an owned (+1 retained) pointer or NULL.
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

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::UpdaterState;

    pub struct Updater {
        state: UpdaterState,
    }

    impl Updater {
        pub fn new() -> Self {
            Self { state: UpdaterState::default() }
        }

        pub fn state(&self) -> &UpdaterState {
            &self.state
        }

        pub fn check_for_updates(&mut self) {}

        pub fn set_auto_checks(&mut self, enabled: bool) {
            self.state.auto_checks = enabled;
        }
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
        let updater = Updater::new();
        assert!(!updater.state().version_description.is_empty());
    }
}

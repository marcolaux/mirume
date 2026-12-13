//! Which volume a path lives on, and whether it is local.
//!
//! The scheduler keeps one queue per volume and sizes it by this answer, and
//! the library refuses to live on a network volume. When in doubt the answer
//! is "network": being wrong that way costs some throughput, being wrong the
//! other way floods a NAS (the Swift `VolumeProbe` rule).

use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    /// The volume UUID where the volume has one (uppercase, as the Swift
    /// library stores it), otherwise `mount:<mount point>`. Network shares
    /// usually have none, so their id lives as long as the mount.
    pub id: String,
    pub mount_point: PathBuf,
    pub is_local: bool,
    /// The file system type (`apfs`, `smbfs`, `nfs`, `ext4`…), for reports.
    pub fs_type: String,
}

impl Volume {
    /// How many reads to keep in flight. A NAS is latency bound, so it gets
    /// more than its share of threads; a local disk gets the cores.
    pub fn read_budget(&self) -> usize {
        if self.is_local { std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 16) } else { 16 }
    }
}

#[cfg(target_os = "macos")]
const NETWORK_TYPES: &[&str] = &["smbfs", "nfs", "nfs4", "afpfs", "webdav", "cifs", "smb3", "ftp", "fuse.sshfs", "9p"];

#[cfg(target_os = "macos")]
fn is_network_type(fs_type: &str) -> bool {
    NETWORK_TYPES.contains(&fs_type)
}

#[cfg(target_os = "macos")]
pub fn probe(path: &Path) -> io::Result<Volume> {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: statfs is plain old data; zeroed is a valid value.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: a valid path and a valid out pointer.
    if unsafe { libc::statfs(c_path.as_ptr(), &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel NUL-terminates both fixed-size fields.
    let mount = unsafe { CStr::from_ptr(st.f_mntonname.as_ptr()) };
    // SAFETY: as above.
    let fs_type = unsafe { CStr::from_ptr(st.f_fstypename.as_ptr()) }.to_string_lossy().into_owned();
    let mount_point = PathBuf::from(std::ffi::OsStr::from_bytes(mount.to_bytes()));
    let is_local = st.f_flags & libc::MNT_LOCAL as u32 != 0 && !is_network_type(&fs_type);
    let id = volume_uuid(mount).unwrap_or_else(|| format!("mount:{}", mount_point.display()));
    Ok(Volume { id, mount_point, is_local, fs_type })
}

#[cfg(target_os = "macos")]
fn volume_uuid(mount: &std::ffi::CStr) -> Option<String> {
    const ATTR_VOL_INFO: u32 = 0x8000_0000;
    let mut list = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: ATTR_VOL_INFO | libc::ATTR_VOL_UUID,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut buf = [0u8; 4 + 16];
    // SAFETY: a valid path, attribute list and buffer for the call.
    let r = unsafe {
        libc::getattrlist(
            mount.as_ptr(),
            (&raw mut list).cast::<libc::c_void>(),
            buf.as_mut_ptr().cast::<libc::c_void>(),
            buf.len(),
            0,
        )
    };
    if r != 0 {
        return None;
    }
    let u = &buf[4..20];
    if u.iter().all(|&b| b == 0) {
        return None;
    }
    let hex = |r: std::ops::Range<usize>| u[r].iter().map(|b| format!("{b:02X}")).collect::<String>();
    Some(format!("{}-{}-{}-{}-{}", hex(0..4), hex(4..6), hex(6..8), hex(8..10), hex(10..16)))
}

#[cfg(target_os = "linux")]
pub fn probe(path: &Path) -> io::Result<Volume> {
    // M5 reads /proc/self/mountinfo for the mount point and type; until then
    // the device number names the volume and the type is unknown, so it
    // counts as network (the safe side).
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    Ok(Volume { id: format!("dev:{}", meta.dev()), mount_point: PathBuf::from("/"), is_local: false, fs_type: String::new() })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn probe(path: &Path) -> io::Result<Volume> {
    // M5: GetVolumeInformationW and GetDriveTypeW. Until then: network.
    let root = path.ancestors().last().unwrap_or(path).to_path_buf();
    Ok(Volume { id: format!("mount:{}", root.display()), mount_point: root, is_local: false, fs_type: String::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_the_temp_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let v = probe(dir.path()).expect("probe");
        assert!(!v.id.is_empty());
        #[cfg(target_os = "macos")]
        assert!(v.is_local, "{v:?}");
    }

    #[test]
    fn registry_refreshes_and_tracks_volumes() {
        let mut reg = VolumeRegistry::new();
        reg.refresh();
        #[cfg(target_os = "macos")]
        assert!(!reg.volumes().is_empty(), "at least boot volume should be mounted");
        // Refusing to eject root `/` is enforced on every platform.
        assert!(eject_volume(Path::new("/")).is_err());
    }
}

/// Enriched snapshot of a mounted volume, including removable/ejectable flags
/// used for camera-card detection (`CameraCard`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeEntry {
    pub volume: Volume,
    pub name: String,
    pub is_removable: bool,
    pub is_ejectable: bool,
}

impl VolumeEntry {
    /// Local + (removable or ejectable): covers card readers and USB cameras
    /// while excluding the boot disk and network shares.
    pub fn can_be_camera_card(&self) -> bool {
        self.volume.is_local && (self.is_removable || self.is_ejectable)
    }
}

/// Live registry of currently mounted volumes keyed by `Volume::id`.
#[derive(Clone, Debug, Default)]
pub struct VolumeRegistry {
    by_id: std::collections::HashMap<String, VolumeEntry>,
}

impl VolumeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Re-enumerates mounted volumes from the OS and returns the updated list.
    pub fn refresh(&mut self) -> Vec<VolumeEntry> {
        let entries = mounted_volumes();
        self.by_id.clear();
        for e in &entries {
            self.by_id.insert(e.volume.id.clone(), e.clone());
        }
        entries
    }

    pub fn get(&self, id: &str) -> Option<&VolumeEntry> {
        self.by_id.get(id)
    }

    pub fn is_mounted(&self, id: &str) -> bool {
        self.by_id.contains_key(id)
    }

    pub fn volumes(&self) -> Vec<VolumeEntry> {
        self.by_id.values().cloned().collect()
    }

    pub fn removable_local_volumes(&self) -> Vec<VolumeEntry> {
        self.by_id.values().filter(|v| v.can_be_camera_card()).cloned().collect()
    }
}

/// Enumerates every non-hidden mounted volume.
#[cfg(target_os = "macos")]
pub fn mounted_volumes() -> Vec<VolumeEntry> {
    use objc2::msg_send;
    use objc2_foundation::{
        NSArray, NSFileManager, NSString, NSURLVolumeIsEjectableKey, NSURLVolumeIsRemovableKey, NSURLVolumeNameKey,
        NSVolumeEnumerationOptions,
    };

    let fm = NSFileManager::defaultManager();
    // SAFETY: Apple-provided static extern NSString keys.
    let keys = unsafe {
        NSArray::from_slice(&[NSURLVolumeIsRemovableKey, NSURLVolumeIsEjectableKey, NSURLVolumeNameKey])
    };
    let Some(urls) =
        fm.mountedVolumeURLsIncludingResourceValuesForKeys_options(Some(&keys), NSVolumeEnumerationOptions::SkipHiddenVolumes)
    else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(urls.count());
    for i in 0..urls.count() {
        let url = urls.objectAtIndex(i);
        let Some(ns_path) = url.path() else { continue };
        let mount_path = PathBuf::from(ns_path.to_string());
        let Ok(vol) = probe(&mount_path) else { continue };

        let mut is_removable = false;
        let mut is_ejectable = false;
        let mut name = mount_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| mount_path.display().to_string());

        if let Ok(dict) = url.resourceValuesForKeys_error(&keys) {
            // SAFETY: Apple-provided static keys; NSNumber responds to `boolValue`.
            unsafe {
                if let Some(obj) = dict.objectForKey(NSURLVolumeIsRemovableKey) {
                    let b: bool = msg_send![&obj, boolValue];
                    is_removable = b;
                }
                if let Some(obj) = dict.objectForKey(NSURLVolumeIsEjectableKey) {
                    let b: bool = msg_send![&obj, boolValue];
                    is_ejectable = b;
                }
                if let Some(obj) = dict.objectForKey(NSURLVolumeNameKey)
                    && let Some(s) = obj.downcast_ref::<NSString>()
                {
                    let v = s.to_string();
                    if !v.is_empty() {
                        name = v;
                    }
                }
            }
        }
        out.push(VolumeEntry { volume: vol, name, is_removable, is_ejectable });
    }
    out
}

#[cfg(not(target_os = "macos"))]
pub fn mounted_volumes() -> Vec<VolumeEntry> {
    Vec::new()
}

/// Mount / unmount notification emitted by [`VolumeWatcher`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VolumeEvent {
    Mounted(PathBuf),
    Unmounted(PathBuf),
}

/// Watches OS volume mount and unmount events (`NSWorkspaceDidMountNotification`
/// and `NSWorkspaceDidUnmountNotification` on macOS).
pub struct VolumeWatcher {
    rx: std::sync::mpsc::Receiver<VolumeEvent>,
    #[cfg(target_os = "macos")]
    _observers: Vec<MacObserverToken>,
}

#[cfg(target_os = "macos")]
struct MacObserverToken {
    token: objc2::rc::Retained<objc2::runtime::AnyObject>,
}

#[cfg(target_os = "macos")]
impl Drop for MacObserverToken {
    fn drop(&mut self) {
        use objc2::msg_send;
        use objc2_app_kit::NSWorkspace;
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: `token` was returned by `addObserverForName:object:queue:usingBlock:` on `center`.
        unsafe {
            let _: () = msg_send![&center, removeObserver: &*self.token];
        }
    }
}

impl VolumeWatcher {
    /// Starts observing volume mount/unmount notifications.
    #[cfg(target_os = "macos")]
    pub fn start() -> Self {
        use std::ptr::{self, NonNull};
        use std::sync::mpsc;

        use block2::RcBlock;
        use objc2::msg_send;
        use objc2::rc::Retained;
        use objc2::runtime::AnyObject;
        use objc2_app_kit::{
            NSWorkspace, NSWorkspaceDidMountNotification, NSWorkspaceDidUnmountNotification, NSWorkspaceVolumeURLKey,
        };
        use objc2_foundation::{NSNotification, NSURL};

        let (tx, rx) = mpsc::channel();
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let mut observers = Vec::with_capacity(2);

        let register = |notif_name: &'static objc2_foundation::NSNotificationName,
                        is_mount: bool,
                        tx: mpsc::Sender<VolumeEvent>|
         -> MacObserverToken {
            let block = RcBlock::new(move |notif: NonNull<NSNotification>| {
                // SAFETY: `notif` is a valid NSNotification passed by NSNotificationCenter.
                let n = unsafe { notif.as_ref() };
                if let Some(info) = n.userInfo() {
                    // SAFETY: NSWorkspaceVolumeURLKey is an Apple static key.
                    let key: &AnyObject = unsafe {
                        let k: &objc2_foundation::NSString = NSWorkspaceVolumeURLKey;
                        &*(k as *const objc2_foundation::NSString).cast::<AnyObject>()
                    };
                    if let Some(val) = info.objectForKey(key)
                        && let Some(url) = val.downcast_ref::<NSURL>()
                        && let Some(p) = url.path()
                    {
                        let path = PathBuf::from(p.to_string());
                        let ev = if is_mount { VolumeEvent::Mounted(path) } else { VolumeEvent::Unmounted(path) };
                        let _ = tx.send(ev);
                    }
                }
            });
            // SAFETY: standard NSNotificationCenter block observer registration with nil object and nil queue.
            let token: Retained<AnyObject> = unsafe {
                msg_send![
                    &center,
                    addObserverForName: notif_name,
                    object: ptr::null::<AnyObject>(),
                    queue: ptr::null::<AnyObject>(),
                    usingBlock: &*block
                ]
            };
            MacObserverToken { token }
        };

        // SAFETY: Apple-provided static notification names.
        unsafe {
            observers.push(register(NSWorkspaceDidMountNotification, true, tx.clone()));
            observers.push(register(NSWorkspaceDidUnmountNotification, false, tx));
        }
        Self { rx, _observers: observers }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn start() -> Self {
        let (_tx, rx) = std::sync::mpsc::channel();
        Self { rx }
    }

    /// Non-blocking drain of pending volume events.
    pub fn poll_events(&self) -> Vec<VolumeEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn receiver(&self) -> &std::sync::mpsc::Receiver<VolumeEvent> {
        &self.rx
    }
}

/// Unmounts / ejects a mounted camera card or removable volume.
/// Refuses the root filesystem `/`.
#[cfg(target_os = "macos")]
pub fn eject_volume(mount_point: &Path) -> io::Result<()> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};

    if mount_point == Path::new("/") {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused: cannot eject root volume /"));
    }
    let path_str = mount_point
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "mount point is not valid UTF-8"))?;
    let ns_path = NSString::from_str(path_str);
    let url = NSURL::fileURLWithPath(&ns_path);
    NSWorkspace::sharedWorkspace().unmountAndEjectDeviceAtURL_error(&url).map_err(|err| {
        io::Error::other(format!("unmountAndEjectDeviceAtURL failed: {}", err.localizedDescription()))
    })
}

#[cfg(not(target_os = "macos"))]
pub fn eject_volume(mount_point: &Path) -> io::Result<()> {
    if mount_point == Path::new("/") {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused: cannot eject root volume /"));
    }
    Err(io::Error::new(io::ErrorKind::Unsupported, "volume ejection is not implemented on this platform"))
}

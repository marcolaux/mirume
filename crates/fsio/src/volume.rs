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

#[cfg(any(target_os = "macos", target_os = "linux", test))]
const NETWORK_TYPES: &[&str] = &[
    "smbfs",
    "nfs",
    "nfs4",
    "afpfs",
    "webdav",
    "davfs",
    "cifs",
    "smb3",
    "ftp",
    "fuse.sshfs",
    "fuse.rclone",
    "9p",
    "ncpfs",
    "lustre",
    "glusterfs",
];

#[cfg(any(target_os = "macos", target_os = "linux", test))]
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

// ---- Linux `/proc/self/mountinfo` parser (shared with unit tests on all platforms) ----

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct MountInfoRow {
    major: u32,
    minor: u32,
    mount_point: PathBuf,
    fs_type: String,
    source: String,
}

#[cfg(any(target_os = "linux", test))]
const LINUX_PSEUDO_FS_TYPES: &[&str] = &[
    "autofs",
    "binfmt_misc",
    "bpf",
    "cgroup",
    "cgroup2",
    "configfs",
    "debugfs",
    "devpts",
    "devtmpfs",
    "efivarfs",
    "fuse.gvfsd-fuse",
    "fuse.portal",
    "fusectl",
    "hugetlbfs",
    "mqueue",
    "nsfs",
    "overlay",
    "proc",
    "pstore",
    "ramfs",
    "rpc_pipefs",
    "securityfs",
    "squashfs",
    "sysfs",
    "tmpfs",
    "tracefs",
];

#[cfg(any(target_os = "linux", test))]
fn unescape_mountinfo_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let oct = &bytes[i + 1..i + 4];
            if oct.iter().all(|b| (b'0'..=b'7').contains(b)) {
                let val = ((oct[0] - b'0') << 6) | ((oct[1] - b'0') << 3) | (oct[2] - b'0');
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(any(target_os = "linux", test))]
fn parse_mountinfo(contents: &str) -> Vec<MountInfoRow> {
    let mut rows = Vec::new();
    for line in contents.lines() {
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let lfields: Vec<&str> = left.split_whitespace().collect();
        let rfields: Vec<&str> = right.split_whitespace().collect();
        if lfields.len() < 5 || rfields.len() < 2 {
            continue;
        }
        let (major, minor) = match lfields[2].split_once(':') {
            Some((maj, min)) => (maj.parse::<u32>().unwrap_or(0), min.parse::<u32>().unwrap_or(0)),
            None => (0, 0),
        };
        let mount_point = PathBuf::from(unescape_mountinfo_field(lfields[4]));
        let fs_type = unescape_mountinfo_field(rfields[0]);
        let source = unescape_mountinfo_field(rfields[1]);
        rows.push(MountInfoRow { major, minor, mount_point, fs_type, source });
    }
    rows
}

#[cfg(any(target_os = "linux", test))]
fn diff_mount_paths(
    prev: &std::collections::HashSet<PathBuf>,
    curr: &std::collections::HashSet<PathBuf>,
) -> Vec<VolumeEvent> {
    let mut events = Vec::new();
    for p in curr {
        if !prev.contains(p) {
            events.push(VolumeEvent::Mounted(p.clone()));
        }
    }
    for p in prev {
        if !curr.contains(p) {
            events.push(VolumeEvent::Unmounted(p.clone()));
        }
    }
    events
}

#[cfg(target_os = "linux")]
fn linux_uuid_for_source(source: &str) -> Option<String> {
    if !source.starts_with('/') {
        return None;
    }
    let src_canon = std::fs::canonicalize(source).ok()?;
    let entries = std::fs::read_dir("/dev/disk/by-uuid").ok()?;
    for entry in entries.flatten() {
        if let Ok(target) = std::fs::canonicalize(entry.path())
            && target == src_canon
        {
            return Some(entry.file_name().to_string_lossy().to_uppercase());
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn linux_is_removable_block(major: u32, minor: u32, mount_point: &Path) -> bool {
    let dev_sys = PathBuf::from(format!("/sys/dev/block/{major}:{minor}"));
    for candidate in [dev_sys.join("removable"), dev_sys.join("../removable")] {
        if let Ok(s) = std::fs::read_to_string(&candidate)
            && s.trim() == "1"
        {
            return true;
        }
    }
    // USB card readers / MTP mounts exposed under standard desktop automount roots.
    mount_point.starts_with("/run/media") || mount_point.starts_with("/media")
}

#[cfg(target_os = "linux")]
pub fn probe(path: &Path) -> io::Result<Volume> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(contents) = std::fs::read_to_string("/proc/self/mountinfo") {
        let rows = parse_mountinfo(&contents);
        if let Some(best) = rows
            .into_iter()
            .filter(|r| canon.starts_with(&r.mount_point))
            .max_by_key(|r| r.mount_point.as_os_str().len())
        {
            let is_local = !is_network_type(&best.fs_type) && !best.fs_type.is_empty();
            let id = linux_uuid_for_source(&best.source).unwrap_or_else(|| format!("dev:{}", meta.dev()));
            return Ok(Volume { id, mount_point: best.mount_point, is_local, fs_type: best.fs_type });
        }
    }
    Ok(Volume { id: format!("dev:{}", meta.dev()), mount_point: PathBuf::from("/"), is_local: false, fs_type: String::new() })
}

#[cfg(target_os = "windows")]
mod win32_vol {
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    pub const DRIVE_REMOVABLE: u32 = 2;
    pub const DRIVE_FIXED: u32 = 3;
    pub const DRIVE_REMOTE: u32 = 4;
    pub const DRIVE_CDROM: u32 = 5;
    pub const DRIVE_RAMDISK: u32 = 6;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: isize = -1;
    const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
    const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;
    const IOCTL_STORAGE_EJECT_MEDIA: u32 = 0x002D_4808;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
        fn GetVolumeInformationW(
            lp_root_path_name: *const u16,
            lp_volume_name_buffer: *mut u16,
            n_volume_name_size: u32,
            lp_volume_serial_number: *mut u32,
            lp_maximum_component_length: *mut u32,
            lp_file_system_flags: *mut u32,
            lp_file_system_name_buffer: *mut u16,
            n_file_system_name_size: u32,
        ) -> i32;
        fn GetVolumeNameForVolumeMountPointW(
            lpsz_volume_mount_point: *const u16,
            lpsz_volume_name: *mut u16,
            cch_buffer_length: u32,
        ) -> i32;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut core::ffi::c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: isize,
        ) -> isize;
        fn DeviceIoControl(
            h_device: isize,
            dw_io_control_code: u32,
            lp_in_buffer: *mut core::ffi::c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut core::ffi::c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut core::ffi::c_void,
        ) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    fn to_wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    pub fn drive_root_for(path: &Path) -> Option<PathBuf> {
        let s = path.to_string_lossy();
        let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
        let bytes = trimmed.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let letter = (bytes[0] as char).to_ascii_uppercase();
            return Some(PathBuf::from(format!("{letter}:\\")));
        }
        None
    }

    pub fn logical_drive_roots() -> Vec<PathBuf> {
        // SAFETY: `GetLogicalDrives` takes no arguments and returns a bitmask.
        let mask = unsafe { GetLogicalDrives() };
        let mut out = Vec::new();
        for bit in 0..26u32 {
            if (mask & (1 << bit)) != 0 {
                let letter = (b'A' + bit as u8) as char;
                out.push(PathBuf::from(format!("{letter}:\\")));
            }
        }
        out
    }

    pub fn drive_type(root: &Path) -> u32 {
        let w = to_wide(root.as_os_str());
        // SAFETY: NUL-terminated UTF-16 drive root string.
        unsafe { GetDriveTypeW(w.as_ptr()) }
    }

    pub fn volume_info(root: &Path) -> (String, String, Option<String>) {
        let w = to_wide(root.as_os_str());
        let mut vol_name = [0u16; 261];
        let mut fs_name = [0u16; 261];
        let mut serial: u32 = 0;
        let mut max_comp: u32 = 0;
        let mut flags: u32 = 0;
        // SAFETY: valid NUL-terminated path and properly sized output buffers.
        let ok = unsafe {
            GetVolumeInformationW(
                w.as_ptr(),
                vol_name.as_mut_ptr(),
                vol_name.len() as u32,
                &mut serial,
                &mut max_comp,
                &mut flags,
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            )
        };
        let mut guid_buf = [0u16; 64];
        // SAFETY: valid NUL-terminated mount point and output buffer.
        let guid_ok =
            unsafe { GetVolumeNameForVolumeMountPointW(w.as_ptr(), guid_buf.as_mut_ptr(), guid_buf.len() as u32) };
        let id = if guid_ok != 0 {
            let g = from_wide(&guid_buf);
            (!g.is_empty()).then_some(g)
        } else if ok != 0 && serial != 0 {
            Some(format!("WIN-{serial:08X}"))
        } else {
            None
        };
        if ok != 0 {
            (from_wide(&vol_name), from_wide(&fs_name).to_ascii_lowercase(), id)
        } else {
            (String::new(), String::new(), id)
        }
    }

    pub fn eject_drive(mount_point: &Path) -> io::Result<()> {
        let root = drive_root_for(mount_point)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a Windows drive mount point"))?;
        let sys_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
        if root.to_string_lossy().to_ascii_uppercase().starts_with(&sys_drive.to_ascii_uppercase()) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused: cannot eject system drive"));
        }
        let letter = root.to_string_lossy().chars().next().unwrap_or('C');
        let dev_path = format!(r"\\.\{letter}:");
        let w = to_wide(OsStr::new(&dev_path));
        // SAFETY: standard Win32 volume handle open and IOCTL sequence.
        unsafe {
            let handle = CreateFileW(
                w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                0,
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let mut returned: u32 = 0;
            let locked = DeviceIoControl(
                handle,
                FSCTL_LOCK_VOLUME,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            );
            if locked == 0 {
                let err = io::Error::last_os_error();
                CloseHandle(handle);
                return Err(err);
            }
            let dismounted = DeviceIoControl(
                handle,
                FSCTL_DISMOUNT_VOLUME,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            );
            let _ = DeviceIoControl(
                handle,
                IOCTL_STORAGE_EJECT_MEDIA,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            );
            CloseHandle(handle);
            if dismounted == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
pub fn probe(path: &Path) -> io::Result<Volume> {
    let _ = std::fs::metadata(path)?;
    if let Some(root) = win32_vol::drive_root_for(path) {
        let dtype = win32_vol::drive_type(&root);
        let is_local = matches!(
            dtype,
            win32_vol::DRIVE_FIXED | win32_vol::DRIVE_REMOVABLE | win32_vol::DRIVE_CDROM | win32_vol::DRIVE_RAMDISK
        );
        let (_, fs_type, id_opt) = win32_vol::volume_info(&root);
        let id = id_opt.unwrap_or_else(|| format!("mount:{}", root.display()));
        return Ok(Volume { id, mount_point: root, is_local, fs_type });
    }
    let root = path.ancestors().last().unwrap_or(path).to_path_buf();
    Ok(Volume { id: format!("mount:{}", root.display()), mount_point: root, is_local: false, fs_type: String::new() })
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn probe(path: &Path) -> io::Result<Volume> {
    let root = path.ancestors().last().unwrap_or(path).to_path_buf();
    Ok(Volume { id: format!("mount:{}", root.display()), mount_point: root, is_local: false, fs_type: String::new() })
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

#[cfg(target_os = "linux")]
pub fn mounted_volumes() -> Vec<VolumeEntry> {
    let Ok(contents) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for row in parse_mountinfo(&contents) {
        if LINUX_PSEUDO_FS_TYPES.contains(&row.fs_type.as_str()) {
            continue;
        }
        if !seen.insert(row.mount_point.clone()) {
            continue;
        }
        let is_local = !is_network_type(&row.fs_type);
        let is_removable = is_local && linux_is_removable_block(row.major, row.minor, &row.mount_point);
        let id = linux_uuid_for_source(&row.source)
            .unwrap_or_else(|| format!("mount:{}", row.mount_point.display()));
        let name = row
            .mount_point
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| row.mount_point.display().to_string());
        out.push(VolumeEntry {
            volume: Volume { id, mount_point: row.mount_point, is_local, fs_type: row.fs_type },
            name,
            is_removable,
            is_ejectable: is_removable,
        });
    }
    out
}

#[cfg(target_os = "windows")]
pub fn mounted_volumes() -> Vec<VolumeEntry> {
    let mut out = Vec::new();
    for root in win32_vol::logical_drive_roots() {
        let dtype = win32_vol::drive_type(&root);
        let is_local = matches!(
            dtype,
            win32_vol::DRIVE_FIXED | win32_vol::DRIVE_REMOVABLE | win32_vol::DRIVE_CDROM | win32_vol::DRIVE_RAMDISK
        );
        let is_removable = matches!(dtype, win32_vol::DRIVE_REMOVABLE | win32_vol::DRIVE_CDROM);
        let (vol_label, fs_type, id_opt) = win32_vol::volume_info(&root);
        if fs_type.is_empty() && !is_removable && dtype != win32_vol::DRIVE_REMOTE {
            continue;
        }
        let id = id_opt.unwrap_or_else(|| format!("mount:{}", root.display()));
        let name = if vol_label.is_empty() { root.display().to_string() } else { vol_label };
        out.push(VolumeEntry {
            volume: Volume { id, mount_point: root, is_local, fs_type },
            name,
            is_removable,
            is_ejectable: is_removable,
        });
    }
    out
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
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
/// / `NSWorkspaceDidUnmountNotification` on macOS, `POLLPRI` on `/proc/self/mountinfo`
/// on Linux, and `GetLogicalDrives` polling on Windows).
pub struct VolumeWatcher {
    rx: std::sync::mpsc::Receiver<VolumeEvent>,
    #[cfg(target_os = "macos")]
    _observers: Vec<MacObserverToken>,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
impl Drop for VolumeWatcher {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
    }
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
    /// Starts observing volume mount/unmount notifications without an external wakeup callback.
    pub fn start() -> Self {
        Self::start_with_wakeup(|_| {})
    }

    /// Starts observing volume mount/unmount notifications and invokes `on_event`
    /// immediately on each mount/unmount (e.g. to wake a `winit` event loop).
    #[cfg(target_os = "macos")]
    pub fn start_with_wakeup(on_event: impl Fn(VolumeEvent) + Send + Sync + 'static) -> Self {
        use std::ptr::{self, NonNull};
        use std::sync::{Arc, mpsc};

        use block2::RcBlock;
        use objc2::msg_send;
        use objc2::rc::Retained;
        use objc2::runtime::AnyObject;
        use objc2_app_kit::{
            NSWorkspace, NSWorkspaceDidMountNotification, NSWorkspaceDidUnmountNotification, NSWorkspaceVolumeURLKey,
        };
        use objc2_foundation::{NSNotification, NSURL};

        let (tx, rx) = mpsc::channel();
        let wakeup: Arc<dyn Fn(VolumeEvent) + Send + Sync> = Arc::new(on_event);
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let mut observers = Vec::with_capacity(2);

        let register = |notif_name: &'static objc2_foundation::NSNotificationName,
                        is_mount: bool,
                        tx: mpsc::Sender<VolumeEvent>,
                        wakeup: Arc<dyn Fn(VolumeEvent) + Send + Sync>|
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
                        let _ = tx.send(ev.clone());
                        wakeup(ev);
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
            observers.push(register(NSWorkspaceDidMountNotification, true, tx.clone(), Arc::clone(&wakeup)));
            observers.push(register(NSWorkspaceDidUnmountNotification, false, tx, wakeup));
        }
        Self { rx, _observers: observers }
    }

    /// Starts observing volume mount/unmount events via kernel `POLLPRI` on `/proc/self/mountinfo`.
    #[cfg(target_os = "linux")]
    pub fn start_with_wakeup(on_event: impl Fn(VolumeEvent) + Send + Sync + 'static) -> Self {
        use std::collections::HashSet;
        use std::os::fd::AsRawFd;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, mpsc};

        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let wakeup: Arc<dyn Fn(VolumeEvent) + Send + Sync> = Arc::new(on_event);

        let snapshot = || -> HashSet<PathBuf> {
            std::fs::read_to_string("/proc/self/mountinfo")
                .map(|s| {
                    parse_mountinfo(&s)
                        .into_iter()
                        .filter(|r| !LINUX_PSEUDO_FS_TYPES.contains(&r.fs_type.as_str()))
                        .map(|r| r.mount_point)
                        .collect()
                })
                .unwrap_or_default()
        };

        let _ = std::thread::Builder::new().name("mirume-vol-watch".into()).spawn(move || {
            let mut prev = snapshot();
            let file = std::fs::File::open("/proc/self/mountinfo").ok();
            while !stop_bg.load(Ordering::Acquire) {
                if let Some(ref f) = file {
                    let mut pfd = libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLPRI | libc::POLLERR, revents: 0 };
                    // SAFETY: valid pollfd pointer for 1 descriptor with 2000ms timeout.
                    let rc = unsafe { libc::poll(&mut pfd, 1, 2000) };
                    if rc <= 0 {
                        continue;
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
                if stop_bg.load(Ordering::Acquire) {
                    break;
                }
                let curr = snapshot();
                for ev in diff_mount_paths(&prev, &curr) {
                    let _ = tx.send(ev.clone());
                    wakeup(ev);
                }
                prev = curr;
            }
        });

        Self { rx, stop }
    }

    /// Starts observing drive-letter mount/unmount events on Windows.
    #[cfg(target_os = "windows")]
    pub fn start_with_wakeup(on_event: impl Fn(VolumeEvent) + Send + Sync + 'static) -> Self {
        use std::collections::HashSet;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, mpsc};

        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let wakeup: Arc<dyn Fn(VolumeEvent) + Send + Sync> = Arc::new(on_event);

        let _ = std::thread::Builder::new().name("mirume-vol-watch".into()).spawn(move || {
            let mut prev: HashSet<PathBuf> = win32_vol::logical_drive_roots().into_iter().collect();
            while !stop_bg.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if stop_bg.load(Ordering::Acquire) {
                    break;
                }
                let curr: HashSet<PathBuf> = win32_vol::logical_drive_roots().into_iter().collect();
                for p in &curr {
                    if !prev.contains(p) {
                        let ev = VolumeEvent::Mounted(p.clone());
                        let _ = tx.send(ev.clone());
                        wakeup(ev);
                    }
                }
                for p in &prev {
                    if !curr.contains(p) {
                        let ev = VolumeEvent::Unmounted(p.clone());
                        let _ = tx.send(ev.clone());
                        wakeup(ev);
                    }
                }
                prev = curr;
            }
        });

        Self { rx, stop }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    pub fn start_with_wakeup(_on_event: impl Fn(VolumeEvent) + Send + Sync + 'static) -> Self {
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

#[cfg(target_os = "linux")]
pub fn eject_volume(mount_point: &Path) -> io::Result<()> {
    use std::process::Command;

    if mount_point == Path::new("/") {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused: cannot eject root volume /"));
    }
    let canon = std::fs::canonicalize(mount_point).unwrap_or_else(|_| mount_point.to_path_buf());
    // Prefer `udisksctl unmount -b <device>` (unprivileged desktop eject on Linux).
    if let Ok(contents) = std::fs::read_to_string("/proc/self/mountinfo")
        && let Some(row) = parse_mountinfo(&contents).into_iter().find(|r| r.mount_point == canon)
        && row.source.starts_with("/dev/")
        && let Ok(out) = Command::new("udisksctl").args(["unmount", "-b", &row.source]).output()
        && out.status.success()
    {
        let _ = Command::new("udisksctl").args(["power-off", "-b", &row.source]).output();
        return Ok(());
    }
    if let Ok(out) = Command::new("gio").arg("mount").arg("-u").arg(&canon).output()
        && out.status.success()
    {
        return Ok(());
    }
    let out = Command::new("umount").arg(&canon).output()?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(io::Error::other(if stderr.is_empty() { format!("umount {} failed", canon.display()) } else { stderr }))
    }
}

#[cfg(target_os = "windows")]
pub fn eject_volume(mount_point: &Path) -> io::Result<()> {
    if mount_point == Path::new("/") {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused: cannot eject root volume /"));
    }
    win32_vol::eject_drive(mount_point)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn eject_volume(mount_point: &Path) -> io::Result<()> {
    if mount_point == Path::new("/") {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused: cannot eject root volume /"));
    }
    Err(io::Error::new(io::ErrorKind::Unsupported, "volume ejection is not implemented on this platform"))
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

    #[test]
    fn parses_linux_mountinfo_and_diffs_mounts() {
        let sample = "\
22 1 0:21 / /proc rw,nosuid,nodev,noexec,relatime shared:5 - proc proc rw
31 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
89 31 8:17 / /run/media/marco/LUMIX\\040SD rw,nosuid,nodev shared:42 - exfat /dev/sdb1 rw
90 31 0:55 / /mnt/nas rw,relatime shared:43 - cifs //nas.local/photos rw
";
        let rows = parse_mountinfo(sample);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[2].mount_point, PathBuf::from("/run/media/marco/LUMIX SD"));
        assert_eq!(rows[2].fs_type, "exfat");
        assert_eq!(rows[2].major, 8);
        assert_eq!(rows[2].minor, 17);
        assert!(!is_network_type(&rows[2].fs_type));
        assert!(is_network_type(&rows[3].fs_type));
        assert!(LINUX_PSEUDO_FS_TYPES.contains(&rows[0].fs_type.as_str()));

        let prev: std::collections::HashSet<PathBuf> = [PathBuf::from("/"), PathBuf::from("/mnt/old")].into_iter().collect();
        let curr: std::collections::HashSet<PathBuf> = [PathBuf::from("/"), PathBuf::from("/run/media/marco/LUMIX SD")].into_iter().collect();
        let events = diff_mount_paths(&prev, &curr);
        assert!(events.contains(&VolumeEvent::Mounted(PathBuf::from("/run/media/marco/LUMIX SD"))));
        assert!(events.contains(&VolumeEvent::Unmounted(PathBuf::from("/mnt/old"))));
    }
}

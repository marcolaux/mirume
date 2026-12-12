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
        let dir = tempfile::tempdir().unwrap();
        let v = probe(dir.path()).unwrap();
        assert!(!v.id.is_empty());
        #[cfg(target_os = "macos")]
        assert!(v.is_local, "{v:?}");
    }
}

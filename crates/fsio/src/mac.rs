//! macOS fast listing: one `getattrlistbulk` round trip per buffer of
//! entries, measured in `spikes/scanbench` (0.03–0.45 s for 8,072 files over
//! NFS against 26.6 s in Swift).
//!
//! Only the baseline keys are requested: name, object type, modification
//! date and data length. Finder info, access rights, total size and resource
//! fork length cost 250–315× on NFS and are never asked for; neither is the
//! file id (10.8× on SMB).
//!
//! Read-only by construction: the directory is opened `O_RDONLY |
//! O_DIRECTORY`, read with `getattrlistbulk` and closed. No regular file is
//! opened.

use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::{Entry, EntryKind};

const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const ATTR_FILE_DATALENGTH: u32 = 0x0000_0200;
const VREG: u32 = 1;
const VDIR: u32 = 2;
const VLNK: u32 = 5;

/// A listing that does not end (a known `getattrlistbulk` failure on SMB) is
/// abandoned after this many entries.
const MAX_ENTRIES: usize = 2_000_000;

/// The buffer `getattrlistbulk` fills; 32 KiB holds a few hundred entries.
const BUFFER: usize = 32 * 1024;

struct Fd(libc::c_int);

impl Drop for Fd {
    fn drop(&mut self) {
        // SAFETY: the descriptor came from `open` and is closed exactly once.
        unsafe { libc::close(self.0) };
    }
}

pub(crate) fn list_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    let c_path = CString::new(dir.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: a valid NUL-terminated path; the flags ask for a read-only directory handle.
    let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = Fd(fd);
    let mut list = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS
            | ATTR_CMN_ERROR
            | libc::ATTR_CMN_NAME
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_MODTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: ATTR_FILE_DATALENGTH,
        forkattr: 0,
    };
    // u64 storage keeps the buffer 8-byte aligned; entries are read bytewise anyway.
    let mut storage = vec![0u64; BUFFER / 8];
    let mut out = Vec::new();
    loop {
        let buffer: &mut [u8] = bytemuck_slice(&mut storage);
        // SAFETY: `fd` is an open directory; `list` and `buffer` are valid for the call.
        let count = unsafe {
            libc::getattrlistbulk(
                fd.0,
                (&raw mut list).cast::<libc::c_void>(),
                buffer.as_mut_ptr().cast::<libc::c_void>(),
                buffer.len(),
                0,
            )
        };
        if count < 0 {
            let err = io::Error::last_os_error();
            if out.is_empty() {
                return Err(err);
            }
            // A listing that fails half way keeps what it has; the caller
            // treats the folder as listed. Retrying would repeat the entries.
            break;
        }
        if count == 0 {
            break;
        }
        let mut offset = 0usize;
        for _ in 0..count {
            let Some(len) = buffer.get(offset..offset + 4).map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]]) as usize)
            else {
                break;
            };
            if len < 4 || offset + len > buffer.len() {
                break;
            }
            if let Some(entry) = parse_entry(&buffer[offset..offset + len]) {
                out.push(entry);
            }
            offset += len;
        }
        if out.len() > MAX_ENTRIES {
            break;
        }
    }
    Ok(out)
}

fn bytemuck_slice(storage: &mut [u64]) -> &mut [u8] {
    // SAFETY: u64 storage reinterpreted as bytes; u8 has no alignment or validity requirements.
    unsafe { std::slice::from_raw_parts_mut(storage.as_mut_ptr().cast::<u8>(), storage.len() * 8) }
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn u32(&mut self) -> Option<u32> {
        let b = self.data.get(self.at..self.at + 4)?;
        self.at += 4;
        Some(u32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i64(&mut self) -> Option<i64> {
        let b = self.data.get(self.at..self.at + 8)?;
        self.at += 8;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Some(i64::from_ne_bytes(a))
    }
}

fn parse_entry(entry: &[u8]) -> Option<Entry> {
    let mut c = Cursor { data: entry, at: 4 };
    let ret_common = c.u32()?;
    let _vol = c.u32()?;
    let _dir = c.u32()?;
    let ret_file = c.u32()?;
    let _fork = c.u32()?;
    if ret_common & ATTR_CMN_ERROR != 0 && c.u32()? != 0 {
        // The entry could not be read (permissions, a stale handle on a NAS).
        return None;
    }
    let mut name: Option<OsString> = None;
    if ret_common & libc::ATTR_CMN_NAME != 0 {
        let reference_at = c.at as i64;
        let data_offset = c.u32()? as i32 as i64;
        let data_length = c.u32()? as i64;
        let start = reference_at + data_offset;
        let end = start + data_length;
        if start >= 0 && data_length > 0 && end as usize <= entry.len() {
            // The length includes the terminating NUL.
            name = Some(OsStr::from_bytes(&entry[start as usize..end as usize - 1]).to_os_string());
        }
    }
    let name = name?;
    let mut object_type = 0;
    if ret_common & libc::ATTR_CMN_OBJTYPE != 0 {
        object_type = c.u32()?;
    }
    let mut modified = None;
    if ret_common & libc::ATTR_CMN_MODTIME != 0 {
        let secs = c.i64()?;
        let nanos = c.i64()?;
        modified = to_system_time(secs, nanos);
    }
    let mut size = 0;
    if ret_file & ATTR_FILE_DATALENGTH != 0 {
        size = c.i64()?.max(0) as u64;
    }
    let kind = match object_type {
        VREG => EntryKind::File,
        VDIR => EntryKind::Dir,
        VLNK => EntryKind::Symlink,
        _ => EntryKind::Other,
    };
    Some(Entry { name: OsString::from_vec(name.into_vec()), kind, size, modified })
}

fn to_system_time(secs: i64, nanos: i64) -> Option<SystemTime> {
    let nanos = u32::try_from(nanos).ok()?;
    if secs >= 0 {
        SystemTime::UNIX_EPOCH.checked_add(Duration::new(secs as u64, nanos))
    } else {
        SystemTime::UNIX_EPOCH
            .checked_sub(Duration::from_secs(secs.unsigned_abs()))?
            .checked_add(Duration::from_nanos(u64::from(nanos)))
    }
}

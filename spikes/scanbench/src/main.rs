//! scanbench-rs: Pass A (directory enumeration) measured in Rust on macOS.
//!
//! A port of the question `Sources/scanbench` answers for the Swift app: how
//! long does it take to list a tree with the attributes the grid needs, and
//! what does asking for the inode cost on a network share.
//!
//! READ-ONLY BY CONSTRUCTION. The only system calls made on the scanned tree
//! are `open(O_RDONLY | O_DIRECTORY)` on directories, `getattrlistbulk` on
//! those descriptors, and `close`. No regular file is ever opened, so no file
//! content is read. Nothing is created, written, renamed or removed, and no
//! timestamp is set. There is no code path here that could do any of that.
//!
//! CONFIDENTIAL BY CONSTRUCTION. File and folder names are used in memory to
//! build paths and to classify by extension, and are never printed or stored.
//! The output is counts and timings only. `--self-check` is the one exception
//! and is meant for synthetic test trees: it prints nothing more either.

use std::ffi::{CString, OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const VREG: u32 = 1;
const VDIR: u32 = 2;
const VLNK: u32 = 5;

/// A directory with more entries than this is treated as a listing that does
/// not terminate (a known `getattrlistbulk` failure on SMB) and is abandoned.
const MAX_ENTRIES_PER_DIRECTORY: u64 = 2_000_000;

const RAW: &[&str] = &[
    "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef", "dng",
    "rwl", "3fr", "fff", "iiq", "x3f", "erf", "mrw", "mos", "kdc", "dcr", "srw", "gpr", "raw",
];
const PHOTO: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "heic", "heif", "avci", "tif", "tiff", "gif", "bmp", "webp",
    "avif", "jxl", "psd", "psb",
];
const VIDEO: &[&str] = &[
    "mov", "qt", "mp4", "m4v", "avi", "mts", "m2ts", "mxf", "mpg", "mpeg", "3gp", "3g2", "insv",
    "webm", "mkv", "wmv", "flv", "braw", "r3d", "crm",
];
const COMPANION: &[&str] = &[
    "xmp", "thm", "lrv", "aae", "xml", "cpi", "bdm", "modd", "moff", "sec", "cos", "cot", "cof",
    "cop", "comask", "cosessiondb", "lrcat", "lrprev", "dop", "pp3",
];

// Attributes probed one at a time on top of the baseline, to find which ones a
// network file system cannot answer from the directory listing alone.
const ATTR_CMN_FNDRINFO: u32 = 0x0000_4000;
const ATTR_CMN_FLAGS: u32 = 0x0004_0000;
const ATTR_CMN_GEN_COUNT: u32 = 0x0008_0000;
const ATTR_CMN_DOCUMENT_ID: u32 = 0x0010_0000;
const ATTR_CMN_USERACCESS: u32 = 0x0020_0000;
const ATTR_CMN_EXTENDED_SECURITY: u32 = 0x0040_0000;
const ATTR_CMN_FILEID: u32 = 0x0200_0000;
const ATTR_FILE_TOTALSIZE: u32 = 0x0000_0002;
const ATTR_FILE_DATALENGTH: u32 = 0x0000_0200;
const ATTR_FILE_RSRCLENGTH: u32 = 0x0000_1000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KeySet {
    /// Name, type, size, modification and creation date: what the grid needs.
    Baseline,
    /// Baseline plus the inode (`ATTR_CMN_FILEID`).
    Identity,
    /// Baseline plus Finder info (where the Finder's "invisible" bit lives).
    FinderInfo,
    /// Baseline plus BSD flags (where the "hidden" flag lives).
    Flags,
    /// Baseline plus the caller's effective access rights.
    UserAccess,
    /// Baseline plus the access control list.
    Acl,
    /// Baseline plus document id and generation count.
    DocumentIds,
    /// Baseline plus total size (data and resource fork).
    TotalSize,
    /// Baseline plus resource fork length.
    RsrcLength,
}

impl KeySet {
    const ALL: [KeySet; 9] = [
        KeySet::Baseline,
        KeySet::Identity,
        KeySet::FinderInfo,
        KeySet::Flags,
        KeySet::UserAccess,
        KeySet::Acl,
        KeySet::DocumentIds,
        KeySet::TotalSize,
        KeySet::RsrcLength,
    ];

    fn label(self) -> &'static str {
        match self {
            KeySet::Baseline => "baseline",
            KeySet::Identity => "baseline+fileid",
            KeySet::FinderInfo => "baseline+finderinfo",
            KeySet::Flags => "baseline+flags",
            KeySet::UserAccess => "baseline+useraccess",
            KeySet::Acl => "baseline+acl",
            KeySet::DocumentIds => "baseline+docids",
            KeySet::TotalSize => "baseline+totalsize",
            KeySet::RsrcLength => "baseline+rsrclength",
        }
    }

    /// The name accepted by `--keys`.
    fn option(self) -> &'static str {
        match self {
            KeySet::Baseline => "baseline",
            KeySet::Identity => "identity",
            _ => &self.label()["baseline+".len()..],
        }
    }

    fn extra_common(self) -> u32 {
        match self {
            KeySet::Identity => ATTR_CMN_FILEID,
            KeySet::FinderInfo => ATTR_CMN_FNDRINFO,
            KeySet::Flags => ATTR_CMN_FLAGS,
            KeySet::UserAccess => ATTR_CMN_USERACCESS,
            KeySet::Acl => ATTR_CMN_EXTENDED_SECURITY,
            KeySet::DocumentIds => ATTR_CMN_GEN_COUNT | ATTR_CMN_DOCUMENT_ID,
            _ => 0,
        }
    }

    fn extra_file(self) -> u32 {
        match self {
            KeySet::TotalSize => ATTR_FILE_TOTALSIZE,
            KeySet::RsrcLength => ATTR_FILE_RSRCLENGTH,
            _ => 0,
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Totals {
    files: u64,
    directories: u64,
    symlinks: u64,
    hidden_skipped: u64,
    raw: u64,
    photo: u64,
    video: u64,
    companion: u64,
    other: u64,
    bytes: u64,
    entry_errors: u64,
    directory_errors: u64,
    abandoned_directories: u64,
    bulk_calls: u64,
    largest_directory: u64,
    newest_mtime: i64,
    oldest_mtime: i64,
}

impl Totals {
    fn merge(&mut self, o: &Totals) {
        self.files += o.files;
        self.directories += o.directories;
        self.symlinks += o.symlinks;
        self.hidden_skipped += o.hidden_skipped;
        self.raw += o.raw;
        self.photo += o.photo;
        self.video += o.video;
        self.companion += o.companion;
        self.other += o.other;
        self.bytes += o.bytes;
        self.entry_errors += o.entry_errors;
        self.directory_errors += o.directory_errors;
        self.abandoned_directories += o.abandoned_directories;
        self.bulk_calls += o.bulk_calls;
        self.largest_directory = self.largest_directory.max(o.largest_directory);
        self.newest_mtime = self.newest_mtime.max(o.newest_mtime);
        self.oldest_mtime = if self.oldest_mtime == 0 {
            o.oldest_mtime
        } else if o.oldest_mtime == 0 {
            self.oldest_mtime
        } else {
            self.oldest_mtime.min(o.oldest_mtime)
        };
    }
}

fn classify(name: &[u8], totals: &mut Totals) {
    let extension = match name.iter().rposition(|b| *b == b'.') {
        Some(dot) if dot + 1 < name.len() => &name[dot + 1..],
        _ => {
            totals.other += 1;
            return;
        }
    };
    if extension.len() > 12 {
        totals.other += 1;
        return;
    }
    let mut lower = [0u8; 12];
    for (i, b) in extension.iter().enumerate() {
        lower[i] = b.to_ascii_lowercase();
    }
    let ext = match std::str::from_utf8(&lower[..extension.len()]) {
        Ok(ext) => ext,
        Err(_) => {
            totals.other += 1;
            return;
        }
    };
    if RAW.contains(&ext) {
        totals.raw += 1;
    } else if PHOTO.contains(&ext) {
        totals.photo += 1;
    } else if VIDEO.contains(&ext) {
        totals.video += 1;
    } else if COMPANION.contains(&ext) {
        totals.companion += 1;
    } else {
        totals.other += 1;
    }
}

/// Reads a little cursor over the packed attribute buffer.
struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn u32(&mut self) -> Option<u32> {
        let bytes = self.data.get(self.at..self.at + 4)?;
        self.at += 4;
        Some(u32::from_ne_bytes(bytes.try_into().ok()?))
    }
    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }
    fn i64(&mut self) -> Option<i64> {
        let bytes = self.data.get(self.at..self.at + 8)?;
        self.at += 8;
        Some(i64::from_ne_bytes(bytes.try_into().ok()?))
    }
    fn skip(&mut self, bytes: usize) {
        self.at += bytes;
    }
}

/// Lists one directory completely. Subdirectory names are appended to `subdirs`.
/// Opens the directory read-only, reads its entries in bulk, closes it.
fn read_directory(
    path: &OsStr,
    keys: KeySet,
    buffer: &mut [u8],
    subdirs: &mut Vec<OsString>,
    totals: &mut Totals,
) {
    let Ok(c_path) = CString::new(path.as_bytes()) else {
        totals.directory_errors += 1;
        return;
    };
    // SAFETY: a valid NUL-terminated path; flags request a read-only directory handle.
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        totals.directory_errors += 1;
        return;
    }

    let common = libc::ATTR_CMN_RETURNED_ATTRS
        | ATTR_CMN_ERROR
        | libc::ATTR_CMN_NAME
        | libc::ATTR_CMN_OBJTYPE
        | libc::ATTR_CMN_CRTIME
        | libc::ATTR_CMN_MODTIME
        | keys.extra_common();
    let mut list = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: common,
        volattr: 0,
        dirattr: 0,
        fileattr: ATTR_FILE_DATALENGTH | keys.extra_file(),
        forkattr: 0,
    };

    let mut entries_here: u64 = 0;
    loop {
        // SAFETY: `fd` is an open directory, `list` and `buffer` are valid for the call.
        let count = unsafe {
            libc::getattrlistbulk(
                fd,
                &mut list as *mut libc::attrlist as *mut libc::c_void,
                buffer.as_mut_ptr() as *mut libc::c_void,
                buffer.len(),
                0,
            )
        };
        totals.bulk_calls += 1;
        if count < 0 {
            totals.directory_errors += 1;
            break;
        }
        if count == 0 {
            break;
        }
        let mut offset = 0usize;
        for _ in 0..count {
            let Some(length_bytes) = buffer.get(offset..offset + 4) else { break };
            let length = u32::from_ne_bytes(length_bytes.try_into().unwrap()) as usize;
            if length < 4 || offset + length > buffer.len() {
                break;
            }
            parse_entry(&buffer[offset..offset + length], keys, subdirs, totals);
            offset += length;
        }
        entries_here += count as u64;
        if entries_here > MAX_ENTRIES_PER_DIRECTORY {
            totals.abandoned_directories += 1;
            break;
        }
    }
    totals.largest_directory = totals.largest_directory.max(entries_here);
    // SAFETY: `fd` came from `open` above and is closed exactly once.
    unsafe { libc::close(fd) };
}

fn parse_entry(entry: &[u8], _keys: KeySet, subdirs: &mut Vec<OsString>, totals: &mut Totals) {
    let mut cursor = Cursor { data: entry, at: 4 };
    // attribute_set_t: which attributes this entry actually carries.
    let (Some(ret_common), Some(_vol), Some(_dir), Some(ret_file), Some(_fork)) = (
        cursor.u32(),
        cursor.u32(),
        cursor.u32(),
        cursor.u32(),
        cursor.u32(),
    ) else {
        totals.entry_errors += 1;
        return;
    };
    if ret_common & ATTR_CMN_ERROR != 0 {
        if cursor.u32().unwrap_or(1) != 0 {
            totals.entry_errors += 1;
        }
    }
    let mut name: &[u8] = &[];
    if ret_common & libc::ATTR_CMN_NAME != 0 {
        let reference_at = cursor.at;
        let (Some(data_offset), Some(data_length)) = (cursor.i32(), cursor.u32()) else {
            totals.entry_errors += 1;
            return;
        };
        let start = reference_at as i64 + data_offset as i64;
        let end = start + data_length as i64;
        if start >= 0 && end as usize <= entry.len() && data_length > 0 {
            // Length includes the terminating NUL.
            name = &entry[start as usize..end as usize - 1];
        }
    }
    let mut object_type = 0u32;
    if ret_common & libc::ATTR_CMN_OBJTYPE != 0 {
        object_type = cursor.u32().unwrap_or(0);
    }
    if ret_common & libc::ATTR_CMN_CRTIME != 0 {
        cursor.i64();
        cursor.i64();
    }
    let mut mtime = 0i64;
    if ret_common & libc::ATTR_CMN_MODTIME != 0 {
        mtime = cursor.i64().unwrap_or(0);
        cursor.i64();
    }
    // The remaining common attributes arrive in bit order; their values are not used.
    if ret_common & ATTR_CMN_FNDRINFO != 0 {
        cursor.skip(32);
    }
    for bit in [ATTR_CMN_FLAGS, ATTR_CMN_GEN_COUNT, ATTR_CMN_DOCUMENT_ID, ATTR_CMN_USERACCESS] {
        if ret_common & bit != 0 {
            cursor.u32();
        }
    }
    if ret_common & ATTR_CMN_EXTENDED_SECURITY != 0 {
        cursor.skip(8); // attrreference to the variable part
    }
    if ret_common & ATTR_CMN_FILEID != 0 {
        cursor.i64();
    }
    if ret_file & ATTR_FILE_TOTALSIZE != 0 {
        cursor.i64();
    }
    let mut size = 0i64;
    if ret_file & ATTR_FILE_DATALENGTH != 0 {
        size = cursor.i64().unwrap_or(0);
    }

    if name.is_empty() {
        totals.entry_errors += 1;
        return;
    }
    if name[0] == b'.' {
        totals.hidden_skipped += 1;
        return;
    }
    match object_type {
        VDIR => {
            totals.directories += 1;
            subdirs.push(OsString::from_vec(name.to_vec()));
        }
        VREG => {
            totals.files += 1;
            totals.bytes += size.max(0) as u64;
            if mtime != 0 {
                totals.newest_mtime = totals.newest_mtime.max(mtime);
                totals.oldest_mtime = if totals.oldest_mtime == 0 {
                    mtime
                } else {
                    totals.oldest_mtime.min(mtime)
                };
            }
            classify(name, totals);
        }
        VLNK => totals.symlinks += 1, // never followed
        _ => totals.other += 1,
    }
}

struct Queue {
    pending: Mutex<(Vec<PathBuf>, usize)>, // (directories waiting, directories in flight)
    wake: Condvar,
    stop: AtomicBool,
}

/// Walks the tree with `concurrency` threads, each listing one directory at a
/// time from start to finish.
fn walk(root: &PathBuf, keys: KeySet, concurrency: usize, deadline: Instant) -> (Totals, bool) {
    let queue = Arc::new(Queue {
        pending: Mutex::new((vec![root.clone()], 0)),
        wake: Condvar::new(),
        stop: AtomicBool::new(false),
    });
    let listed = Arc::new(AtomicU64::new(0));
    let mut handles = Vec::new();
    for _ in 0..concurrency.max(1) {
        let queue = queue.clone();
        let listed = listed.clone();
        handles.push(std::thread::spawn(move || {
            let mut totals = Totals::default();
            let mut buffer = vec![0u8; 256 * 1024];
            let mut subdirs: Vec<OsString> = Vec::new();
            loop {
                let directory = {
                    let mut guard = queue.pending.lock().unwrap();
                    loop {
                        if queue.stop.load(Ordering::Acquire) {
                            return totals;
                        }
                        if let Some(directory) = guard.0.pop() {
                            guard.1 += 1;
                            break directory;
                        }
                        if guard.1 == 0 {
                            queue.wake.notify_all();
                            return totals;
                        }
                        guard = queue.wake.wait(guard).unwrap();
                    }
                };
                subdirs.clear();
                read_directory(directory.as_os_str(), keys, &mut buffer, &mut subdirs, &mut totals);
                listed.fetch_add(1, Ordering::Relaxed);
                if Instant::now() > deadline {
                    queue.stop.store(true, Ordering::Release);
                }
                let mut guard = queue.pending.lock().unwrap();
                for name in subdirs.drain(..) {
                    guard.0.push(directory.join(name));
                }
                guard.1 -= 1;
                queue.wake.notify_all();
            }
        }));
    }
    let mut totals = Totals::default();
    for handle in handles {
        if let Ok(part) = handle.join() {
            totals.merge(&part);
        }
    }
    // The root itself is a directory that was listed but not counted as an entry.
    let timed_out = queue.stop.load(Ordering::Acquire);
    (totals, timed_out)
}

struct Args {
    path: Option<PathBuf>,
    repeats: usize,
    concurrencies: Vec<usize>,
    key_sets: Vec<KeySet>,
    timeout: Duration,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        path: None,
        repeats: 3,
        concurrencies: vec![1, 8, 16],
        key_sets: vec![KeySet::Baseline, KeySet::Identity],
        timeout: Duration::from_secs(600),
    };
    let mut it = std::env::args_os().skip(1);
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("--repeat") => {
                args.repeats = it
                    .next()
                    .and_then(|v| v.to_str().and_then(|s| s.parse().ok()))
                    .filter(|n| *n > 0)
                    .ok_or("--repeat needs a positive integer")?;
            }
            Some("--concurrency") => {
                let value = it.next().ok_or("--concurrency needs a value")?;
                args.concurrencies = value
                    .to_str()
                    .unwrap_or("")
                    .split(',')
                    .filter_map(|s| s.parse().ok())
                    .filter(|n| *n > 0 && *n <= 64)
                    .collect();
                if args.concurrencies.is_empty() {
                    return Err("--concurrency needs integers between 1 and 64".into());
                }
            }
            Some("--keys") => {
                let value = it.next();
                let value = value.as_deref().and_then(|v| v.to_str()).unwrap_or("");
                args.key_sets = match value {
                    "both" => vec![KeySet::Baseline, KeySet::Identity],
                    "probe" => KeySet::ALL.to_vec(),
                    list => {
                        let mut sets = Vec::new();
                        for name in list.split(',') {
                            let set = KeySet::ALL
                                .iter()
                                .find(|set| set.option() == name)
                                .ok_or_else(|| format!("unknown key set '{name}'"))?;
                            sets.push(*set);
                        }
                        sets
                    }
                };
            }
            Some("--timeout") => {
                let seconds: u64 = it
                    .next()
                    .and_then(|v| v.to_str().and_then(|s| s.parse().ok()))
                    .ok_or("--timeout needs seconds")?;
                args.timeout = Duration::from_secs(seconds);
            }
            Some(flag) if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            _ => args.path = Some(PathBuf::from(arg)),
        }
    }
    Ok(args)
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = values.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    }
}

fn volume_kind(path: &PathBuf) -> String {
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return "unknown".into();
    };
    // SAFETY: statfs only reads volume information into the zeroed struct.
    unsafe {
        let mut info: libc::statfs = std::mem::zeroed();
        if libc::statfs(c_path.as_ptr(), &mut info) != 0 {
            return "unknown".into();
        }
        let name = std::ffi::CStr::from_ptr(info.f_fstypename.as_ptr()).to_string_lossy();
        let local = info.f_flags & (libc::MNT_LOCAL as u32) != 0;
        let read_only = info.f_flags & (libc::MNT_RDONLY as u32) != 0;
        format!(
            "{name}, {}, mounted {}",
            if local { "local" } else { "network" },
            if read_only { "read-only" } else { "read-write" }
        )
    }
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let Some(root) = args.path.clone() else {
        eprintln!("usage: scanbench-rs <folder> [--repeat N] [--concurrency 1,8,16] [--keys both|probe|baseline,identity,finderinfo,flags,useraccess,acl,docids,totalsize,rsrclength] [--timeout seconds]");
        std::process::exit(2);
    };

    println!("scanbench-rs: directory listing only; no file is opened; names are not printed");
    println!("volume: {}", volume_kind(&root));

    let deadline = Instant::now() + args.timeout;

    // One untimed pass so every timed configuration sees the same cache state.
    let warm_start = Instant::now();
    let (first, timed_out) = walk(&root, KeySet::Baseline, 8, deadline);
    let cold_seconds = warm_start.elapsed().as_secs_f64();
    if timed_out {
        println!("stopped: the first pass exceeded the timeout");
        return;
    }
    println!(
        "first pass (cache state unknown, baseline keys, 8 threads): {:.3} s",
        cold_seconds
    );
    println!(
        "tree: {} files, {} folders, {:.1} GB, largest folder {} entries",
        first.files,
        first.directories + 1,
        first.bytes as f64 / 1e9,
        first.largest_directory
    );
    println!(
        "kinds: raw {}, photo {}, video {}, companion {}, other {}",
        first.raw, first.photo, first.video, first.companion, first.other
    );
    println!(
        "skipped: {} hidden, {} symlinks (not followed)",
        first.hidden_skipped, first.symlinks
    );
    println!(
        "errors: {} folders unreadable, {} entries with errors, {} folders abandoned",
        first.directory_errors, first.entry_errors, first.abandoned_directories
    );
    println!("listing calls: {}", first.bulk_calls);
    println!();
    println!("{:<20} {:>8} {:>10} {:>12} {:>10}", "keys", "threads", "median s", "files/s", "x baseline");

    let mut baseline_by_threads: Vec<(usize, f64)> = Vec::new();
    for keys in &args.key_sets {
        for threads in &args.concurrencies {
            let mut times = Vec::new();
            let mut files = 0;
            for _ in 0..args.repeats {
                let start = Instant::now();
                let (totals, timed_out) = walk(&root, *keys, *threads, deadline);
                if timed_out {
                    println!("stopped: timeout reached");
                    return;
                }
                times.push(start.elapsed().as_secs_f64());
                files = totals.files;
                if totals.files != first.files
                    || totals.bytes != first.bytes
                    || totals.entry_errors != first.entry_errors
                    || totals.directory_errors != first.directory_errors
                {
                    println!(
                        "check failed for {}: {} files, {} bytes, {} entry errors, {} folder errors (first pass: {} files, {} bytes)",
                        keys.label(),
                        totals.files,
                        totals.bytes,
                        totals.entry_errors,
                        totals.directory_errors,
                        first.files,
                        first.bytes
                    );
                }
            }
            let seconds = median(&mut times);
            if *keys == KeySet::Baseline {
                baseline_by_threads.push((*threads, seconds));
            }
            let ratio = baseline_by_threads
                .iter()
                .find(|(t, _)| t == threads)
                .map(|(_, base)| format!("{:.2}", seconds / base))
                .unwrap_or_else(|| "-".into());
            println!(
                "{:<20} {:>8} {:>10.3} {:>12.0} {:>10}",
                keys.label(),
                threads,
                seconds,
                files as f64 / seconds.max(1e-9),
                ratio
            );
        }
    }
}

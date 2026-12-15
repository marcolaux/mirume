//! Rotating file diagnostic logger and global panic hook.
//!
//! Writes timestamped lines to `~/Library/Logs/Mirume.log` (or
//! `Mirume Rust Preview.log` for dev/preview bundles; platform-appropriate log
//! directories on Windows/Linux; overridable with `MIRUME_LOG_PATH`).
//!
//! - Never writes inside any source media folder.
//! - Rotates to `*-old.log` at 20 MiB so disk usage is strictly bounded.
//! - Installs `std::panic::set_hook` at launch so any panic on any thread
//!   immediately flushes its payload, location, and backtrace to disk before
//!   aborting or unwinding.

use std::backtrace::Backtrace;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 20 * 1024 * 1024;

struct LoggerState {
    path: PathBuf,
    prev_path: PathBuf,
    started: Instant,
    mirror_stderr: bool,
    inner: Mutex<FileState>,
}

struct FileState {
    file: Option<File>,
    bytes_written: u64,
    header_written: bool,
}

static LOGGER: OnceLock<LoggerState> = OnceLock::new();

/// Resolves the default log file path (matching `storage::is_release_channel_bundle`).
pub fn default_log_path() -> PathBuf {
    if let Some(override_path) = std::env::var_os("MIRUME_LOG_PATH").filter(|s| !s.is_empty()) {
        return PathBuf::from(override_path);
    }
    let release = crate::storage::is_release_channel_bundle();
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
        let name = if release { "Mirume.log" } else { "Mirume Rust Preview.log" };
        home.join("Library/Logs").join(name)
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let folder = if release { "Mirume" } else { "Mirume Rust Preview" };
        base.join(folder).join("Logs").join("mirume.log")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let folder = if release { "mirume" } else { "mirume-rust-preview" };
        if let Some(state) = std::env::var_os("XDG_STATE_HOME").filter(|s| !s.is_empty()) {
            return PathBuf::from(state).join(folder).join("mirume.log");
        }
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
        home.join(".local/share").join(folder).join("mirume.log")
    }
}

/// Initializes the global logger and installs a panic hook that captures thread
/// name, location, payload, and full backtrace straight into the log file.
pub fn init() -> PathBuf {
    let state = LOGGER.get_or_init(|| {
        let path = default_log_path();
        let prev_path = rotated_path(&path);
        let mirror_stderr = std::env::var_os("MIRUME_LOG_STDERR").is_some_and(|v| v != "0");
        LoggerState {
            path,
            prev_path,
            started: Instant::now(),
            mirror_stderr,
            inner: Mutex::new(FileState { file: None, bytes_written: 0, header_written: false }),
        }
    });

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let tname = thread.name().unwrap_or("unnamed");
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_owned());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_owned()
        };
        let bt = Backtrace::force_capture();
        log_line("PANIC", "panic", &format!("thread={tname} at {loc}: {payload}\n{bt}"));
        prev_hook(info);
    }));

    state.path.clone()
}

pub fn log_path() -> PathBuf {
    LOGGER.get().map(|s| s.path.clone()).unwrap_or_else(default_log_path)
}

pub fn info(topic: &str, msg: impl AsRef<str>) {
    log_line("INFO", topic, msg.as_ref());
}

pub fn warn(topic: &str, msg: impl AsRef<str>) {
    log_line("WARN", topic, msg.as_ref());
}

pub fn error(topic: &str, msg: impl AsRef<str>) {
    log_line("ERROR", topic, msg.as_ref());
}

fn log_line(level: &str, topic: &str, msg: &str) {
    let Some(state) = LOGGER.get() else {
        if matches!(level, "WARN" | "ERROR" | "PANIC") {
            eprintln!("mirume [{level}] [{topic}] {msg}");
        }
        return;
    };

    let elapsed = state.started.elapsed().as_secs_f64();
    let ts = format_utc_now();
    let thread = std::thread::current();
    let tname = thread.name().unwrap_or("main");
    let formatted = format!("{ts} +{elapsed:8.3}s [{level:<5}] [{tname}] [{topic}] {msg}\n");

    if state.mirror_stderr || matches!(level, "ERROR" | "PANIC") {
        eprint!("{formatted}");
    }

    let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.header_written {
        guard.header_written = true;
        if let Some(parent) = state.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        guard.bytes_written = std::fs::metadata(&state.path).map_or(0, |m| m.len());
        let header = format!(
            "=== {ts} Mirume {} ({}) pid={} log={} ===\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::process::id(),
            state.path.display()
        );
        write_bytes(&mut guard, &state.path, &state.prev_path, header.as_bytes());
    }
    write_bytes(&mut guard, &state.path, &state.prev_path, formatted.as_bytes());
}

fn write_bytes(guard: &mut FileState, path: &Path, prev_path: &Path, bytes: &[u8]) {
    if guard.bytes_written.saturating_add(bytes.len() as u64) > MAX_LOG_BYTES {
        guard.file = None;
        let _ = std::fs::remove_file(prev_path);
        let _ = std::fs::rename(path, prev_path);
        guard.bytes_written = 0;
    }
    if guard.file.is_none() {
        guard.file = OpenOptions::new().create(true).append(true).open(path).ok();
    }
    if let Some(f) = guard.file.as_mut()
        && f.write_all(bytes).is_ok()
    {
        let _ = f.flush();
        guard.bytes_written = guard.bytes_written.saturating_add(bytes.len() as u64);
    }
}

fn rotated_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("mirume");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("log");
    path.with_file_name(format!("{stem}-old.{ext}"))
}

fn format_utc_now() -> String {
    let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let total_secs = dur.as_secs() as i64;
    let millis = dur.subsec_millis();
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let h = secs_of_day / 3600;
    let m = (secs_of_day % 3600) / 60;
    let s = secs_of_day % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_path_preserves_parent_and_extension() {
        let p = Path::new("/tmp/Mirume Rust Preview.log");
        assert_eq!(rotated_path(p), PathBuf::from("/tmp/Mirume Rust Preview-old.log"));
    }

    #[test]
    fn write_bytes_creates_and_rotates_log_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("test.log");
        let prev = rotated_path(&p);
        let mut st = FileState { file: None, bytes_written: 0, header_written: true };
        write_bytes(&mut st, &p, &prev, b"hello\n");
        assert_eq!(std::fs::read_to_string(&p).expect("read"), "hello\n");
        // Force rotation threshold check.
        st.bytes_written = MAX_LOG_BYTES;
        write_bytes(&mut st, &p, &prev, b"rotated\n");
        assert_eq!(std::fs::read_to_string(&prev).expect("read prev"), "hello\n");
        assert_eq!(std::fs::read_to_string(&p).expect("read rotated"), "rotated\n");
    }
}

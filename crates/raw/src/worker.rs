//! Process-isolated, sandboxed RAW unpack worker and LibRaw unpack-only FFI.
//!
//! Architecture (plan §"RAW rendering", handover §"What we decided"):
//! - Source bytes are read strictly through [`mirume_fsio::SourceFs`] in the
//!   host process and piped over `stdin` into `mirume-raw-worker`.
//! - The worker runs under a macOS `sandbox-exec` no-write, no-network policy
//!   (with the single `libomp` `/private/tmp/__KMP_REGISTERED_LIB_*` exception)
//!   and never touches the filesystem directly.
//! - When compiled with `--features libraw`, the worker calls ONLY
//!   `LibRaw::open_buffer()` + `LibRaw::unpack()` + metadata extraction — never
//!   `dcraw_process()`.
//! - A zero-dependency uncompressed 16-bit TIFF/DNG CFA unpacker is always
//!   compiled in so default CI builds and unit/integration tests work on
//!   macOS, Windows, and Linux with no C toolchain.
//! - If a malformed file crashes the worker, the host reaps it and transparently
//!   spawns a fresh worker on the next request.

use std::fmt;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use mirume_fsio::SourceFs;

use crate::color::{
    cam_to_srgb_from_dng, cct_tint_from_matrix, interpolate_dual_illuminant, Mat3,
};
use crate::meta::{
    CfaPattern, DngFixVignetteRadial, DngWarpPlane, DngWarpRectilinear, RawFrame, RawMeta, CH_B,
    CH_G, CH_R,
};

/// Maximum accepted raw file size (256 MiB) to guard IPC framing against OOM.
pub const MAX_RAW_BYTES: usize = 256 * 1024 * 1024;
/// Maximum metadata JSON payload size (1 MiB).
const MAX_META_BYTES: usize = 1024 * 1024;
/// Maximum unpacked pixel count (200 MP).
const MAX_PIXELS: usize = 200_000_000;

/// macOS `sandbox-exec` profile: zero filesystem writes (except OpenMP's
/// `/private/tmp/__KMP_REGISTERED_LIB_*` registration file) and zero network.
#[cfg(target_os = "macos")]
const MAC_SANDBOX_PROFILE: &str = "\
(version 1)\
(allow default)\
(deny network*)\
(deny file-write*)\
(allow file-write* (regex #\"^/private/tmp/__KMP_REGISTERED_LIB_[0-9]+$\"))";

/// Errors from RAW unpacking or worker IPC.
#[derive(Debug)]
pub enum RawError {
    Io(io::Error),
    TooLarge(usize),
    Decode(String),
    Protocol(String),
    WorkerCrashed(String),
}

impl fmt::Display for RawError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "raw I/O error: {e}"),
            Self::TooLarge(n) => write!(f, "raw file too large ({n} bytes)"),
            Self::Decode(m) => write!(f, "raw decode failed: {m}"),
            Self::Protocol(m) => write!(f, "raw worker protocol error: {m}"),
            Self::WorkerCrashed(m) => write!(f, "raw worker crashed: {m}"),
        }
    }
}

impl std::error::Error for RawError {}

impl From<io::Error> for RawError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Returns the linked LibRaw version string when built with `--features libraw`.
pub fn libraw_version() -> Option<&'static str> {
    #[cfg(feature = "libraw")]
    {
        // SAFETY: `lr_unpack_version` returns a static null-terminated ASCII string from LibRaw.
        let ptr = unsafe { libraw_ffi::lr_unpack_version() };
        if ptr.is_null() {
            None
        } else {
            // SAFETY: pointer is valid for `'static` and NUL-terminated.
            unsafe { std::ffi::CStr::from_ptr(ptr) }.to_str().ok()
        }
    }
    #[cfg(not(feature = "libraw"))]
    {
        None
    }
}

/// Unpacks raw sensor bytes in-process (intended to be called inside the
/// sandboxed `mirume-raw-worker` process or unit tests).
pub fn unpack_bytes(bytes: &[u8]) -> Result<RawFrame, RawError> {
    if bytes.is_empty() {
        return Err(RawError::Decode("empty raw buffer".into()));
    }
    if bytes.len() > MAX_RAW_BYTES {
        return Err(RawError::TooLarge(bytes.len()));
    }

    #[cfg(feature = "libraw")]
    {
        match libraw_ffi::unpack(bytes) {
            Ok(frame) => Ok(frame),
            Err(lr_err) => {
                // Fall back to the built-in minimal uncompressed DNG reader if
                // a minimal synthetic DNG omitted tags LibRaw insists on.
                if let Ok(frame) = unpack_basic_dng(bytes) {
                    return Ok(frame);
                }
                Err(lr_err)
            }
        }
    }

    #[cfg(not(feature = "libraw"))]
    {
        unpack_basic_dng(bytes)
    }
}

// ---------------------------------------------------------------------------
// Framed IPC protocol (stdin/stdout)
// ---------------------------------------------------------------------------

/// Writes one framed raw-file request (`[u32 len][bytes]`).
pub fn write_request<W: Write>(w: &mut W, raw_bytes: &[u8]) -> Result<(), RawError> {
    if raw_bytes.len() > MAX_RAW_BYTES {
        return Err(RawError::TooLarge(raw_bytes.len()));
    }
    let len = u32::try_from(raw_bytes.len()).map_err(|_| RawError::TooLarge(raw_bytes.len()))?;
    w.write_all(&len.to_le_bytes())?;
    w.write_all(raw_bytes)?;
    w.flush()?;
    Ok(())
}

/// Reads one framed request, returning `Ok(None)` on clean EOF.
pub fn read_request<R: Read>(r: &mut R) -> Result<Option<Vec<u8>>, RawError> {
    let mut hdr = [0u8; 4];
    let mut filled = 0;
    while filled < 4 {
        let n = r.read(&mut hdr[filled..])?;
        if n == 0 {
            if filled == 0 {
                return Ok(None);
            }
            return Err(RawError::Protocol("truncated request length".into()));
        }
        filled += n;
    }
    let len = u32::from_le_bytes(hdr) as usize;
    if len > MAX_RAW_BYTES {
        return Err(RawError::TooLarge(len));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

/// Writes one framed unpack response.
pub fn write_response<W: Write>(w: &mut W, res: Result<&RawFrame, &str>) -> Result<(), RawError> {
    match res {
        Ok(frame) => {
            let meta_json = serde_json::to_vec(&frame.meta)
                .map_err(|e| RawError::Protocol(format!("serialize meta: {e}")))?;
            let meta_len = u32::try_from(meta_json.len())
                .map_err(|_| RawError::Protocol("meta too large".into()))?;
            let px_count = u32::try_from(frame.pixels.len())
                .map_err(|_| RawError::Protocol("pixel count overflow".into()))?;
            w.write_all(&[0u8])?;
            w.write_all(&meta_len.to_le_bytes())?;
            w.write_all(&meta_json)?;
            w.write_all(&px_count.to_le_bytes())?;
            // Write u16 pixels as little-endian bytes in chunks to avoid duplicating the full buffer.
            let mut scratch = [0u8; 16384];
            for chunk in frame.pixels.chunks(scratch.len() / 2) {
                for (i, &px) in chunk.iter().enumerate() {
                    let le = px.to_le_bytes();
                    scratch[i * 2] = le[0];
                    scratch[i * 2 + 1] = le[1];
                }
                w.write_all(&scratch[..chunk.len() * 2])?;
            }
            w.flush()?;
        }
        Err(msg) => {
            let bytes = msg.as_bytes();
            let len = u32::try_from(bytes.len().min(MAX_META_BYTES)).unwrap_or(0);
            w.write_all(&[1u8])?;
            w.write_all(&len.to_le_bytes())?;
            w.write_all(&bytes[..len as usize])?;
            w.flush()?;
        }
    }
    Ok(())
}

/// Reads one framed unpack response.
pub fn read_response<R: Read>(r: &mut R) -> Result<RawFrame, RawError> {
    let mut status = [0u8; 1];
    r.read_exact(&mut status)?;
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    match status[0] {
        0 => {
            if len > MAX_META_BYTES {
                return Err(RawError::Protocol("metadata payload too large".into()));
            }
            let mut meta_bytes = vec![0u8; len];
            r.read_exact(&mut meta_bytes)?;
            let meta: RawMeta = serde_json::from_slice(&meta_bytes)
                .map_err(|e| RawError::Protocol(format!("decode meta: {e}")))?;

            r.read_exact(&mut len_buf)?;
            let px_count = u32::from_le_bytes(len_buf) as usize;
            let max_samples = MAX_PIXELS.saturating_mul(meta.cfa.samples_per_pixel());
            if px_count > max_samples {
                return Err(RawError::Protocol("pixel count exceeds limit".into()));
            }
            let mut raw_bytes = vec![0u8; px_count * 2];
            r.read_exact(&mut raw_bytes)?;
            let mut pixels = Vec::with_capacity(px_count);
            for pair in raw_bytes.as_chunks::<2>().0 {
                pixels.push(u16::from_le_bytes(*pair));
            }
            Ok(RawFrame { meta, pixels })
        }
        1 => {
            let capped = len.min(MAX_META_BYTES);
            let mut err_bytes = vec![0u8; capped];
            r.read_exact(&mut err_bytes)?;
            let msg = String::from_utf8_lossy(&err_bytes).into_owned();
            Err(RawError::Decode(msg))
        }
        other => Err(RawError::Protocol(format!("unknown status byte {other}"))),
    }
}

/// Runs the worker decode loop over `stdin` and `stdout` until EOF.
pub fn serve_stdio() -> Result<(), RawError> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());

    while let Some(bytes) = read_request(&mut reader)? {
        match unpack_bytes(&bytes) {
            Ok(frame) => write_response(&mut writer, Ok(&frame))?,
            Err(err) => write_response(&mut writer, Err(&err.to_string()))?,
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Host-side sandboxed worker supervisor
// ---------------------------------------------------------------------------

struct RunningWorker {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

/// Supervises a single persistent, sandboxed `mirume-raw-worker` child process.
///
/// If the worker exits unexpectedly or hits a broken pipe (for example, on a
/// malicious/corrupt RAW file), the supervisor reaps the dead child and spawns
/// a fresh one on the next call.
pub struct RawWorker {
    worker_exe: PathBuf,
    sandbox: bool,
    child: Option<RunningWorker>,
}

impl RawWorker {
    /// Creates a worker handle targeting `worker_exe`. On macOS, wraps the
    /// child with `/usr/bin/sandbox-exec` by default when available.
    pub fn new(worker_exe: PathBuf) -> Self {
        Self { worker_exe, sandbox: cfg!(target_os = "macos"), child: None }
    }

    /// Resolves `mirume-raw-worker` next to the current executable.
    pub fn default_sibling() -> Result<Self, RawError> {
        let exe = std::env::current_exe()?;
        let name = if cfg!(windows) { "mirume-raw-worker.exe" } else { "mirume-raw-worker" };
        let path = exe.with_file_name(name);
        Ok(Self::new(path))
    }

    /// Overrides whether the macOS `sandbox-exec` wrapper is enabled.
    pub fn with_sandbox(mut self, enabled: bool) -> Self {
        self.sandbox = enabled;
        self
    }

    /// Reads `path` strictly through read-only `fs` and unpacks it in the
    /// isolated worker process.
    pub fn unpack_file(&mut self, fs: &dyn SourceFs, path: &Path) -> Result<RawFrame, RawError> {
        let mut reader = fs.open(path)?;
        let mut buf = Vec::new();
        reader
            .by_ref()
            .take((MAX_RAW_BYTES + 1) as u64)
            .read_to_end(&mut buf)?;
        if buf.len() > MAX_RAW_BYTES {
            return Err(RawError::TooLarge(buf.len()));
        }
        self.unpack_bytes(&buf)
    }

    /// Sends raw file bytes to the isolated worker and returns the unpacked
    /// sensor frame.
    pub fn unpack_bytes(&mut self, bytes: &[u8]) -> Result<RawFrame, RawError> {
        if bytes.len() > MAX_RAW_BYTES {
            return Err(RawError::TooLarge(bytes.len()));
        }
        self.ensure_spawned()?;
        let rw = match self.child.as_mut() {
            Some(c) => c,
            None => return Err(RawError::WorkerCrashed("worker failed to start".into())),
        };
        if let Err(err) = write_request(&mut rw.stdin, bytes) {
            self.kill_and_reap();
            return Err(RawError::WorkerCrashed(err.to_string()));
        }
        match read_response(&mut rw.stdout) {
            Ok(frame) => Ok(frame),
            Err(RawError::Decode(msg)) => Err(RawError::Decode(msg)),
            Err(err) => {
                self.kill_and_reap();
                Err(RawError::WorkerCrashed(err.to_string()))
            }
        }
    }

    /// Returns the OS PID of the currently running worker child, if spawned.
    pub fn child_pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.child.id())
    }

    /// Terminates and reaps the child worker (it will respawn on the next call).
    pub fn shutdown(&mut self) {
        self.kill_and_reap();
    }

    fn ensure_spawned(&mut self) -> Result<(), RawError> {
        if let Some(rw) = self.child.as_mut() {
            match rw.child.try_wait() {
                Ok(None) => return Ok(()),
                Ok(Some(_)) | Err(_) => self.kill_and_reap(),
            }
        }

        let mut cmd = self.build_command();
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| RawError::WorkerCrashed("missing worker stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| RawError::WorkerCrashed("missing worker stdout".into()))?;
        self.child = Some(RunningWorker {
            child,
            stdin: BufWriter::new(stdin),
            stdout: BufReader::new(stdout),
        });
        Ok(())
    }

    fn build_command(&self) -> Command {
        #[cfg(target_os = "macos")]
        {
            if self.sandbox && Path::new("/usr/bin/sandbox-exec").exists() {
                let mut cmd = Command::new("/usr/bin/sandbox-exec");
                cmd.arg("-p").arg(MAC_SANDBOX_PROFILE).arg(&self.worker_exe);
                return cmd;
            }
        }
        Command::new(&self.worker_exe)
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut rw) = self.child.take() {
            drop(rw.stdin);
            drop(rw.stdout);
            let _ = rw.child.kill();
            let _ = rw.child.wait();
        }
    }
}

impl Drop for RawWorker {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

// ---------------------------------------------------------------------------
// Optional LibRaw unpack-only FFI (`--features libraw`)
// ---------------------------------------------------------------------------

#[cfg(feature = "libraw")]
mod libraw_ffi {
    use std::ffi::{c_char, c_int, c_void, CStr};

    use crate::color::{
        cam_to_srgb_from_dng, cam_to_srgb_from_libraw_rgb_cam, cam_to_srgb_from_xyz_d65,
        cct_tint_from_matrix, interpolate_dual_illuminant, Mat3,
    };
    use crate::meta::{CfaPattern, RawFrame, RawMeta};

    use super::{scan_dng_tags, RawError, MAX_PIXELS};

    #[repr(C)]
    struct LrUnpackResult {
        raw_image: *const u16,
        color3_image: *const u16,
        color4_image: *const u16,
        float3_image: *const f32,
        float4_image: *const f32,
        processor: *mut c_void,
        raw_width: u32,
        raw_height: u32,
        raw_stride: u32,
        raw_pitch_bytes: u32,
        left_margin: u32,
        top_margin: u32,
        width: u32,
        height: u32,
        cfa_kind: u32,
        bayer: [u8; 4],
        xtrans: [u8; 36],
        black_level: [f32; 4],
        white_level: [f32; 4],
        cam_mul: [f32; 4],
        rgb_cam: [[f32; 4]; 3],
        cam_xyz: [[f32; 3]; 3],
        dng_cm1: [[f32; 3]; 3],
        dng_cm2: [[f32; 3]; 3],
        dng_fm1: [[f32; 3]; 3],
        dng_fm2: [[f32; 3]; 3],
        dng_illum1: u32,
        dng_illum2: u32,
        baseline_exposure: f32,
        orientation: u16,
        make: [c_char; 64],
        model: [c_char; 64],
        error: c_int,
    }

    unsafe extern "C" {
        fn lr_unpack_buffer(buf: *const u8, len: usize) -> LrUnpackResult;
        fn lr_unpack_free(processor: *mut c_void);
        pub(super) fn lr_unpack_version() -> *const c_char;
    }

    struct Guard(*mut c_void);
    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: pointer was allocated by `lr_unpack_buffer` and freed once here.
                unsafe { lr_unpack_free(self.0) };
            }
        }
    }

    fn c_str_buf(buf: &[c_char; 64]) -> String {
        // SAFETY: `libraw_shim.cpp` zero-initialises the struct and copies at most 63 bytes.
        let cstr = unsafe { CStr::from_ptr(buf.as_ptr()) };
        cstr.to_string_lossy().trim().to_owned()
    }

    struct FloatRgbPacked {
        pixels: Vec<u16>,
        black_level: [f32; 4],
        white_level: [f32; 4],
    }

    fn copy_float_rgb_to_u16(
        src_ptr: *const f32,
        rw: usize,
        rh: usize,
        ch_per_px: usize,
        pitch_bytes: u32,
        black_level: [f32; 4],
        white_level: [f32; 4],
    ) -> Result<FloatRgbPacked, RawError> {
        let min_row_elems = rw
            .checked_mul(ch_per_px)
            .ok_or_else(|| RawError::Decode("raw dimensions overflow".into()))?;
        let pitch_elems =
            if pitch_bytes as usize >= min_row_elems * 4 && pitch_bytes.is_multiple_of(4) {
                (pitch_bytes / 4) as usize
            } else {
                min_row_elems
            };
        let total_src = pitch_elems
            .checked_mul(rh)
            .ok_or_else(|| RawError::Decode("raw float stride overflow".into()))?;
        // SAFETY: LibRaw allocated `pitch_elems * rh` `f32` elements owned by `processor`.
        let src = unsafe { std::slice::from_raw_parts(src_ptr, total_src) };

        let mut spans = [1.0f32; 3];
        for c in 0..3 {
            spans[c] = (white_level[c] - black_level[c]).max(1e-6);
        }

        // First pass: determine peak normalised value so HDR floats (> 1.0) are preserved.
        let mut max_norm = 1.0f32;
        for row in 0..rh {
            let row_base = row * pitch_elems;
            for x in 0..rw {
                let px_base = row_base + x * ch_per_px;
                for c in 0..3 {
                    let s = src[px_base + c];
                    if s.is_finite() {
                        let v = ((s - black_level[c]) / spans[c]).max(0.0);
                        if v > max_norm {
                            max_norm = v;
                        }
                    }
                }
            }
        }

        let scale = 65535.0 / max_norm;
        let mut out = Vec::with_capacity(rw * rh * 3);
        for row in 0..rh {
            let row_base = row * pitch_elems;
            for x in 0..rw {
                let px_base = row_base + x * ch_per_px;
                for c in 0..3 {
                    let s = src[px_base + c];
                    let v = if s.is_finite() { ((s - black_level[c]) / spans[c]).max(0.0) } else { 0.0 };
                    out.push((v * scale).round().clamp(0.0, 65535.0) as u16);
                }
            }
        }
        Ok(FloatRgbPacked { pixels: out, black_level: [0.0; 4], white_level: [scale; 4] })
    }

    pub(super) fn unpack(bytes: &[u8]) -> Result<RawFrame, RawError> {
        // SAFETY: `bytes` is a valid contiguous buffer for the duration of the call.
        let r = unsafe { lr_unpack_buffer(bytes.as_ptr(), bytes.len()) };
        let _guard = Guard(r.processor);
        let has_any_img = !r.raw_image.is_null()
            || !r.color3_image.is_null()
            || !r.color4_image.is_null()
            || !r.float3_image.is_null()
            || !r.float4_image.is_null();
        if r.error != 0 || !has_any_img {
            return Err(RawError::Decode(format!("LibRaw unpack error {}", r.error)));
        }

        let px_count = (r.raw_width as usize)
            .checked_mul(r.raw_height as usize)
            .ok_or_else(|| RawError::Decode("raw dimensions overflow".into()))?;
        if px_count == 0 || px_count > MAX_PIXELS {
            return Err(RawError::Decode(format!(
                "invalid raw dimensions {}x{}",
                r.raw_width, r.raw_height
            )));
        }

        let rw = r.raw_width as usize;
        let rh = r.raw_height as usize;
        let mut black_level = r.black_level;
        let mut white_level = r.white_level;

        let pixels = if !r.raw_image.is_null() {
            // Single-channel CFA or Monochrome mosaic, honoring `raw_stride` (`raw_pitch / 2`).
            let stride = (r.raw_stride as usize).max(rw);
            let src_len = stride
                .checked_mul(rh)
                .ok_or_else(|| RawError::Decode("raw stride overflow".into()))?;
            // SAFETY: LibRaw allocated `stride * rh` `u16` elements owned by `r.processor`.
            let src = unsafe { std::slice::from_raw_parts(r.raw_image, src_len) };
            if stride == rw {
                src.to_vec()
            } else {
                let mut out = Vec::with_capacity(px_count);
                for row in 0..rh {
                    let start = row * stride;
                    out.extend_from_slice(&src[start..start + rw]);
                }
                out
            }
        } else if !r.color3_image.is_null() {
            let min_row = rw * 3;
            let stride =
                if r.raw_pitch_bytes as usize >= min_row * 2 && r.raw_pitch_bytes.is_multiple_of(2)
                {
                    (r.raw_pitch_bytes / 2) as usize
                } else {
                    min_row
                };
            let src_len = stride
                .checked_mul(rh)
                .ok_or_else(|| RawError::Decode("color3 stride overflow".into()))?;
            // SAFETY: LibRaw allocated `stride * rh` `u16` elements owned by `r.processor`.
            let src = unsafe { std::slice::from_raw_parts(r.color3_image, src_len) };
            if stride == min_row {
                src.to_vec()
            } else {
                let mut out = Vec::with_capacity(px_count * 3);
                for row in 0..rh {
                    let start = row * stride;
                    out.extend_from_slice(&src[start..start + min_row]);
                }
                out
            }
        } else if !r.color4_image.is_null() {
            let min_row = rw * 4;
            let stride =
                if r.raw_pitch_bytes as usize >= min_row * 2 && r.raw_pitch_bytes.is_multiple_of(2)
                {
                    (r.raw_pitch_bytes / 2) as usize
                } else {
                    min_row
                };
            let src_len = stride
                .checked_mul(rh)
                .ok_or_else(|| RawError::Decode("color4 stride overflow".into()))?;
            // SAFETY: LibRaw allocated `stride * rh` `u16` elements owned by `r.processor`.
            let src = unsafe { std::slice::from_raw_parts(r.color4_image, src_len) };
            let mut out = Vec::with_capacity(px_count * 3);
            for row in 0..rh {
                let row_base = row * stride;
                for x in 0..rw {
                    let base = row_base + x * 4;
                    out.push(src[base]);
                    out.push(src[base + 1]);
                    out.push(src[base + 2]);
                }
            }
            out
        } else if !r.float3_image.is_null() {
            let packed = copy_float_rgb_to_u16(
                r.float3_image,
                rw,
                rh,
                3,
                r.raw_pitch_bytes,
                black_level,
                white_level,
            )?;
            black_level = packed.black_level;
            white_level = packed.white_level;
            packed.pixels
        } else {
            let packed = copy_float_rgb_to_u16(
                r.float4_image,
                rw,
                rh,
                4,
                r.raw_pitch_bytes,
                black_level,
                white_level,
            )?;
            black_level = packed.black_level;
            white_level = packed.white_level;
            packed.pixels
        };

        let cfa = match r.cfa_kind {
            0 => CfaPattern::Bayer(r.bayer),
            1 => CfaPattern::XTrans(r.xtrans.to_vec()),
            3 => CfaPattern::LinearRgb,
            _ => CfaPattern::Monochrome,
        };

        let g_mul = if r.cam_mul[1] > 0.0 { r.cam_mul[1] } else { 1.0 };
        let as_shot_wb = [
            if r.cam_mul[0] > 0.0 { r.cam_mul[0] / g_mul } else { 1.0 },
            1.0,
            if r.cam_mul[2] > 0.0 { r.cam_mul[2] / g_mul } else { 1.0 },
        ];

        // Prefer DNG ColorMatrix1/2 (dual-illuminant mired CCT interpolated at as_shot_wb)
        // when present, otherwise use LibRaw's camera->sRGB table.
        let (cam_to_srgb, as_shot_kelvin, as_shot_tint) = if matches!(cfa, CfaPattern::Monochrome) {
            (Mat3::IDENTITY.to_f32(), None, None)
        } else {
            dng_matrix_and_cct(&r, as_shot_wb)
        };

        let mut dng = scan_dng_tags(bytes);
        // A DNG carries its lens correction as opcodes. Sony and Panasonic
        // write their own tags, which give the same kind of warp.
        let warp = dng
            .warp
            .take()
            .or_else(|| crate::vendor_lens::vendor_warp(bytes, (r.width.max(1), r.height.max(1))));

        let meta = RawMeta {
            width: r.raw_width,
            height: r.raw_height,
            active_rect: [
                r.left_margin,
                r.top_margin,
                r.width.max(1),
                r.height.max(1),
            ],
            cfa,
            black_level,
            white_level,
            as_shot_wb,
            cam_to_srgb,
            baseline_exposure_ev: dng.baseline_exposure(
                if r.baseline_exposure.is_finite() && (-20.0..=20.0).contains(&r.baseline_exposure) {
                    r.baseline_exposure
                } else {
                    0.0
                },
            ) + super::maker_baseline_exposure(&c_str_buf(&r.make), dng.is_dng),
            orientation: r.orientation.clamp(1, 8),
            make: c_str_buf(&r.make),
            model: c_str_buf(&r.model),
            as_shot_kelvin,
            as_shot_tint,
            profile_tone_curve: dng.usable_tone_curve(),
            dng_warp: warp,
            dng_vignette: dng.vignette,
        };
        Ok(RawFrame { meta, pixels })
    }

    fn f32_mat_to_f64(m: [[f32; 3]; 3]) -> [[f64; 3]; 3] {
        [
            [f64::from(m[0][0]), f64::from(m[0][1]), f64::from(m[0][2])],
            [f64::from(m[1][0]), f64::from(m[1][1]), f64::from(m[1][2])],
            [f64::from(m[2][0]), f64::from(m[2][1]), f64::from(m[2][2])],
        ]
    }

    fn dng_matrix_and_cct(
        r: &LrUnpackResult,
        as_shot_wb: [f32; 3],
    ) -> ([[f32; 3]; 3], Option<f32>, Option<f32>) {
        let has_cm1 = r.dng_cm1.iter().flatten().any(|&v| v != 0.0);
        let has_cm2 = r.dng_cm2.iter().flatten().any(|&v| v != 0.0);
        let has_fm1 = r.dng_fm1.iter().flatten().any(|&v| v.abs() > 1e-6);
        let has_fm2 = r.dng_fm2.iter().flatten().any(|&v| v.abs() > 1e-6);
        if has_cm1 {
            let cm1 = f32_mat_to_f64(r.dng_cm1);
            let fm1 = has_fm1.then(|| f32_mat_to_f64(r.dng_fm1));
            if has_cm2 {
                let cm2 = f32_mat_to_f64(r.dng_cm2);
                let fm2 = has_fm2.then(|| f32_mat_to_f64(r.dng_fm2));
                let interp = interpolate_dual_illuminant(
                    as_shot_wb,
                    cm1,
                    r.dng_illum1 as u16,
                    cm2,
                    r.dng_illum2 as u16,
                    fm1,
                    fm2,
                );
                return (
                    cam_to_srgb_from_dng(interp.color_matrix, interp.forward_matrix, Some(as_shot_wb)),
                    interp.kelvin,
                    interp.tint,
                );
            }
            let (k, t) = match cct_tint_from_matrix(as_shot_wb, cm1) {
                Some((k, t)) => (Some(k), Some(t)),
                None => (None, None),
            };
            return (cam_to_srgb_from_dng(cm1, fm1, Some(as_shot_wb)), k, t);
        }
        let cam_xyz_nonzero = r.cam_xyz.iter().flatten().any(|&v| v.abs() > 1e-6);
        let (k, t) = if cam_xyz_nonzero {
            match cct_tint_from_matrix(as_shot_wb, f32_mat_to_f64(r.cam_xyz)) {
                Some((k, t)) => (Some(k), Some(t)),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let rgb_nonzero = r.rgb_cam.iter().flatten().any(|&v| v.abs() > 1e-6);
        if rgb_nonzero {
            return (cam_to_srgb_from_libraw_rgb_cam(r.rgb_cam), k, t);
        }
        if cam_xyz_nonzero {
            return (cam_to_srgb_from_xyz_d65(f32_mat_to_f64(r.cam_xyz)), k, t);
        }
        (Mat3::IDENTITY.to_f32(), None, None)
    }
}

// ---------------------------------------------------------------------------
// DNG OpcodeList1/2/3 binary big-endian parser (WarpRectilinear & FixVignetteRadial)
// ---------------------------------------------------------------------------

/// Parses a single DNG binary big-endian `OpcodeList` payload (`51008`, `51009`,
/// or `51022`) and extracts any [`DngWarpRectilinear`] (opcode ID `1`) and
/// [`DngFixVignetteRadial`] (opcode ID `3`). Unknown opcodes are skipped cleanly.
pub fn parse_dng_opcode_list(
    bytes: &[u8],
) -> (Option<DngWarpRectilinear>, Option<DngFixVignetteRadial>) {
    let read_u32_be = |off: usize| -> Option<u32> {
        let s: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(s))
    };
    let read_f64_be = |off: usize| -> Option<f64> {
        let s: [u8; 8] = bytes.get(off..off + 8)?.try_into().ok()?;
        let v = f64::from_be_bytes(s);
        v.is_finite().then_some(v)
    };

    let Some(count) = read_u32_be(0) else {
        return (None, None);
    };
    let mut cursor = 4usize;
    let mut warp = None;
    let mut vignette = None;

    // Cap opcode count to prevent malformed headers from looping excessively.
    for _ in 0..count.min(256) {
        let Some(opcode_id) = read_u32_be(cursor) else { break };
        let Some(_dng_version) = read_u32_be(cursor + 4) else { break };
        let Some(_flags) = read_u32_be(cursor + 8) else { break };
        let Some(param_bytes) = read_u32_be(cursor + 12) else { break };
        cursor += 16;
        let param_len = param_bytes as usize;
        let Some(next_cursor) = cursor.checked_add(param_len) else { break };
        if next_cursor > bytes.len() {
            break;
        }

        match opcode_id {
            // WarpRectilinear: u32 num_planes, num_planes × 6 f64, center (cx, cy) f64
            1 => {
                if let Some(num_planes) = read_u32_be(cursor) {
                    let np = num_planes as usize;
                    let needed = 4 + np.saturating_mul(48) + 16;
                    if (1..=4).contains(&np) && param_len >= needed {
                        let mut planes = Vec::with_capacity(np);
                        let mut ok = true;
                        let mut pcur = cursor + 4;
                        for _ in 0..np {
                            let vals = [
                                read_f64_be(pcur),
                                read_f64_be(pcur + 8),
                                read_f64_be(pcur + 16),
                                read_f64_be(pcur + 24),
                                read_f64_be(pcur + 32),
                                read_f64_be(pcur + 40),
                            ];
                            pcur += 48;
                            if let [Some(r0), Some(r1), Some(r2), Some(r3), Some(t0), Some(t1)] =
                                vals
                            {
                                planes.push(DngWarpPlane {
                                    radial: [r0, r1, r2, r3],
                                    tangential: [t0, t1],
                                });
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        if ok
                            && let (Some(cx), Some(cy)) =
                                (read_f64_be(pcur), read_f64_be(pcur + 8))
                        {
                            warp = Some(DngWarpRectilinear { planes, center: [cx, cy] });
                        }
                    }
                }
            }
            // FixVignetteRadial: 5 f64 radial coeffs + 2 f64 optical center (56 bytes)
            3 if param_len >= 56 => {
                let vals = [
                    read_f64_be(cursor),
                    read_f64_be(cursor + 8),
                    read_f64_be(cursor + 16),
                    read_f64_be(cursor + 24),
                    read_f64_be(cursor + 32),
                    read_f64_be(cursor + 40),
                    read_f64_be(cursor + 48),
                ];
                if let [Some(k0), Some(k1), Some(k2), Some(k3), Some(k4), Some(cx), Some(cy)] = vals
                {
                    vignette =
                        Some(DngFixVignetteRadial { coeffs: [k0, k1, k2, k3, k4], center: [cx, cy] });
                }
            }
            _ => {}
        }

        cursor = next_cursor;
    }

    (warp, vignette)
}

/// Encodes optional [`DngWarpRectilinear`] and [`DngFixVignetteRadial`] into a
/// DNG spec-compliant big-endian `OpcodeList` binary payload.
pub fn encode_dng_opcode_list(
    warp: Option<&DngWarpRectilinear>,
    vignette: Option<&DngFixVignetteRadial>,
) -> Vec<u8> {
    let count = u32::from(warp.is_some()) + u32::from(vignette.is_some());
    let mut out = Vec::new();
    out.extend_from_slice(&count.to_be_bytes());
    const DNG_V1_3: u32 = 0x0103_0000;

    if let Some(w) = warp {
        let param_len = (4 + w.planes.len() * 48 + 16) as u32;
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&DNG_V1_3.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&param_len.to_be_bytes());
        out.extend_from_slice(&(w.planes.len() as u32).to_be_bytes());
        for p in &w.planes {
            for &c in &p.radial {
                out.extend_from_slice(&c.to_be_bytes());
            }
            for &c in &p.tangential {
                out.extend_from_slice(&c.to_be_bytes());
            }
        }
        out.extend_from_slice(&w.center[0].to_be_bytes());
        out.extend_from_slice(&w.center[1].to_be_bytes());
    }

    if let Some(v) = vignette {
        out.extend_from_slice(&3u32.to_be_bytes());
        out.extend_from_slice(&DNG_V1_3.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&56u32.to_be_bytes());
        for &c in &v.coeffs {
            out.extend_from_slice(&c.to_be_bytes());
        }
        out.extend_from_slice(&v.center[0].to_be_bytes());
        out.extend_from_slice(&v.center[1].to_be_bytes());
    }

    out
}

/// What a DNG says about itself beyond what the unpacker reports: the lens
/// opcodes and the embedded camera profile's rendering tags.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DngTags {
    pub warp: Option<DngWarpRectilinear>,
    pub vignette: Option<DngFixVignetteRadial>,
    /// `ProfileToneCurve` (`50940`) as it stands in the file, checked for
    /// nothing but its length.
    pub profile_tone_curve: Option<Vec<[f32; 2]>>,
    /// `BaselineExposureOffset` (`51109`): what the profile adds to `BaselineExposure`, in EV.
    pub baseline_exposure_offset: Option<f32>,
    /// The profile carries a `ProfileGainTableMap` (`52525`).
    pub has_gain_table_map: bool,
    /// The file names a DNG version (`50706`): it is a DNG, whatever camera made it.
    pub is_dng: bool,
}

/// How much brighter a Sony RAW's own JPEG is than the same RAW through the
/// DNG rendering model, in EV: measured at the midtones on six pictures from
/// four bodies (an α7-series with a 50 mm, an α7C, an α5100 and an RX100 III)
/// at +0.17 to +0.34, against −0.25 to +0.32 for Panasonic (`tools/quality`,
/// 2026-12-16). It plays the part of the `BaselineExposure` a DNG carries for
/// its camera, which an ARW does not have.
pub const SONY_BASELINE_EXPOSURE_EV: f32 = 0.25;

/// The baseline exposure a camera's own RAW format implies, in EV, added to
/// what the file says. A DNG carries its own and gets nothing here.
pub fn maker_baseline_exposure(make: &str, is_dng: bool) -> f32 {
    let sony = make.trim().get(..4).is_some_and(|m| m.eq_ignore_ascii_case("sony"));
    if sony && !is_dng { SONY_BASELINE_EXPOSURE_EV } else { 0.0 }
}

impl DngTags {
    /// The profile's tone curve where it can stand in for the default one:
    /// valid as the DNG specification has it (two points or more, all within
    /// `0..=1`, inputs rising) and not one made to follow a gain table map.
    pub fn usable_tone_curve(&self) -> Option<Vec<[f32; 2]>> {
        let pts = self.profile_tone_curve.as_ref()?;
        let valid = pts.len() >= 2
            && pts.iter().all(|p| (0.0..=1.0).contains(&p[0]) && (0.0..=1.0).contains(&p[1]))
            && pts.windows(2).all(|w| w[1][0] > w[0][0]);
        (valid && !self.has_gain_table_map).then(|| pts.clone())
    }

    /// `BaselineExposure` with the profile's offset added, in EV.
    pub fn baseline_exposure(&self, baseline_ev: f32) -> f32 {
        match self.baseline_exposure_offset {
            Some(off) if off.is_finite() && (-20.0..=20.0).contains(&off) => baseline_ev + off,
            _ => baseline_ev,
        }
    }
}

/// Largest `ProfileToneCurve` taken: the specification sets no limit, real
/// files carry a few hundred points at most.
const MAX_TONE_CURVE_POINTS: usize = 8192;

/// Scans a TIFF/DNG file's IFD chain and SubIFDs (`330`) for `OpcodeList1`
/// (`51008`), `OpcodeList2` (`51009`), and `OpcodeList3` (`51022`), extracting
/// any embedded `WarpRectilinear` and `FixVignetteRadial` opcodes.
pub fn extract_dng_opcodes_from_tiff(
    bytes: &[u8],
) -> (Option<DngWarpRectilinear>, Option<DngFixVignetteRadial>) {
    let tags = scan_dng_tags(bytes);
    (tags.warp, tags.vignette)
}

/// Scans a TIFF/DNG file's IFD chain and SubIFDs (`330`) for the lens opcode
/// lists and the camera profile's `ProfileToneCurve`, `BaselineExposureOffset`
/// and `ProfileGainTableMap`. Anything malformed is left out; nothing here fails.
pub fn scan_dng_tags(bytes: &[u8]) -> DngTags {
    let mut tags = DngTags::default();
    if bytes.len() < 8 {
        return tags;
    }
    let le = match &bytes[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return tags,
    };
    let r16 = |off: usize| -> Option<u16> {
        let s: [u8; 2] = bytes.get(off..off.checked_add(2)?)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(s) } else { u16::from_be_bytes(s) })
    };
    let r32 = |off: usize| -> Option<u32> {
        let s: [u8; 4] = bytes.get(off..off.checked_add(4)?)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(s) } else { u32::from_be_bytes(s) })
    };
    if r16(2) != Some(42) {
        return tags;
    }
    let Some(first_ifd) = r32(4) else {
        return tags;
    };

    let mut queue = vec![first_ifd as usize];
    let mut visited = Vec::with_capacity(16);
    let mut lists: [Option<&[u8]>; 3] = [None; 3];

    while let Some(ifd_off) = queue.pop() {
        if ifd_off == 0 || visited.len() >= 32 || visited.contains(&ifd_off) {
            continue;
        }
        visited.push(ifd_off);
        let Some(count) = r16(ifd_off).map(usize::from) else {
            continue;
        };
        let Some(entries_end) = ifd_off.checked_add(2).and_then(|v| v.checked_add(count * 12))
        else {
            continue;
        };
        if entries_end > bytes.len() {
            continue;
        }
        for i in 0..count {
            let e = ifd_off + 2 + i * 12;
            let (Some(tag), Some(ty), Some(cnt)) = (r16(e), r16(e + 2), r32(e + 4)) else {
                continue;
            };
            let cnt = cnt as usize;
            let val_off = e + 8;
            match tag {
                // SubIFDs
                330 if (ty == 4 || ty == 13) && cnt >= 1 => {
                    let total = cnt.saturating_mul(4);
                    let data_off = if total <= 4 {
                        val_off
                    } else {
                        let Some(o) = r32(val_off) else { continue };
                        o as usize
                    };
                    for s_idx in 0..cnt.min(16) {
                        if let Some(sub_off) = r32(data_off + s_idx * 4) {
                            queue.push(sub_off as usize);
                        }
                    }
                }
                // OpcodeList1 / OpcodeList2 / OpcodeList3
                51008 | 51009 | 51022 if cnt >= 4 => {
                    let slot = match tag {
                        51008 => 0,
                        51009 => 1,
                        _ => 2,
                    };
                    let data_off = if cnt <= 4 {
                        val_off
                    } else {
                        let Some(o) = r32(val_off) else { continue };
                        o as usize
                    };
                    if let Some(slice) =
                        data_off.checked_add(cnt).and_then(|end| bytes.get(data_off..end))
                    {
                        lists[slot] = Some(slice);
                    }
                }
                // ProfileToneCurve: FLOAT pairs, always more than fit in the entry.
                // The first one met is the main profile's (IFD 0 is read first).
                50940 if ty == 11 && cnt >= 4 && cnt.is_multiple_of(2) && cnt / 2 <= MAX_TONE_CURVE_POINTS => {
                    if tags.profile_tone_curve.is_some() {
                        continue;
                    }
                    let Some(data_off) = r32(val_off).map(|o| o as usize) else { continue };
                    let f = |k: usize| r32(data_off.checked_add(k * 4)?).map(f32::from_bits);
                    let pts: Option<Vec<[f32; 2]>> = (0..cnt / 2)
                        .map(|k| Some([f(2 * k)?, f(2 * k + 1)?]))
                        .collect();
                    if let Some(pts) = pts.filter(|p| p.iter().all(|v| v[0].is_finite() && v[1].is_finite())) {
                        tags.profile_tone_curve = Some(pts);
                    }
                }
                // BaselineExposureOffset: one SRATIONAL.
                51109 if ty == 10 && cnt == 1 => {
                    let Some(data_off) = r32(val_off).map(|o| o as usize) else { continue };
                    if let (Some(n), Some(d)) = (r32(data_off), data_off.checked_add(4).and_then(r32))
                        && d as i32 != 0
                    {
                        tags.baseline_exposure_offset = Some(n as i32 as f32 / d as i32 as f32);
                    }
                }
                // ProfileGainTableMap
                52525 if cnt > 0 => tags.has_gain_table_map = true,
                // DNGVersion
                50706 if cnt == 4 => tags.is_dng = true,
                _ => {}
            }
        }
        if let Some(next_ifd) = r32(entries_end)
            && next_ifd != 0
        {
            queue.push(next_ifd as usize);
        }
    }

    for payload in lists.into_iter().flatten() {
        let (w, v) = parse_dng_opcode_list(payload);
        if w.is_some() {
            tags.warp = w;
        }
        if v.is_some() {
            tags.vignette = v;
        }
    }
    tags
}

// ---------------------------------------------------------------------------
// Zero-dependency uncompressed 16-bit TIFF/DNG CFA/Linear unpacker + writer
// ---------------------------------------------------------------------------

/// Unpacks a standard uncompressed 16-bit TIFF/DNG CFA, monochrome, or 3-channel
/// LinearRaw image. Used in default (zero-C-dep) builds and as a clean fallback
/// for minimal DNGs.
pub fn unpack_basic_dng(bytes: &[u8]) -> Result<RawFrame, RawError> {
    if bytes.len() < 8 {
        return Err(RawError::Decode("buffer shorter than TIFF header".into()));
    }
    let le = match &bytes[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Err(RawError::Decode("not a TIFF/DNG file (bad byte order)".into())),
    };
    let r16 = |off: usize| -> Result<u16, RawError> {
        let s: [u8; 2] = bytes
            .get(off..off + 2)
            .ok_or_else(|| RawError::Decode("truncated TIFF u16".into()))?
            .try_into()
            .map_err(|_| RawError::Decode("slice err".into()))?;
        Ok(if le { u16::from_le_bytes(s) } else { u16::from_be_bytes(s) })
    };
    let r32 = |off: usize| -> Result<u32, RawError> {
        let s: [u8; 4] = bytes
            .get(off..off + 4)
            .ok_or_else(|| RawError::Decode("truncated TIFF u32".into()))?
            .try_into()
            .map_err(|_| RawError::Decode("slice err".into()))?;
        Ok(if le { u32::from_le_bytes(s) } else { u32::from_be_bytes(s) })
    };
    let ri32 = |off: usize| -> Result<i32, RawError> { Ok(r32(off)? as i32) };

    if r16(2)? != 42 {
        return Err(RawError::Decode("bad TIFF magic".into()));
    }
    let ifd_off = r32(4)? as usize;
    let count = r16(ifd_off)? as usize;

    let mut width = 0u32;
    let mut height = 0u32;
    let mut bps = 16u16;
    let mut compression = 1u16;
    let mut photometric = 32803u16;
    let mut samples_per_pixel = 1u16;
    let mut strip_off = 0usize;
    let mut strip_len = 0usize;
    let mut cfa_dim = [2u16, 2u16];
    let mut cfa_bytes: Vec<u8> = Vec::new();
    let mut black = [0.0f32; 4];
    let mut white = [65535.0f32; 4];
    let mut as_shot_wb = [1.0f32; 3];
    let mut cm1: Option<[[f64; 3]; 3]> = None;
    let mut cm2: Option<[[f64; 3]; 3]> = None;
    let mut fm1: Option<[[f64; 3]; 3]> = None;
    let mut fm2: Option<[[f64; 3]; 3]> = None;
    let mut illum1 = 0u16;
    let mut illum2 = 0u16;
    let mut baseline_ev = 0.0f32;
    let mut active_rect: Option<[u32; 4]> = None;
    let mut orientation = 1u16;
    let mut make = String::new();
    let mut model = String::new();

    for i in 0..count {
        let e = ifd_off + 2 + i * 12;
        if e + 12 > bytes.len() {
            return Err(RawError::Decode("truncated IFD entry".into()));
        }
        let tag = r16(e)?;
        let ty = r16(e + 2)?;
        let cnt = r32(e + 4)? as usize;
        let val_off = e + 8;

        let type_size: usize = match ty {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => continue,
        };
        let total = cnt.saturating_mul(type_size);
        let data_off = if total <= 4 { val_off } else { r32(val_off)? as usize };
        if data_off.saturating_add(total) > bytes.len() {
            continue;
        }

        let read_u32_val = |idx: usize| -> Result<u32, RawError> {
            match ty {
                3 => Ok(u32::from(r16(data_off + idx * 2)?)),
                4 => r32(data_off + idx * 4),
                _ => Ok(0),
            }
        };
        let read_f32_val = |idx: usize| -> Result<f32, RawError> {
            match ty {
                3 => Ok(f32::from(r16(data_off + idx * 2)?)),
                4 => Ok(r32(data_off + idx * 4)? as f32),
                5 => {
                    let n = r32(data_off + idx * 8)? as f64;
                    let d = r32(data_off + idx * 8 + 4)? as f64;
                    Ok(if d != 0.0 { (n / d) as f32 } else { 0.0 })
                }
                10 => {
                    let n = ri32(data_off + idx * 8)? as f64;
                    let d = ri32(data_off + idx * 8 + 4)? as f64;
                    Ok(if d != 0.0 { (n / d) as f32 } else { 0.0 })
                }
                _ => Ok(0.0),
            }
        };

        match tag {
            256 => width = read_u32_val(0)?,
            257 => height = read_u32_val(0)?,
            258 => bps = read_u32_val(0)? as u16,
            259 => compression = read_u32_val(0)? as u16,
            262 => photometric = read_u32_val(0)? as u16,
            271 if ty == 2 => {
                make = String::from_utf8_lossy(&bytes[data_off..data_off + cnt])
                    .trim_end_matches('\0')
                    .to_owned();
            }
            272 if ty == 2 => {
                model = String::from_utf8_lossy(&bytes[data_off..data_off + cnt])
                    .trim_end_matches('\0')
                    .to_owned();
            }
            273 => strip_off = read_u32_val(0)? as usize,
            274 => orientation = (read_u32_val(0)? as u16).clamp(1, 8),
            277 => samples_per_pixel = (read_u32_val(0)? as u16).max(1),
            279 => strip_len = read_u32_val(0)? as usize,
            33421 if cnt >= 2 => {
                cfa_dim = [read_u32_val(0)? as u16, read_u32_val(1)? as u16];
            }
            33422 => {
                cfa_bytes = bytes[data_off..data_off + cnt].to_vec();
            }
            50714 if cnt >= 1 => {
                for (slot, dst) in black.iter_mut().enumerate() {
                    *dst = read_f32_val(slot.min(cnt - 1))?;
                }
            }
            50717 if cnt >= 1 => {
                for (slot, dst) in white.iter_mut().enumerate() {
                    *dst = read_f32_val(slot.min(cnt - 1))?;
                }
            }
            50721 if cnt >= 9 => {
                let mut m = [[0.0f64; 3]; 3];
                for (r, row) in m.iter_mut().enumerate() {
                    for (c, cell) in row.iter_mut().enumerate() {
                        *cell = f64::from(read_f32_val(r * 3 + c)?);
                    }
                }
                cm1 = Some(m);
            }
            50722 if cnt >= 9 => {
                let mut m = [[0.0f64; 3]; 3];
                for (r, row) in m.iter_mut().enumerate() {
                    for (c, cell) in row.iter_mut().enumerate() {
                        *cell = f64::from(read_f32_val(r * 3 + c)?);
                    }
                }
                cm2 = Some(m);
            }
            50964 if cnt >= 9 => {
                let mut m = [[0.0f64; 3]; 3];
                for (r, row) in m.iter_mut().enumerate() {
                    for (c, cell) in row.iter_mut().enumerate() {
                        *cell = f64::from(read_f32_val(r * 3 + c)?);
                    }
                }
                fm1 = Some(m);
            }
            50965 if cnt >= 9 => {
                let mut m = [[0.0f64; 3]; 3];
                for (r, row) in m.iter_mut().enumerate() {
                    for (c, cell) in row.iter_mut().enumerate() {
                        *cell = f64::from(read_f32_val(r * 3 + c)?);
                    }
                }
                fm2 = Some(m);
            }
            50728 if cnt >= 3 => {
                let nr = read_f32_val(0)?.max(1e-6);
                let ng = read_f32_val(1)?.max(1e-6);
                let nb = read_f32_val(2)?.max(1e-6);
                as_shot_wb = [ng / nr, 1.0, ng / nb];
            }
            50730 if cnt >= 1 => baseline_ev = read_f32_val(0)?,
            50778 if cnt >= 1 => illum1 = read_u32_val(0)? as u16,
            50779 if cnt >= 1 => illum2 = read_u32_val(0)? as u16,
            50829 if cnt >= 4 => {
                // DNG ActiveArea is [top, left, bottom, right].
                let top = read_u32_val(0)?;
                let left = read_u32_val(1)?;
                let bottom = read_u32_val(2)?;
                let right = read_u32_val(3)?;
                if right > left && bottom > top {
                    active_rect = Some([left, top, right - left, bottom - top]);
                }
            }
            _ => {}
        }
    }

    if width == 0 || height == 0 {
        return Err(RawError::Decode("missing image dimensions".into()));
    }
    if compression != 1 {
        return Err(RawError::Decode(format!(
            "compressed RAW (compression={compression}) requires `--features libraw`"
        )));
    }
    if bps != 16 {
        return Err(RawError::Decode(format!("unsupported bit depth {bps} (expected 16)")));
    }

    let is_linear_rgb = photometric == 34892 && samples_per_pixel == 3;
    if !is_linear_rgb && samples_per_pixel != 1 {
        return Err(RawError::Decode(format!(
            "unsupported SamplesPerPixel={samples_per_pixel} for PhotometricInterpretation={photometric}"
        )));
    }

    let px_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| RawError::Decode("dimensions overflow".into()))?;
    if px_count > MAX_PIXELS {
        return Err(RawError::Decode("image exceeds pixel limit".into()));
    }
    let sample_count = px_count
        .checked_mul(usize::from(samples_per_pixel))
        .ok_or_else(|| RawError::Decode("sample count overflow".into()))?;
    let need_bytes = sample_count
        .checked_mul(2)
        .ok_or_else(|| RawError::Decode("byte count overflow".into()))?;
    let end = strip_off.saturating_add(need_bytes);
    if strip_len < need_bytes || end > bytes.len() {
        return Err(RawError::Decode("truncated raw pixel strip".into()));
    }

    let mut pixels = Vec::with_capacity(sample_count);
    for pair in bytes[strip_off..end].as_chunks::<2>().0 {
        pixels.push(if le { u16::from_le_bytes(*pair) } else { u16::from_be_bytes(*pair) });
    }

    let cfa = if is_linear_rgb {
        CfaPattern::LinearRgb
    } else if photometric == 1 || photometric == 34892 || cfa_bytes.is_empty() {
        CfaPattern::Monochrome
    } else if cfa_dim == [6, 6] && cfa_bytes.len() == 36 {
        CfaPattern::XTrans(cfa_bytes.into_iter().map(|c| c.min(CH_B)).collect())
    } else if cfa_bytes.len() >= 4 {
        CfaPattern::Bayer([
            cfa_bytes[0].min(CH_B),
            cfa_bytes[1].min(CH_B),
            cfa_bytes[2].min(CH_B),
            cfa_bytes[3].min(CH_B),
        ])
    } else {
        CfaPattern::Bayer([CH_R, CH_G, CH_G, CH_B])
    };

    let (cam_to_srgb, as_shot_kelvin, as_shot_tint) = if matches!(cfa, CfaPattern::Monochrome) {
        (Mat3::IDENTITY.to_f32(), None, None)
    } else if let Some(m1) = cm1 {
        if let Some(m2) = cm2 {
            let interp =
                interpolate_dual_illuminant(as_shot_wb, m1, illum1, m2, illum2, fm1, fm2);
            (
                cam_to_srgb_from_dng(interp.color_matrix, interp.forward_matrix, Some(as_shot_wb)),
                interp.kelvin,
                interp.tint,
            )
        } else {
            let (k, t) = match cct_tint_from_matrix(as_shot_wb, m1) {
                Some((k, t)) => (Some(k), Some(t)),
                None => (None, None),
            };
            (cam_to_srgb_from_dng(m1, fm1, Some(as_shot_wb)), k, t)
        }
    } else {
        (Mat3::IDENTITY.to_f32(), None, None)
    };

    let dng = scan_dng_tags(bytes);

    let meta = RawMeta {
        width,
        height,
        active_rect: active_rect.unwrap_or([0, 0, width, height]),
        cfa,
        black_level: black,
        white_level: white,
        as_shot_wb,
        cam_to_srgb,
        baseline_exposure_ev: dng.baseline_exposure(baseline_ev),
        orientation,
        make,
        model,
        as_shot_kelvin,
        as_shot_tint,
        profile_tone_curve: dng.usable_tone_curve(),
        dng_warp: dng.warp,
        dng_vignette: dng.vignette,
    };
    Ok(RawFrame { meta, pixels })
}

/// Encodes a [`RawFrame`] into a minimal, valid uncompressed 16-bit little-endian
/// DNG byte buffer (readable by both [`unpack_basic_dng`] and LibRaw). Supports
/// Bayer, X-Trans, Monochrome, and 3-channel `LinearRgb` frames plus embedded
/// `WarpRectilinear` / `FixVignetteRadial` opcodes.
pub fn encode_uncompressed_dng(frame: &RawFrame) -> Vec<u8> {
    let meta = &frame.meta;
    let is_mono = matches!(meta.cfa, CfaPattern::Monochrome);
    let is_linear_rgb = matches!(meta.cfa, CfaPattern::LinearRgb);

    // Build payload blobs after the IFD so offsets are exact.
    struct Entry {
        tag: u16,
        ty: u16,
        cnt: u32,
        inline_or_blob: Vec<u8>,
    }

    let u16_le = |v: u16| v.to_le_bytes().to_vec();
    let u32_le = |v: u32| v.to_le_bytes().to_vec();
    let rat_u = |val: f32| -> [u8; 8] {
        let num = (val.max(0.0) * 10_000.0).round() as u32;
        let den = 10_000u32;
        let mut out = [0u8; 8];
        out[..4].copy_from_slice(&num.to_le_bytes());
        out[4..].copy_from_slice(&den.to_le_bytes());
        out
    };
    let rat_s = |val: f32| -> [u8; 8] {
        let num = (val * 10_000.0).round() as i32;
        let den = 10_000i32;
        let mut out = [0u8; 8];
        out[..4].copy_from_slice(&num.to_le_bytes());
        out[4..].copy_from_slice(&den.to_le_bytes());
        out
    };

    let mut entries: Vec<Entry> = Vec::new();
    entries.push(Entry { tag: 254, ty: 4, cnt: 1, inline_or_blob: u32_le(0) }); // NewSubfileType
    entries.push(Entry { tag: 256, ty: 4, cnt: 1, inline_or_blob: u32_le(meta.width) });
    entries.push(Entry { tag: 257, ty: 4, cnt: 1, inline_or_blob: u32_le(meta.height) });
    if is_linear_rgb {
        let mut bps = Vec::with_capacity(6);
        for _ in 0..3 {
            bps.extend_from_slice(&16u16.to_le_bytes());
        }
        entries.push(Entry { tag: 258, ty: 3, cnt: 3, inline_or_blob: bps });
    } else {
        entries.push(Entry { tag: 258, ty: 3, cnt: 1, inline_or_blob: u16_le(16) });
    }
    entries.push(Entry { tag: 259, ty: 3, cnt: 1, inline_or_blob: u16_le(1) }); // Uncompressed
    entries.push(Entry {
        tag: 262,
        ty: 3,
        cnt: 1,
        inline_or_blob: u16_le(if is_mono || is_linear_rgb { 34892 } else { 32803 }), // LinearRaw vs CFA
    });
    if !meta.make.is_empty() {
        let mut b = meta.make.as_bytes().to_vec();
        b.push(0);
        entries.push(Entry { tag: 271, ty: 2, cnt: b.len() as u32, inline_or_blob: b });
    }
    if !meta.model.is_empty() {
        let mut b = meta.model.as_bytes().to_vec();
        b.push(0);
        entries.push(Entry { tag: 272, ty: 2, cnt: b.len() as u32, inline_or_blob: b });
    }
    // StripOffsets placeholder (filled once layout is known).
    let strip_off_idx = entries.len();
    entries.push(Entry { tag: 273, ty: 4, cnt: 1, inline_or_blob: u32_le(0) });
    entries.push(Entry { tag: 274, ty: 3, cnt: 1, inline_or_blob: u16_le(meta.orientation) });
    entries.push(Entry {
        tag: 277,
        ty: 3,
        cnt: 1,
        inline_or_blob: u16_le(if is_linear_rgb { 3 } else { 1 }),
    }); // SamplesPerPixel
    entries.push(Entry { tag: 278, ty: 4, cnt: 1, inline_or_blob: u32_le(meta.height) }); // RowsPerStrip
    let strip_bytes = (frame.pixels.len() * 2) as u32;
    entries.push(Entry { tag: 279, ty: 4, cnt: 1, inline_or_blob: u32_le(strip_bytes) });
    if is_linear_rgb {
        entries.push(Entry { tag: 284, ty: 3, cnt: 1, inline_or_blob: u16_le(1) }); // PlanarConfiguration = Chunky
    }

    match &meta.cfa {
        CfaPattern::Bayer(b) => {
            let mut dim = Vec::with_capacity(4);
            dim.extend_from_slice(&2u16.to_le_bytes());
            dim.extend_from_slice(&2u16.to_le_bytes());
            entries.push(Entry { tag: 33421, ty: 3, cnt: 2, inline_or_blob: dim });
            entries.push(Entry { tag: 33422, ty: 1, cnt: 4, inline_or_blob: b.to_vec() });
        }
        CfaPattern::XTrans(xt) if xt.len() == 36 => {
            let mut dim = Vec::with_capacity(4);
            dim.extend_from_slice(&6u16.to_le_bytes());
            dim.extend_from_slice(&6u16.to_le_bytes());
            entries.push(Entry { tag: 33421, ty: 3, cnt: 2, inline_or_blob: dim });
            entries.push(Entry { tag: 33422, ty: 1, cnt: 36, inline_or_blob: xt.clone() });
        }
        _ => {}
    }

    // DNGVersion = 1.4.0.0
    entries.push(Entry { tag: 50706, ty: 1, cnt: 4, inline_or_blob: vec![1, 4, 0, 0] });
    if is_linear_rgb {
        // 3-sample LinearRaw: BlackLevelRepeatDim = [1, 1], 3 RATIONALs, 3 LONGs.
        let mut bdim = Vec::with_capacity(4);
        bdim.extend_from_slice(&1u16.to_le_bytes());
        bdim.extend_from_slice(&1u16.to_le_bytes());
        entries.push(Entry { tag: 50713, ty: 3, cnt: 2, inline_or_blob: bdim });
        let mut blk_blob = Vec::with_capacity(24);
        for &v in &meta.black_level[..3] {
            blk_blob.extend_from_slice(&rat_u(v));
        }
        entries.push(Entry { tag: 50714, ty: 5, cnt: 3, inline_or_blob: blk_blob });
        let mut wht_blob = Vec::with_capacity(12);
        for &v in &meta.white_level[..3] {
            wht_blob.extend_from_slice(&(v.round() as u32).to_le_bytes());
        }
        entries.push(Entry { tag: 50717, ty: 4, cnt: 3, inline_or_blob: wht_blob });
    } else {
        // BlackLevelRepeatDim = [2, 2], BlackLevel (4 RATIONALs), WhiteLevel (4 LONGs)
        let mut bdim = Vec::with_capacity(4);
        bdim.extend_from_slice(&2u16.to_le_bytes());
        bdim.extend_from_slice(&2u16.to_le_bytes());
        entries.push(Entry { tag: 50713, ty: 3, cnt: 2, inline_or_blob: bdim });
        let mut blk_blob = Vec::with_capacity(32);
        for v in meta.black_level {
            blk_blob.extend_from_slice(&rat_u(v));
        }
        entries.push(Entry { tag: 50714, ty: 5, cnt: 4, inline_or_blob: blk_blob });
        let mut wht_blob = Vec::with_capacity(16);
        for v in meta.white_level {
            wht_blob.extend_from_slice(&(v.round() as u32).to_le_bytes());
        }
        entries.push(Entry { tag: 50717, ty: 4, cnt: 4, inline_or_blob: wht_blob });
    }

    // AsShotNeutral = [1/wb_r, 1/wb_g, 1/wb_b]
    if !is_mono {
        let mut asn = Vec::with_capacity(24);
        for wb in meta.as_shot_wb {
            asn.extend_from_slice(&rat_u(1.0 / wb.max(1e-4)));
        }
        entries.push(Entry { tag: 50728, ty: 5, cnt: 3, inline_or_blob: asn });
    }

    // BaselineExposure
    entries.push(Entry {
        tag: 50730,
        ty: 10,
        cnt: 1,
        inline_or_blob: rat_s(meta.baseline_exposure_ev).to_vec(),
    });

    // ActiveArea [top, left, bottom, right]
    let [ax, ay, aw, ah] = meta.active_rect;
    let mut aa = Vec::with_capacity(16);
    for v in [ay, ax, ay + ah, ax + aw] {
        aa.extend_from_slice(&v.to_le_bytes());
    }
    entries.push(Entry { tag: 50829, ty: 4, cnt: 4, inline_or_blob: aa });

    // Embedded OpcodeList3 (WarpRectilinear / FixVignetteRadial) when present.
    if meta.dng_warp.is_some() || meta.dng_vignette.is_some() {
        let op_blob = encode_dng_opcode_list(meta.dng_warp.as_ref(), meta.dng_vignette.as_ref());
        entries.push(Entry {
            tag: 51022,
            ty: 7, // UNDEFINED
            cnt: op_blob.len() as u32,
            inline_or_blob: op_blob,
        });
    }

    entries.sort_by_key(|e| e.tag);
    // Find where StripOffsets landed after sort.
    let strip_pos = entries.iter().position(|e| e.tag == 273).unwrap_or(strip_off_idx);

    let ifd_start = 8usize;
    let ifd_size = 2 + entries.len() * 12 + 4;
    let mut blob_cursor = ifd_start + ifd_size;
    let mut offsets: Vec<Option<u32>> = vec![None; entries.len()];
    for (i, e) in entries.iter().enumerate() {
        if e.inline_or_blob.len() > 4 {
            offsets[i] = Some(blob_cursor as u32);
            blob_cursor += e.inline_or_blob.len();
            if blob_cursor % 2 == 1 {
                blob_cursor += 1;
            }
        }
    }
    let pixel_offset = blob_cursor as u32;
    entries[strip_pos].inline_or_blob = pixel_offset.to_le_bytes().to_vec();

    let mut out = Vec::with_capacity(blob_cursor + frame.pixels.len() * 2);
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&(ifd_start as u32).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());

    for (i, e) in entries.iter().enumerate() {
        out.extend_from_slice(&e.tag.to_le_bytes());
        out.extend_from_slice(&e.ty.to_le_bytes());
        out.extend_from_slice(&e.cnt.to_le_bytes());
        if let Some(off) = offsets[i] {
            out.extend_from_slice(&off.to_le_bytes());
        } else {
            let mut inline = [0u8; 4];
            inline[..e.inline_or_blob.len()].copy_from_slice(&e.inline_or_blob);
            out.extend_from_slice(&inline);
        }
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

    for (i, e) in entries.iter().enumerate() {
        if offsets[i].is_some() {
            out.extend_from_slice(&e.inline_or_blob);
            if out.len() % 2 == 1 {
                out.push(0);
            }
        }
    }
    debug_assert_eq!(out.len(), pixel_offset as usize);
    for &px in &frame.pixels {
        out.extend_from_slice(&px.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bayer_frame() -> RawFrame {
        let meta = RawMeta {
            width: 8,
            height: 6,
            active_rect: [0, 0, 8, 6],
            cfa: CfaPattern::RGGB,
            black_level: [512.0; 4],
            white_level: [16383.0; 4],
            as_shot_wb: [2.1, 1.0, 1.6],
            cam_to_srgb: Mat3::IDENTITY.to_f32(),
            baseline_exposure_ev: 0.25,
            orientation: 1,
            make: "Synthetic".into(),
            model: "TestCam".into(),
            as_shot_kelvin: None,
            as_shot_tint: None,
            dng_warp: None,
            dng_vignette: None,
            profile_tone_curve: None,
        };
        let pixels = (0..48u16).map(|i| 1000 + i * 200).collect();
        RawFrame { meta, pixels }
    }

    #[test]
    fn dng_roundtrip_and_framing() {
        let orig = sample_bayer_frame();
        let dng = encode_uncompressed_dng(&orig);
        let decoded = unpack_basic_dng(&dng).expect("unpack dng");
        assert_eq!(decoded.meta.width, orig.meta.width);
        assert_eq!(decoded.meta.height, orig.meta.height);
        assert_eq!(decoded.meta.cfa, orig.meta.cfa);
        assert_eq!(decoded.pixels, orig.pixels);
        assert!((decoded.meta.as_shot_wb[0] - orig.meta.as_shot_wb[0]).abs() < 1e-3);
        assert!((decoded.meta.as_shot_wb[2] - orig.meta.as_shot_wb[2]).abs() < 1e-3);
        assert!((decoded.meta.baseline_exposure_ev - orig.meta.baseline_exposure_ev).abs() < 1e-3);

        // Framed IPC roundtrip over in-memory buffers.
        let mut wire = Vec::new();
        write_request(&mut wire, &dng).expect("write req");
        let got_req = read_request(&mut wire.as_slice()).expect("read req").expect("some");
        assert_eq!(got_req, dng);

        let mut resp_wire = Vec::new();
        write_response(&mut resp_wire, Ok(&decoded)).expect("write resp");
        let got_frame = read_response(&mut resp_wire.as_slice()).expect("read resp");
        assert_eq!(got_frame.meta, decoded.meta);
        assert_eq!(got_frame.pixels, decoded.pixels);
    }

    #[test]
    fn dng_opcode_list_warp_and_vignette_roundtrip() {
        let warp = DngWarpRectilinear {
            planes: vec![
                DngWarpPlane {
                    radial: [1.001, -0.045, 0.012, -0.002],
                    tangential: [0.0003, -0.0004],
                },
                DngWarpPlane {
                    radial: [1.0, -0.044, 0.011, -0.001],
                    tangential: [0.0002, -0.0003],
                },
                DngWarpPlane {
                    radial: [0.999, -0.043, 0.010, -0.001],
                    tangential: [0.0001, -0.0002],
                },
            ],
            center: [0.502, 0.498],
        };
        let vignette = DngFixVignetteRadial {
            coeffs: [0.35, -0.18, 0.09, -0.02, 0.005],
            center: [0.5, 0.5],
        };

        // Test standalone binary OpcodeList parser including an unknown opcode in between.
        let mut blob = Vec::new();
        blob.extend_from_slice(&3u32.to_be_bytes());
        // Unknown opcode ID 99 (8 bytes payload) to confirm clean skipping.
        blob.extend_from_slice(&99u32.to_be_bytes());
        blob.extend_from_slice(&0x0104_0000u32.to_be_bytes());
        blob.extend_from_slice(&1u32.to_be_bytes());
        blob.extend_from_slice(&8u32.to_be_bytes());
        blob.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4]);
        // Append encoded WarpRectilinear and FixVignetteRadial payloads (stripping their 4-byte count).
        let enc = encode_dng_opcode_list(Some(&warp), Some(&vignette));
        blob.extend_from_slice(&enc[4..]);

        let (parsed_w, parsed_v) = parse_dng_opcode_list(&blob);
        assert_eq!(parsed_w.as_ref(), Some(&warp));
        assert_eq!(parsed_v.as_ref(), Some(&vignette));

        // Full DNG embedding + TIFF extraction roundtrip.
        let mut frame = sample_bayer_frame();
        frame.meta.dng_warp = Some(warp.clone());
        frame.meta.dng_vignette = Some(vignette.clone());
        let dng = encode_uncompressed_dng(&frame);
        let decoded = unpack_basic_dng(&dng).expect("unpack dng with opcodes");
        assert_eq!(decoded.meta.dng_warp, Some(warp));
        assert_eq!(decoded.meta.dng_vignette, Some(vignette));
    }

    #[test]
    fn linear_rgb_dng_basic_roundtrip() {
        let w = 16u32;
        let h = 12u32;
        let mut pixels = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                pixels.push(1000 + (x * 400) as u16);
                pixels.push(2000 + (y * 500) as u16);
                pixels.push(3000 + ((x + y) * 250) as u16);
            }
        }
        let orig = RawFrame {
            meta: RawMeta {
                width: w,
                height: h,
                active_rect: [0, 0, w, h],
                cfa: CfaPattern::LinearRgb,
                black_level: [512.0, 512.0, 512.0, 0.0],
                white_level: [16383.0, 16383.0, 16383.0, 16383.0],
                as_shot_wb: [1.8, 1.0, 1.4],
                cam_to_srgb: Mat3::IDENTITY.to_f32(),
                baseline_exposure_ev: 0.0,
                orientation: 1,
                make: "Apple".into(),
                model: "ProRAW-Synth".into(),
                as_shot_kelvin: None,
                as_shot_tint: None,
                dng_warp: None,
                dng_vignette: None,
                profile_tone_curve: None,
            },
            pixels,
        };
        let dng = encode_uncompressed_dng(&orig);
        let decoded = unpack_basic_dng(&dng).expect("unpack 3-channel Linear DNG");
        assert_eq!(decoded.meta.cfa, CfaPattern::LinearRgb);
        assert_eq!(decoded.meta.width, w);
        assert_eq!(decoded.meta.height, h);
        assert_eq!(decoded.pixels, orig.pixels);
    }

    #[cfg(feature = "libraw")]
    #[test]
    fn libraw_unpacks_synthetic_dng_directly() {
        let ver = libraw_version().expect("libraw version");
        assert!(!ver.is_empty());
        // LibRaw requires realistic dimensions (>= 16x16) for Bayer DNGs.
        let w = 64u32;
        let h = 48u32;
        let pixels = (0..(w * h)).map(|i| (1000 + (i % 10000)) as u16).collect();
        let orig = RawFrame {
            meta: RawMeta {
                width: w,
                height: h,
                active_rect: [0, 0, w, h],
                cfa: CfaPattern::RGGB,
                black_level: [512.0; 4],
                white_level: [16383.0; 4],
                as_shot_wb: [2.1, 1.0, 1.6],
                cam_to_srgb: Mat3::IDENTITY.to_f32(),
                baseline_exposure_ev: 0.25,
                orientation: 1,
                make: "Synthetic".into(),
                model: "LibRawTest".into(),
                as_shot_kelvin: None,
                as_shot_tint: None,
                dng_warp: None,
                dng_vignette: None,
                profile_tone_curve: None,
            },
            pixels,
        };
        let dng = encode_uncompressed_dng(&orig);
        let decoded = libraw_ffi::unpack(&dng).expect("LibRaw unpack_buffer on synthetic DNG");
        assert_eq!(decoded.meta.width, w);
        assert_eq!(decoded.meta.height, h);
        assert_eq!(decoded.meta.cfa, CfaPattern::RGGB);
        assert_eq!(decoded.pixels, orig.pixels);
        assert!((decoded.meta.as_shot_wb[0] - 2.1).abs() < 1e-2);
        assert!((decoded.meta.as_shot_wb[2] - 1.6).abs() < 1e-2);
        assert_eq!(
            decoded.meta.black_level,
            [512.0; 4],
            "black_level must not be double-subtracted after adjust_bl()"
        );
        assert!(
            (decoded.meta.baseline_exposure_ev - 0.25).abs() < 1e-3,
            "baseline_exposure_ev should match DNG tag when LIBRAW_DNGFM_BASELINEEXPOSURE is set: {}",
            decoded.meta.baseline_exposure_ev
        );

        // Also verify non-uniform 2x2 per-channel black levels round-trip without
        // double-adding `col.black`.
        let mut non_uniform = orig.clone();
        non_uniform.meta.black_level = [100.0, 120.0, 140.0, 160.0];
        let dng_nu = encode_uncompressed_dng(&non_uniform);
        let decoded_nu = libraw_ffi::unpack(&dng_nu).expect("LibRaw non-uniform black");
        assert_eq!(decoded_nu.meta.black_level, [100.0, 120.0, 140.0, 160.0]);
        eprintln!("LibRaw {ver} unpacked synthetic DNG directly (no dcraw_process)");
    }

    #[cfg(feature = "libraw")]
    #[test]
    fn libraw_unpacks_3ch_linear_dng_and_opcodes() {
        let w = 32u32;
        let h = 24u32;
        let mut pixels = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                pixels.push(800 + (x * 300) as u16);
                pixels.push(1200 + (y * 350) as u16);
                pixels.push(1600 + ((x + y) * 200) as u16);
            }
        }
        let vignette = DngFixVignetteRadial {
            coeffs: [0.25, -0.1, 0.04, 0.0, 0.0],
            center: [0.5, 0.5],
        };
        let orig = RawFrame {
            meta: RawMeta {
                width: w,
                height: h,
                active_rect: [0, 0, w, h],
                cfa: CfaPattern::LinearRgb,
                black_level: [512.0, 512.0, 512.0, 0.0],
                white_level: [16383.0, 16383.0, 16383.0, 16383.0],
                as_shot_wb: [1.5, 1.0, 1.3],
                cam_to_srgb: Mat3::IDENTITY.to_f32(),
                baseline_exposure_ev: 0.0,
                orientation: 1,
                make: "Apple".into(),
                model: "LinearDngLibRaw".into(),
                as_shot_kelvin: None,
                as_shot_tint: None,
                dng_warp: None,
                dng_vignette: Some(vignette.clone()),
                profile_tone_curve: None,
            },
            pixels,
        };
        let dng = encode_uncompressed_dng(&orig);
        let decoded = libraw_ffi::unpack(&dng).expect("LibRaw unpack on 3-ch Linear DNG");
        assert_eq!(decoded.meta.cfa, CfaPattern::LinearRgb);
        assert_eq!(decoded.meta.width, w);
        assert_eq!(decoded.meta.height, h);
        assert_eq!(decoded.pixels, orig.pixels);
        assert_eq!(decoded.meta.dng_vignette, Some(vignette));
    }

    /// A little-endian TIFF of one IFD with the given `(tag, type, count, data)` entries.
    fn tiff_with(entries: &[(u16, u16, u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = vec![b'I', b'I', 42, 0, 8, 0, 0, 0];
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        let mut data_off = 8 + 2 + entries.len() * 12 + 4;
        let mut blob = Vec::new();
        for (tag, ty, cnt, data) in entries {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&cnt.to_le_bytes());
            out.extend_from_slice(&(data_off as u32).to_le_bytes());
            blob.extend_from_slice(data);
            data_off += data.len();
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&blob);
        out
    }

    fn floats(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|f| f.to_le_bytes()).collect()
    }

    #[test]
    fn the_profile_tone_curve_and_exposure_offset_are_read_from_a_dng() {
        let curve = [0.0f32, 0.0, 0.25, 0.1, 0.5, 0.45, 1.0, 1.0];
        let offset: Vec<u8> = [(-1i32).to_le_bytes(), 4i32.to_le_bytes()].concat();
        let file = tiff_with(&[(50940, 11, 8, floats(&curve)), (51109, 10, 1, offset.clone())]);
        let tags = scan_dng_tags(&file);
        let want = vec![[0.0f32, 0.0], [0.25, 0.1], [0.5, 0.45], [1.0, 1.0]];
        assert_eq!(tags.profile_tone_curve.as_ref(), Some(&want));
        assert_eq!(tags.usable_tone_curve(), Some(want.clone()));
        assert_eq!(tags.baseline_exposure_offset, Some(-0.25));
        assert!((tags.baseline_exposure(0.5) - 0.25).abs() < 1e-6);
        assert!(!tags.has_gain_table_map);

        // A curve made to follow a gain table map is not used on its own.
        let with_map = tiff_with(&[(50940, 11, 8, floats(&curve)), (52525, 7, 8, vec![0; 8])]);
        let tags = scan_dng_tags(&with_map);
        assert!(tags.has_gain_table_map && tags.profile_tone_curve.is_some());
        assert_eq!(tags.usable_tone_curve(), None);

        // Nor is one whose inputs do not rise, or that leaves 0..=1.
        for bad in [[0.0f32, 0.0, 0.5, 0.2, 0.5, 0.6, 1.0, 1.0], [0.0, 0.0, 0.5, 1.5, 0.8, 0.9, 1.0, 1.0]] {
            assert_eq!(scan_dng_tags(&tiff_with(&[(50940, 11, 8, floats(&bad))])).usable_tone_curve(), None);
        }

        // A file cut short anywhere is read as far as it goes, without a panic.
        for len in 0..file.len() {
            let _ = scan_dng_tags(&file[..len]);
        }
        // (the curve's last value sits ahead of the eight bytes of the offset)
        assert_eq!(scan_dng_tags(&file[..file.len() - 12]).profile_tone_curve, None);
        // No such tags: nothing.
        assert_eq!(scan_dng_tags(&tiff_with(&[])), DngTags::default());
    }

    #[test]
    fn a_sony_raw_is_rendered_as_bright_as_its_camera_renders_it_and_a_dng_as_it_says() {
        let dng = tiff_with(&[(50706, 1, 4, vec![1, 4, 0, 0])]);
        assert!(scan_dng_tags(&dng).is_dng);
        assert!(!scan_dng_tags(&tiff_with(&[])).is_dng);

        assert_eq!(maker_baseline_exposure("Sony", false), SONY_BASELINE_EXPOSURE_EV);
        assert_eq!(maker_baseline_exposure("SONY ", false), SONY_BASELINE_EXPOSURE_EV);
        // A DNG carries its own baseline, also one from a Sony camera.
        assert_eq!(maker_baseline_exposure("Sony", true), 0.0);
        for other in ["Panasonic", "Canon", "RICOH IMAGING COMPANY, LTD.", "", "So"] {
            assert_eq!(maker_baseline_exposure(other, false), 0.0, "{other}");
        }
    }
}

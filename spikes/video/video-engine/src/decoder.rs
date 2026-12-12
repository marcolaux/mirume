//! FFmpeg 9.1 video decoder over a read-only custom `AVIOContext`.
//!
//! Opens source files strictly read-only via `std::fs::File::open` so FFmpeg's
//! own file protocols are never used. Supports three modes:
//! - `ZeroCopy`: VideoToolbox hwaccel -> `CVPixelBuffer` (no CPU transfer, no lock)
//! - `CpuTransfer`: VideoToolbox hwaccel -> `av_hwframe_transfer_data` -> CPU memory
//! - `Software`: libavcodec CPU decode -> CPU memory

use std::ffi::{CStr, c_int, c_void};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use ffmpeg_sys_next as ff;

use crate::color::{
    BitAlignment, ColorDesc, ColorMatrix, ColorPrimaries, ColorRange, ColorTransfer, PlaneLayout,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeMode {
    /// VideoToolbox hardware decode -> IOSurface -> Metal -> wgpu, zero CPU copy.
    ZeroCopy,
    /// VideoToolbox hardware decode -> `av_hwframe_transfer_data` -> `Queue::write_texture`.
    CpuTransfer,
    /// Pure CPU `libavcodec` decode -> `Queue::write_texture`.
    Software,
}

impl DecodeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DecodeMode::ZeroCopy => "zero-copy",
            DecodeMode::CpuTransfer => "cpu-transfer",
            DecodeMode::Software => "software",
        }
    }
}

/// Owned `AVFrame` with reference-counted cloning via `av_frame_clone`.
pub struct AvFrame {
    ptr: *mut ff::AVFrame,
}

// SAFETY: `AVFrame` buffers are internally reference-counted atomically in FFmpeg
// and immutable once handed out by `avcodec_receive_frame`.
unsafe impl Send for AvFrame {}
unsafe impl Sync for AvFrame {}

impl AvFrame {
    pub fn new_empty() -> Result<Self, String> {
        let ptr = unsafe { ff::av_frame_alloc() };
        if ptr.is_null() {
            return Err("av_frame_alloc returned null".into());
        }
        Ok(Self { ptr })
    }

    pub fn clone_ref(&self) -> Result<Self, String> {
        let ptr = unsafe { ff::av_frame_clone(self.ptr) };
        if ptr.is_null() {
            return Err("av_frame_clone returned null".into());
        }
        Ok(Self { ptr })
    }

    pub fn as_ptr(&self) -> *const ff::AVFrame {
        self.ptr
    }

    pub fn as_mut_ptr(&mut self) -> *mut ff::AVFrame {
        self.ptr
    }

    pub fn format(&self) -> ff::AVPixelFormat {
        unsafe { std::mem::transmute::<c_int, ff::AVPixelFormat>((*self.ptr).format) }
    }

    pub fn width(&self) -> u32 {
        unsafe { (*self.ptr).width.max(0) as u32 }
    }

    pub fn height(&self) -> u32 {
        unsafe { (*self.ptr).height.max(0) as u32 }
    }

    pub fn pts(&self) -> i64 {
        unsafe { (*self.ptr).pts }
    }

    pub fn is_videotoolbox(&self) -> bool {
        self.format() == ff::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX
    }

    /// Raw `CVPixelBufferRef` stored in `AVFrame.data[3]` for `AV_PIX_FMT_VIDEOTOOLBOX`.
    pub fn cv_pixel_buffer_ptr(&self) -> Option<*mut c_void> {
        if !self.is_videotoolbox() {
            return None;
        }
        let p = unsafe { (*self.ptr).data[3] as *mut c_void };
        if p.is_null() { None } else { Some(p) }
    }
}

impl Drop for AvFrame {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { ff::av_frame_free(&mut self.ptr) };
        }
    }
}

#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub codec_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub time_base_num: i32,
    pub time_base_den: i32,
    pub duration_secs: f64,
    pub base_color: ColorDesc,
}

#[derive(Clone, Debug, Default)]
pub struct DecodeCounters {
    pub hw_frames: u64,
    pub sw_frames: u64,
    pub hw_transfers: u64,
    pub bytes_read: u64,
    pub read_calls: u64,
}

struct ReadOnlyIo {
    file: File,
    len: u64,
    bytes_read: AtomicU64,
    read_calls: AtomicU64,
}

unsafe extern "C" fn avio_read_packet(
    opaque: *mut c_void,
    buf: *mut u8,
    buf_size: c_int,
) -> c_int {
    let io = unsafe { &mut *(opaque as *mut ReadOnlyIo) };
    let slice = unsafe { std::slice::from_raw_parts_mut(buf, buf_size.max(0) as usize) };
    io.read_calls.fetch_add(1, Ordering::Relaxed);
    match io.file.read(slice) {
        Ok(0) => ff::AVERROR_EOF,
        Ok(n) => {
            io.bytes_read.fetch_add(n as u64, Ordering::Relaxed);
            n as c_int
        }
        Err(e) => {
            let code = e.raw_os_error().unwrap_or(libc::EIO);
            -code
        }
    }
}

unsafe extern "C" fn avio_seek(opaque: *mut c_void, offset: i64, whence: c_int) -> i64 {
    let io = unsafe { &mut *(opaque as *mut ReadOnlyIo) };
    if (whence & ff::AVSEEK_SIZE) != 0 {
        return io.len as i64;
    }
    let clean_whence = whence & !ff::AVSEEK_FORCE;
    let pos = match clean_whence {
        libc::SEEK_SET => {
            if offset < 0 {
                return -(libc::EINVAL as i64);
            }
            SeekFrom::Start(offset as u64)
        }
        libc::SEEK_CUR => SeekFrom::Current(offset),
        libc::SEEK_END => SeekFrom::End(offset),
        _ => return -(libc::EINVAL as i64),
    };
    match io.file.seek(pos) {
        Ok(p) => p as i64,
        Err(e) => -(e.raw_os_error().unwrap_or(libc::EIO) as i64),
    }
}

unsafe extern "C" fn get_videotoolbox_format(
    _ctx: *mut ff::AVCodecContext,
    pix_fmts: *const ff::AVPixelFormat,
) -> ff::AVPixelFormat {
    let mut p = pix_fmts;
    while !p.is_null() {
        let fmt = unsafe { *p };
        if fmt == ff::AVPixelFormat::AV_PIX_FMT_NONE {
            break;
        }
        if fmt == ff::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX {
            return fmt;
        }
        p = unsafe { p.add(1) };
    }
    // Fallback to first offered format if VideoToolbox isn't available for this stream.
    if !pix_fmts.is_null() {
        unsafe { *pix_fmts }
    } else {
        ff::AVPixelFormat::AV_PIX_FMT_NONE
    }
}

fn ff_err(code: c_int) -> String {
    let mut buf = [0i8; 256];
    unsafe {
        ff::av_strerror(code, buf.as_mut_ptr(), buf.len());
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

fn map_matrix(space: ff::AVColorSpace) -> ColorMatrix {
    match space {
        ff::AVColorSpace::AVCOL_SPC_BT470BG | ff::AVColorSpace::AVCOL_SPC_SMPTE170M => {
            ColorMatrix::Bt601
        }
        ff::AVColorSpace::AVCOL_SPC_BT2020_NCL | ff::AVColorSpace::AVCOL_SPC_BT2020_CL => {
            ColorMatrix::Bt2020Ncl
        }
        _ => ColorMatrix::Bt709,
    }
}

fn map_range(range: ff::AVColorRange) -> ColorRange {
    match range {
        ff::AVColorRange::AVCOL_RANGE_JPEG => ColorRange::Full,
        _ => ColorRange::Limited,
    }
}

fn map_transfer(trc: ff::AVColorTransferCharacteristic) -> ColorTransfer {
    match trc {
        ff::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084 => ColorTransfer::Pq,
        ff::AVColorTransferCharacteristic::AVCOL_TRC_ARIB_STD_B67 => ColorTransfer::Hlg,
        _ => ColorTransfer::Bt709,
    }
}

fn map_primaries(prim: ff::AVColorPrimaries) -> ColorPrimaries {
    match prim {
        ff::AVColorPrimaries::AVCOL_PRI_BT2020 => ColorPrimaries::Bt2020,
        _ => ColorPrimaries::Bt709,
    }
}

pub struct VideoDecoder {
    fmt_ctx: *mut ff::AVFormatContext,
    avio_ctx: *mut ff::AVIOContext,
    io_box: *mut ReadOnlyIo,
    codec_ctx: *mut ff::AVCodecContext,
    hw_device_ctx: *mut ff::AVBufferRef,
    pkt: *mut ff::AVPacket,
    stream_index: c_int,
    mode: DecodeMode,
    info: StreamInfo,
    hw_frames: u64,
    sw_frames: u64,
    hw_transfers: u64,
    flushing: bool,
    open_started: Instant,
    first_frame_ms: Option<f64>,
}

impl VideoDecoder {
    pub fn open(path: &Path, mode: DecodeMode) -> Result<Self, String> {
        let open_started = Instant::now();
        unsafe {
            ff::av_log_set_level(ff::AV_LOG_ERROR);
        }

        // Open strictly read-only in Rust; FFmpeg never sees the filesystem path.
        let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let len = file
            .metadata()
            .map_err(|e| format!("metadata {}: {e}", path.display()))?
            .len();

        let io_box = Box::into_raw(Box::new(ReadOnlyIo {
            file,
            len,
            bytes_read: AtomicU64::new(0),
            read_calls: AtomicU64::new(0),
        }));

        let avio_buf_size: usize = 256 * 1024;
        let avio_buf = unsafe { ff::av_malloc(avio_buf_size) as *mut u8 };
        if avio_buf.is_null() {
            unsafe { drop(Box::from_raw(io_box)) };
            return Err("av_malloc for AVIO buffer failed".into());
        }

        let avio_ctx = unsafe {
            ff::avio_alloc_context(
                avio_buf,
                avio_buf_size as c_int,
                0, // read-only
                io_box as *mut c_void,
                Some(avio_read_packet),
                None, // no write callback
                Some(avio_seek),
            )
        };
        if avio_ctx.is_null() {
            unsafe {
                ff::av_free(avio_buf as *mut c_void);
                drop(Box::from_raw(io_box));
            }
            return Err("avio_alloc_context failed".into());
        }

        let mut fmt_ctx = unsafe { ff::avformat_alloc_context() };
        if fmt_ctx.is_null() {
            unsafe {
                ff::av_freep(&mut (*avio_ctx).buffer as *mut *mut u8 as *mut c_void);
                ff::avio_context_free(&mut (avio_ctx as *mut ff::AVIOContext));
                drop(Box::from_raw(io_box));
            }
            return Err("avformat_alloc_context failed".into());
        }
        unsafe {
            (*fmt_ctx).pb = avio_ctx;
            (*fmt_ctx).flags |= ff::AVFMT_FLAG_CUSTOM_IO;
        }

        let ret = unsafe {
            ff::avformat_open_input(&mut fmt_ctx, ptr::null(), ptr::null(), ptr::null_mut())
        };
        if ret < 0 {
            unsafe {
                // On failure avformat_open_input frees fmt_ctx, but not our custom avio_ctx.
                if !(*avio_ctx).buffer.is_null() {
                    ff::av_freep(&mut (*avio_ctx).buffer as *mut *mut u8 as *mut c_void);
                }
                let mut avio = avio_ctx;
                ff::avio_context_free(&mut avio);
                drop(Box::from_raw(io_box));
            }
            return Err(format!("avformat_open_input: {}", ff_err(ret)));
        }

        let mut decoder = Self {
            fmt_ctx,
            avio_ctx,
            io_box,
            codec_ctx: ptr::null_mut(),
            hw_device_ctx: ptr::null_mut(),
            pkt: ptr::null_mut(),
            stream_index: -1,
            mode,
            info: StreamInfo {
                codec_name: String::new(),
                width: 0,
                height: 0,
                fps: 60.0,
                time_base_num: 1,
                time_base_den: 60,
                duration_secs: 0.0,
                base_color: ColorDesc::default(),
            },
            hw_frames: 0,
            sw_frames: 0,
            hw_transfers: 0,
            flushing: false,
            open_started,
            first_frame_ms: None,
        };

        let ret = unsafe {
            // Cap stream-info probing: MOV/MP4 moov already carries codec/size/color tags,
            // and default 5 MB / 5 s probing reads ~20 MB of high-bitrate ProRes frames on open.
            (*decoder.fmt_ctx).probesize = 512 * 1024;
            (*decoder.fmt_ctx).max_analyze_duration = 50_000;
            ff::avformat_find_stream_info(decoder.fmt_ctx, ptr::null_mut())
        };
        if ret < 0 {
            return Err(format!("avformat_find_stream_info: {}", ff_err(ret)));
        }

        let mut codec_ptr: *const ff::AVCodec = ptr::null();
        let stream_index = unsafe {
            ff::av_find_best_stream(
                decoder.fmt_ctx,
                ff::AVMediaType::AVMEDIA_TYPE_VIDEO,
                -1,
                -1,
                &mut codec_ptr,
                0,
            )
        };
        if stream_index < 0 || codec_ptr.is_null() {
            return Err(format!("av_find_best_stream: {}", ff_err(stream_index)));
        }
        decoder.stream_index = stream_index;

        let stream = unsafe { *(*decoder.fmt_ctx).streams.add(stream_index as usize) };
        let par = unsafe { &*(*stream).codecpar };

        let codec_ctx = unsafe { ff::avcodec_alloc_context3(codec_ptr) };
        if codec_ctx.is_null() {
            return Err("avcodec_alloc_context3 failed".into());
        }
        decoder.codec_ctx = codec_ctx;

        let ret = unsafe { ff::avcodec_parameters_to_context(codec_ctx, par) };
        if ret < 0 {
            return Err(format!("avcodec_parameters_to_context: {}", ff_err(ret)));
        }

        match mode {
            DecodeMode::ZeroCopy | DecodeMode::CpuTransfer => {
                let ret = unsafe {
                    ff::av_hwdevice_ctx_create(
                        &mut decoder.hw_device_ctx,
                        ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VIDEOTOOLBOX,
                        ptr::null(),
                        ptr::null_mut(),
                        0,
                    )
                };
                if ret < 0 {
                    return Err(format!("av_hwdevice_ctx_create(videotoolbox): {}", ff_err(ret)));
                }
                unsafe {
                    (*codec_ctx).hw_device_ctx = ff::av_buffer_ref(decoder.hw_device_ctx);
                    (*codec_ctx).get_format = Some(get_videotoolbox_format);
                }
            }
            DecodeMode::Software => {
                unsafe {
                    (*codec_ctx).thread_count = 0; // auto multi-thread
                }
            }
        }

        let ret = unsafe { ff::avcodec_open2(codec_ctx, codec_ptr, ptr::null_mut()) };
        if ret < 0 {
            return Err(format!("avcodec_open2: {}", ff_err(ret)));
        }

        let pkt = unsafe { ff::av_packet_alloc() };
        if pkt.is_null() {
            return Err("av_packet_alloc failed".into());
        }
        decoder.pkt = pkt;

        let codec_name = unsafe { CStr::from_ptr((*codec_ptr).name) }
            .to_string_lossy()
            .into_owned();
        let fps = unsafe {
            let r = (*stream).avg_frame_rate;
            if r.den > 0 && r.num > 0 {
                r.num as f64 / r.den as f64
            } else {
                let rr = (*stream).r_frame_rate;
                if rr.den > 0 && rr.num > 0 {
                    rr.num as f64 / rr.den as f64
                } else {
                    60.0
                }
            }
        };
        let duration_secs = unsafe {
            let d = (*decoder.fmt_ctx).duration;
            if d > 0 {
                d as f64 / ff::AV_TIME_BASE as f64
            } else {
                0.0
            }
        };

        let base_color = ColorDesc {
            matrix: map_matrix(par.color_space),
            range: map_range(par.color_range),
            transfer: map_transfer(par.color_trc),
            primaries: map_primaries(par.color_primaries),
            layout: PlaneLayout::SemiPlanar2,
            alignment: BitAlignment::Bits10Msb,
            width: par.width.max(0) as u32,
            height: par.height.max(0) as u32,
        };

        decoder.info = StreamInfo {
            codec_name,
            width: par.width.max(0) as u32,
            height: par.height.max(0) as u32,
            fps,
            time_base_num: unsafe { (*stream).time_base.num },
            time_base_den: unsafe { (*stream).time_base.den },
            duration_secs,
            base_color,
        };

        Ok(decoder)
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn mode(&self) -> DecodeMode {
        self.mode
    }

    pub fn first_frame_ms(&self) -> Option<f64> {
        self.first_frame_ms
    }

    pub fn counters(&self) -> DecodeCounters {
        let io = unsafe { &*self.io_box };
        DecodeCounters {
            hw_frames: self.hw_frames,
            sw_frames: self.sw_frames,
            hw_transfers: self.hw_transfers,
            bytes_read: io.bytes_read.load(Ordering::Relaxed),
            read_calls: io.read_calls.load(Ordering::Relaxed),
        }
    }

    /// Seek back to the start of the clip so short clips can loop cleanly.
    pub fn seek_start(&mut self) -> Result<(), String> {
        let ret = unsafe {
            ff::av_seek_frame(
                self.fmt_ctx,
                self.stream_index,
                0,
                ff::AVSEEK_FLAG_BACKWARD,
            )
        };
        if ret < 0 {
            return Err(format!("av_seek_frame(0): {}", ff_err(ret)));
        }
        unsafe {
            ff::avcodec_flush_buffers(self.codec_ctx);
        }
        self.flushing = false;
        Ok(())
    }

    /// Derive a `ColorDesc` for a decoded frame (combining stream defaults with per-frame tags).
    pub fn frame_color_desc(&self, frame: &AvFrame) -> ColorDesc {
        let f = unsafe { &*frame.as_ptr() };
        let mut c = self.info.base_color;
        c.width = frame.width();
        c.height = frame.height();
        if f.colorspace != ff::AVColorSpace::AVCOL_SPC_UNSPECIFIED {
            c.matrix = map_matrix(f.colorspace);
        }
        if f.color_range != ff::AVColorRange::AVCOL_RANGE_UNSPECIFIED {
            c.range = map_range(f.color_range);
        }
        if f.color_trc != ff::AVColorTransferCharacteristic::AVCOL_TRC_UNSPECIFIED {
            c.transfer = map_transfer(f.color_trc);
        }
        if f.color_primaries != ff::AVColorPrimaries::AVCOL_PRI_UNSPECIFIED {
            c.primaries = map_primaries(f.color_primaries);
        }
        c
    }

    /// Decode the next video frame. Returns `Ok(None)` at EOF.
    pub fn next_frame(&mut self) -> Result<Option<AvFrame>, String> {
        let mut frame = AvFrame::new_empty()?;

        loop {
            let ret = unsafe { ff::avcodec_receive_frame(self.codec_ctx, frame.as_mut_ptr()) };
            if ret == 0 {
                if self.first_frame_ms.is_none() {
                    self.first_frame_ms = Some(self.open_started.elapsed().as_secs_f64() * 1000.0);
                }
                if frame.is_videotoolbox() {
                    self.hw_frames += 1;
                    if self.mode == DecodeMode::CpuTransfer {
                        let mut sw = AvFrame::new_empty()?;
                        let tret = unsafe {
                            ff::av_hwframe_transfer_data(sw.as_mut_ptr(), frame.as_ptr(), 0)
                        };
                        if tret < 0 {
                            return Err(format!("av_hwframe_transfer_data: {}", ff_err(tret)));
                        }
                        unsafe {
                            (*sw.as_mut_ptr()).pts = (*frame.as_ptr()).pts;
                            (*sw.as_mut_ptr()).colorspace = (*frame.as_ptr()).colorspace;
                            (*sw.as_mut_ptr()).color_range = (*frame.as_ptr()).color_range;
                            (*sw.as_mut_ptr()).color_trc = (*frame.as_ptr()).color_trc;
                            (*sw.as_mut_ptr()).color_primaries = (*frame.as_ptr()).color_primaries;
                        }
                        self.hw_transfers += 1;
                        return Ok(Some(sw));
                    }
                } else {
                    self.sw_frames += 1;
                }
                return Ok(Some(frame));
            }

            if ret == ff::AVERROR_EOF {
                return Ok(None);
            }

            if ret != ff::AVERROR(libc::EAGAIN) {
                return Err(format!("avcodec_receive_frame: {}", ff_err(ret)));
            }

            if self.flushing {
                return Ok(None);
            }

            // Read packets until we send one video packet (or hit EOF and flush).
            loop {
                unsafe { ff::av_packet_unref(self.pkt) };
                let r = unsafe { ff::av_read_frame(self.fmt_ctx, self.pkt) };
                if r == ff::AVERROR_EOF {
                    self.flushing = true;
                    let s = unsafe { ff::avcodec_send_packet(self.codec_ctx, ptr::null()) };
                    if s < 0 && s != ff::AVERROR_EOF {
                        return Err(format!("avcodec_send_packet(flush): {}", ff_err(s)));
                    }
                    break;
                }
                if r < 0 {
                    return Err(format!("av_read_frame: {}", ff_err(r)));
                }
                if unsafe { (*self.pkt).stream_index } != self.stream_index {
                    continue;
                }
                let s = unsafe { ff::avcodec_send_packet(self.codec_ctx, self.pkt) };
                unsafe { ff::av_packet_unref(self.pkt) };
                if s < 0 {
                    return Err(format!("avcodec_send_packet: {}", ff_err(s)));
                }
                break;
            }
        }
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        unsafe {
            if !self.pkt.is_null() {
                ff::av_packet_free(&mut self.pkt);
            }
            if !self.codec_ctx.is_null() {
                ff::avcodec_free_context(&mut self.codec_ctx);
            }
            if !self.hw_device_ctx.is_null() {
                ff::av_buffer_unref(&mut self.hw_device_ctx);
            }
            if !self.fmt_ctx.is_null() {
                (*self.fmt_ctx).pb = ptr::null_mut();
                ff::avformat_close_input(&mut self.fmt_ctx);
            }
            if !self.avio_ctx.is_null() {
                if !(*self.avio_ctx).buffer.is_null() {
                    ff::av_freep(&mut (*self.avio_ctx).buffer as *mut *mut u8 as *mut c_void);
                }
                ff::avio_context_free(&mut self.avio_ctx);
            }
            if !self.io_box.is_null() {
                drop(Box::from_raw(self.io_box));
                self.io_box = ptr::null_mut();
            }
        }
    }
}

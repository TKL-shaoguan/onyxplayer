//! Native AV1 decoding through dav1d, loaded at run time.
//!
//! # Why hand-written FFI instead of the dav1d crate
//!
//! This project builds offline against a vendored crate set that does not
//! contain dav1d or dav1d-sys, so adding them is not possible here. Loading
//! libdav1d with libloading also satisfies a project constraint the crate could
//! not: no compile-time dependency on the decoder library, so a machine without
//! libdav1d still starts and plays everything else.
//!
//! The declarations below are transcribed from the dav1d 1.5.5 public headers
//! (dav1d.h, data.h, picture.h, common.h; BSD-2-Clause). Two guards keep the
//! transcription honest at run time:
//!
//! * dav1d_version_api() must report major version 1, otherwise the backend
//!   refuses to load and playback stays on the FFmpeg path;
//! * the first decoded picture is validated (size, bit depth, layout, stride)
//!   before any pixel is touched.
//!
//! # What it deliberately does not do
//!
//! Frame rotation from the container display matrix is not applied here; the
//! backend is only chosen for streams without rotation (see
//! backend::VideoPath::open), because a rotated AV1 phone video would otherwise
//! come out sideways. Colour handling matches the FFmpeg path exactly: swscale
//! with its default matrix and range, so switching backends does not shift
//! colours.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;

use ffmpeg_sys_next as sys;
use libloading::Library;

use super::backend::{
    BackendKind, DecodeError, DecodedFrame, EncodedPacket, FrameData, VideoDecodeBackend,
};
use super::{FramePool, MediaResult};

/// dav1d API major version the declarations below were transcribed from.
///
/// dav1d versions its *API* separately from the library (1.5.5 ships API 7.0.0);
/// a different major means a struct layout we have not verified, so the backend
/// refuses to load rather than risk reading past a field.
const SUPPORTED_API_MAJOR: u32 = 7;

/// DAV1D_ERR negates the POSIX code on platforms where EPERM > 0 (Linux).
fn dav1d_err(e: i32) -> i32 {
    -e
}

fn is_again(code: i32) -> bool {
    code == dav1d_err(libc::EAGAIN)
}

#[repr(C)]
struct Dav1dContext {
    _private: [u8; 0],
}

#[repr(C)]
struct Dav1dRef {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Dav1dUserData {
    data: *const u8,
    r#ref: *mut Dav1dRef,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Dav1dDataProps {
    timestamp: i64,
    duration: i64,
    offset: i64,
    size: usize,
    user_data: Dav1dUserData,
}

#[repr(C)]
struct Dav1dData {
    data: *const u8,
    sz: usize,
    r#ref: *mut Dav1dRef,
    m: Dav1dDataProps,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Dav1dPictureParameters {
    w: i32,
    h: i32,
    layout: i32,
    bpc: i32,
}

#[repr(C)]
struct Dav1dPicture {
    seq_hdr: *mut c_void,
    frame_hdr: *mut c_void,
    data: [*mut c_void; 3],
    /// Luma stride in stride[0], chroma stride in stride[1] (shared by U/V).
    stride: [isize; 2],
    p: Dav1dPictureParameters,
    m: Dav1dDataProps,
    content_light: *mut c_void,
    mastering_display: *mut c_void,
    itut_t35: *mut c_void,
    n_itut_t35: usize,
    reserved: [usize; 4],
    frame_hdr_ref: *mut Dav1dRef,
    seq_hdr_ref: *mut Dav1dRef,
    content_light_ref: *mut Dav1dRef,
    mastering_display_ref: *mut Dav1dRef,
    itut_t35_ref: *mut Dav1dRef,
    reserved_ref: [usize; 4],
    r#ref: *mut Dav1dRef,
    allocator_data: *mut c_void,
}

#[repr(C)]
struct Dav1dPicAllocator {
    cookie: *mut c_void,
    alloc_picture_callback: *mut c_void,
    release_picture_callback: *mut c_void,
}

#[repr(C)]
struct Dav1dLogger {
    cookie: *mut c_void,
    callback: *mut c_void,
}

#[repr(C)]
struct Dav1dSettings {
    n_threads: i32,
    max_frame_delay: i32,
    apply_grain: i32,
    operating_point: i32,
    all_layers: i32,
    frame_size_limit: u32,
    allocator: Dav1dPicAllocator,
    logger: Dav1dLogger,
    strict_std_compliance: i32,
    output_invisible_frames: i32,
    inloop_filters: i32,
    decode_frame_type: i32,
    reserved: [u8; 16],
}

type FnDefaultSettings = unsafe extern "C" fn(*mut Dav1dSettings);
type FnOpen = unsafe extern "C" fn(*mut *mut Dav1dContext, *const Dav1dSettings) -> i32;
type FnSendData = unsafe extern "C" fn(*mut Dav1dContext, *mut Dav1dData) -> i32;
type FnGetPicture = unsafe extern "C" fn(*mut Dav1dContext, *mut Dav1dPicture) -> i32;
type FnClose = unsafe extern "C" fn(*mut *mut Dav1dContext);
type FnDataCreate = unsafe extern "C" fn(*mut Dav1dData, usize) -> *mut u8;
type FnDataUnref = unsafe extern "C" fn(*mut Dav1dData);
type FnPictureUnref = unsafe extern "C" fn(*mut Dav1dPicture);
type FnFlush = unsafe extern "C" fn(*mut Dav1dContext);
type FnVersionApi = unsafe extern "C" fn() -> u32;
type FnVersion = unsafe extern "C" fn() -> *const std::ffi::c_char;

/// Loaded libdav1d and the function pointers this backend uses.
struct Dav1dLib {
    /// Owns the dlopen handle; the pointers below point into it.
    _lib: Library,
    default_settings: FnDefaultSettings,
    open: FnOpen,
    send_data: FnSendData,
    get_picture: FnGetPicture,
    close: FnClose,
    data_create: FnDataCreate,
    data_unref: FnDataUnref,
    picture_unref: FnPictureUnref,
    flush: FnFlush,
    version: FnVersion,
}

impl Dav1dLib {
    fn load() -> Option<Self> {
        // Versioned soname first: it is what distributions ship, and it cannot
        // resolve to a development-package symlink pointing elsewhere.
        let lib = ["libdav1d.so.7", "libdav1d.so"]
            .iter()
            .find_map(|name| unsafe { Library::new(name).ok() })?;

        // SAFETY: every symbol is looked up by its exact C name and used only
        // with the signatures declared above, which mirror the 1.x headers.
        unsafe {
            let version_api: FnVersionApi = *lib.get(b"dav1d_version_api\0").ok()?;
            let major = (version_api() >> 16) & 0xff;
            if major != SUPPORTED_API_MAJOR {
                log::warn!(
                    "libdav1d API 主版本 {major} 与内置声明 ({SUPPORTED_API_MAJOR}) 不符，放弃原生 dav1d 后端（不影响播放，改用 FFmpeg）"
                );
                return None;
            }
            Some(Self {
                default_settings: *lib.get(b"dav1d_default_settings\0").ok()?,
                open: *lib.get(b"dav1d_open\0").ok()?,
                send_data: *lib.get(b"dav1d_send_data\0").ok()?,
                get_picture: *lib.get(b"dav1d_get_picture\0").ok()?,
                close: *lib.get(b"dav1d_close\0").ok()?,
                data_create: *lib.get(b"dav1d_data_create\0").ok()?,
                data_unref: *lib.get(b"dav1d_data_unref\0").ok()?,
                picture_unref: *lib.get(b"dav1d_picture_unref\0").ok()?,
                flush: *lib.get(b"dav1d_flush\0").ok()?,
                version: *lib.get(b"dav1d_version\0").ok()?,
                _lib: lib,
            })
        }
    }

    fn version_string(&self) -> String {
        // SAFETY: dav1d_version returns a static NUL-terminated string.
        unsafe {
            let p = (self.version)();
            if p.is_null() {
                "unknown".to_string()
            } else {
                std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }
}

/// The process-wide libdav1d handle, loaded once.
fn library() -> Option<&'static Dav1dLib> {
    static LIB: OnceLock<Option<Dav1dLib>> = OnceLock::new();
    LIB.get_or_init(|| {
        let lib = Dav1dLib::load();
        if let Some(l) = &lib {
            log::info!("原生 dav1d 后端可用：libdav1d {}", l.version_string());
        }
        lib
    })
    .as_ref()
}

/// Whether a usable libdav1d is present on this machine.
pub fn available() -> bool {
    library().is_some()
}
// ---------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------

pub struct Dav1dVideoBackend {
    lib: &'static Dav1dLib,
    ctx: *mut Dav1dContext,
    /// Pictures dav1d handed over while making room for input. They are
    /// converted on the next receive, where the frame pool is available.
    raw_pending: VecDeque<Dav1dPicture>,
    /// Converted frames not yet collected by the caller.
    pending: VecDeque<DecodedFrame>,
    sws: *mut sys::SwsContext,
    sws_key: (i32, i32, i32),
    width: usize,
    height: usize,
}

// SAFETY: the context is created, driven and dropped on the single decode
// thread; no field is shared across threads.
unsafe impl Send for Dav1dVideoBackend {}

impl Dav1dVideoBackend {
    /// Create a decoder for an AV1 stream.
    ///
    /// threads follows the user's thread setting (0 lets dav1d pick one per
    /// logical core, which is its own default too).
    pub fn open(threads: u32) -> MediaResult<Self> {
        let lib = library().ok_or_else(|| "libdav1d 不可用".to_string())?;

        // SAFETY: settings is a zeroed struct of the exact declared size, filled
        // by dav1d_default_settings before the two overrides below.
        unsafe {
            let mut settings: Dav1dSettings = std::mem::zeroed();
            (lib.default_settings)(&mut settings);
            settings.n_threads = threads as i32;
            // Default matches what the engine sees today through FFmpeg's
            // libdav1d wrapper (dav1d's own auto value), so switching backends
            // does not change how far frames trail the playhead. 1 shortens the
            // queue (lower send-to-frame latency) at the cost of pipelining;
            // the env override exists for that trade-off and for benchmarking.
            settings.max_frame_delay = std::env::var("ONYX_DAV1D_FRAME_DELAY")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);

            let mut ctx: *mut Dav1dContext = ptr::null_mut();
            let ret = (lib.open)(&mut ctx, &settings);
            if ret < 0 || ctx.is_null() {
                return Err(format!("dav1d_open 失败: {ret}"));
            }
            Ok(Self {
                lib,
                ctx,
                raw_pending: VecDeque::new(),
                pending: VecDeque::new(),
                sws: ptr::null_mut(),
                sws_key: (-1, -1, -1),
                width: 0,
                height: 0,
            })
        }
    }

    fn runtime(&self, msg: impl std::fmt::Display) -> DecodeError {
        DecodeError::Runtime {
            backend: "dav1d".to_string(),
            msg: msg.to_string(),
        }
    }

    /// Copy one packet into a dav1d-owned buffer and push it in, draining
    /// pictures whenever the input queue is full.
    fn push_input(&mut self, data: &[u8], pts_us: i64) -> Result<(), DecodeError> {
        // SAFETY: dav1d_data_create allocates and fills a reference-counted
        // buffer owned by buf; we write only inside its size and always release
        // it before returning.
        unsafe {
            let mut buf: Dav1dData = std::mem::zeroed();
            let dst = (self.lib.data_create)(&mut buf, data.len());
            if dst.is_null() {
                return Err(self.runtime("dav1d_data_create 失败（内存不足）"));
            }
            ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            buf.m.timestamp = if pts_us < 0 { i64::MIN } else { pts_us };
            buf.m.offset = -1;
            buf.m.size = data.len();

            loop {
                let ret = (self.lib.send_data)(self.ctx, &mut buf);
                if ret == 0 {
                    break;
                }
                if is_again(ret) {
                    // Input queue full: pull a picture to make room.
                    if !self.pull_raw()? {
                        (self.lib.data_unref)(&mut buf);
                        return Err(self.runtime("dav1d 输入队列无法消费当前包"));
                    }
                    continue;
                }
                (self.lib.data_unref)(&mut buf);
                return Err(self.runtime(format!("dav1d_send_data 失败: {ret}")));
            }
            (self.lib.data_unref)(&mut buf);
            Ok(())
        }
    }

    /// Fetch one picture if dav1d has one ready; false means EAGAIN.
    ///
    /// The returned reference belongs to us and is released by convert_pending,
    /// reset or Drop - exactly once.
    fn pull_raw(&mut self) -> Result<bool, DecodeError> {
        // SAFETY: pic is zeroed and filled by dav1d_get_picture on success.
        unsafe {
            let mut pic: Dav1dPicture = std::mem::zeroed();
            let ret = (self.lib.get_picture)(self.ctx, &mut pic);
            if is_again(ret) {
                return Ok(false);
            }
            if ret < 0 {
                return Err(self.runtime(format!("dav1d_get_picture 失败: {ret}")));
            }
            self.raw_pending.push_back(pic);
            Ok(true)
        }
    }

    /// Convert every held picture into an RGBA frame.
    fn convert_pending(&mut self, pool: &FramePool) -> Result<(), DecodeError> {
        while let Some(mut pic) = self.raw_pending.pop_front() {
            let converted = self.convert(&pic, pool);
            // SAFETY: the reference came from pull_raw and is released exactly
            // once here, whatever convert returned.
            unsafe { (self.lib.picture_unref)(&mut pic) };
            self.pending.push_back(converted?);
        }
        Ok(())
    }

    /// Copy a planar YUV picture into the RGBA buffer the renderer expects.
    fn convert(
        &mut self,
        pic: &Dav1dPicture,
        pool: &FramePool,
    ) -> Result<DecodedFrame, DecodeError> {
        let w = pic.p.w.max(1) as usize;
        let h = pic.p.h.max(1) as usize;
        let Some(src_fmt) = source_format(pic.p.layout, pic.p.bpc) else {
            return Err(self.runtime(format!(
                "dav1d 输出格式不支持: layout {}, {} bpc",
                pic.p.layout, pic.p.bpc
            )));
        };
        // A wrong struct layout surfaces here, before any pixel is read.
        if w > 16384 || h > 16384 || (pic.stride[0] as usize) < w {
            return Err(self.runtime(format!(
                "dav1d 图像参数异常（{w}x{h}, stride {}）",
                pic.stride[0]
            )));
        }

        // SAFETY: the scaler is rebuilt whenever geometry or pixel format
        // changes; its source planes stay valid until the caller unrefs.
        unsafe {
            if self.sws.is_null() || self.sws_key != (w as i32, h as i32, src_fmt as i32) {
                if !self.sws.is_null() {
                    sys::sws_freeContext(self.sws);
                }
                self.sws = sys::sws_getContext(
                    w as i32,
                    h as i32,
                    src_fmt,
                    w as i32,
                    h as i32,
                    sys::AVPixelFormat::AV_PIX_FMT_RGBA,
                    super::consts::SWS_BILINEAR,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                );
                if self.sws.is_null() {
                    return Err(self.runtime("sws_getContext 失败"));
                }
                self.sws_key = (w as i32, h as i32, src_fmt as i32);
            }
        }
        self.width = w;
        self.height = h;

        let mut buf = pool.acquire(w * h * 4);
        // SAFETY: the destination is exactly w*h*4 bytes, the source strides
        // come from dav1d for this picture, and both stay valid for the call.
        unsafe {
            let src_data: [*const u8; 4] = [
                pic.data[0] as *const u8,
                pic.data[1] as *const u8,
                pic.data[2] as *const u8,
                ptr::null(),
            ];
            let src_stride: [i32; 4] = [
                pic.stride[0] as i32,
                pic.stride[1] as i32,
                pic.stride[1] as i32,
                0,
            ];
            let mut dst_data: [*mut u8; 4] = [
                buf.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            ];
            let mut dst_stride: [i32; 4] = [(w * 4) as i32, 0, 0, 0];
            sys::sws_scale(
                self.sws,
                src_data.as_ptr(),
                src_stride.as_ptr(),
                0,
                h as i32,
                dst_data.as_mut_ptr(),
                dst_stride.as_mut_ptr(),
            );
        }

        let ts = pic.m.timestamp;
        Ok(DecodedFrame {
            pts_us: if ts == i64::MIN { -1 } else { ts },
            width: w,
            height: h,
            data: FrameData::Cpu { buf },
        })
    }
}

/// Map dav1d's layout + bit depth onto the pixel format swscale reads.
fn source_format(layout: i32, bpc: i32) -> Option<sys::AVPixelFormat> {
    use sys::AVPixelFormat as F;
    Some(match (layout, bpc) {
        (0, 8) => F::AV_PIX_FMT_GRAY8,
        (0, 10) => F::AV_PIX_FMT_GRAY10LE,
        (0, 12) => F::AV_PIX_FMT_GRAY12LE,
        (1, 8) => F::AV_PIX_FMT_YUV420P,
        (1, 10) => F::AV_PIX_FMT_YUV420P10LE,
        (1, 12) => F::AV_PIX_FMT_YUV420P12LE,
        (2, 8) => F::AV_PIX_FMT_YUV422P,
        (2, 10) => F::AV_PIX_FMT_YUV422P10LE,
        (2, 12) => F::AV_PIX_FMT_YUV422P12LE,
        (3, 8) => F::AV_PIX_FMT_YUV444P,
        (3, 10) => F::AV_PIX_FMT_YUV444P10LE,
        (3, 12) => F::AV_PIX_FMT_YUV444P12LE,
        _ => return None,
    })
}

impl VideoDecodeBackend for Dav1dVideoBackend {
    fn name(&self) -> &str {
        "dav1d"
    }

    fn kind(&self) -> BackendKind {
        BackendKind::Software
    }

    fn send_packet(&mut self, pkt: &EncodedPacket) -> Result<(), DecodeError> {
        if pkt.data().is_empty() {
            return Ok(());
        }
        let (data, pts) = (pkt.data(), pkt.pts_us);
        self.push_input(data, pts)
    }

    fn receive_frame(&mut self, pool: &FramePool) -> Result<Option<DecodedFrame>, DecodeError> {
        loop {
            self.convert_pending(pool)?;
            if !self.pending.is_empty() {
                break;
            }
            if !self.pull_raw()? {
                break;
            }
        }
        Ok(self.pending.pop_front())
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        // End of stream: pull everything dav1d still holds; the next receive
        // turns the raw pictures into frames.
        while self.pull_raw()? {}
        Ok(())
    }

    fn reset(&mut self) {
        self.pending.clear();
        while let Some(mut pic) = self.raw_pending.pop_front() {
            // SAFETY: each picture reference is ours and released once.
            unsafe { (self.lib.picture_unref)(&mut pic) };
        }
        // SAFETY: flush clears the state of our own context only.
        unsafe { (self.lib.flush)(self.ctx) };
    }

    fn output_size(&self) -> (usize, usize) {
        (self.width, self.height)
    }
}

impl Drop for Dav1dVideoBackend {
    fn drop(&mut self) {
        // SAFETY: handles are exclusively owned and freed exactly once.
        unsafe {
            if !self.sws.is_null() {
                sys::sws_freeContext(self.sws);
            }
            while let Some(mut pic) = self.raw_pending.pop_front() {
                (self.lib.picture_unref)(&mut pic);
            }
            if !self.ctx.is_null() {
                (self.lib.close)(&mut self.ctx);
            }
        }
    }
}

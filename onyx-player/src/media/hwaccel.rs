//! Hardware decoding setup (VAAPI / CUDA / Vulkan, whichever the build and
//! machine offer).
//!
//! The flow is the one documented by FFmpeg:
//! 1. enumerate device types and create an `AVBufferRef` device context,
//! 2. find a `AVCodecHWConfig` for that device type (this also tells us which
//!    hardware pixel format the decoder will emit),
//! 3. install a `get_format` callback that picks that pixel format,
//! 4. after `avcodec_receive_frame`, call `av_hwframe_transfer_data` to get a
//!    normal system-memory frame for scaling.
//!
//! Failure at any step is non-fatal: the caller falls back to software decoding.

use std::cell::Cell;
use std::ffi::CStr;
use std::ptr;

use ffmpeg_sys_next as sys;

thread_local! {
    /// Pixel format the `get_format` callback should choose.
    ///
    /// `AVCodecContext.get_format` is a bare C function pointer with no user-data
    /// argument, so the requested format has to reach it through global state.
    /// It is thread-local rather than process-wide: libav calls `get_format`
    /// on the thread that opened/drives the codec, and this player opens every
    /// codec on the single decode thread. A thread-local keeps a second decoder
    /// (thumbnailer, picture-in-picture, a test harness) from overwriting this
    /// one's target.
    static TARGET_PIX_FMT: Cell<i32> = const { Cell::new(-1) };
}

pub struct HwDevice {
    /// Human-readable backend name such as "vaapi" (shown in the status bar).
    pub name: String,
    ctx: *mut sys::AVBufferRef,
    pix_fmt: sys::AVPixelFormat,
}

// SAFETY: `HwDevice` exclusively owns its `AVBufferRef` device context and is
// moved with the decoder to the single decode thread; libav reference counting
// keeps the underlying device usable from that one thread.
unsafe impl Send for HwDevice {}

impl Drop for HwDevice {
    fn drop(&mut self) {
        // SAFETY: unrefs the buffer this struct owns; the pointer is null-checked
        // and cleared by `av_buffer_unref`.
        unsafe {
            if !self.ctx.is_null() {
                sys::av_buffer_unref(&mut self.ctx);
            }
        }
    }
}

/// Human-readable list of hardware device types this FFmpeg build knows about.
pub fn available_types() -> Vec<(sys::AVHWDeviceType, String)> {
    let mut out = Vec::new();
    // SAFETY: this only reads libav's static device-type table; every name
    // pointer is null-checked before building a `CStr`.
    unsafe {
        let mut ty = sys::av_hwdevice_iterate_types(sys::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE);
        while ty != sys::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE {
            let name_ptr = sys::av_hwdevice_get_type_name(ty);
            let name = if name_ptr.is_null() {
                format!("{ty:?}")
            } else {
                CStr::from_ptr(name_ptr).to_string_lossy().to_string()
            };
            out.push((ty, name));
            ty = sys::av_hwdevice_iterate_types(ty);
        }
    }
    out
}

/// The `AVCodecHWConfig` pixel format for `codec` + `device_type`, if the codec
/// supports device-context hardware decoding.
fn hw_pix_fmt(
    codec: *const sys::AVCodec,
    device_type: sys::AVHWDeviceType,
) -> Option<sys::AVPixelFormat> {
    if codec.is_null() {
        return None;
    }
    // SAFETY: `codec` is a live descriptor (null rejected above);
    // `avcodec_get_hw_config` returns either a valid entry or null.
    unsafe {
        let mut i = 0;
        loop {
            let cfg = sys::avcodec_get_hw_config(codec, i);
            if cfg.is_null() {
                return None;
            }
            let methods = (*cfg).methods;
            let dev_ok = (*cfg).device_type == device_type;
            let method_ok = (methods & (sys::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32)) != 0;
            if dev_ok && method_ok && (*cfg).pix_fmt != sys::AVPixelFormat::AV_PIX_FMT_NONE {
                return Some((*cfg).pix_fmt);
            }
            i += 1;
        }
    }
}

/// Hardware device types to try, in priority order.
///
/// VA-API covers Intel and AMD (and NVIDIA through nvidia-vaapi-driver); CUDA
/// is how libavcodec drives NVDEC on NVIDIA. Vulkan Video is deliberately not
/// in the automatic order: its FFmpeg integration is still young, so it is
/// only tried when asked for explicitly (`ONYX_HW_BACKEND=vulkan`).
///
/// `ONYX_HW_BACKEND=none` disables hardware probing entirely; any other
/// unknown value keeps the automatic order so a typo cannot disable decoding
/// acceleration silently at startup.
fn candidate_types() -> Vec<sys::AVHWDeviceType> {
    match std::env::var("ONYX_HW_BACKEND").ok().as_deref() {
        Some("none") | Some("off") => Vec::new(),
        Some("vaapi") => vec![sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI],
        Some("cuda") | Some("nvdec") => vec![sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA],
        Some("vulkan") => vec![sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN],
        _ => vec![
            sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA,
        ],
    }
}

/// Try to create a hardware device usable by `codec`.
///
/// Order: VA-API, then NVDEC through CUDA; Vulkan only when explicitly
/// requested. Failure is silent from the user's point of view: it is logged at
/// info level and the caller keeps the software path.
pub fn create(codec: *const sys::AVCodec) -> Option<HwDevice> {
    for ty in candidate_types() {
        let Some(pix_fmt) = hw_pix_fmt(codec, ty) else {
            continue;
        };
        let mut ctx: *mut sys::AVBufferRef = ptr::null_mut();
        // A null device name lets FFmpeg pick the default render node
        // (/dev/dri/renderD128 for VAAPI).
        // SAFETY: `ctx` starts null; libav either fills it with an owned device
        // reference or leaves it null (checked below). A null device name asks
        // libav to pick the default render node.
        let ret =
            unsafe { sys::av_hwdevice_ctx_create(&mut ctx, ty, ptr::null(), ptr::null_mut(), 0) };
        if ret < 0 || ctx.is_null() {
            log::info!(
                "hardware device {ty:?} unavailable: {}",
                super::av_error(ret)
            );
            continue;
        }
        let name = unsafe {
            // SAFETY: returns a static string for a valid device type or null,
            // which is checked before building the `CStr`.
            let p = sys::av_hwdevice_get_type_name(ty);
            if p.is_null() {
                format!("{ty:?}")
            } else {
                CStr::from_ptr(p).to_string_lossy().to_string()
            }
        };
        // "CUDA" is the libav device type; what decodes the video is NVDEC.
        // Name it for what the user sees in the status bar.
        let name = if ty == sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA {
            "nvdec".to_string()
        } else {
            name
        };
        log::info!("using hardware decoder: {name} ({pix_fmt:?})");
        return Some(HwDevice { name, ctx, pix_fmt });
    }
    None
}

/// `get_format` callback: prefer our hardware format, otherwise the first
/// software format offered, so a failed hardware path still decodes.
///
/// # Safety
///
/// Called by libav once per codec open with a null-terminated `fmts` array of
/// valid pixel formats; the loop stops at the sentinel and never advances past
/// it.
unsafe extern "C" fn get_format(
    _ctx: *mut sys::AVCodecContext,
    fmts: *const sys::AVPixelFormat,
) -> sys::AVPixelFormat {
    let want = TARGET_PIX_FMT.with(Cell::get);
    let mut p = fmts;
    let mut first_sw = sys::AVPixelFormat::AV_PIX_FMT_NONE;
    let mut found_sw = false;
    while !p.is_null() && *p != sys::AVPixelFormat::AV_PIX_FMT_NONE {
        let f = *p;
        if want >= 0 && f as i32 == want {
            return f;
        }
        if !found_sw && !is_hw_format(f) {
            first_sw = f;
            found_sw = true;
        }
        p = p.add(1);
    }
    if found_sw {
        first_sw
    } else {
        sys::AVPixelFormat::AV_PIX_FMT_NONE
    }
}

/// Whether a pixel format lives in GPU memory.
fn is_hw_format(fmt: sys::AVPixelFormat) -> bool {
    // SAFETY: descriptor lookup is null-checked before reading `flags`.
    unsafe {
        let desc = sys::av_pix_fmt_desc_get(fmt);
        if desc.is_null() {
            return false;
        }
        ((*desc).flags & (sys::AV_PIX_FMT_FLAG_HWACCEL as u64)) != 0
    }
}

/// Attach `device` to an *unopened* codec context and install `get_format`.
///
/// Must be called before `avcodec_open2`; returns false when the context was
/// left untouched.
pub fn install(ctx: *mut sys::AVCodecContext, device: &HwDevice) -> bool {
    if ctx.is_null() {
        return false;
    }
    // SAFETY: `ctx` was null-checked above and is an unopened context the caller
    // owns; `device.ctx` is a live buffer ref, and `av_buffer_ref` returns a new
    // owned reference (checked for null) stored in `hw_device_ctx`.
    unsafe {
        TARGET_PIX_FMT.with(|f| f.set(device.pix_fmt as i32));
        let dev_ref = sys::av_buffer_ref(device.ctx);
        if dev_ref.is_null() {
            return false;
        }
        (*ctx).hw_device_ctx = dev_ref;
        (*ctx).get_format = Some(get_format);
    }
    true
}

/// Transfer a hardware frame into `dst` (system memory). Returns true on success.
pub fn transfer_to_sw(dst: *mut sys::AVFrame, src: *const sys::AVFrame) -> bool {
    // SAFETY: both frames are owned by the decoder and alive for the call;
    // libav copies the hardware frame into the pre-allocated `dst`.
    unsafe {
        if sys::av_hwframe_transfer_data(dst, src, 0) < 0 {
            return false;
        }
        sys::av_frame_copy_props(dst, src);
        true
    }
}

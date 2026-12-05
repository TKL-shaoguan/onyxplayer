//! Media backend: demuxing, decoding, hardware acceleration and the playback
//! engine thread.
//!
//! # Why the `sys` crate instead of a high-level wrapper
//!
//! Hardware decoding needs three things that high-level safe wrappers do not
//! expose: setting `AVCodecContext.hw_device_ctx` *before* the codec opens,
//! installing a `get_format` callback, and transferring hardware frames back to
//! system memory. Doing that on top of `ffmpeg-sys-next` (the official bindings
//! used by `ffmpeg-next`) keeps one code path and makes the unsafe surface
//! small and local: every `unsafe` block in this module is a thin call into
//! libav*, with pointers owned by the structs below and released in `Drop`.
//!
//! Threading: exactly one decoding thread owns the demuxer and both decoders.
//! The UI thread only sends commands and receives frames through channels.

mod backend;
mod dav1d;
mod decoder;
mod demuxer;
mod engine;
mod hwaccel;

pub use backend::{
    BackendId, BackendKind, DecodedFrame, EncodedPacket, FrameData, VideoDecodeBackend, VideoPath,
};
pub use decoder::{AudioDecoder, DecoderChoice};
pub use demuxer::Demuxer;
pub use engine::{
    hw_preference, set_hw_preference, spawn, Command, EngineConfig, Event, PlayerHandle,
    PlayerState, Shared,
};

/// Hardware backends compiled into the linked FFmpeg (driver availability is a
/// runtime question answered by the decoder itself).
pub fn hardware_backends() -> Vec<String> {
    hwaccel::available_types()
        .into_iter()
        .filter_map(|(ty, name)| match ty {
            sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI => Some(name),
            // libav calls the device type CUDA; decoding is done by NVDEC.
            sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA => Some("nvdec".to_string()),
            sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN => Some(name),
            _ => None,
        })
        .collect()
}

use std::sync::Mutex;

use ffmpeg_sys_next as sys;

/// Everything the UI shows about a freshly opened file.
#[derive(Debug, Clone, Default)]
pub struct MediaInfo {
    pub path: String,
    pub title: String,
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub video_codec: String,
    pub audio_codec: String,
    pub audio_channels: u32,
    pub audio_rate: u32,
    /// True when the container had a usable video stream.
    pub has_video: bool,
    pub has_audio: bool,
}

/// Version string of the FFmpeg build we are linked against.
pub fn ffmpeg_version_string() -> String {
    // SAFETY: `av_version_info` returns a pointer to a NUL-terminated static
    // string owned by libav for the process lifetime; it is never freed here.
    unsafe {
        let p = sys::av_version_info();
        if p.is_null() {
            return "unknown".to_string();
        }
        std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// Turn a negative libav return code into a readable message.
pub fn av_error(code: i32) -> String {
    let mut buf = [0i8; 512];
    // SAFETY: `buf` is a 512-byte stack array valid for writes; `av_strerror`
    // writes at most `buf.len()` bytes and always NUL-terminates.
    unsafe {
        sys::av_strerror(code, buf.as_mut_ptr(), buf.len());
    }
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).to_string()
}

/// Result alias used by the media layer.
pub type MediaResult<T> = Result<T, String>;

/// Constants that are C macros in FFmpeg headers.
///
/// `bindgen` does not always emit macros such as `AVERROR_EOF` or
/// `FF_THREAD_FRAME`, so they are defined here with their documented values.
/// Keeping them in one place makes version differences easy to audit.
pub(crate) mod consts {
    /// `AVERROR_EOF` = `FFERRTAG('E','O','F',0)`.
    pub const AVERROR_EOF: i32 = -541_478_725;
    /// `AV_NOPTS_VALUE` = `0x8000000000000000` as i64.
    pub const AV_NOPTS_VALUE: i64 = i64::MIN;
    pub const FF_THREAD_FRAME: i32 = 1;
    pub const FF_THREAD_SLICE: i32 = 2;
    pub const SWS_BILINEAR: i32 = 2;
    pub const AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX: i32 = 0x01;
    /// `AV_PKT_FLAG_KEY` from libavcodec/packet.h.
    pub const AV_PKT_FLAG_KEY: i32 = 0x0001;
}

#[inline]
pub(crate) fn check(code: i32) -> MediaResult<()> {
    if code < 0 {
        Err(av_error(code))
    } else {
        Ok(())
    }
}

/// Convert a raw `int` taken from an `AVFrame`/`AVCodecParameters` field into the
/// typed enum the bindings expect.
///
/// `bindgen` emits real Rust enums for `AVPixelFormat`/`AVSampleFormat` in
/// recent FFmpeg headers, while the struct fields are still plain `int`. The
/// values always originate from libav itself, so they are valid discriminants —
/// the conversion exists only to satisfy the type system.
#[inline]
pub(crate) fn pix_fmt(v: i32) -> sys::AVPixelFormat {
    // SAFETY: libav only ever puts valid AVPixelFormat values in these fields.
    unsafe { std::mem::transmute::<i32, sys::AVPixelFormat>(v) }
}

#[inline]
pub(crate) fn sample_fmt(v: i32) -> sys::AVSampleFormat {
    // SAFETY: as above, for AVSampleFormat.
    unsafe { std::mem::transmute::<i32, sys::AVSampleFormat>(v) }
}

/// `1/den`-style rational to f64.
/// Display rotation encoded in a stream's display matrix, snapped to
/// 0/90/180/270 degrees clockwise. Returns 0 when there is no matrix.
pub(crate) fn display_rotation_degrees(par: *const sys::AVCodecParameters) -> i32 {
    if par.is_null() {
        return 0;
    }
    // SAFETY: `par` is a live codec-parameters pointer; `coded_side_data`
    // points to `nb_coded_side_data` entries owned by it, and a display matrix
    // entry is 9 `i32`s as `av_display_rotation_get` requires.
    let angle = unsafe {
        let n = (*par).nb_coded_side_data.max(0) as usize;
        let data = (*par).coded_side_data;
        let mut angle = None;
        if !data.is_null() {
            for i in 0..n {
                let entry = &*data.add(i);
                if entry.type_ == sys::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX
                    && entry.size >= 9 * std::mem::size_of::<i32>()
                {
                    angle = Some(sys::av_display_rotation_get(entry.data as *const i32));
                    break;
                }
            }
        }
        angle
    };
    let Some(angle) = angle.filter(|a| a.is_finite()) else {
        return 0;
    };
    // FFmpeg's autorotate uses theta = -angle, normalised to [0, 360).
    let mut theta = -angle.round();
    theta -= 360.0 * (theta / 360.0 + 0.9 / 360.0).floor();
    match (theta / 90.0).round() as i64 & 3 {
        1 => 90,
        2 => 180,
        3 => 270,
        _ => 0,
    }
}

#[inline]
pub(crate) fn rational_to_f64(r: sys::AVRational) -> f64 {
    if r.den == 0 {
        0.0
    } else {
        r.num as f64 / r.den as f64
    }
}

/// A small recycling pool for RGBA frame buffers.
///
/// Each decoded frame needs `w*h*4` bytes. Allocating ~8 MB per 1080p frame at
/// 30 fps would churn the allocator and cause visible jitter on weak machines,
/// so buffers travel decoder -> UI -> back here.
#[derive(Default)]
pub struct FramePool {
    free: Mutex<Vec<Vec<u8>>>,
    /// Upper bound so a stalled consumer cannot balloon memory usage.
    cap: usize,
}

impl FramePool {
    pub fn new(cap: usize) -> Self {
        Self {
            free: Mutex::new(Vec::new()),
            cap,
        }
    }

    /// Lock the pool, recovering from poisoning.
    ///
    /// The guarded value is a plain `Vec` of byte buffers with no invariant a
    /// panic could break, so taking the inner value after a poisoned lock is
    /// sound and avoids silently dropping a frame buffer for the rest of the run.
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Vec<u8>>> {
        self.free.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Get a buffer of exactly `len` bytes (contents undefined).
    pub fn acquire(&self, len: usize) -> Vec<u8> {
        let mut free = self.lock();
        while let Some(mut buf) = free.pop() {
            if buf.capacity() >= len {
                buf.resize(len, 0);
                return buf;
            }
        }
        vec![0u8; len]
    }

    /// Hand a buffer back for reuse.
    pub fn release(&self, buf: Vec<u8>) {
        let mut free = self.lock();
        if free.len() < self.cap {
            free.push(buf);
        }
    }
}

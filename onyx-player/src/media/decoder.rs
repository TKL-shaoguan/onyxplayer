//! Video and audio decoders (libavcodec), including swscale/swresample output
//! conversion to the formats the renderer and audio device expect.

use std::ffi::{CStr, CString};
use std::ptr;

use ffmpeg_sys_next as sys;

use super::consts::{
    AVERROR_EOF, AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX, AV_NOPTS_VALUE, FF_THREAD_FRAME,
    FF_THREAD_SLICE, SWS_BILINEAR,
};
use super::hwaccel;
use super::{check, rational_to_f64, FramePool, MediaResult};

/// EAGAIN as returned by `avcodec_receive_frame` (negative errno).
#[inline]
fn eagain() -> i32 {
    -libc::EAGAIN
}

/// Whether a pixel format lives in GPU memory.
fn is_hw_format(fmt: i32) -> bool {
    // SAFETY: `fmt` comes from libav frame metadata; the descriptor lookup is
    // null-checked before its `flags` field is read.
    unsafe {
        let d = sys::av_pix_fmt_desc_get(super::pix_fmt(fmt));
        // `AVPixFmtDescriptor.flags` is 64-bit since FFmpeg 7.
        !d.is_null() && ((*d).flags & (sys::AV_PIX_FMT_FLAG_HWACCEL as u64)) != 0
    }
}

/// Which decoder implementation to use for a stream.
///
/// Kept explicit instead of an `Option<&str>` so that "no preference" and
/// "this exact decoder" cannot be confused, and so the automatic policy stays
/// in one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoderChoice<'a> {
    /// Pick the best decoder for the codec and hardware setting.
    Auto,
    /// Force a decoder by libav name, e.g. `"libdav1d"`. An unknown or
    /// unavailable name falls back to the automatic choice.
    ByName(&'a str),
}

/// Decoder the automatic policy prefers over the codec default.
///
/// Software AV1 uses dav1d when this FFmpeg build has the `libdav1d` wrapper;
/// hardware AV1 must use the native `av1` decoder, because the wrapper exposes
/// no hardware device at all.
///
/// The hardware choice is verified before it is committed: `open` probes for a
/// device after resolving the native decoder and falls back to `libdav1d` when
/// none exists. That keeps the previous software behaviour on machines where
/// the probe fails, while allowing VA-API/NVDEC AV1 to be used where it works.
/// Runtime hardware failures are covered by the engine's backend ladder, which
/// rebuilds this stream with `hw_enabled = false` and therefore comes back
/// here as `libdav1d`.
///
/// `ONYX_AV1_DECODER=ffmpeg|dav1d` still overrides both choices for bisecting.
fn auto_decoder_name(codec_id: sys::AVCodecID, hw_enabled: bool) -> Option<&'static str> {
    if codec_id != sys::AVCodecID::AV_CODEC_ID_AV1 {
        return None;
    }
    match std::env::var("ONYX_AV1_DECODER").ok().as_deref() {
        Some("ffmpeg") => Some("av1"),
        Some("dav1d") => Some("libdav1d"),
        _ if hw_enabled => Some("av1"),
        _ => Some("libdav1d"),
    }
}

/// Resolve a decoder descriptor, falling back to the codec default when a
/// requested name is not compiled into this FFmpeg build.
///
/// # Safety
///
/// Only reads libav's static decoder registry; no caller-owned pointer is
/// dereferenced.
unsafe fn find_decoder(
    codec_id: sys::AVCodecID,
    name: Option<&str>,
) -> Result<*const sys::AVCodec, String> {
    if let Some(name) = name {
        match CString::new(name) {
            Ok(cname) => {
                let by_name = sys::avcodec_find_decoder_by_name(cname.as_ptr());
                if !by_name.is_null() {
                    return Ok(by_name);
                }
                log::warn!("解码器 \"{name}\" 不可用（此 FFmpeg 构建未包含），改用默认解码器");
            }
            Err(_) => log::warn!("解码器名 \"{name}\" 含 NUL 字节，已忽略"),
        }
    }
    let codec = sys::avcodec_find_decoder(codec_id);
    if codec.is_null() {
        Err(format!("找不到解码器: {codec_id:?}"))
    } else {
        Ok(codec)
    }
}

/// Display rotation encoded in the container.
///
/// Phone cameras usually store frames landscape and add a display matrix; the
/// player must rotate them back to upright.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rotation {
    None,
    Cw90,
    Cw180,
    Cw270,
}

/// Map the stream's display rotation to the pixel transform to apply.
fn display_rotation(par: *const sys::AVCodecParameters) -> Rotation {
    match super::display_rotation_degrees(par) {
        90 => Rotation::Cw90,
        180 => Rotation::Cw180,
        270 => Rotation::Cw270,
        _ => Rotation::None,
    }
}

/// Rotate an interleaved RGBA8 buffer clockwise, returning it with its new
/// dimensions. The source buffer is not modified.
fn rotate_rgba(
    src: &[u8],
    sw: usize,
    sh: usize,
    rotation: Rotation,
    pool: &FramePool,
) -> (Vec<u8>, usize, usize) {
    let (dw, dh) = match rotation {
        Rotation::Cw90 | Rotation::Cw270 => (sh, sw),
        _ => (sw, sh),
    };
    let mut dst = pool.acquire(sw * sh * 4);
    for y2 in 0..dh {
        for x2 in 0..dw {
            let (sx, sy) = match rotation {
                Rotation::Cw90 => (y2, sh - 1 - x2),
                Rotation::Cw270 => (sw - 1 - y2, x2),
                Rotation::Cw180 => (sw - 1 - x2, sh - 1 - y2),
                Rotation::None => (x2, y2),
            };
            let s = (sy * sw + sx) * 4;
            let d = (y2 * dw + x2) * 4;
            dst[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    (dst, dw, dh)
}

// ---------------------------------------------------------------------------
// Video
// ---------------------------------------------------------------------------

pub struct VideoDecoder {
    ctx: *mut sys::AVCodecContext,
    time_base: sys::AVRational,
    /// Container start in microseconds, subtracted from frame timestamps.
    start_us: i64,
    /// Display rotation from the container's display matrix (phone videos).
    rotation: Rotation,
    /// Lazily created scaler; recreated if the source format/size changes
    /// (some streams switch resolution mid-file).
    sws: *mut sys::SwsContext,
    sws_key: (i32, i32, i32),
    /// Scratch frame for hardware -> system memory transfer.
    sw_frame: *mut sys::AVFrame,
    hw: Option<hwaccel::HwDevice>,
    /// libav name of the decoder actually opened (`"av1"`, `"libdav1d"`, ...).
    decoder_name: String,
    pub using_hw: bool,
    pub width: usize,
    pub height: usize,
    threads: u32,
}

// SAFETY: the decoder exclusively owns its `AVCodecContext`, `SwsContext` and
// scratch frame; it is built on and moved to the single decode thread and never
// shared, so moving it between threads cannot alias libav state.
unsafe impl Send for VideoDecoder {}

impl VideoDecoder {
    pub fn open(
        par: *mut sys::AVCodecParameters,
        time_base: sys::AVRational,
        start_us: i64,
        hw_enabled: bool,
        threads: u32,
        decoder: DecoderChoice<'_>,
    ) -> MediaResult<Self> {
        if par.is_null() {
            return Err("video codec parameters are null".into());
        }
        // SAFETY: `par` is a live demuxer-owned parameters pointer (null is
        // rejected above); allocations are null-checked and freed in `Drop` or
        // on the error paths below.
        unsafe {
            let codec_id = (*par).codec_id;
            let wanted = match decoder {
                DecoderChoice::ByName(name) => Some(name),
                DecoderChoice::Auto => auto_decoder_name(codec_id, hw_enabled),
            };
            let mut codec = find_decoder(codec_id, wanted)?;
            // `AVCodec.name` is a static string owned by libav for the process
            // lifetime; copying it keeps the struct free of a borrowed pointer.
            let mut decoder_name = CStr::from_ptr((*codec).name).to_string_lossy().into_owned();

            // The probe has to happen before the context is built: for AV1 the
            // native decoder is only worth opening when a device exists, and
            // the wrapper is the better software fallback.
            let hw_device = if hw_enabled {
                hwaccel::create(codec)
            } else {
                None
            };
            if hw_enabled
                && hw_device.is_none()
                && matches!(decoder, DecoderChoice::Auto)
                && codec_id == sys::AVCodecID::AV_CODEC_ID_AV1
                && decoder_name == "av1"
            {
                codec = find_decoder(codec_id, Some("libdav1d"))?;
                decoder_name = CStr::from_ptr((*codec).name).to_string_lossy().into_owned();
            }
            let ctx = sys::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err("avcodec_alloc_context3 failed".into());
            }
            let mut this = Self {
                ctx,
                time_base,
                start_us,
                rotation: display_rotation(par),
                sws: ptr::null_mut(),
                sws_key: (-1, -1, -1),
                sw_frame: ptr::null_mut(),
                hw: None,
                decoder_name,
                using_hw: false,
                width: (*par).width.max(1) as usize,
                height: (*par).height.max(1) as usize,
                threads,
            };

            this.configure(codec, par)?;

            if let Some(dev) = hw_device {
                if hwaccel::install(this.ctx, &dev) {
                    this.hw = Some(dev);
                }
            }

            let ret = sys::avcodec_open2(this.ctx, codec, ptr::null_mut());
            if ret < 0 {
                if this.hw.is_some() {
                    // Hardware failure must not kill playback: retry in software.
                    log::warn!(
                        "hardware decode open failed ({}); retrying software",
                        super::av_error(ret)
                    );
                    let mut sw_codec = codec;
                    // AV1: the native decoder that exposed the device is also
                    // the one that fails without it; retry on the wrapper.
                    if matches!(decoder, DecoderChoice::Auto)
                        && codec_id == sys::AVCodecID::AV_CODEC_ID_AV1
                        && this.decoder_name == "av1"
                    {
                        if let Ok(c) = find_decoder(codec_id, Some("libdav1d")) {
                            sw_codec = c;
                            this.decoder_name = CStr::from_ptr((*sw_codec).name)
                                .to_string_lossy()
                                .into_owned();
                        }
                    }
                    sys::avcodec_free_context(&mut this.ctx);
                    this.ctx = sys::avcodec_alloc_context3(sw_codec);
                    if this.ctx.is_null() {
                        return Err("avcodec_alloc_context3 (retry) failed".into());
                    }
                    this.hw = None;
                    this.configure(sw_codec, par)?;
                    check(sys::avcodec_open2(this.ctx, sw_codec, ptr::null_mut()))
                        .map_err(|e| format!("打开解码器失败: {e}"))?;
                } else {
                    return Err(format!("打开解码器失败: {}", super::av_error(ret)));
                }
            }
            this.using_hw = this.hw.is_some();

            this.sw_frame = sys::av_frame_alloc();
            if this.sw_frame.is_null() {
                return Err("av_frame_alloc failed".into());
            }
            Ok(this)
        }
    }

    /// libav name of the decoder that was opened (`"av1"`, `"libdav1d"`, ...).
    pub fn decoder_name(&self) -> &str {
        &self.decoder_name
    }

    /// Backend name of the active hardware decoder, if any (`"vaapi"`, ...).
    pub fn hw_backend(&self) -> Option<&str> {
        self.hw.as_ref().map(|d| d.name.as_str())
    }

    /// Copy parameters and thread settings onto a fresh context.
    ///
    /// # Safety
    ///
    /// `self.ctx` must be a context this decoder owns and `par` a live
    /// parameters pointer (null-checked by the caller).
    unsafe fn configure(
        &mut self,
        _codec: *const sys::AVCodec,
        par: *mut sys::AVCodecParameters,
    ) -> MediaResult<()> {
        check(sys::avcodec_parameters_to_context(self.ctx, par))
            .map_err(|e| format!("复制解码参数失败: {e}"))?;
        if self.threads > 0 {
            (*self.ctx).thread_count = self.threads as i32;
            (*self.ctx).thread_type = FF_THREAD_FRAME | FF_THREAD_SLICE;
        }
        Ok(())
    }

    pub fn send_packet(&mut self, pkt: *const sys::AVPacket) -> MediaResult<()> {
        // SAFETY: `ctx` is live; `pkt` is null (a flush signal libav accepts) or
        // the demuxer's owned packet, valid for the call.
        unsafe {
            let ret = sys::avcodec_send_packet(self.ctx, pkt);
            if ret < 0 && ret != eagain() && ret != AVERROR_EOF {
                return Err(format!("送入视频包失败: {}", super::av_error(ret)));
            }
            Ok(())
        }
    }

    /// Drain decoded frames into `out` as `(pts_us, RGBA buffer)`.
    pub fn receive_frames(
        &mut self,
        pool: &FramePool,
        out: &mut Vec<(i64, Vec<u8>)>,
    ) -> MediaResult<()> {
        // SAFETY: `ctx` is live; `frame` is a checked allocation freed on every
        // exit path; sws pointers are owned here and rebuilt only on this thread.
        unsafe {
            let mut frame = sys::av_frame_alloc();
            if frame.is_null() {
                return Err("av_frame_alloc failed".into());
            }
            loop {
                let ret = sys::avcodec_receive_frame(self.ctx, frame);
                if ret == eagain() || ret == AVERROR_EOF {
                    break;
                }
                if ret < 0 {
                    sys::av_frame_free(&mut frame);
                    return Err(format!("解码视频帧失败: {}", super::av_error(ret)));
                }

                // Timestamp must be captured before any unref.
                let ts = if (*frame).best_effort_timestamp != AV_NOPTS_VALUE {
                    (*frame).best_effort_timestamp
                } else {
                    (*frame).pts
                };
                let pts_us = if ts == AV_NOPTS_VALUE {
                    -1
                } else {
                    (ts as f64 * rational_to_f64(self.time_base) * 1e6) as i64 - self.start_us
                };

                // Hardware frames must be copied to system memory first.
                let hardware =
                    (*frame).format >= 0 && self.hw.is_some() && is_hw_format((*frame).format);
                if hardware && !hwaccel::transfer_to_sw(self.sw_frame, frame) {
                    // The explicit GPU->CPU copy failed. Skipping the frame would
                    // hide a broken device behind a frozen picture, so report it
                    // and let the engine rebuild this stream on the CPU path.
                    sys::av_frame_unref(self.sw_frame);
                    sys::av_frame_free(&mut frame);
                    return Err("硬件帧回读失败（显式拷贝路径）".into());
                }
                let src: *mut sys::AVFrame = if hardware { self.sw_frame } else { frame };

                let w = (*src).width.max(1) as usize;
                let h = (*src).height.max(1) as usize;
                let fmt = (*src).format;

                // (Re)build the scaler when the source geometry/format changes.
                if self.sws.is_null() || self.sws_key != (w as i32, h as i32, fmt) {
                    if !self.sws.is_null() {
                        sys::sws_freeContext(self.sws);
                    }
                    self.sws = sys::sws_getContext(
                        w as i32,
                        h as i32,
                        super::pix_fmt(fmt),
                        w as i32,
                        h as i32,
                        sys::AVPixelFormat::AV_PIX_FMT_RGBA,
                        SWS_BILINEAR,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null(),
                    );
                    self.sws_key = (w as i32, h as i32, fmt);
                }
                if self.sws.is_null() {
                    if hardware {
                        sys::av_frame_unref(self.sw_frame);
                        sys::av_frame_free(&mut frame);
                        return Err("硬件帧转 RGBA 失败（swscale 不可用）".into());
                    }
                    sys::av_frame_unref(frame);
                    continue;
                }

                let len = w * h * 4;
                let mut buf = pool.acquire(len);
                let mut dst_data: [*mut u8; 4] = [
                    buf.as_mut_ptr(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                ];
                let mut dst_lines: [i32; 4] = [(w * 4) as i32, 0, 0, 0];
                sys::sws_scale(
                    self.sws,
                    (*src).data.as_ptr() as *const *const u8,
                    (*src).linesize.as_ptr(),
                    0,
                    h as i32,
                    dst_data.as_mut_ptr(),
                    dst_lines.as_mut_ptr(),
                );

                if hardware {
                    sys::av_frame_unref(self.sw_frame);
                }

                // Apply the container's display rotation; 90°/270° also swap
                // the output dimensions, so the UI lays the video out upright.
                let (buf, out_w, out_h) = match self.rotation {
                    Rotation::None => (buf, w, h),
                    rot => {
                        let rotated = rotate_rgba(&buf, w, h, rot, pool);
                        pool.release(buf);
                        rotated
                    }
                };
                self.width = out_w;
                self.height = out_h;
                out.push((pts_us, buf));
                sys::av_frame_unref(frame);
            }
            sys::av_frame_free(&mut frame);
            Ok(())
        }
    }

    pub fn flush(&mut self) {
        // SAFETY: `ctx` is this decoder's live context.
        unsafe { sys::avcodec_flush_buffers(self.ctx) };
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        // SAFETY: frees contexts this decoder exclusively owns; each pointer is
        // null-checked and cleared by the corresponding libav free function.
        unsafe {
            if !self.sws.is_null() {
                sys::sws_freeContext(self.sws);
            }
            if !self.sw_frame.is_null() {
                sys::av_frame_free(&mut self.sw_frame);
            }
            if !self.ctx.is_null() {
                sys::avcodec_free_context(&mut self.ctx);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Audio
// ---------------------------------------------------------------------------

pub struct AudioDecoder {
    ctx: *mut sys::AVCodecContext,
    swr: *mut sys::SwrContext,
    out_rate: u32,
    in_rate: u32,
    /// Interleaved conversion scratch (stereo f32).
    scratch: Vec<f32>,
}

// SAFETY: the audio decoder exclusively owns its `AVCodecContext` and
// `SwrContext`; it is moved to the single decode thread and never shared.
unsafe impl Send for AudioDecoder {}

impl AudioDecoder {
    pub fn open(
        par: *mut sys::AVCodecParameters,
        out_rate: u32,
        threads: u32,
    ) -> MediaResult<Self> {
        if par.is_null() {
            return Err("audio codec parameters are null".into());
        }
        // SAFETY: `par` is a live demuxer-owned parameters pointer (null is
        // rejected above); allocations are checked and released in `Drop`.
        unsafe {
            let codec_id = (*par).codec_id;
            let codec = sys::avcodec_find_decoder(codec_id);
            if codec.is_null() {
                return Err(format!("找不到音频解码器: {codec_id:?}"));
            }
            let ctx = sys::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err("avcodec_alloc_context3 (audio) failed".into());
            }
            let mut this = Self {
                ctx,
                swr: ptr::null_mut(),
                out_rate: out_rate.max(8_000),
                in_rate: (*par).sample_rate.max(8_000) as u32,
                scratch: Vec::new(),
            };

            check(sys::avcodec_parameters_to_context(this.ctx, par))
                .map_err(|e| format!("复制音频参数失败: {e}"))?;
            if threads > 0 {
                (*this.ctx).thread_count = threads as i32;
            }
            check(sys::avcodec_open2(this.ctx, codec, ptr::null_mut()))
                .map_err(|e| format!("打开音频解码器失败: {e}"))?;

            // Output: stereo interleaved f32 at the device rate.
            let mut out_layout = std::mem::zeroed::<sys::AVChannelLayout>();
            sys::av_channel_layout_default(&mut out_layout, 2);

            let mut in_layout = (*par).ch_layout;
            if in_layout.nb_channels <= 0 {
                sys::av_channel_layout_default(&mut in_layout, 2);
            }

            let mut swr: *mut sys::SwrContext = ptr::null_mut();
            let ret = sys::swr_alloc_set_opts2(
                &mut swr,
                &out_layout,
                sys::AVSampleFormat::AV_SAMPLE_FMT_FLT,
                this.out_rate as i32,
                &in_layout,
                super::sample_fmt((*par).format),
                this.in_rate as i32,
                0,
                ptr::null_mut(),
            );
            if ret < 0 || swr.is_null() {
                return Err(format!("创建重采样器失败: {}", super::av_error(ret)));
            }
            this.swr = swr;
            check(sys::swr_init(swr)).map_err(|e| format!("初始化重采样器失败: {e}"))?;
            Ok(this)
        }
    }

    pub fn send_packet(&mut self, pkt: *const sys::AVPacket) -> MediaResult<()> {
        // SAFETY: `ctx` is live; `pkt` is null (flush) or the demuxer's owned
        // packet, valid for this call.
        unsafe {
            let ret = sys::avcodec_send_packet(self.ctx, pkt);
            if ret < 0 && ret != eagain() && ret != AVERROR_EOF {
                return Err(format!("送入音频包失败: {}", super::av_error(ret)));
            }
            Ok(())
        }
    }

    /// Drain decoded audio into `out` (interleaved stereo f32).
    pub fn receive_samples(&mut self, out: &mut Vec<f32>) -> MediaResult<()> {
        // SAFETY: `ctx`/`swr` are live and owned here; `frame` is a checked
        // allocation freed on every path; the output buffer is sized before
        // `swr_convert` writes into it.
        unsafe {
            let mut frame = sys::av_frame_alloc();
            if frame.is_null() {
                return Err("av_frame_alloc (audio) failed".into());
            }
            loop {
                let ret = sys::avcodec_receive_frame(self.ctx, frame);
                if ret == eagain() || ret == AVERROR_EOF {
                    break;
                }
                if ret < 0 {
                    sys::av_frame_free(&mut frame);
                    return Err(format!("解码音频帧失败: {}", super::av_error(ret)));
                }
                let nb = (*frame).nb_samples.max(0);
                if nb == 0 {
                    sys::av_frame_unref(frame);
                    continue;
                }
                let in_rate = (*frame).sample_rate.max(1) as i64;

                // Account for samples still buffered inside swresample.
                let delay = sys::swr_get_delay(self.swr, in_rate);
                let out_capacity = sys::av_rescale_rnd(
                    delay + nb as i64,
                    self.out_rate as i64,
                    in_rate,
                    sys::AVRounding::AV_ROUND_UP,
                )
                .max(0) as usize;

                if out_capacity == 0 {
                    sys::av_frame_unref(frame);
                    continue;
                }
                self.scratch.clear();
                self.scratch.resize(out_capacity * 2, 0.0);

                let mut out_ptr: [*mut u8; 1] = [self.scratch.as_mut_ptr() as *mut u8];
                let in_ptr = (*frame).extended_data as *const *const u8;
                let converted = sys::swr_convert(
                    self.swr,
                    out_ptr.as_mut_ptr(),
                    out_capacity as i32,
                    in_ptr,
                    nb,
                );
                if converted > 0 {
                    let n = (converted as usize * 2).min(self.scratch.len());
                    out.extend_from_slice(&self.scratch[..n]);
                }
                sys::av_frame_unref(frame);
            }
            sys::av_frame_free(&mut frame);
            Ok(())
        }
    }

    pub fn flush(&mut self) {
        // SAFETY: `ctx`/`swr` are this decoder's live contexts; the second call
        // drains swresample with a zero-length output.
        unsafe {
            sys::avcodec_flush_buffers(self.ctx);
            if !self.swr.is_null() {
                sys::swr_convert(self.swr, ptr::null_mut(), 0, ptr::null(), 0);
            }
        }
    }
}

impl Drop for AudioDecoder {
    fn drop(&mut self) {
        // SAFETY: frees the contexts this decoder exclusively owns; pointers are
        // null-checked and cleared by the libav free functions.
        unsafe {
            if !self.swr.is_null() {
                sys::swr_free(&mut self.swr);
            }
            if !self.ctx.is_null() {
                sys::avcodec_free_context(&mut self.ctx);
            }
        }
    }
}

/// Keep the constant referenced so a future bindgen change is caught early.
const _: i32 = AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX;

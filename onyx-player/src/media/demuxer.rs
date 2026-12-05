//! Container demuxing (libavformat).

use std::ffi::{CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use ffmpeg_sys_next as sys;

use super::consts::{AVERROR_EOF, AV_NOPTS_VALUE};
use super::{check, rational_to_f64, MediaInfo, MediaResult};

/// Owns an `AVFormatContext` plus one reusable `AVPacket`.
pub struct Demuxer {
    ctx: *mut sys::AVFormatContext,
    packet: *mut sys::AVPacket,
    pub video_index: Option<usize>,
    pub audio_index: Option<usize>,
    /// Container start time in microseconds (`AV_TIME_BASE`). Stream
    /// timestamps are normalised by subtracting it so media time starts at 0.
    start_us: i64,
    pub info: MediaInfo,
}

// The demuxer is created and used exclusively on the decode thread, but the
// struct is moved into that thread, which requires Send.
//
// SAFETY: `Demuxer` owns its raw `AVFormatContext` and `AVPacket` exclusively;
// it is moved to (and dropped on) the single decode thread and never shared, so
// transferring ownership between threads cannot alias libav state.
unsafe impl Send for Demuxer {}

/// An owned copy of a demuxed packet, used to defer video decoding.
///
/// The demuxer reuses a single `AVPacket`, so the decode loop clones the
/// compressed payload (a few KB) into this type and decodes it later, when the
/// playhead is close. That keeps decoded video frames near the clock instead of
/// hundreds of milliseconds ahead of it.
pub struct OwnedPacket {
    pkt: *mut sys::AVPacket,
}

impl OwnedPacket {
    /// Duplicate `src` (a packet borrowed from the demuxer).
    pub fn clone_from(src: *const sys::AVPacket) -> Option<Self> {
        // SAFETY: `src` points at the demuxer's live packet for the current
        // read; `av_packet_alloc` returns a new packet or null and
        // `av_packet_ref` adds a reference to the same payload without
        // aliasing ownership.
        unsafe {
            let mut pkt = sys::av_packet_alloc();
            if pkt.is_null() {
                return None;
            }
            if sys::av_packet_ref(pkt, src) < 0 {
                sys::av_packet_free(&mut pkt);
                return None;
            }
            Some(Self { pkt })
        }
    }

    pub fn as_ptr(&self) -> *const sys::AVPacket {
        self.pkt
    }
}

impl Drop for OwnedPacket {
    fn drop(&mut self) {
        // SAFETY: `pkt` came from `av_packet_alloc` + `av_packet_ref` and is
        // freed exactly once here; `av_packet_free` clears the pointer.
        unsafe { sys::av_packet_free(&mut self.pkt) };
    }
}

impl Demuxer {
    pub fn open(path: &Path) -> MediaResult<Self> {
        // SAFETY: every pointer handed to libav is either produced by an earlier
        // libav call or is locally owned; `ctx` stays null on open failure and
        // from then on the struct owns the context and frees it in `Drop`.
        unsafe {
            let cpath = CString::new(path.as_os_str().as_bytes())
                .map_err(|_| "path contains a NUL byte".to_string())?;
            let mut ctx: *mut sys::AVFormatContext = ptr::null_mut();
            check(sys::avformat_open_input(
                &mut ctx,
                cpath.as_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
            ))
            .map_err(|e| format!("无法打开文件: {e}"))?;

            // From here on `ctx` is owned and must be closed on any error.
            let mut this = Self {
                ctx,
                packet: ptr::null_mut(),
                video_index: None,
                audio_index: None,
                start_us: 0,
                info: MediaInfo::default(),
            };

            check(sys::avformat_find_stream_info(this.ctx, ptr::null_mut()))
                .map_err(|e| format!("无法读取流信息: {e}"))?;

            // Normalise against the container start so a file whose first PTS
            // is large (common for MPEG-TS) still begins at media time 0.
            let start = (*this.ctx).start_time;
            this.start_us = if start == AV_NOPTS_VALUE { 0 } else { start };

            this.packet = sys::av_packet_alloc();
            if this.packet.is_null() {
                return Err("av_packet_alloc failed".into());
            }

            let v = sys::av_find_best_stream(
                this.ctx,
                sys::AVMediaType::AVMEDIA_TYPE_VIDEO,
                -1,
                -1,
                ptr::null_mut(),
                0,
            );
            let a = sys::av_find_best_stream(
                this.ctx,
                sys::AVMediaType::AVMEDIA_TYPE_AUDIO,
                -1,
                -1,
                ptr::null_mut(),
                0,
            );
            this.video_index = (v >= 0).then_some(v as usize);
            this.audio_index = (a >= 0).then_some(a as usize);

            if this.video_index.is_none() && this.audio_index.is_none() {
                return Err("文件不包含可播放的音视频流".into());
            }

            this.info = this.collect_info(path);
            Ok(this)
        }
    }

    /// # Safety
    ///
    /// `self.ctx` must be a live context owned by this demuxer (always true for
    /// a constructed `Demuxer`), with no concurrent mutation.
    unsafe fn collect_info(&self, path: &Path) -> MediaInfo {
        let mut info = MediaInfo {
            path: path.to_string_lossy().to_string(),
            title: path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("(unknown)")
                .to_string(),
            has_video: self.video_index.is_some(),
            has_audio: self.audio_index.is_some(),
            ..Default::default()
        };

        // Container duration (microseconds); fall back to the longest stream.
        let mut dur_us = (*self.ctx).duration;
        if dur_us <= 0 {
            if let Some(i) = self.video_index.or(self.audio_index) {
                let st = *(*self.ctx).streams.add(i);
                if !st.is_null() && (*st).duration > 0 {
                    dur_us =
                        ((*st).duration as f64 * rational_to_f64((*st).time_base) * 1e6) as i64;
                }
            }
        }
        if dur_us > 0 {
            info.duration_secs = dur_us as f64 / 1_000_000.0;
        }

        // Title from container metadata, when present.
        let key = CString::new("title").expect("literal \"title\" contains no NUL");
        let mut dict: *mut sys::AVDictionaryEntry = ptr::null_mut();
        dict = sys::av_dict_get((*self.ctx).metadata, key.as_ptr(), dict, 0);
        if !dict.is_null() {
            let v = CStr::from_ptr((*dict).value).to_string_lossy().to_string();
            if !v.trim().is_empty() {
                info.title = v;
            }
        }

        if let Some(i) = self.video_index {
            let st = *(*self.ctx).streams.add(i);
            if !st.is_null() {
                let par = (*st).codecpar;
                if !par.is_null() {
                    info.width = (*par).width.max(0) as u32;
                    info.height = (*par).height.max(0) as u32;
                    // Phone videos are stored landscape with a display matrix;
                    // report the upright (displayed) dimensions.
                    if super::display_rotation_degrees(par) % 180 == 90 {
                        std::mem::swap(&mut info.width, &mut info.height);
                    }
                    let name = sys::avcodec_get_name((*par).codec_id);
                    if !name.is_null() {
                        info.video_codec = CStr::from_ptr(name).to_string_lossy().to_string();
                    }
                }
                let fr = sys::av_guess_frame_rate(self.ctx, st, ptr::null_mut());
                let fps = rational_to_f64(fr);
                if fps.is_finite() && fps > 0.0 && fps < 1000.0 {
                    info.fps = fps;
                }
            }
        }

        if let Some(i) = self.audio_index {
            let st = *(*self.ctx).streams.add(i);
            if !st.is_null() {
                let par = (*st).codecpar;
                if !par.is_null() {
                    info.audio_channels = (*par).ch_layout.nb_channels.max(0) as u32;
                    info.audio_rate = (*par).sample_rate.max(0) as u32;
                    let name = sys::avcodec_get_name((*par).codec_id);
                    if !name.is_null() {
                        info.audio_codec = CStr::from_ptr(name).to_string_lossy().to_string();
                    }
                }
            }
        }
        info
    }

    /// Read the next packet. `Ok(Some(stream_index))` means a packet is ready
    /// and [`Self::packet_ptr`] points at it until the next read.
    pub fn read_packet(&mut self) -> MediaResult<Option<usize>> {
        // SAFETY: `ctx` and `packet` are owned by this demuxer and valid until
        // `Drop`; `packet` is either freshly allocated or released with
        // `av_packet_unref`, which leaves it reusable.
        unsafe {
            loop {
                let ret = sys::av_read_frame(self.ctx, self.packet);
                if ret == AVERROR_EOF || ret == -libc::EAGAIN {
                    return Ok(None);
                }
                if ret < 0 {
                    return Err(format!("读取数据包失败: {}", super::av_error(ret)));
                }
                let idx = (*self.packet).stream_index as usize;
                // Skip streams we do not decode (subtitles, data, attachments).
                if Some(idx) == self.video_index || Some(idx) == self.audio_index {
                    return Ok(Some(idx));
                }
                sys::av_packet_unref(self.packet);
            }
        }
    }

    /// Raw pointer to the packet returned by the last [`Self::read_packet`].
    pub fn packet_ptr(&self) -> *const sys::AVPacket {
        self.packet
    }

    /// Release the last packet.
    pub fn unref_packet(&mut self) {
        // SAFETY: `packet` was allocated in `open` and is valid; unref is
        // idempotent on an already-released packet.
        unsafe { sys::av_packet_unref(self.packet) };
    }

    /// Seek to an absolute media time in microseconds.
    pub fn seek_us(&mut self, us: i64) -> MediaResult<()> {
        // SAFETY: `ctx` is the live demuxer context; seek/flush only touch it
        // and the packet owned by this struct.
        unsafe {
            // `av_seek_frame` with stream_index -1 takes an absolute
            // AV_TIME_BASE timestamp, so add the container start to the
            // 0-based media target.
            let ts = (us.max(0) + self.start_us).max(0);
            // AVSEEK_FLAG_BACKWARD lands on the keyframe at or before the target,
            // which is what a player wants for snappy scrubbing.
            check(sys::av_seek_frame(
                self.ctx,
                -1,
                ts,
                sys::AVSEEK_FLAG_BACKWARD,
            ))
            .map_err(|e| format!("跳转失败: {e}"))?;
            sys::avformat_flush(self.ctx);
            sys::av_packet_unref(self.packet);
            Ok(())
        }
    }

    /// Container start time in microseconds. Subtract this from a stream
    /// timestamp (converted to microseconds) to get 0-based media time.
    pub fn start_us(&self) -> i64 {
        self.start_us
    }

    /// Stream time base for a given stream index.
    pub fn time_base(&self, index: usize) -> sys::AVRational {
        const FALLBACK: sys::AVRational = sys::AVRational {
            num: 1,
            den: 1_000_000,
        };
        // SAFETY: `ctx` is live and `streams` points at `nb_streams` entries;
        // the bounds check below guarantees `add(index)` stays inside that
        // array, and each slot is checked for non-null before dereferencing.
        unsafe {
            if index >= (*self.ctx).nb_streams as usize {
                return FALLBACK;
            }
            let st = *(*self.ctx).streams.add(index);
            if st.is_null() {
                FALLBACK
            } else {
                (*st).time_base
            }
        }
    }

    /// Codec parameters for a stream (borrowed pointer), or null when `index`
    /// is out of range.
    pub fn codecpar(&self, index: usize) -> *mut sys::AVCodecParameters {
        // SAFETY: same invariant as `time_base` — the bounds check keeps the
        // pointer arithmetic inside the stream table before any dereference.
        unsafe {
            if index >= (*self.ctx).nb_streams as usize {
                return ptr::null_mut();
            }
            let st = *(*self.ctx).streams.add(index);
            if st.is_null() {
                ptr::null_mut()
            } else {
                (*st).codecpar
            }
        }
    }
}

impl Drop for Demuxer {
    fn drop(&mut self) {
        // SAFETY: frees the two allocations this struct exclusively owns; both
        // are null-checked and cleared by the libav free functions.
        unsafe {
            if !self.packet.is_null() {
                sys::av_packet_free(&mut self.packet);
            }
            if !self.ctx.is_null() {
                sys::avformat_close_input(&mut self.ctx);
            }
        }
    }
}

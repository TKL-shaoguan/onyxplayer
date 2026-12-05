//! Video decoder backends.
//!
//! The engine only needs six things from a decoder: open it, push a compressed
//! packet, pull a frame, signal end of stream, throw away state after a seek,
//! and know the output size. This module states that contract once so a second
//! backend (dav1d, VA-API) can be added beside the FFmpeg one instead of
//! inside it.
//!
//! What is deliberately *not* abstracted yet:
//!
//! * **Packet bytes.** [`EncodedPacket`] exposes the demuxer's `AVPacket`.
//!   A byte-slice view is added together with the first backend that cannot
//!   use libav's packet type; its ownership rules (dav1d requires an owned
//!   buffer per submission) should be designed against that backend, not
//!   guessed now.
//! * **GPU frames.** [`FrameData`] has one variant. The match in the engine is
//!   exhaustive on purpose: adding a surface variant later turns every place
//!   that assumes system memory into a compile error rather than a silent
//!   copy.
//! * **Fallback policy.** With one backend there is nothing to fall back to;
//!   the priority list and the state machine arrive with the second backend.
//!
//! Frame ownership stays where it was: frames are carved from the shared
//! [`FramePool`] and travel back to it through the UI, so a backend never
//! allocates per frame and the UI never frees a buffer the pool could reuse.

use std::collections::VecDeque;
use std::fmt;
use std::ptr;

use ffmpeg_sys_next as sys;

use super::decoder::{DecoderChoice, VideoDecoder};
use super::{FramePool, MediaResult};

/// What kind of decoder a backend is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Decodes on the CPU and hands over system-memory frames.
    Software,
    /// Decodes on a GPU/accelerator; the frame still has to be transferred to
    /// system memory before the current pipeline can use it.
    Hardware,
}

/// Why a backend call failed.
///
/// Only the two cases the engine treats differently exist today: `Init`
/// happens before any packet is decoded and can be retried with another
/// backend, `Runtime` means the decoder has to be rebuilt. A per-packet
/// `Bitstream` class is added together with the first backend that can recover
/// from corrupt input without a rebuild.
#[derive(Debug)]
pub enum DecodeError {
    /// The decoder could not be constructed (missing device, unsupported
    /// profile). Playback may still succeed with another backend.
    Init { backend: String, msg: String },
    /// The decoder failed after it had accepted input.
    Runtime { backend: String, msg: String },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Init { backend, msg } => write!(f, "{backend} 初始化失败: {msg}"),
            Self::Runtime { backend, msg } => write!(f, "{backend} 运行时失败: {msg}"),
        }
    }
}

/// Lets `?` carry a backend error into the engine's string-based error channel
/// without losing the classification inside the backend layer.
impl From<DecodeError> for String {
    fn from(e: DecodeError) -> Self {
        e.to_string()
    }
}

/// A decoded frame in whichever form the backend produces it.
pub struct DecodedFrame {
    /// Presentation time in microseconds, already normalised to start at 0.
    pub pts_us: i64,
    pub width: usize,
    pub height: usize,
    pub data: FrameData,
}

/// Frame payload.
pub enum FrameData {
    /// Packed RGBA8, `width * height * 4` bytes.
    Cpu { buf: Vec<u8> },
}

/// One compressed packet as seen by a backend.
///
/// Carries both views a backend may need: the libav packet (FFmpeg backend)
/// and the payload bytes (dav1d). The byte slice borrows from the packet, so a
/// backend that needs to keep the data (dav1d copies it into its own buffer)
/// must do so inside the call.
pub struct EncodedPacket<'a> {
    raw: *const sys::AVPacket,
    data: &'a [u8],
    /// Presentation time in microseconds, normalised so the file starts at 0.
    /// Negative when the container gave no usable timestamp.
    pub pts_us: i64,
}

impl<'a> EncodedPacket<'a> {
    /// Wrap the demuxer's current packet.
    ///
    /// # Safety
    ///
    /// `raw` must point at a live, initialised `AVPacket` that stays valid and
    /// unmodified for the duration of the `send_packet` call it is passed to.
    pub unsafe fn new(raw: *const sys::AVPacket, pts_us: i64) -> Self {
        if raw.is_null() {
            return Self {
                raw,
                data: &[],
                pts_us,
            };
        }
        let size = (*raw).size.max(0) as usize;
        let data = if (*raw).data.is_null() || size == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts((*raw).data, size)
        };
        Self { raw, data, pts_us }
    }

    /// The underlying packet, for backends built on libav.
    pub fn raw(&self) -> *const sys::AVPacket {
        self.raw
    }

    /// Compressed payload, for backends that parse the bitstream themselves.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }
}

/// A video decoding backend.
///
/// One instance owns all of its decoder state and is driven by a single thread;
/// implementations do not need to be `Sync`.
pub trait VideoDecodeBackend {
    /// Human-readable label for the status bar, e.g. `"libdav1d"` or
    /// `"vaapi/av1"`.
    fn name(&self) -> &str;

    fn kind(&self) -> BackendKind;

    /// Submit one compressed packet. A null `raw` packet signals end of
    /// stream, but prefer the dedicated method.
    fn send_packet(&mut self, pkt: &EncodedPacket) -> Result<(), DecodeError>;

    /// Next decoded frame, or `None` when the decoder needs more input.
    fn receive_frame(&mut self, pool: &FramePool) -> Result<Option<DecodedFrame>, DecodeError>;

    /// Signal end of stream so the decoder emits frames it still holds; fetch
    /// them with `receive_frame` afterwards.
    fn flush(&mut self) -> Result<(), DecodeError>;

    /// Discard all buffered state, including frames decoded but not yet
    /// collected. Used after a seek.
    fn reset(&mut self);

    /// Current output size in pixels.
    fn output_size(&self) -> (usize, usize);
}

/// The FFmpeg (libavcodec) backend: hardware decoding when a device is
/// available, software otherwise, exactly as before this layer existed.
pub struct FfmpegVideoBackend {
    inner: VideoDecoder,
    /// Frames produced by a drain but not yet collected. `VideoDecoder` empties
    /// the decoder in one call while the trait hands out one frame at a time;
    /// this queue is the bridge, and it is always emptied by the caller loop.
    pending: VecDeque<DecodedFrame>,
    label: String,
}

impl FfmpegVideoBackend {
    /// Open a libav decoder for a stream.
    ///
    /// `hw_enabled` follows the user's hardware-decoding preference; a device
    /// that cannot be created is non-fatal and decoding continues on the CPU.
    pub fn open(
        par: *mut sys::AVCodecParameters,
        time_base: sys::AVRational,
        start_us: i64,
        hw_enabled: bool,
        threads: u32,
        decoder: DecoderChoice<'_>,
    ) -> MediaResult<Self> {
        let inner = VideoDecoder::open(par, time_base, start_us, hw_enabled, threads, decoder)?;
        let label = match inner.hw_backend() {
            Some(hw) => format!("{hw}/{}", inner.decoder_name()),
            None => inner.decoder_name().to_string(),
        };
        Ok(Self {
            inner,
            pending: VecDeque::new(),
            label,
        })
    }

    /// Whether libav attached a hardware device to this decoder.
    fn is_hardware(&self) -> bool {
        self.inner.using_hw
    }

    /// Move every frame the decoder currently has into `pending`.
    fn drain(&mut self, pool: &FramePool) -> Result<(), DecodeError> {
        let mut got: Vec<(i64, Vec<u8>)> = Vec::new();
        self.inner
            .receive_frames(pool, &mut got)
            .map_err(|msg| DecodeError::Runtime {
                backend: self.label.clone(),
                msg,
            })?;
        let (width, height) = self.output_size();
        for (pts_us, buf) in got {
            self.pending.push_back(DecodedFrame {
                pts_us,
                width,
                height,
                data: FrameData::Cpu { buf },
            });
        }
        Ok(())
    }
}

impl VideoDecodeBackend for FfmpegVideoBackend {
    fn name(&self) -> &str {
        &self.label
    }

    fn kind(&self) -> BackendKind {
        if self.inner.using_hw {
            BackendKind::Hardware
        } else {
            BackendKind::Software
        }
    }

    fn send_packet(&mut self, pkt: &EncodedPacket) -> Result<(), DecodeError> {
        self.inner
            .send_packet(pkt.raw())
            .map_err(|msg| DecodeError::Runtime {
                backend: self.label.clone(),
                msg,
            })
    }

    fn receive_frame(&mut self, pool: &FramePool) -> Result<Option<DecodedFrame>, DecodeError> {
        if self.pending.is_empty() {
            self.drain(pool)?;
        }
        Ok(self.pending.pop_front())
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        self.inner
            .send_packet(ptr::null())
            .map_err(|msg| DecodeError::Runtime {
                backend: self.label.clone(),
                msg,
            })
    }

    fn reset(&mut self) {
        // Frames decoded before the seek belong to the old position; dropping
        // them here (rather than handing them to the UI) is what keeps the
        // picture from flashing back to a pre-seek frame.
        self.pending.clear();
        self.inner.flush();
    }

    fn output_size(&self) -> (usize, usize) {
        (self.inner.width, self.inner.height)
    }
}
// ---------------------------------------------------------------------------
// Backend selection
// ---------------------------------------------------------------------------

/// Which decoder implementation is behind a [`VideoPath`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendId {
    /// The native dav1d backend (runtime-loaded libdav1d).
    Dav1d,
    /// libavcodec with a VA-API or NVDEC device attached.
    FfmpegHw,
    /// libavcodec in software mode, including its own libdav1d wrapper.
    FfmpegSw,
}

/// Whether the native dav1d backend should be tried for this stream.
///
/// Deliberately conservative: dav1d is only used where it cannot regress
/// correctness. Hardware decoding, an explicitly named libav decoder, a
/// rotated stream (dav1d does not apply the display matrix) and a missing
/// libdav1d all keep the FFmpeg path.
fn prefer_native_dav1d(
    par: *const sys::AVCodecParameters,
    hw_enabled: bool,
    decoder: DecoderChoice<'_>,
) -> bool {
    let forced = std::env::var("ONYX_AV1_BACKEND").ok();
    match forced.as_deref() {
        Some("ffmpeg") => return false,
        // An explicit choice overrides the hardware rule below.
        Some("dav1d") => {}
        _ if hw_enabled => return false,
        _ => {}
    }
    // A named libav decoder means the user asked for libav, not for dav1d.
    if !matches!(decoder, DecoderChoice::Auto) || par.is_null() {
        return false;
    }
    // SAFETY: par is a live codec-parameters pointer whenever non-null (it is
    // owned by the demuxer for the life of the session).
    unsafe {
        if (*par).codec_id != sys::AVCodecID::AV_CODEC_ID_AV1 {
            return false;
        }
        if (*par).extradata_size > 0 && (*par).extradata.is_null() {
            return false;
        }
    }
    if super::display_rotation_degrees(par) != 0 {
        return false;
    }
    super::dav1d::available()
}

/// A video decoder plus the identity of the backend running behind it.
///
/// This is the engine's single handle: it decodes through the trait and only
/// consults `id` when a failure may be recovered by switching implementations.
pub struct VideoPath {
    backend: Box<dyn VideoDecodeBackend>,
    id: BackendId,
}

impl VideoPath {
    /// Open the best available backend for a stream.
    ///
    /// `skip` excludes a backend that already failed for this session, so a
    /// recovery cannot pick the same implementation again.
    pub fn open(
        par: *mut sys::AVCodecParameters,
        time_base: sys::AVRational,
        start_us: i64,
        hw_enabled: bool,
        threads: u32,
        decoder: DecoderChoice<'_>,
        skip: Option<BackendId>,
    ) -> MediaResult<Self> {
        if skip != Some(BackendId::Dav1d) && prefer_native_dav1d(par, hw_enabled, decoder) {
            match super::dav1d::Dav1dVideoBackend::open(threads) {
                Ok(backend) => {
                    log::info!("使用原生 dav1d 后端解码 AV1");
                    return Ok(Self {
                        backend: Box::new(backend),
                        id: BackendId::Dav1d,
                    });
                }
                // A failed init is not a playback failure: the FFmpeg path
                // below is exactly the decoder this project shipped before.
                Err(e) => log::warn!("原生 dav1d 后端不可用（{e}），改用 FFmpeg"),
            }
        }
        // A hardware decoder that failed mid-stream is not retried for this
        // session; asking libav for software is the recovery step. Opening on
        // a machine without a usable device lands here too, because libav then
        // opens the software decoder transparently.
        let allow_hw = hw_enabled && skip != Some(BackendId::FfmpegHw);
        let backend =
            FfmpegVideoBackend::open(par, time_base, start_us, allow_hw, threads, decoder)?;
        let id = if backend.is_hardware() {
            BackendId::FfmpegHw
        } else {
            BackendId::FfmpegSw
        };
        Ok(Self {
            backend: Box::new(backend),
            id,
        })
    }

    /// Which backend to skip when rebuilding after a runtime failure.
    ///
    /// `None` means there is nothing left to fall back to (already software),
    /// so the engine reports the error instead of looping.
    pub fn fallback_skip(&self) -> Option<BackendId> {
        match self.id {
            BackendId::Dav1d | BackendId::FfmpegHw => Some(self.id),
            BackendId::FfmpegSw => None,
        }
    }

    pub fn backend_mut(&mut self) -> &mut dyn VideoDecodeBackend {
        self.backend.as_mut()
    }
}

impl std::ops::Deref for VideoPath {
    type Target = dyn VideoDecodeBackend;

    fn deref(&self) -> &Self::Target {
        self.backend.as_ref()
    }
}

impl std::ops::DerefMut for VideoPath {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.backend.as_mut()
    }
}

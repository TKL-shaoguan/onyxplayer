//! Playback engine: owns the decode thread, the media clock and the audio ring
//! buffer hand-off.
//!
//! # Clock model
//!
//! Audio is the master clock whenever the file has an audio track: the audio
//! callback counts output frames, and media time is derived from that count
//! scaled by the playback rate. This is what keeps lip-sync stable under
//! stretching and dropped video frames. Files without audio fall back to a wall
//! clock.
//!
//! # Back-pressure
//!
//! The decoder never runs further ahead than the audio ring allows (~1 s), and
//! video frames are pushed into a small bounded channel; when the UI cannot keep
//! up the frame is recycled instead of growing memory without bound.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ffmpeg_sys_next as sys;

use crate::audio::{AudioClock, AudioHandle};
use crate::media::decoder::{AudioDecoder, DecoderChoice};
use crate::media::{
    BackendId, BackendKind, DecodedFrame, Demuxer, EncodedPacket, FrameData, FramePool, MediaInfo,
    VideoDecodeBackend, VideoPath,
};

use super::consts::{AV_NOPTS_VALUE, AV_PKT_FLAG_KEY};
use super::demuxer::OwnedPacket;

/// Decode video at most this far ahead of the playhead.
const VIDEO_LEAD_US: i64 = 40_000;
/// Demux (but do not decode) video at most this far ahead of the playhead.
const READ_AHEAD_US: i64 = 2_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerState {
    Idle,
    Playing,
    Paused,
    Ended,
}

impl PlayerState {
    fn as_u8(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Playing => 1,
            Self::Paused => 2,
            Self::Ended => 3,
        }
    }
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Playing,
            2 => Self::Paused,
            3 => Self::Ended,
            _ => Self::Idle,
        }
    }
}

/// Messages from the UI to the engine.
#[derive(Debug)]
pub enum Command {
    Open(PathBuf),
    /// Flip between play and pause (the single transport button + Space key).
    TogglePause,
    Stop,
    Seek(i64),
    SetSpeed(f32),
    SetHwDecode(bool),
    Shutdown,
}

/// One decoded frame handed to the UI.
pub struct VideoFrame {
    pub pts_us: i64,
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// Messages from the engine to the UI.
#[derive(Debug)]
pub enum Event {
    Opened(MediaInfo),
    Ended,
    Error(String),
    /// Hardware decode state after opening: (enabled, backend name).
    HwStatus(bool, String),
    /// The engine dropped a frame because the UI was behind.
    FrameDropped,
}

/// Data shared lock-free between UI, engine and audio callback.
pub struct Shared {
    pub position_us: AtomicI64,
    pub duration_us: AtomicI64,
    pub state: AtomicU8,
    /// Output frames consumed by the audio device (monotonic).
    pub played: Arc<AtomicU64>,
    /// When false the callback emits silence and stops counting.
    pub audio_running: Arc<AtomicBool>,
    /// Bumped on seek so the callback flushes stale samples.
    pub audio_reset: Arc<AtomicU64>,
    pub volume: AtomicU32,
    pub muted: AtomicBool,
    pub speed: AtomicU32,
    /// Number of buffered audio frames, in milliseconds (for the UI meter).
    pub buffer_ms: AtomicI64,
    pub dropped: AtomicU64,
    /// Frames that arrived after a newer one was already on screen (the
    /// presenter keeps only the newest frame at or before the clock).
    pub late_frames: AtomicU64,
    /// Rolling average decode time per packet, microseconds. Smoothed with a
    /// 1/4 weight so a single slow keyframe does not dominate.
    pub decode_us: AtomicI64,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            position_us: AtomicI64::new(0),
            duration_us: AtomicI64::new(0),
            state: AtomicU8::new(PlayerState::Idle.as_u8()),
            played: Arc::new(AtomicU64::new(0)),
            audio_running: Arc::new(AtomicBool::new(false)),
            audio_reset: Arc::new(AtomicU64::new(0)),
            volume: AtomicU32::new(0.8f32.to_bits()),
            muted: AtomicBool::new(false),
            speed: AtomicU32::new(1.0f32.to_bits()),
            buffer_ms: AtomicI64::new(0),
            dropped: AtomicU64::new(0),
            late_frames: AtomicU64::new(0),
            decode_us: AtomicI64::new(0),
        }
    }

    pub fn position_secs(&self) -> f64 {
        self.position_us.load(Ordering::Relaxed) as f64 / 1e6
    }
    pub fn duration_secs(&self) -> f64 {
        self.duration_us.load(Ordering::Relaxed) as f64 / 1e6
    }
    pub fn state(&self) -> PlayerState {
        PlayerState::from_u8(self.state.load(Ordering::Relaxed))
    }
    pub fn speed(&self) -> f32 {
        f32::from_bits(self.speed.load(Ordering::Relaxed))
    }

    /// Fold one decode-time sample into the rolling average (microseconds).
    ///
    /// A plain average would be dragged around by keyframes and seeks; the
    /// quarter weight keeps the number responsive without being jumpy.
    fn record_decode_sample(&self, elapsed: Duration) {
        let sample = elapsed.as_micros().min(i64::MAX as u128) as i64;
        let prev = self.decode_us.load(Ordering::Relaxed);
        let next = if prev == 0 {
            sample
        } else {
            (prev * 3 + sample) / 4
        };
        self.decode_us.store(next, Ordering::Relaxed);
    }

    /// Clones of the clock atomics, to be handed to [`crate::audio::AudioSink::open`].
    ///
    /// Both sides *must* share these: the callback increments `played` and the
    /// engine derives media time from it.
    pub fn audio_clock(&self) -> AudioClock {
        AudioClock {
            played: self.played.clone(),
            running: self.audio_running.clone(),
            reset: self.audio_reset.clone(),
        }
    }
}

/// UI-side handle to the engine.
pub struct PlayerHandle {
    cmd_tx: Sender<Command>,
    pub events: Receiver<Event>,
    pub frames: Receiver<VideoFrame>,
    pub pool: Arc<FramePool>,
    join: Option<JoinHandle<()>>,
}

impl PlayerHandle {
    pub fn send(&self, cmd: Command) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Non-blocking frame fetch; the UI calls this once per repaint.
    pub fn try_frame(&self) -> Option<VideoFrame> {
        self.frames.try_recv().ok()
    }

    pub fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(Command::Shutdown);
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

impl Drop for PlayerHandle {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(Command::Shutdown);
    }
}

/// Parameters the engine needs at spawn time.
pub struct EngineConfig {
    pub audio: Option<AudioHandle>,
    pub output_rate: u32,
    pub decoder_threads: u32,
}

pub fn spawn(cfg: EngineConfig, shared: Arc<Shared>) -> PlayerHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel::<Command>();
    let (evt_tx, evt_rx) = mpsc::channel::<Event>();
    // Bounded: 6 frames is roughly 200 ms at 30 fps and caps memory at
    // ~50 MB for 1080p. A slow UI drops frames instead of ballooning.
    let (frame_tx, frame_rx) = mpsc::sync_channel::<VideoFrame>(6);
    let pool = Arc::new(FramePool::new(8));

    let shared_engine = shared.clone();
    let pool_engine = pool.clone();
    let join = thread::Builder::new()
        .name("onyx-decode".into())
        .spawn(move || {
            let mut engine = Engine {
                cmd_rx,
                evt_tx,
                frame_tx,
                shared: shared_engine,
                pool: pool_engine,
                cfg,
                session: None,
                skip_video_backend: None,
                playing: false,
                paused_at_us: None,
                preview_pending: false,
                clock_base_us: 0,
                anchor_wall: Instant::now(),
                anchor_played: 0,
            };
            engine.run();
        })
        .expect("spawn decode thread");

    PlayerHandle {
        cmd_tx,
        events: evt_rx,
        frames: frame_rx,
        pool,
        join: Some(join),
    }
}

struct Session {
    demux: Demuxer,
    vdec: Option<VideoPath>,
    /// Presentation time of the newest keyframe seen, in microseconds; the
    /// restart point when a decoder has to be rebuilt mid-stream.
    last_key_us: i64,
    adec: Option<AudioDecoder>,
    audio_pending: Vec<f32>,
    /// Compressed video packets read ahead but not yet decoded (JIT decode).
    video_pkts: VecDeque<OwnedPacket>,
    /// Frames decoded but not yet sent (keeps packets drained in order).
    ready: VecDeque<VideoFrame>,
    eof: bool,
}

struct Engine {
    cmd_rx: Receiver<Command>,
    evt_tx: Sender<Event>,
    frame_tx: SyncSender<VideoFrame>,
    shared: Arc<Shared>,
    pool: Arc<FramePool>,
    cfg: EngineConfig,

    session: Option<Session>,
    /// Backend excluded when the next video decoder is opened, set after a
    /// runtime failure so recovery cannot loop on the same implementation.
    skip_video_backend: Option<BackendId>,
    playing: bool,
    paused_at_us: Option<i64>,
    /// While paused, decode a single frame so a seek still updates the picture.
    preview_pending: bool,

    clock_base_us: i64,
    anchor_wall: Instant,
    anchor_played: u64,
}

/// Presentation time of a compressed packet in microseconds.
fn packet_pts_us(pkt: *const sys::AVPacket, tb: sys::AVRational, start_us: i64) -> i64 {
    // SAFETY: `pkt` is an owned packet that stays alive for this call; reading
    // its timestamp fields neither moves nor frees it.
    let ts = unsafe {
        let pts = (*pkt).pts;
        if pts != AV_NOPTS_VALUE {
            pts
        } else {
            (*pkt).dts
        }
    };
    if ts == AV_NOPTS_VALUE || tb.den == 0 {
        // No usable timestamp: treat as due immediately so it is not stranded.
        i64::MIN
    } else {
        (ts as f64 * tb.num as f64 / tb.den as f64 * 1e6) as i64 - start_us
    }
}

/// Convert a backend frame into the engine -> UI frame message.
///
/// The match is exhaustive on purpose: a future GPU-surface variant must be a
/// compile error here rather than a silent copy path.
fn into_ipc(frame: DecodedFrame) -> VideoFrame {
    let DecodedFrame {
        pts_us,
        width,
        height,
        data,
    } = frame;
    match data {
        FrameData::Cpu { buf } => VideoFrame {
            pts_us,
            width,
            height,
            data: buf,
        },
    }
}

/// Move every frame the backend currently holds into `ready`.
///
/// Takes the three pieces instead of `&mut self` so the caller can keep its
/// session borrow: the backend, the pool and the queue live in different
/// fields and never alias.
fn drain_video(
    backend: &mut dyn VideoDecodeBackend,
    pool: &FramePool,
    ready: &mut VecDeque<VideoFrame>,
) -> Result<(), String> {
    loop {
        match backend.receive_frame(pool) {
            Ok(Some(frame)) => ready.push_back(into_ipc(frame)),
            Ok(None) => return Ok(()),
            Err(e) => return Err(e.into()),
        }
    }
}

impl Engine {
    fn run(&mut self) {
        loop {
            if !self.drain_commands() {
                break;
            }

            let Some(_) = self.session else {
                thread::sleep(Duration::from_millis(8));
                continue;
            };

            if !self.playing {
                // A seek (or a frame step) while paused still produces one
                // picture, otherwise the window would keep showing the old one.
                if self.preview_pending {
                    self.decode_preview();
                }
                self.publish_position();
                thread::sleep(Duration::from_millis(8));
                continue;
            }

            if self.audio_backpressure() {
                self.publish_position();
                thread::sleep(Duration::from_millis(4));
                continue;
            }

            match self.pump() {
                Ok(true) => {}
                // The decoder is ahead of the clock (video without audio):
                // yield instead of spinning.
                Ok(false) => thread::sleep(Duration::from_millis(4)),
                Err(e) => {
                    log::warn!("decode error: {e}");
                    self.fail(&e);
                    continue;
                }
            }

            self.publish_position();
        }
        self.shared.audio_running.store(false, Ordering::Relaxed);
        self.shared
            .state
            .store(PlayerState::Idle.as_u8(), Ordering::Relaxed);
    }

    /// Handle queued commands; returns false on shutdown.
    fn drain_commands(&mut self) -> bool {
        loop {
            match self.cmd_rx.try_recv() {
                Ok(Command::Shutdown) | Err(mpsc::TryRecvError::Disconnected) => return false,
                Ok(Command::Open(path)) => {
                    self.open(path);
                }
                Ok(Command::TogglePause) => {
                    if self.playing {
                        self.pause();
                    } else {
                        self.play();
                    }
                }
                Ok(Command::Stop) => self.stop(),
                Ok(Command::Seek(us)) => self.seek(us),
                Ok(Command::SetSpeed(s)) => self.set_speed(s),
                Ok(Command::SetHwDecode(enabled)) => self.reopen_with_hw(enabled),
                Err(mpsc::TryRecvError::Empty) => return true,
            }
        }
    }

    fn open(&mut self, path: PathBuf) {
        self.open_with_skip(path, None);
    }

    /// Open a file, optionally excluding a backend that just failed.
    ///
    /// Only failure recovery passes `Some`; an ordinary open clears the skip
    /// so a different file (or a later retry) can use the preferred backend
    /// again.
    fn open_with_skip(&mut self, path: PathBuf, skip: Option<BackendId>) {
        self.skip_video_backend = skip;
        self.session = None;
        self.shared.audio_running.store(false, Ordering::Relaxed);
        self.shared
            .state
            .store(PlayerState::Idle.as_u8(), Ordering::Relaxed);

        match self.try_open(&path) {
            Ok(session) => {
                self.shared.duration_us.store(
                    (session.demux.info.duration_secs * 1e6) as i64,
                    Ordering::Relaxed,
                );
                let _ = self.evt_tx.send(Event::Opened(session.demux.info.clone()));
                let (hw, name) = match session.vdec.as_ref() {
                    Some(v) => {
                        let hw = v.kind() == BackendKind::Hardware;
                        let label = if hw { "硬件解码" } else { "软件解码" };
                        (hw, format!("{label}（{}）", v.name()))
                    }
                    None => (false, "无视频流".to_string()),
                };
                let _ = self.evt_tx.send(Event::HwStatus(hw, name));

                self.session = Some(session);
                self.clock_base_us = 0;
                self.anchor_wall = Instant::now();
                self.anchor_played = self.shared.played.load(Ordering::Relaxed);
                self.paused_at_us = None;
                self.play();
            }
            Err(e) => {
                let _ = self
                    .evt_tx
                    .send(Event::Error(format!("无法打开 {}: {e}", path.display())));
                self.shared
                    .state
                    .store(PlayerState::Idle.as_u8(), Ordering::Relaxed);
            }
        }
    }

    fn try_open(&mut self, path: &Path) -> Result<Session, String> {
        let demux = Demuxer::open(path)?;

        // Diagnostic override: force one libav decoder by name for every video
        // stream (`ONYX_VIDEO_DECODER=libdav1d`). A name this build lacks falls
        // back to the automatic choice, so it cannot brick playback.
        let forced = std::env::var("ONYX_VIDEO_DECODER").ok();

        let vdec = match demux.video_index {
            Some(i) => {
                let par = demux.codecpar(i);
                let tb = demux.time_base(i);
                let choice = match forced.as_deref() {
                    Some(name) => DecoderChoice::ByName(name),
                    None => DecoderChoice::Auto,
                };
                Some(VideoPath::open(
                    par,
                    tb,
                    demux.start_us(),
                    self.shared.hw_requested(),
                    self.cfg.decoder_threads,
                    choice,
                    self.skip_video_backend,
                )?)
            }
            None => None,
        };

        let adec = match demux.audio_index {
            Some(i) => {
                let par = demux.codecpar(i);
                Some(AudioDecoder::open(
                    par,
                    self.cfg.output_rate,
                    self.cfg.decoder_threads,
                )?)
            }
            None => None,
        };

        Ok(Session {
            demux,
            vdec,
            last_key_us: -1,
            adec,
            audio_pending: Vec::new(),
            video_pkts: VecDeque::new(),
            ready: VecDeque::new(),
            eof: false,
        })
    }

    fn play(&mut self) {
        if self.session.is_none() {
            return;
        }
        if let Some(p) = self.paused_at_us.take() {
            self.clock_base_us = p;
        } else {
            self.clock_base_us = self.current_position_us();
        }
        self.anchor_wall = Instant::now();
        self.anchor_played = self.shared.played.load(Ordering::Relaxed);
        self.playing = true;
        self.preview_pending = false;
        self.shared.audio_running.store(true, Ordering::Relaxed);
        self.shared
            .state
            .store(PlayerState::Playing.as_u8(), Ordering::Relaxed);
    }

    fn pause(&mut self) {
        if !self.playing {
            return;
        }
        let pos = self.current_position_us();
        self.paused_at_us = Some(pos);
        self.playing = false;
        self.shared.audio_running.store(false, Ordering::Relaxed);
        self.shared
            .state
            .store(PlayerState::Paused.as_u8(), Ordering::Relaxed);
        self.shared.position_us.store(pos, Ordering::Relaxed);
    }

    fn stop(&mut self) {
        self.playing = false;
        self.session = None;
        self.paused_at_us = Some(0);
        self.preview_pending = false;
        self.clock_base_us = 0;
        self.shared.audio_running.store(false, Ordering::Relaxed);
        self.shared.position_us.store(0, Ordering::Relaxed);
        self.shared
            .state
            .store(PlayerState::Idle.as_u8(), Ordering::Relaxed);
    }

    fn seek(&mut self, us: i64) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let target = us.max(0);
        if let Err(e) = session.demux.seek_us(target) {
            let _ = self.evt_tx.send(Event::Error(e));
            return;
        }
        if let Some(v) = session.vdec.as_mut() {
            v.reset();
        }
        if let Some(a) = session.adec.as_mut() {
            a.flush();
        }
        session.audio_pending.clear();
        session.video_pkts.clear();
        session.ready.clear();
        session.eof = false;

        // Tell the audio callback to drop queued samples from before the seek,
        // and clear the stretcher history so no pre-seek tail leaks in.
        if let Some(a) = self.cfg.audio.as_ref() {
            a.request_flush();
        }
        if let Some(a) = self.cfg.audio.as_mut() {
            a.flush_stretch();
        }
        self.shared.played.store(0, Ordering::Relaxed);
        self.shared.position_us.store(target, Ordering::Relaxed);

        self.clock_base_us = target;
        self.anchor_wall = Instant::now();
        self.anchor_played = 0;
        if self.playing {
            self.paused_at_us = None;
        } else {
            self.paused_at_us = Some(target);
            // Refresh the still picture at the new position.
            self.preview_pending = true;
        }
    }

    /// Decode just enough packets to produce one frame after a paused seek.
    fn decode_preview(&mut self) {
        self.preview_pending = false;
        let Some(session) = self.session.as_ref() else {
            return;
        };
        if session.vdec.is_none() {
            return;
        }
        // Bounded: a keyframe seek may need several packets before the first
        // picture comes out; never block the command loop for long.
        for _ in 0..48 {
            let done = self
                .session
                .as_ref()
                .map(|s| !s.ready.is_empty() || s.eof)
                .unwrap_or(true);
            if done {
                break;
            }
            if self.pump().is_err() {
                break;
            }
        }
        self.flush_ready_frames();
    }

    fn set_speed(&mut self, speed: f32) {
        let s = speed.clamp(0.25, 4.0);
        // Re-anchor the clock at the current position so the change is smooth.
        let pos = self.current_position_us();
        self.clock_base_us = pos;
        self.anchor_wall = Instant::now();
        self.anchor_played = self.shared.played.load(Ordering::Relaxed);
        self.shared.speed.store(s.to_bits(), Ordering::Relaxed);
        self.shared.position_us.store(pos, Ordering::Relaxed);
    }

    fn reopen_with_hw(&mut self, enabled: bool) {
        self.shared.set_hw_requested(enabled);
        // Hardware decoding can only be chosen when the codec is opened, so the
        // current file is reopened at the same position.
        if let Some(session) = self.session.as_ref() {
            let path = PathBuf::from(&session.demux.info.path);
            let pos = self.current_position_us();
            self.open(path);
            self.seek(pos);
        }
    }

    /// True when the audio ring is full enough that decoding should wait.
    fn audio_backpressure(&self) -> bool {
        let Some(audio) = self.cfg.audio.as_ref() else {
            return false;
        };
        audio.buffered_frames() > (self.cfg.output_rate as usize * 3 / 4)
    }

    /// Decode one packet and push the results out.
    ///
    /// Returns `Ok(false)` when nothing was consumed because the decoder is
    /// already far enough ahead of the clock — the caller then yields instead of
    /// spinning at 100 % CPU.
    fn pump(&mut self) -> Result<bool, String> {
        // 1. Send any already-decoded video frames the UI has room for.
        self.flush_ready_frames();

        // 2. Decode buffered video packets that are close to the playhead.
        self.decode_due_video()?;

        // 3. Pace video-only playback so it cannot run at decode speed.
        // The clock is read first: `current_position_us` borrows `self`, which
        // would conflict with the `session` borrow below.
        let clock_us = self.current_position_us();
        if let Some(session) = self.session.as_ref() {
            // Bound how far compressed video packets are demuxed ahead. For
            // video-only files audio backpressure does not apply, so without
            // this the compressed queue could grow without limit.
            if let Some(vi) = session.demux.video_index {
                if let Some(last) = session.video_pkts.back() {
                    let tb = session.demux.time_base(vi);
                    if packet_pts_us(last.as_ptr(), tb, session.demux.start_us())
                        > clock_us + READ_AHEAD_US
                    {
                        return Ok(false);
                    }
                }
            }
            if session.adec.is_none() {
                if let Some(frame) = session.ready.back() {
                    if frame.pts_us - clock_us > 250_000 {
                        return Ok(false);
                    }
                }
            }
        }

        // 3. Read and decode exactly one packet.
        //
        // The `session` borrow is deliberately confined to this block: the
        // helpers below (`push_audio`, `flush_ready_frames`) take `&mut self`,
        // so they cannot be called while a `session` borrow is still alive.
        let (eof, overfull) = {
            let Some(session) = self.session.as_mut() else {
                return Ok(false);
            };

            if session.eof {
                return Ok(false);
            }

            match session.demux.read_packet()? {
                Some(idx) => {
                    let is_video = Some(idx) == session.demux.video_index;
                    let is_audio = Some(idx) == session.demux.audio_index;
                    let pkt = session.demux.packet_ptr();

                    if is_video {
                        // Remember the newest keyframe: if a decoder fails mid
                        // stream, recovery restarts from here instead of the
                        // seek target or the file start.
                        // SAFETY: `pkt` is the demuxer's live packet, only read.
                        if unsafe { (*pkt).flags & AV_PKT_FLAG_KEY != 0 } {
                            session.last_key_us = packet_pts_us(
                                pkt,
                                session.demux.time_base(idx),
                                session.demux.start_us(),
                            );
                        }
                        // Buffer the compressed packet; it is decoded in
                        // `decode_due_video` once the playhead is near it.
                        if session.vdec.is_some() {
                            if let Some(p) = OwnedPacket::clone_from(pkt) {
                                session.video_pkts.push_back(p);
                            }
                        }
                    } else if is_audio {
                        if let Some(a) = session.adec.as_mut() {
                            a.send_packet(pkt)?;
                            a.receive_samples(&mut session.audio_pending)?;
                        }
                    }
                    session.demux.unref_packet();

                    // Signal "the ready queue needs trimming" instead of doing
                    // it here, so the recycling stays outside the borrow.
                    (false, session.ready.len() > 12)
                }
                None => {
                    // End of stream: flush the decoders so the last frames of
                    // the file still reach the screen.
                    session.eof = true;
                    // Decode everything still buffered, then flush so the final
                    // frames of the file reach the screen.
                    let mut pending = std::mem::take(&mut session.video_pkts);
                    while let Some(p) = pending.pop_front() {
                        if let Some(v) = session.vdec.as_mut() {
                            let pts_us = match session.demux.video_index {
                                Some(vi) => packet_pts_us(
                                    p.as_ptr(),
                                    session.demux.time_base(vi),
                                    session.demux.start_us(),
                                ),
                                None => -1,
                            };
                            // SAFETY: `p` owns a live `AVPacket` that stays
                            // valid and unmodified for the duration of the call.
                            let pkt = unsafe { EncodedPacket::new(p.as_ptr(), pts_us) };
                            if let Err(e) = v.send_packet(&pkt) {
                                log::warn!("排空视频包失败: {e}");
                                continue;
                            }
                            if let Err(e) =
                                drain_video(v.backend_mut(), &self.pool, &mut session.ready)
                            {
                                log::warn!("排空视频帧失败: {e}");
                            }
                        }
                    }
                    if let Some(v) = session.vdec.as_mut() {
                        if let Err(e) = v.flush() {
                            log::warn!("刷新视频解码器失败: {e}");
                        }
                        if let Err(e) = drain_video(v.backend_mut(), &self.pool, &mut session.ready)
                        {
                            log::warn!("排出剩余视频帧失败: {e}");
                        }
                    }
                    if let Some(a) = session.adec.as_mut() {
                        let _ = a.send_packet(std::ptr::null());
                        let _ = a.receive_samples(&mut session.audio_pending);
                    }
                    (true, false)
                }
            }
        };

        self.push_audio();

        if eof {
            self.flush_ready_frames();
            // Only a *playing* stream ends; a paused preview at the tail of the
            // file must not trigger "next track".
            if self.playing {
                self.shared
                    .state
                    .store(PlayerState::Ended.as_u8(), Ordering::Relaxed);
                self.shared.audio_running.store(false, Ordering::Relaxed);
                self.playing = false;
                if let Some(v) = self.session.as_ref().and_then(|s| s.vdec.as_ref()) {
                    log::info!(
                        "播放结束：后端 {} · 丢帧 {} · 迟到 {} · 平均解码 {:.2} ms/帧",
                        v.name(),
                        self.shared.dropped.load(Ordering::Relaxed),
                        self.shared.late_frames.load(Ordering::Relaxed),
                        self.shared.decode_us.load(Ordering::Relaxed) as f64 / 1000.0,
                    );
                }
                let _ = self.evt_tx.send(Event::Ended);
            }
            return Ok(true);
        }

        if overfull {
            self.trim_ready_queue();
        }

        Ok(true)
    }

    /// Decode queued video packets whose presentation time is within
    /// [`VIDEO_LEAD_US`] of the playhead.
    ///
    /// Packets are decoded in arrival (decode) order, so B-frame references are
    /// always decoded before the frames that depend on them; a packet is only
    /// held back when even the oldest queued one is still too far ahead.
    fn decode_due_video(&mut self) -> Result<(), String> {
        let clock_us = self.current_position_us();
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        if session.vdec.is_none() {
            session.video_pkts.clear();
            return Ok(());
        }
        let Some(vi) = session.demux.video_index else {
            return Ok(());
        };
        let tb = session.demux.time_base(vi);
        let start_us = session.demux.start_us();

        // Peek at the oldest packet's time without holding a borrow across the
        // pop (so the queue can be mutated inside the loop body).
        while let Some(pts_us) = session
            .video_pkts
            .front()
            .map(|front| packet_pts_us(front.as_ptr(), tb, start_us))
        {
            if pts_us > clock_us + VIDEO_LEAD_US {
                break;
            }
            let Some(p) = session.video_pkts.pop_front() else {
                break;
            };
            if let Some(v) = session.vdec.as_mut() {
                // SAFETY: `p` owns a live `AVPacket` that stays valid and
                // unmodified for the duration of the call.
                let pkt = unsafe { EncodedPacket::new(p.as_ptr(), pts_us) };
                let started = Instant::now();
                v.send_packet(&pkt)?;
                drain_video(v.backend_mut(), &self.pool, &mut session.ready)?;
                self.shared.record_decode_sample(started.elapsed());
            }
        }
        Ok(())
    }

    /// Drop the oldest decoded-video frames (back down to 6) when the UI stalls.
    fn trim_ready_queue(&mut self) {
        let mut dropped: Vec<Vec<u8>> = Vec::new();
        if let Some(session) = self.session.as_mut() {
            while session.ready.len() > 6 {
                if let Some(frame) = session.ready.pop_front() {
                    dropped.push(frame.data);
                }
            }
        }
        if dropped.is_empty() {
            return;
        }
        self.shared
            .dropped
            .fetch_add(dropped.len() as u64, Ordering::Relaxed);
        for buf in dropped {
            self.pool.release(buf);
        }
    }

    /// Push pending frames, dashing any that the UI cannot accept.
    fn flush_ready_frames(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        while let Some(frame) = session.ready.pop_front() {
            match self.frame_tx.try_send(frame) {
                Ok(()) => {}
                Err(TrySendError::Full(f)) => {
                    // Recycle instead of blocking the decoder.
                    self.pool.release(f.data);
                    self.shared.dropped.fetch_add(1, Ordering::Relaxed);
                    let _ = self.evt_tx.send(Event::FrameDropped);
                }
                Err(TrySendError::Disconnected(_)) => break,
            }
        }
    }

    /// Stretch and enqueue decoded audio.
    fn push_audio(&mut self) {
        let Some(audio) = self.cfg.audio.as_mut() else {
            return;
        };
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session.audio_pending.is_empty() {
            return;
        }
        let speed = self.shared.speed();
        let stretched = audio.stretch(&session.audio_pending, speed);
        session.audio_pending.clear();
        audio.push(&stretched);
        self.shared.buffer_ms.store(
            (audio.buffered_frames() as f64 / self.cfg.output_rate as f64 * 1000.0) as i64,
            Ordering::Relaxed,
        );
    }

    fn fail(&mut self, msg: &str) {
        // A backend that failed while decoding may have a successor. Rebuild on
        // the FFmpeg path and resume from the last keyframe instead of ending
        // playback; if that backend also fails, the next call lands in the hard
        // failure below because dav1d is now excluded for the session.
        let recovery = self.session.as_ref().and_then(|s| {
            s.vdec.as_ref().and_then(|v| {
                v.fallback_skip().map(|skip| {
                    (
                        PathBuf::from(&s.demux.info.path),
                        s.last_key_us.max(0),
                        skip,
                    )
                })
            })
        });
        if let Some((path, target, skip)) = recovery {
            log::warn!(
                "视频解码失败（{msg}），跳过 {skip:?} 重建并从 {:.2}s 恢复",
                target as f64 / 1e6
            );
            self.open_with_skip(path, Some(skip));
            if self.session.is_some() {
                self.seek(target);
                return;
            }
        }

        let _ = self.evt_tx.send(Event::Error(msg.to_string()));
        self.shared.audio_running.store(false, Ordering::Relaxed);
        self.shared
            .state
            .store(PlayerState::Idle.as_u8(), Ordering::Relaxed);
        self.playing = false;
        self.session = None;
    }

    /// Media time in microseconds, from the audio clock or the wall clock.
    fn current_position_us(&self) -> i64 {
        if let Some(p) = self.paused_at_us {
            return p;
        }
        let speed = self.shared.speed() as f64;
        let has_audio = self
            .session
            .as_ref()
            .map(|s| s.adec.is_some())
            .unwrap_or(false);

        let pos = if has_audio {
            let played = self.shared.played.load(Ordering::Relaxed);
            let delta = played.saturating_sub(self.anchor_played) as f64;
            let secs = delta / self.cfg.output_rate as f64;
            self.clock_base_us as f64 + secs * speed * 1e6
        } else {
            let secs = self.anchor_wall.elapsed().as_secs_f64();
            self.clock_base_us as f64 + secs * speed * 1e6
        };

        let dur = self.shared.duration_us.load(Ordering::Relaxed);
        let pos = pos.max(0.0) as i64;
        if dur > 0 {
            pos.min(dur)
        } else {
            pos
        }
    }

    fn publish_position(&self) {
        if self.session.is_none() {
            return;
        }
        self.shared
            .position_us
            .store(self.current_position_us(), Ordering::Relaxed);
    }
}

impl Shared {
    fn hw_requested(&self) -> bool {
        HW_REQUESTED.load(Ordering::Relaxed)
    }
    fn set_hw_requested(&self, v: bool) {
        HW_REQUESTED.store(v, Ordering::Relaxed);
    }
}

/// Hardware-decode preference. Process-wide because a decoder reads it before
/// the `Shared` handle is available inside `try_open`.
static HW_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Set from the UI at startup / when the user toggles the switch.
pub fn set_hw_preference(enabled: bool) {
    HW_REQUESTED.store(enabled, Ordering::Relaxed);
}

/// Expose the current preference (used by the settings panel).
pub fn hw_preference() -> bool {
    HW_REQUESTED.load(Ordering::Relaxed)
}

//! Application state: the glue between the UI, the decode engine and the audio
//! device.
//!
//! Everything that is not pure drawing lives here, so the `ui` modules stay
//! declarative and hotkeys, menu items and buttons all funnel into the same
//! handful of methods.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Context, TextureHandle, TextureId};

use crate::audio::{AudioControl, AudioSink};
use crate::config::{resolve_threads, Settings};
use crate::formats;
use crate::history::History;
use crate::hotkeys::{Action, KeyCombo};
use crate::media::{
    self, set_hw_preference, spawn, Command, EngineConfig, Event, MediaInfo, PlayerHandle,
    PlayerState, Shared,
};
use crate::playlist::Playlist;
use crate::screenshot;
use crate::subtitle::{self, Track};
use crate::ui::dialog::{self, FileDialog, Mode as DialogMode};
use crate::ui::osd::Osd;
use crate::ui::settings_panel::Tab;
use crate::ui::{control_bar, menu, playlist_panel, settings_panel, video_view};
use crate::video::FilterChain;

/// One decoded frame waiting for its turn on screen.
struct Pending {
    pts_us: i64,
    width: usize,
    height: usize,
    data: Vec<u8>,
}

pub struct OnyxApp {
    // ---- persisted
    pub settings: Settings,
    pub playlist: Playlist,
    pub history: History,

    // ---- playback
    player: Option<PlayerHandle>,
    shared: Arc<Shared>,
    /// Kept alive for as long as the app runs: dropping it stops the stream.
    _audio_sink: Option<AudioSink>,
    audio_control: Option<AudioControl>,
    /// Human readable audio status shown in the menus.
    pub audio_note: String,

    pub info: Option<MediaInfo>,
    pub hw_active: bool,
    pub hw_label: String,

    // ---- picture
    texture: Option<TextureHandle>,
    /// RGBA copy of what is currently displayed (screenshot source).
    frame_buf: Vec<u8>,
    frame_dims: (usize, usize),
    queue: VecDeque<Pending>,
    filters: FilterChain,
    pub dropped_frames: u64,

    // ---- subtitles
    pub tracks: Vec<Track>,
    pub sub_index: Option<usize>,

    // ---- transient UI state
    pub osd: Osd,
    pub dialog: FileDialog,
    pub show_settings: bool,
    pub show_hotkeys: bool,
    pub show_about: bool,
    pub settings_tab: Tab,
    pub capture_hotkey: Option<Action>,
    /// Seek position (0..1) while the user drags the progress bar.
    pub dragging: Option<f32>,
    pub fullscreen: bool,
    error: Option<String>,

    // ---- bookkeeping
    pending_resume: Option<f64>,
    last_autosave: Instant,
    /// Cloned so helpers without a `&Context` parameter can still raise an OSD.
    last_ctx: Option<Context>,
    /// File passed on the command line; opened on the first frame.
    startup_file: Option<PathBuf>,
    /// Paths handed over by later launches (single-window mode).
    file_rx: Option<Receiver<PathBuf>>,
}

impl OnyxApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        crate::ui::install(&cc.egui_ctx);

        let mut settings = Settings::load();
        settings.sanitize();
        set_hw_preference(settings.hw_decode);

        let history = History::load();
        let playlist = Playlist::new();
        let shared = Arc::new(Shared::new());
        shared
            .volume
            .store(settings.volume.to_bits(), Ordering::Relaxed);
        shared.muted.store(settings.muted, Ordering::Relaxed);
        shared
            .speed
            .store(settings.speed.to_bits(), Ordering::Relaxed);

        // Audio first: the engine needs the sink's sample rate for its clock.
        // The clock atomics are handed over here so the callback and the engine
        // count the same frames — without this the progress bar never advances.
        let (audio_sink, audio_handle, audio_note) =
            match AudioSink::open(settings.output_sample_rate, 2000, shared.audio_clock()) {
                Ok((sink, handle)) => {
                    let note = format!(
                        "{} @ {} Hz / {} ch",
                        sink.device_name, sink.rate, sink.control.channels
                    );
                    log::info!("音频输出: {note}");
                    (Some(sink), Some(handle), note)
                }
                Err(e) => {
                    log::warn!("音频输出不可用: {e:#}（仅视频播放）");
                    (None, None, format!("不可用：{e}"))
                }
            };

        let output_rate = audio_handle.as_ref().map(|h| h.rate()).unwrap_or(48_000);
        let cfg = EngineConfig {
            audio: audio_handle,
            output_rate,
            decoder_threads: resolve_threads(settings.decoder_threads),
        };
        let player = spawn(cfg, shared.clone());

        let mut app = Self {
            info: None,
            hw_active: false,
            hw_label: if settings.hw_decode {
                "硬件解码（待打开文件）".to_string()
            } else {
                "软件解码".to_string()
            },
            audio_control: audio_sink.as_ref().map(|s| s.control.clone()),
            audio_note,
            _audio_sink: audio_sink,
            player: Some(player),
            shared,
            texture: None,
            frame_buf: Vec::new(),
            frame_dims: (0, 0),
            queue: VecDeque::new(),
            filters: FilterChain::new(),
            dropped_frames: 0,
            tracks: Vec::new(),
            sub_index: None,
            osd: Osd::new(),
            dialog: FileDialog::new(),
            show_settings: false,
            show_hotkeys: false,
            show_about: false,
            settings_tab: Tab::default(),
            capture_hotkey: None,
            dragging: None,
            fullscreen: false,
            error: None,
            pending_resume: None,
            last_autosave: Instant::now(),
            last_ctx: None,
            startup_file: None,
            file_rx: None,
            playlist,
            history,
            settings,
        };
        app.apply_eq();
        app.apply_mute();
        app
    }

    // ---------------------------------------------------------------- queries

    /// Remember a file to open as soon as the UI runs its first frame.
    pub fn queue_startup_file(&mut self, path: PathBuf) {
        self.startup_file = Some(path);
    }

    /// Receive files opened by later launches instead of letting them spawn a
    /// second window.
    pub fn set_file_receiver(&mut self, rx: Receiver<PathBuf>) {
        self.file_rx = Some(rx);
    }

    pub fn position_secs(&self) -> f64 {
        self.shared.position_secs()
    }

    pub fn duration_secs(&self) -> f64 {
        let d = self.shared.duration_secs();
        if d > 0.0 {
            d
        } else {
            self.info.as_ref().map(|i| i.duration_secs).unwrap_or(0.0)
        }
    }

    pub fn buffered_secs(&self) -> f64 {
        self.shared.buffer_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    pub fn is_playing(&self) -> bool {
        self.shared.state() == PlayerState::Playing
    }

    pub fn has_media(&self) -> bool {
        self.info.is_some()
    }

    pub fn video_texture(&self) -> Option<(TextureId, usize, usize)> {
        self.texture
            .as_ref()
            .map(|t| (t.id(), self.frame_dims.0, self.frame_dims.1))
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.sub_index.and_then(|i| self.tracks.get(i))
    }

    pub fn title_text(&self) -> String {
        if let Some(info) = &self.info {
            if !info.title.is_empty() {
                return info.title.clone();
            }
            if let Some(name) = Path::new(&info.path).file_name() {
                return name.to_string_lossy().to_string();
            }
        }
        "未打开文件".to_string()
    }

    pub fn info_summary(&self) -> String {
        match &self.info {
            Some(i) => {
                let mut parts = Vec::new();
                if i.has_video {
                    parts.push(format!("{}×{} {}", i.width, i.height, i.video_codec));
                    if i.fps > 0.5 {
                        parts.push(format!("{:.0} fps", i.fps));
                    }
                }
                if i.has_audio {
                    parts.push(format!(
                        "{} {}ch {}Hz",
                        i.audio_codec, i.audio_channels, i.audio_rate
                    ));
                }
                if parts.is_empty() {
                    "无流信息".to_string()
                } else {
                    parts.join(" · ")
                }
            }
            None => String::new(),
        }
    }

    // --------------------------------------------------------------- commands

    pub fn toast(&mut self, ctx: &Context, msg: impl Into<String>) {
        self.osd.show(ctx, msg);
    }

    pub fn toggle_play(&mut self) {
        if !self.has_media() {
            // Nothing loaded: the button doubles as "open".
            self.pick_file();
            return;
        }
        if let Some(p) = &self.player {
            p.send(Command::TogglePause);
        }
        // Feedback is derived from the state before the engine flips it.
        let (icon, label) = if self.is_playing() {
            ('\u{23F8}', "暂停")
        } else {
            ('\u{25B6}', "播放")
        };
        if let Some(ctx) = self.last_ctx.clone() {
            self.osd.show_with_icon(&ctx, icon, label);
        }
    }

    pub fn stop(&mut self) {
        if let Some(p) = &self.player {
            p.send(Command::Stop);
        }
        self.queue.clear();
        self.texture = None;
        self.frame_buf.clear();
        self.frame_dims = (0, 0);
        if let Some(ctx) = self.last_ctx.clone() {
            self.osd.show_with_icon(&ctx, '\u{23F9}', "停止");
        }
    }

    pub fn seek_to(&mut self, secs: f64) {
        let dur = self.duration_secs();
        let target = if dur > 0.0 {
            secs.clamp(0.0, dur)
        } else {
            secs.max(0.0)
        };
        if let Some(p) = &self.player {
            p.send(Command::Seek((target * 1e6) as i64));
        }
        self.shared
            .position_us
            .store((target * 1e6) as i64, Ordering::Relaxed);
        // Frames decoded before the seek are no longer relevant.
        self.queue.clear();
    }

    pub fn seek_rel(&mut self, delta: f64) {
        let target = (self.position_secs() + delta).max(0.0);
        self.seek_to(target);
    }

    pub fn set_volume(&mut self, v: f32) {
        let v = v.clamp(0.0, 1.0);
        self.settings.volume = v;
        self.shared.volume.store(v.to_bits(), Ordering::Relaxed);
        if let Some(c) = &self.audio_control {
            c.set_volume(v);
        }
    }

    pub fn nudge_volume(&mut self, delta: f32) {
        let v = (self.settings.volume + delta).clamp(0.0, 1.0);
        self.set_volume(v);
        let ctx = self.last_ctx.clone();
        if let Some(ctx) = ctx {
            self.osd.show(&ctx, format!("音量 {:.0}%", v * 100.0));
        }
    }

    pub fn toggle_mute(&mut self) {
        self.settings.muted = !self.settings.muted;
        self.apply_mute();
    }

    pub fn apply_mute(&mut self) {
        let m = self.settings.muted;
        self.shared.muted.store(m, Ordering::Relaxed);
        if let Some(c) = &self.audio_control {
            c.set_mute(m);
        }
        if let Some(ctx) = self.last_ctx.clone() {
            if m {
                self.osd.show_with_icon(&ctx, '\u{1F507}', "静音");
            } else {
                let pct = self.settings.volume * 100.0;
                self.osd
                    .show_with_icon(&ctx, '\u{1F50A}', format!("音量 {pct:.0}%"));
            }
        }
    }

    pub fn set_speed(&mut self, s: f32) {
        let s = s.clamp(0.25, 4.0);
        self.settings.speed = s;
        self.shared.speed.store(s.to_bits(), Ordering::Relaxed);
        if let Some(p) = &self.player {
            p.send(Command::SetSpeed(s));
        }
    }

    pub fn nudge_speed(&mut self, dir: f32) {
        // 0.25 steps, snapped to the preset grid the combo box offers.
        let presets = [0.25f32, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];
        let cur = self.settings.speed;
        let idx = presets
            .iter()
            .position(|p| (p - cur).abs() < 0.01)
            .unwrap_or(3);
        let next = if dir > 0.0 {
            (idx + 1).min(presets.len() - 1)
        } else {
            idx.saturating_sub(1)
        };
        self.set_speed(presets[next]);
        if let Some(ctx) = self.last_ctx.clone() {
            self.osd
                .show_with_icon(&ctx, '\u{23E9}', format!("倍速 {:.2}x", presets[next]));
        }
    }

    pub fn apply_eq(&mut self) {
        if let Some(c) = &self.audio_control {
            c.set_eq(self.settings.eq_enabled, self.settings.eq_gains);
        }
    }

    pub fn apply_subtitle_visibility(&mut self) {
        if self.settings.subtitle_visible && self.sub_index.is_none() && !self.tracks.is_empty() {
            self.sub_index = Some(0);
        }
    }

    pub fn set_hw(&mut self, on: bool) {
        self.settings.hw_decode = on;
        set_hw_preference(on);
        self.hw_label = if on {
            "硬件解码（切换中）".to_string()
        } else {
            "软件解码".to_string()
        };
        if let Some(p) = &self.player {
            p.send(Command::SetHwDecode(on));
        }
        if let Some(ctx) = self.last_ctx.clone() {
            let label = if on {
                "硬件解码：开"
            } else {
                "硬件解码：关"
            };
            self.osd.show_with_icon(&ctx, '\u{2699}', label);
        }
    }

    pub fn set_always_on_top(&mut self, on: bool, ctx: &Context) {
        self.settings.always_on_top = on;
        let level = if on {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
    }

    pub fn toggle_fullscreen(&mut self, ctx: &Context) {
        self.fullscreen = !self.fullscreen;
        self.settings.fullscreen = self.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
    }

    pub fn cycle_zoom(&mut self) {
        self.settings.zoom = self.settings.zoom.next();
        let label = self.settings.zoom.label();
        if let Some(ctx) = self.last_ctx.clone() {
            self.osd.show(&ctx, format!("缩放：{label}"));
        }
    }

    pub fn screenshot(&mut self, ctx: &Context) {
        if self.frame_buf.is_empty() || self.frame_dims.0 == 0 || self.frame_dims.1 == 0 {
            self.toast(ctx, "当前没有画面可截取");
            return;
        }
        let (w, h) = self.frame_dims;
        match screenshot::save_png(
            &self.frame_buf,
            w,
            h,
            self.settings.screenshot_dir.as_deref(),
        ) {
            Ok(path) => self.toast(ctx, format!("截图已保存：{}", path.display())),
            Err(e) => self.toast(ctx, format!("截图失败：{e:#}")),
        }
    }

    /// Sample-rate changes need a new stream, which the engine owns a handle to;
    /// recreating both mid-playback would break the clock, so we defer it.
    pub fn restart_audio(&mut self) {
        if let Some(ctx) = self.last_ctx.clone() {
            self.osd.show(&ctx, "输出采样率将在下次启动时生效");
        }
    }

    // ---- subtitles ---------------------------------------------------

    pub fn select_subtitle(&mut self, index: Option<usize>) {
        self.sub_index = index.filter(|i| *i < self.tracks.len());
        self.settings.subtitle_visible = self.sub_index.is_some();
    }

    pub fn cycle_subtitle(&mut self) {
        if self.tracks.is_empty() {
            self.pick_subtitle();
            return;
        }
        let next = match self.sub_index {
            Some(i) => (i + 1) % (self.tracks.len() + 1),
            None => 0,
        };
        if next == self.tracks.len() {
            // Wraps to "off".
            self.sub_index = None;
            self.settings.subtitle_visible = false;
            if let Some(ctx) = self.last_ctx.clone() {
                self.osd.show(&ctx, "字幕：关闭");
            }
        } else {
            self.sub_index = Some(next);
            self.settings.subtitle_visible = true;
            let name = self.tracks[next].display_name();
            if let Some(ctx) = self.last_ctx.clone() {
                self.osd.show(&ctx, format!("字幕：{name}"));
            }
        }
    }

    pub fn clear_subtitles(&mut self) {
        self.tracks.clear();
        self.sub_index = None;
    }

    pub fn nudge_subtitle_delay(&mut self, delta_ms: i32) {
        self.settings.subtitle_delay_ms =
            (self.settings.subtitle_delay_ms + delta_ms).clamp(-60_000, 60_000);
        let v = self.settings.subtitle_delay_ms;
        if let Some(ctx) = self.last_ctx.clone() {
            self.osd
                .show(&ctx, format!("字幕延迟 {:+.1}s", v as f32 / 1000.0));
        }
    }

    pub fn add_subtitle_file(&mut self, path: PathBuf, ctx: &Context) {
        match Track::load(&path) {
            Ok(track) => {
                let name = track.display_name();
                self.tracks.push(track);
                self.sub_index = Some(self.tracks.len() - 1);
                self.settings.subtitle_visible = true;
                self.toast(ctx, format!("已加载字幕：{name}"));
            }
            Err(e) => self.toast(ctx, format!("字幕加载失败：{e}")),
        }
    }

    // ---- file pickers ------------------------------------------------

    pub fn pick_file(&mut self) {
        self.dialog.start(
            DialogMode::OpenMedia,
            self.playlist.current_path().as_deref(),
        );
    }

    pub fn pick_files(&mut self) {
        self.dialog.start(
            DialogMode::AddFiles,
            self.playlist.current_path().as_deref(),
        );
    }

    pub fn pick_folder(&mut self) {
        self.dialog.start(
            DialogMode::AddFolder,
            self.playlist.current_path().as_deref(),
        );
    }

    pub fn pick_playlist(&mut self) {
        self.dialog.start(
            DialogMode::OpenMedia,
            self.playlist.current_path().as_deref(),
        );
    }

    pub fn pick_subtitle(&mut self) {
        self.dialog.start(
            DialogMode::OpenSubtitle,
            self.playlist.current_path().as_deref(),
        );
    }

    pub fn save_playlist_dialog(&mut self) {
        self.dialog.start(
            DialogMode::SavePlaylist,
            self.playlist.current_path().as_deref(),
        );
    }

    // ---- opening media ------------------------------------------------

    pub fn open_path(&mut self, path: PathBuf, ctx: &Context) {
        if formats::is_playlist(&path) {
            match self.playlist.load_m3u(&path) {
                Ok(n) => {
                    self.toast(ctx, format!("已导入播放列表，共 {n} 项"));
                    if self.playlist.current.is_none() && !self.playlist.is_empty() {
                        self.play_index(0, ctx);
                    }
                }
                Err(e) => self.toast(ctx, format!("导入失败：{e:#}")),
            }
            return;
        }
        if formats::is_subtitle(&path) {
            self.add_subtitle_file(path, ctx);
            return;
        }
        if !formats::is_media(&path) {
            self.toast(ctx, format!("不支持的文件类型：{}", path.display()));
            return;
        }

        // Insert into the playlist (if new) and select it, so "next" works.
        let idx = match self.playlist.items.iter().position(|i| i.path == path) {
            Some(i) => i,
            None => {
                self.playlist.add_files(vec![path.clone()]);
                self.playlist.items.len().saturating_sub(1)
            }
        };
        self.playlist.current = Some(idx);
        self.start_item(path, ctx);
    }

    /// Load `path` into the engine (subtitle discovery, resume point, etc.).
    fn start_item(&mut self, path: PathBuf, ctx: &Context) {
        log::info!("打开: {}", path.display());
        // A message about the previous file would be misleading now.
        self.osd.clear();
        self.queue.clear();
        self.frame_buf.clear();
        self.frame_dims = (0, 0);
        self.texture = None;
        self.tracks.clear();
        self.sub_index = None;

        if self.settings.auto_load_subtitles {
            let found = subtitle::discover(&path, self.settings.scan_folder_subtitles);
            for p in found.into_iter().take(6) {
                match Track::load(&p) {
                    Ok(t) => self.tracks.push(t),
                    Err(e) => log::warn!("跳过字幕 {}: {e}", p.display()),
                }
            }
            self.sub_index = if self.tracks.is_empty() {
                None
            } else {
                Some(0)
            };
            if !self.tracks.is_empty() {
                let n = self.tracks.len();
                self.toast(ctx, format!("自动加载 {n} 个字幕轨道"));
            }
        }

        self.pending_resume = if self.settings.resume_on_open {
            self.history.position_for(&path)
        } else {
            None
        };
        if let Some(dir) = path.parent() {
            self.settings.note_recent_dir(dir);
        }
        if let Some(p) = &self.player {
            p.send(Command::Open(path));
        }
    }

    pub fn play_index(&mut self, idx: usize, ctx: &Context) {
        if let Some(path) = self.playlist.select(idx) {
            self.start_item(path, ctx);
        }
    }

    pub fn next_track(&mut self) {
        if let Some(path) = self.playlist.step(1) {
            let ctx = self.last_ctx.clone();
            if let Some(ctx) = ctx {
                self.start_item(path, &ctx);
            }
        }
    }

    pub fn prev_track(&mut self) {
        if let Some(path) = self.playlist.step(-1) {
            let ctx = self.last_ctx.clone();
            if let Some(ctx) = ctx {
                self.start_item(path, &ctx);
            }
        }
    }

    pub fn request_quit(&mut self, ctx: &Context) {
        self.save_state();
        if let Some(mut p) = self.player.take() {
            p.shutdown();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    // ------------------------------------------------------------- actions

    pub fn perform(&mut self, action: Action, ctx: &Context) {
        match action {
            Action::PlayPause => self.toggle_play(),
            Action::Stop => self.stop(),
            Action::SeekBack5 => self.seek_rel(-5.0),
            Action::SeekForward5 => self.seek_rel(5.0),
            Action::SeekBack30 => self.seek_rel(-30.0),
            Action::SeekForward30 => self.seek_rel(30.0),
            Action::VolumeUp => self.nudge_volume(0.05),
            Action::VolumeDown => self.nudge_volume(-0.05),
            Action::Mute => self.toggle_mute(),
            Action::Fullscreen => self.toggle_fullscreen(ctx),
            Action::OpenFile => self.pick_file(),
            Action::TogglePlaylist => {
                self.settings.show_playlist = !self.settings.show_playlist;
            }
            Action::Screenshot => self.screenshot(ctx),
            Action::SpeedUp => self.nudge_speed(1.0),
            Action::SpeedDown => self.nudge_speed(-1.0),
            Action::SpeedReset => self.set_speed(1.0),
            Action::NextTrack => self.next_track(),
            Action::PrevTrack => self.prev_track(),
            Action::SubtitleNext => self.cycle_subtitle(),
            Action::SubtitleToggle => {
                self.settings.subtitle_visible = !self.settings.subtitle_visible;
                self.apply_subtitle_visibility();
                let on = self.settings.subtitle_visible;
                self.osd.show(
                    ctx,
                    if on {
                        "字幕：显示"
                    } else {
                        "字幕：隐藏"
                    },
                );
            }
            Action::SubtitleDelayUp => self.nudge_subtitle_delay(500),
            Action::SubtitleDelayDown => self.nudge_subtitle_delay(-500),
            Action::ZoomCycle => self.cycle_zoom(),
            Action::FrameStep => self.frame_step(ctx),
            Action::ToggleFilters => {
                if self.settings.filters.is_identity() {
                    self.settings.filters.brightness = 1.1;
                    self.osd.show(ctx, "滤镜：开");
                } else {
                    self.settings.filters.reset();
                    self.osd.show(ctx, "滤镜：关");
                }
            }
            Action::Quit => self.request_quit(ctx),
        }
    }

    /// Pause (if needed) and advance exactly one frame.
    fn frame_step(&mut self, ctx: &Context) {
        let fps = self
            .info
            .as_ref()
            .map(|i| i.fps)
            .filter(|f| *f > 1.0)
            .unwrap_or(25.0);
        if self.is_playing() {
            self.toggle_play();
        }
        let step = 1.0 / fps;
        let target = self.position_secs() + step;
        self.seek_to(target);
        self.osd
            .show(ctx, format!("逐帧 {}", crate::ui::format_time(target)));
    }

    // --------------------------------------------------------------- ticking

    fn tick(&mut self, ctx: &Context) {
        self.last_ctx = Some(ctx.clone());
        self.handle_keys(ctx);
        self.poll_events(ctx);
        self.pump_frames();
        self.present(ctx);
        self.handle_dropped_files(ctx);
        self.handle_dialog(ctx);
        self.autosave();
    }

    fn poll_events(&mut self, ctx: &Context) {
        let mut events = Vec::new();
        if let Some(p) = self.player.as_ref() {
            while let Ok(e) = p.events.try_recv() {
                events.push(e);
            }
        }
        for event in events {
            match event {
                Event::Opened(info) => self.on_opened(info, ctx),
                Event::Ended => self.on_ended(ctx),
                Event::Error(msg) => {
                    log::warn!("播放错误: {msg}");
                    self.error = Some(msg.clone());
                    self.toast(ctx, msg);
                }
                Event::HwStatus(on, label) => {
                    self.hw_active = on;
                    self.hw_label = label;
                }
                Event::FrameDropped => self.dropped_frames += 1,
            }
        }
    }

    fn on_opened(&mut self, info: MediaInfo, ctx: &Context) {
        let path = PathBuf::from(&info.path);
        self.playlist.set_duration(&path, info.duration_secs);
        self.history.record(&path, 0.0, info.duration_secs);
        let title = if info.title.is_empty() {
            path.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Onyx".into())
        } else {
            info.title.clone()
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{title} — Onyx")));

        if let Some(pos) = self.pending_resume.take() {
            if pos > 1.0 && (info.duration_secs <= 0.0 || pos < info.duration_secs - 1.0) {
                self.seek_to(pos);
                self.toast(ctx, format!("从 {} 继续播放", crate::ui::format_time(pos)));
            }
        }
        self.info = Some(info);
    }

    fn on_ended(&mut self, ctx: &Context) {
        // A finished file has no resume point.
        if let Some(info) = self.info.as_ref() {
            self.history.clear_position(Path::new(&info.path));
        }
        if self.settings.auto_play_next {
            if let Some(next) = self.playlist.next_after_end(self.settings.loop_mode) {
                self.start_item(next, ctx);
                return;
            }
        }
        self.toast(ctx, "播放结束");
    }

    fn pump_frames(&mut self) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        while let Some(f) = player.try_frame() {
            self.queue.push_back(Pending {
                pts_us: f.pts_us,
                width: f.width,
                height: f.height,
                data: f.data,
            });
        }
        // Never hold more than ~6 frames: the engine already bounds its side,
        // this protects against a stalled UI thread.
        while self.queue.len() > 6 {
            if let Some(old) = self.queue.pop_front() {
                player.pool.release(old.data);
            }
        }
    }

    /// Show the newest frame whose timestamp is at or before the clock.
    fn present(&mut self, ctx: &Context) {
        let pos = self.shared.position_us.load(Ordering::Relaxed);
        let tolerance = 20_000; // half a frame at 25 fps
        let mut newest: Option<Pending> = None;
        while let Some(front) = self.queue.front() {
            if front.pts_us > pos + tolerance {
                break;
            }
            let f = self.queue.pop_front().expect("front just checked");
            if let Some(old) = newest.replace(f) {
                // This frame was still queued when a newer one became due: the
                // decoder/UI could not present it in time.
                self.recycle(old.data);
                self.shared.late_frames.fetch_add(1, Ordering::Relaxed);
            }
        }
        if let Some(f) = newest {
            self.upload(ctx, f);
        }
    }

    fn upload(&mut self, ctx: &Context, mut f: Pending) {
        let (w, h) = (f.width, f.height);
        let needed = w * h * 4;
        if w == 0 || h == 0 || f.data.len() < needed {
            self.recycle(f.data);
            return;
        }
        self.filters
            .apply(&self.settings.filters, &mut f.data, w, h);
        self.frame_buf.clear();
        self.frame_buf.extend_from_slice(&f.data[..needed]);
        self.frame_dims = (w, h);

        let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &f.data[..needed]);
        match &mut self.texture {
            Some(tex) => tex.set(image, egui::TextureOptions::LINEAR),
            None => {
                self.texture =
                    Some(ctx.load_texture("onyx-video", image, egui::TextureOptions::LINEAR));
            }
        }
        self.recycle(f.data);
    }

    fn recycle(&self, buf: Vec<u8>) {
        if let Some(p) = self.player.as_ref() {
            p.pool.release(buf);
        }
    }

    fn handle_dropped_files(&mut self, ctx: &Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty() {
            return;
        }
        let mut play_first: Option<PathBuf> = None;
        let mut added = 0usize;
        for f in dropped {
            // egui 0.37 hands dropped files over as a trait object; `path()`
            // is always absolute on native platforms.
            let path = f.path().to_path_buf();
            if formats::is_subtitle(&path) {
                self.add_subtitle_file(path, ctx);
            } else if formats::is_playlist(&path) {
                if let Ok(n) = self.playlist.load_m3u(&path) {
                    added += n;
                }
            } else if formats::is_media(&path) {
                if play_first.is_none() {
                    play_first = Some(path.clone());
                }
                if self.playlist.add_files(vec![path]) > 0 {
                    added += 1;
                }
            }
        }
        if let Some(path) = play_first {
            if !self.is_playing() {
                self.open_path(path, ctx);
            } else if added > 0 {
                self.toast(ctx, format!("已添加 {added} 项到播放列表"));
            }
        } else if added > 0 {
            self.toast(ctx, format!("已添加 {added} 项到播放列表"));
        }
    }

    fn handle_dialog(&mut self, ctx: &Context) {
        let Some(outcome) = self.dialog.show(ctx) else {
            return;
        };
        match outcome {
            dialog::Outcome::Open(path) => self.open_path(path, ctx),
            dialog::Outcome::Add(paths) => {
                let n = self.playlist.add_files(paths);
                self.toast(ctx, format!("已添加 {n} 个文件"));
                if !self.is_playing() && self.playlist.current.is_none() {
                    self.play_index(0, ctx);
                }
            }
            dialog::Outcome::Folder(dir) => {
                let n = self.playlist.add_folder(&dir);
                self.toast(ctx, format!("从文件夹添加 {n} 个文件"));
            }
            dialog::Outcome::Save(path) => match self.playlist.save_m3u(&path) {
                Ok(()) => self.toast(ctx, format!("已保存：{}", path.display())),
                Err(e) => self.toast(ctx, format!("保存失败：{e:#}")),
            },
        }
    }

    fn handle_keys(&mut self, ctx: &Context) {
        // 1. A pending rebind swallows the next key press.
        if let Some(action) = self.capture_hotkey {
            let pressed = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some((*key, *modifiers)),
                    _ => None,
                })
            });
            if let Some((key, mods)) = pressed {
                if key == egui::Key::Escape {
                    self.capture_hotkey = None;
                    self.toast(ctx, "已取消");
                    return;
                }
                if crate::hotkeys::key_name(key) != "Unknown" {
                    let combo = KeyCombo::with_mods(key, mods.ctrl, mods.alt, mods.shift);
                    self.settings.hotkeys.set(action, combo);
                    self.capture_hotkey = None;
                    self.toast(ctx, format!("{} → {}", action.label(), combo.display()));
                }
            }
            return;
        }

        // 2. Text fields (the file dialog's name box) keep their keys.
        if ctx.text_edit_focused() {
            return;
        }

        // 3. Escape leaves fullscreen even though it is not a bindable action.
        if self.fullscreen && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.toggle_fullscreen(ctx);
            return;
        }

        let fired = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if crate::hotkeys::key_name(*key) == "Unknown" {
                        None
                    } else {
                        self.settings.hotkeys.resolve(*key, modifiers)
                    }
                }
                _ => None,
            })
        });
        if let Some(action) = fired {
            self.perform(action, ctx);
        }
    }

    fn autosave(&mut self) {
        if self.last_autosave.elapsed() < Duration::from_secs(10) {
            return;
        }
        self.last_autosave = Instant::now();
        self.save_state();
    }

    pub fn save_state(&mut self) {
        if let Some(info) = self.info.as_ref() {
            let pos = self.position_secs();
            self.history
                .touch(Path::new(&info.path), pos, info.duration_secs);
        }
        self.settings.save();
        self.history.save();
    }

    fn draw_error(&mut self, ctx: &Context) {
        let Some(msg) = self.error.clone() else {
            return;
        };
        let mut open = true;
        egui::Window::new("播放错误")
            .id(egui::Id::unique("onyx_error"))
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .default_width(420.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(msg);
            });
        if !open {
            self.error = None;
        }
    }

    fn draw_about(&mut self, ctx: &Context) {
        if !self.show_about {
            return;
        }
        let mut open = true;
        egui::Window::new("关于 Onyx")
            .id(egui::Id::unique("onyx_about"))
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(format!("Onyx 播放器 {}", env!("CARGO_PKG_VERSION")))
                        .strong(),
                );
                ui.label(format!("FFmpeg {}", media::ffmpeg_version_string()));
                ui.label("Rust + egui（OpenGL）· 本地播放器");
                ui.separator();
                ui.label("许可：MIT OR Apache-2.0");
                ui.label(
                    egui::RichText::new(
                        "图标全部由 src/ui/icons.rs 以几何图形绘制，无第三方素材；\
                         中文字体使用系统 Noto Sans CJK（SIL OFL 1.1）。",
                    )
                    .small(),
                );
            });
        if !open {
            self.show_about = false;
        }
    }
}

impl eframe::App for OnyxApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.tick(&ctx);

        if let Some(path) = self.startup_file.take() {
            self.open_path(path, &ctx);
        }

        // Files handed over by a second launch play in this window.
        let mut incoming = Vec::new();
        if let Some(rx) = &self.file_rx {
            while let Ok(path) = rx.try_recv() {
                incoming.push(path);
            }
        }
        for path in incoming {
            self.open_path(path, &ctx);
            // The launch usually came from a file manager covering this window.
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        // Playback drives the repaint rate: 60 Hz while playing, idle otherwise.
        if self.is_playing() {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        let margin = egui::Margin::symmetric(6, 2);
        egui::Panel::top("onyx_menu")
            .frame(egui::Frame::NONE.inner_margin(margin))
            .show(ui, |ui| menu::show(self, ui));

        if !self.fullscreen {
            egui::Panel::bottom("onyx_controls")
                .frame(egui::Frame::NONE.inner_margin(margin))
                .show(ui, |ui| control_bar::show(self, ui));

            // Slim handle at the very right edge. Added before the playlist
            // panel so it is the outermost (rightmost) one, and it stays even
            // while the playlist is collapsed.
            egui::Panel::right("onyx_playlist_toggle")
                .resizable(false)
                .exact_size(32.0)
                .show_separator_line(false)
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(2, 2)))
                .show(ui, |ui| playlist_panel::toggle_handle(self, ui));

            if self.settings.show_playlist {
                egui::Panel::right("onyx_playlist")
                    .resizable(true)
                    .default_size(300.0)
                    .min_size(210.0)
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 4)))
                    .show(ui, |ui| playlist_panel::show(self, ui));
            }
        }

        egui::CentralPanel::no_frame().show(ui, |ui| video_view::show(self, ui));

        self.osd.draw(&ctx, ctx.content_rect());
        settings_panel::show(self, &ctx);
        menu::hotkey_window(self, &ctx);
        self.draw_about(&ctx);
        self.draw_error(&ctx);

        // Cursor: hide it over the video when idle in fullscreen.
        if self.fullscreen && self.is_playing() {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
    }
}

impl Drop for OnyxApp {
    fn drop(&mut self) {
        // Save and stop the decode thread deterministically.
        if let Some(info) = self.info.as_ref() {
            let pos = self.position_secs();
            self.history
                .touch(Path::new(&info.path), pos, info.duration_secs);
        }
        self.settings.save();
        self.history.save();
        if let Some(mut p) = self.player.take() {
            p.shutdown();
        }
    }
}

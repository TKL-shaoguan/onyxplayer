//! Persistent user settings (JSON under `$XDG_CONFIG_HOME/onyx/config.json`).
//!
//! Everything the UI can toggle lives here so a restart reproduces the previous
//! session exactly. Unknown fields are preserved by `#[serde(default)]` so that
//! upgrading the binary never wipes a user's existing configuration.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::hotkeys::HotkeyMap;

/// How the video is fitted into the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ZoomMode {
    /// Letterbox: fit the whole frame inside the window (default).
    #[default]
    Fit,
    /// 1:1 pixels (scrollbars are not needed because we clamp/center).
    Original,
    /// Stretch to the window, ignoring aspect ratio.
    Stretch,
    /// Fill the window, cropping the overflow.
    Crop,
}

impl ZoomMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fit => "适应窗口",
            Self::Original => "原始大小",
            Self::Stretch => "拉伸",
            Self::Crop => "铺满裁剪",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Fit => Self::Original,
            Self::Original => Self::Stretch,
            Self::Stretch => Self::Crop,
            Self::Crop => Self::Fit,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LoopMode {
    /// Stop after the current item.
    Off,
    /// Repeat the current item forever.
    One,
    /// Advance through the playlist, wrapping at the end.
    #[default]
    All,
}

impl LoopMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "单个播放",
            Self::One => "单个循环",
            Self::All => "列表循环",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::One,
            Self::One => Self::All,
            Self::All => Self::Off,
        }
    }
}

/// CPU video filter chain. All neutral values (1.0 / 0.0) are treated as a
/// fast path: the pixel loop is skipped entirely.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VideoFilters {
    /// 0.0 ..= 2.0, neutral 1.0
    pub brightness: f32,
    /// 0.0 ..= 2.0, neutral 1.0
    pub contrast: f32,
    /// 0.0 ..= 2.0, neutral 1.0
    pub saturation: f32,
    /// 0.0 ..= 2.0, neutral 0.0 (extra sharpen amount)
    pub sharpen: f32,
    /// 0.0 ..= 1.0, neutral 0.0 (desaturate to gray)
    pub grayscale: f32,
    /// 1.0 ..= 1.15 gamma, neutral 1.0
    pub gamma: f32,
}

impl Default for VideoFilters {
    fn default() -> Self {
        Self {
            brightness: 1.0,
            contrast: 1.0,
            saturation: 1.0,
            sharpen: 0.0,
            grayscale: 0.0,
            gamma: 1.0,
        }
    }
}

impl VideoFilters {
    /// True when the chain would be a no-op.
    pub fn is_identity(&self) -> bool {
        (self.brightness - 1.0).abs() < f32::EPSILON
            && (self.contrast - 1.0).abs() < f32::EPSILON
            && (self.saturation - 1.0).abs() < f32::EPSILON
            && self.sharpen <= 0.0001
            && self.grayscale <= 0.0001
            && (self.gamma - 1.0).abs() < f32::EPSILON
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The 10 equalizer bands, in Hz. Chosen to cover speech and music evenly.
pub const EQ_BANDS: [f32; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // ---- playback
    pub volume: f32,
    pub muted: bool,
    pub speed: f32,
    pub loop_mode: LoopMode,
    pub auto_play_next: bool,
    /// Reopen the last position for a file seen in history.
    pub resume_on_open: bool,
    /// Video is paused when the window is minimised (matches the reference app).
    pub pause_on_minimize: bool,
    /// Open files from a second launch in the running window instead of
    /// spawning a new one. Default: true.
    pub open_in_same_window: bool,

    // ---- audio
    pub eq_enabled: bool,
    pub eq_gains: [f32; 10],

    // ---- video
    pub hw_decode: bool,
    pub filters: VideoFilters,
    pub zoom: ZoomMode,
    /// Keep the window on top of others.
    pub always_on_top: bool,
    pub fullscreen: bool,

    // ---- subtitles
    pub subtitle_visible: bool,
    pub subtitle_font_scale: f32,
    pub subtitle_delay_ms: i32,
    /// Auto-load `movie.srt` / `movie.ass` next to the opened video.
    pub auto_load_subtitles: bool,
    /// Also scan the folder for other subtitle files.
    pub scan_folder_subtitles: bool,

    // ---- misc
    pub screenshot_dir: Option<PathBuf>,
    pub remember_window: bool,
    pub window_size: [f32; 2],
    pub show_playlist: bool,
    pub hotkeys: HotkeyMap,
    pub recent_dirs: Vec<PathBuf>,
    pub audio_device: Option<String>,
    /// Target output sample rate; 0 means "follow the device".
    pub output_sample_rate: u32,
    /// Decoder threads per stream; 0 = auto (min(4, cores/2)).
    pub decoder_threads: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 0.8,
            muted: false,
            speed: 1.0,
            loop_mode: LoopMode::All,
            auto_play_next: true,
            resume_on_open: true,
            pause_on_minimize: true,
            open_in_same_window: true,
            eq_enabled: false,
            eq_gains: [0.0; 10],
            hw_decode: false,
            filters: VideoFilters::default(),
            zoom: ZoomMode::Fit,
            always_on_top: false,
            fullscreen: false,
            subtitle_visible: true,
            subtitle_font_scale: 1.0,
            subtitle_delay_ms: 0,
            auto_load_subtitles: true,
            scan_folder_subtitles: true,
            screenshot_dir: None,
            remember_window: true,
            window_size: [1100.0, 680.0],
            show_playlist: false,
            hotkeys: HotkeyMap::default(),
            recent_dirs: Vec::new(),
            audio_device: None,
            output_sample_rate: 0,
            decoder_threads: 0,
        }
    }
}

/// Decoder threads to open a stream with: 0 means "auto" (half the cores, at
/// most 4).
///
/// Shared by the player and the headless benchmark so bench numbers describe
/// the thread count playback actually uses.
pub fn resolve_threads(requested: u32) -> u32 {
    if requested > 0 {
        return requested.min(32);
    }
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    (cores / 2).clamp(1, 4) as u32
}

impl Settings {
    /// Clamp every value into a sane range; called on load so a hand-edited
    /// config file cannot produce NaN gains or a zero sample rate.
    pub fn sanitize(&mut self) {
        self.volume = self.volume.clamp(0.0, 1.5);
        if !self.speed.is_finite() {
            self.speed = 1.0;
        }
        self.speed = self.speed.clamp(0.25, 4.0);
        for g in self.eq_gains.iter_mut() {
            if !g.is_finite() {
                *g = 0.0;
            }
            *g = g.clamp(-24.0, 24.0);
        }
        if !self.subtitle_font_scale.is_finite() {
            self.subtitle_font_scale = 1.0;
        }
        self.subtitle_font_scale = self.subtitle_font_scale.clamp(0.5, 3.0);
        self.subtitle_delay_ms = self.subtitle_delay_ms.clamp(-60_000, 60_000);
        if !self.filters.brightness.is_finite() {
            self.filters = VideoFilters::default();
        }
        self.filters.brightness = self.filters.brightness.clamp(0.0, 2.0);
        self.filters.contrast = self.filters.contrast.clamp(0.0, 2.0);
        self.filters.saturation = self.filters.saturation.clamp(0.0, 2.0);
        self.filters.sharpen = self.filters.sharpen.clamp(0.0, 2.0);
        self.filters.grayscale = self.filters.grayscale.clamp(0.0, 1.0);
        self.filters.gamma = self.filters.gamma.clamp(0.5, 2.0);
        if !self.window_size[0].is_finite() || self.window_size[0] < 320.0 {
            self.window_size[0] = 1100.0;
        }
        if !self.window_size[1].is_finite() || self.window_size[1] < 240.0 {
            self.window_size[1] = 680.0;
        }
        if self.recent_dirs.len() > 12 {
            self.recent_dirs.truncate(12);
        }
        if self.decoder_threads > 32 {
            self.decoder_threads = 32;
        }
    }
}

/// Root directory for all onyx state: `$XDG_CONFIG_HOME/onyx`.
pub fn config_dir() -> PathBuf {
    if let Ok(x) = std::env::var("XDG_CONFIG_HOME") {
        if !x.is_empty() {
            return PathBuf::from(x).join("onyx");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".config").join("onyx")
}

/// `$XDG_DATA_HOME/onyx` — used for the history database.
pub fn data_dir() -> PathBuf {
    if let Ok(x) = std::env::var("XDG_DATA_HOME") {
        if !x.is_empty() {
            return PathBuf::from(x).join("onyx");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("onyx")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

/// Atomically write `contents` to `path` (temp file + rename) so a crash cannot
/// truncate the user's settings.
pub fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, contents).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("rename into {}", path.display()))?;
    Ok(())
}

impl Settings {
    pub fn load() -> Self {
        let path = config_path();
        match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(mut s) => {
                    s.sanitize();
                    log::info!("loaded settings from {}", path.display());
                    s
                }
                Err(e) => {
                    log::warn!("config parse error ({e}); using defaults");
                    let mut s = Settings::default();
                    s.sanitize();
                    s
                }
            },
            Err(_) => Settings::default(),
        }
    }

    /// Best-effort save; never panics, just logs.
    pub fn save(&self) {
        match serde_json::to_string_pretty(self) {
            Ok(text) => {
                if let Err(e) = write_atomic(&config_path(), &text) {
                    log::warn!("could not save settings: {e:#}");
                }
            }
            Err(e) => log::warn!("serialize settings: {e}"),
        }
    }

    /// Remember a directory for the "recent folders" menu.
    pub fn note_recent_dir(&mut self, dir: &Path) {
        let dir = dir.to_path_buf();
        self.recent_dirs.retain(|d| d != &dir);
        self.recent_dirs.insert(0, dir);
        self.recent_dirs.truncate(12);
    }
}

//! Configurable keyboard shortcuts.
//!
//! Bindings are stored as human-editable strings ("Space", "Ctrl+O",
//! "Shift+Right") so that `config.json` stays readable and users can hand-edit
//! it. Matching is exact on modifiers to avoid "Ctrl+O also fires O" surprises.

use std::collections::BTreeMap;

use egui::{Key, Modifiers};
use serde::{Deserialize, Serialize};

/// Every command that can be bound to a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action {
    PlayPause,
    Stop,
    SeekBack5,
    SeekForward5,
    SeekBack30,
    SeekForward30,
    VolumeUp,
    VolumeDown,
    Mute,
    Fullscreen,
    OpenFile,
    TogglePlaylist,
    Screenshot,
    SpeedUp,
    SpeedDown,
    SpeedReset,
    NextTrack,
    PrevTrack,
    SubtitleNext,
    SubtitleToggle,
    SubtitleDelayUp,
    SubtitleDelayDown,
    ZoomCycle,
    FrameStep,
    ToggleFilters,
    Quit,
}

impl Action {
    /// Stable identifier persisted in the config file.
    pub fn id(self) -> &'static str {
        match self {
            Self::PlayPause => "play_pause",
            Self::Stop => "stop",
            Self::SeekBack5 => "seek_back_5",
            Self::SeekForward5 => "seek_forward_5",
            Self::SeekBack30 => "seek_back_30",
            Self::SeekForward30 => "seek_forward_30",
            Self::VolumeUp => "volume_up",
            Self::VolumeDown => "volume_down",
            Self::Mute => "mute",
            Self::Fullscreen => "fullscreen",
            Self::OpenFile => "open_file",
            Self::TogglePlaylist => "toggle_playlist",
            Self::Screenshot => "screenshot",
            Self::SpeedUp => "speed_up",
            Self::SpeedDown => "speed_down",
            Self::SpeedReset => "speed_reset",
            Self::NextTrack => "next_track",
            Self::PrevTrack => "prev_track",
            Self::SubtitleNext => "subtitle_next",
            Self::SubtitleToggle => "subtitle_toggle",
            Self::SubtitleDelayUp => "subtitle_delay_up",
            Self::SubtitleDelayDown => "subtitle_delay_down",
            Self::ZoomCycle => "zoom_cycle",
            Self::FrameStep => "frame_step",
            Self::ToggleFilters => "toggle_filters",
            Self::Quit => "quit",
        }
    }

    /// Label shown in the shortcut editor.
    pub fn label(self) -> &'static str {
        match self {
            Self::PlayPause => "播放 / 暂停",
            Self::Stop => "停止",
            Self::SeekBack5 => "后退 5 秒",
            Self::SeekForward5 => "前进 5 秒",
            Self::SeekBack30 => "后退 30 秒",
            Self::SeekForward30 => "前进 30 秒",
            Self::VolumeUp => "音量 +",
            Self::VolumeDown => "音量 -",
            Self::Mute => "静音",
            Self::Fullscreen => "全屏切换",
            Self::OpenFile => "打开文件",
            Self::TogglePlaylist => "显示/隐藏播放列表",
            Self::Screenshot => "截图",
            Self::SpeedUp => "倍速 +",
            Self::SpeedDown => "倍速 -",
            Self::SpeedReset => "恢复 1.0 倍速",
            Self::NextTrack => "下一个",
            Self::PrevTrack => "上一个",
            Self::SubtitleNext => "切换字幕轨道",
            Self::SubtitleToggle => "显示/隐藏字幕",
            Self::SubtitleDelayUp => "字幕延后 0.5 秒",
            Self::SubtitleDelayDown => "字幕提前 0.5 秒",
            Self::ZoomCycle => "切换缩放模式",
            Self::FrameStep => "逐帧前进",
            Self::ToggleFilters => "开关视频滤镜",
            Self::Quit => "退出",
        }
    }

    /// All actions, in the order shown by the editor.
    pub fn all() -> &'static [Action] {
        &[
            Self::PlayPause,
            Self::Stop,
            Self::SeekBack5,
            Self::SeekForward5,
            Self::SeekBack30,
            Self::SeekForward30,
            Self::VolumeUp,
            Self::VolumeDown,
            Self::Mute,
            Self::Fullscreen,
            Self::OpenFile,
            Self::TogglePlaylist,
            Self::Screenshot,
            Self::SpeedUp,
            Self::SpeedDown,
            Self::SpeedReset,
            Self::NextTrack,
            Self::PrevTrack,
            Self::SubtitleNext,
            Self::SubtitleToggle,
            Self::SubtitleDelayUp,
            Self::SubtitleDelayDown,
            Self::ZoomCycle,
            Self::FrameStep,
            Self::ToggleFilters,
            Self::Quit,
        ]
    }
}

/// A single key plus its required modifier set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyCombo {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl KeyCombo {
    pub const fn new(key: Key) -> Self {
        Self {
            key,
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    pub const fn with_mods(key: Key, ctrl: bool, alt: bool, shift: bool) -> Self {
        Self {
            key,
            ctrl,
            alt,
            shift,
        }
    }

    /// Parse "Ctrl+Shift+O"; returns None for unknown key names.
    pub fn parse(s: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut key = None;
        for part in s.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" => alt = true,
                "shift" => shift = true,
                _ => key = key_from_name(part),
            }
        }
        key.map(|k| Self::with_mods(k, ctrl, alt, shift))
    }

    /// Format back into the persisted form.
    pub fn display(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.alt {
            out.push_str("Alt+");
        }
        if self.shift {
            out.push_str("Shift+");
        }
        out.push_str(key_name(self.key));
        out
    }

    /// Exact-modifier match against a live key event.
    pub fn matches(&self, key: Key, m: &Modifiers) -> bool {
        self.key == key && self.ctrl == m.ctrl && self.alt == m.alt && self.shift == m.shift
    }
}

/// Persisted map: action id -> combo string.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeyMap {
    pub bindings: BTreeMap<String, String>,
}

impl Default for HotkeyMap {
    fn default() -> Self {
        let mut bindings = BTreeMap::new();
        let defaults: &[(Action, KeyCombo)] = &[
            (Action::PlayPause, KeyCombo::new(Key::Space)),
            (Action::Stop, KeyCombo::new(Key::S)),
            (Action::SeekBack5, KeyCombo::new(Key::ArrowLeft)),
            (Action::SeekForward5, KeyCombo::new(Key::ArrowRight)),
            (
                Action::SeekBack30,
                KeyCombo::with_mods(Key::ArrowLeft, false, false, true),
            ),
            (
                Action::SeekForward30,
                KeyCombo::with_mods(Key::ArrowRight, false, false, true),
            ),
            (Action::VolumeUp, KeyCombo::new(Key::ArrowUp)),
            (Action::VolumeDown, KeyCombo::new(Key::ArrowDown)),
            (Action::Mute, KeyCombo::new(Key::M)),
            (Action::Fullscreen, KeyCombo::new(Key::F)),
            (
                Action::OpenFile,
                KeyCombo::with_mods(Key::O, true, false, false),
            ),
            (
                Action::TogglePlaylist,
                KeyCombo::with_mods(Key::L, false, false, false),
            ),
            (
                Action::Screenshot,
                KeyCombo::with_mods(Key::S, true, false, false),
            ),
            (Action::SpeedUp, KeyCombo::new(Key::CloseBracket)),
            (Action::SpeedDown, KeyCombo::new(Key::OpenBracket)),
            (Action::SpeedReset, KeyCombo::new(Key::Backspace)),
            (
                Action::NextTrack,
                KeyCombo::with_mods(Key::ArrowRight, true, false, false),
            ),
            (
                Action::PrevTrack,
                KeyCombo::with_mods(Key::ArrowLeft, true, false, false),
            ),
            (Action::SubtitleNext, KeyCombo::new(Key::V)),
            (Action::SubtitleToggle, KeyCombo::new(Key::C)),
            (
                Action::SubtitleDelayUp,
                KeyCombo::with_mods(Key::Period, false, false, false),
            ),
            (
                Action::SubtitleDelayDown,
                KeyCombo::with_mods(Key::Comma, false, false, false),
            ),
            (Action::ZoomCycle, KeyCombo::new(Key::Z)),
            (Action::FrameStep, KeyCombo::new(Key::D)),
            (Action::ToggleFilters, KeyCombo::new(Key::E)),
            (
                Action::Quit,
                KeyCombo::with_mods(Key::Q, true, false, false),
            ),
        ];
        for (a, c) in defaults {
            bindings.insert(a.id().to_string(), c.display());
        }
        Self { bindings }
    }
}

impl HotkeyMap {
    pub fn combo_for(&self, action: Action) -> Option<KeyCombo> {
        self.bindings
            .get(action.id())
            .and_then(|s| KeyCombo::parse(s))
    }

    pub fn set(&mut self, action: Action, combo: KeyCombo) {
        self.bindings
            .insert(action.id().to_string(), combo.display());
    }

    pub fn clear(&mut self, action: Action) {
        self.bindings.remove(action.id());
    }

    /// Resolve a live key event to an action, if any binding matches.
    pub fn resolve(&self, key: Key, m: &Modifiers) -> Option<Action> {
        for action in Action::all() {
            if let Some(c) = self.combo_for(*action) {
                if c.matches(key, m) {
                    return Some(*action);
                }
            }
        }
        None
    }
}

/// Map an egui key to the canonical name used in config strings.
pub fn key_name(k: Key) -> &'static str {
    match k {
        Key::Space => "Space",
        Key::Enter => "Enter",
        Key::Escape => "Esc",
        Key::Tab => "Tab",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Insert => "Insert",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::ArrowUp => "Up",
        Key::ArrowDown => "Down",
        Key::ArrowLeft => "Left",
        Key::ArrowRight => "Right",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Slash => "/",
        Key::Backslash => "\\",
        Key::Minus => "-",
        Key::Equals => "=",
        Key::Semicolon => ";",
        Key::Quote => "'",
        Key::Backtick => "`",
        Key::A => "A",
        Key::B => "B",
        Key::C => "C",
        Key::D => "D",
        Key::E => "E",
        Key::F => "F",
        Key::G => "G",
        Key::H => "H",
        Key::I => "I",
        Key::J => "J",
        Key::K => "K",
        Key::L => "L",
        Key::M => "M",
        Key::N => "N",
        Key::O => "O",
        Key::P => "P",
        Key::Q => "Q",
        Key::R => "R",
        Key::S => "S",
        Key::T => "T",
        Key::U => "U",
        Key::V => "V",
        Key::W => "W",
        Key::X => "X",
        Key::Y => "Y",
        Key::Z => "Z",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        _ => "Unknown",
    }
}

/// Inverse of [`key_name`]; None when we cannot represent the key.
pub fn key_from_name(name: &str) -> Option<Key> {
    let n = name.trim();
    // Single characters are matched case-insensitively.
    if n.len() == 1 {
        let c = n.chars().next()?.to_ascii_uppercase();
        return match c {
            'A' => Some(Key::A),
            'B' => Some(Key::B),
            'C' => Some(Key::C),
            'D' => Some(Key::D),
            'E' => Some(Key::E),
            'F' => Some(Key::F),
            'G' => Some(Key::G),
            'H' => Some(Key::H),
            'I' => Some(Key::I),
            'J' => Some(Key::J),
            'K' => Some(Key::K),
            'L' => Some(Key::L),
            'M' => Some(Key::M),
            'N' => Some(Key::N),
            'O' => Some(Key::O),
            'P' => Some(Key::P),
            'Q' => Some(Key::Q),
            'R' => Some(Key::R),
            'S' => Some(Key::S),
            'T' => Some(Key::T),
            'U' => Some(Key::U),
            'V' => Some(Key::V),
            'W' => Some(Key::W),
            'X' => Some(Key::X),
            'Y' => Some(Key::Y),
            'Z' => Some(Key::Z),
            '0' => Some(Key::Num0),
            '1' => Some(Key::Num1),
            '2' => Some(Key::Num2),
            '3' => Some(Key::Num3),
            '4' => Some(Key::Num4),
            '5' => Some(Key::Num5),
            '6' => Some(Key::Num6),
            '7' => Some(Key::Num7),
            '8' => Some(Key::Num8),
            '9' => Some(Key::Num9),
            '[' => Some(Key::OpenBracket),
            ']' => Some(Key::CloseBracket),
            ',' => Some(Key::Comma),
            '.' => Some(Key::Period),
            '/' => Some(Key::Slash),
            '\\' => Some(Key::Backslash),
            '-' => Some(Key::Minus),
            '=' => Some(Key::Equals),
            ';' => Some(Key::Semicolon),
            '\'' => Some(Key::Quote),
            '`' => Some(Key::Backtick),
            _ => None,
        };
    }
    Some(match n {
        "Space" => Key::Space,
        "Enter" => Key::Enter,
        "Esc" | "Escape" => Key::Escape,
        "Tab" => Key::Tab,
        "Backspace" => Key::Backspace,
        "Delete" | "Del" => Key::Delete,
        "Insert" | "Ins" => Key::Insert,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "Up" => Key::ArrowUp,
        "Down" => Key::ArrowDown,
        "Left" => Key::ArrowLeft,
        "Right" => Key::ArrowRight,
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        _ => return None,
    })
}

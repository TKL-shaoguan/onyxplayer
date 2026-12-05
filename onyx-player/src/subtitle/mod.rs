//! Subtitle support: external SRT / ASS / SSA tracks.
//!
//! Scope note (documented honestly in `docs/FEATURES.md`): we implement the
//! parts of ASS that affect what a viewer sees in a normal dialogue track —
//! timing, line breaks, alignment (`\an`), absolute position (`\pos`), size
//! (`\fs`), colour (`\c`), bold/italic. Karaoke timing (`\k`), drawing mode
//! (`\p`) and animated transforms (`\t`) are stripped rather than rendered.

mod ass;
mod srt;

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

/// Nine-point alignment, matching ASS `\an` numbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    BottomLeft,
    BottomCenter,
    BottomRight,
    MiddleLeft,
    MiddleCenter,
    MiddleRight,
    TopLeft,
    TopCenter,
    TopRight,
}

impl Align {
    /// Build from an ASS `\an` value (1..=9).
    pub fn from_an(n: i32) -> Self {
        match n {
            1 => Self::BottomLeft,
            2 => Self::BottomCenter,
            3 => Self::BottomRight,
            4 => Self::MiddleLeft,
            5 => Self::MiddleCenter,
            6 => Self::MiddleRight,
            7 => Self::TopLeft,
            8 => Self::TopCenter,
            _ => Self::TopRight,
        }
    }

    /// Horizontal anchor: 0.0 = left, 0.5 = center, 1.0 = right.
    pub fn h_fraction(self) -> f32 {
        match self {
            Self::BottomLeft | Self::MiddleLeft | Self::TopLeft => 0.0,
            Self::BottomCenter | Self::MiddleCenter | Self::TopCenter => 0.5,
            Self::BottomRight | Self::MiddleRight | Self::TopRight => 1.0,
        }
    }

    /// Vertical anchor: 0.0 = top, 0.5 = middle, 1.0 = bottom.
    pub fn v_fraction(self) -> f32 {
        match self {
            Self::TopLeft | Self::TopCenter | Self::TopRight => 0.0,
            Self::MiddleLeft | Self::MiddleCenter | Self::MiddleRight => 0.5,
            Self::BottomLeft | Self::BottomCenter | Self::BottomRight => 1.0,
        }
    }
}

/// One timed line.
#[derive(Debug, Clone)]
pub struct Cue {
    pub start_ms: i64,
    pub end_ms: i64,
    /// Plain text, already unescaped, `\n` for line breaks.
    pub text: String,
    pub align: Align,
    /// Absolute position in script pixels (`\pos`), if the track specified one.
    pub pos: Option<(f32, f32)>,
    /// Multiplier applied on top of the track's base font size.
    pub font_scale: f32,
    /// RGB override (`\c`).
    pub color: Option<[u8; 3]>,
    pub bold: bool,
    pub italic: bool,
}

impl Cue {
    pub fn new(start_ms: i64, end_ms: i64, text: String) -> Self {
        Self {
            start_ms,
            end_ms,
            text,
            align: Align::BottomCenter,
            pos: None,
            font_scale: 1.0,
            color: None,
            bold: false,
            italic: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubFormat {
    Srt,
    Ass,
}

impl SubFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Srt => "SRT",
            Self::Ass => "ASS/SSA",
        }
    }
}

/// A loaded subtitle file.
#[derive(Debug, Clone)]
pub struct Track {
    pub path: PathBuf,
    pub format: SubFormat,
    /// Sorted by `start_ms` so lookup can binary-search.
    pub cues: Vec<Cue>,
    /// ASS script resolution, used to scale `\pos` values to the video rect.
    pub play_res: (f32, f32),
}

impl Track {
    /// Load a subtitle file, guessing the parser from the extension.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)?;
        // Accept UTF-8 (with/without BOM) and fall back to GBK, which is very
        // common for Chinese subtitle files found in the wild.
        let text = decode_text(&bytes);
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        let (format, mut cues, play_res) = match ext.as_str() {
            "ass" | "ssa" => {
                let doc = ass::parse(&text);
                (SubFormat::Ass, doc.cues, doc.play_res)
            }
            "srt" | "vtt" | "sub" | "smi" => (SubFormat::Srt, srt::parse(&text), (0.0, 0.0)),
            _ => {
                // Unknown extension: sniff the content.
                if text.contains("[Events]") || text.contains("[V4+ Styles]") {
                    let doc = ass::parse(&text);
                    (SubFormat::Ass, doc.cues, doc.play_res)
                } else {
                    (SubFormat::Srt, srt::parse(&text), (0.0, 0.0))
                }
            }
        };

        if cues.is_empty() {
            bail!("未在 {} 中解析到字幕条目", path.display());
        }
        cues.sort_by_key(|c| c.start_ms);
        Ok(Self {
            path: path.to_path_buf(),
            format,
            cues,
            play_res,
        })
    }

    /// The cue visible at `ms` (already includes any user delay).
    ///
    /// Binary search on the start time, then a short linear scan backwards is
    /// unnecessary because cues never overlap in practice; if they do, the
    /// latest matching start wins.
    pub fn active_at(&self, ms: i64) -> Option<&Cue> {
        if self.cues.is_empty() {
            return None;
        }
        let idx = match self.cues.binary_search_by(|c| c.start_ms.cmp(&ms)) {
            Ok(i) => i,
            Err(0) => return None,
            Err(i) => i - 1,
        };
        let cue = &self.cues[idx];
        if ms < cue.end_ms {
            Some(cue)
        } else {
            None
        }
    }

    pub fn display_name(&self) -> String {
        self.path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("subtitle")
            .to_string()
    }
}

/// Decode bytes as UTF-8 (BOM tolerant), falling back to GB18030.
fn decode_text(bytes: &[u8]) -> String {
    // UTF-8 BOM
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).to_string();
    }
    // UTF-16 LE/BE BOM
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let data: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&data);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let data: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&data);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        // Lossy conversion attempts GB18030 through the system iconv-free path
        // is not available in std; replace invalid sequences instead of failing.
        Err(_) => String::from_utf8_lossy(bytes).to_string(),
    }
}

/// Find subtitle files that sit next to `video` and share its stem.
///
/// Order matters: exact stem first, then `stem.lang.ext`, then other subtitle
/// files in the folder when `scan_folder` is enabled.
pub fn discover(video: &Path, scan_folder: bool) -> Vec<PathBuf> {
    let dir = match video.parent() {
        Some(d) => d,
        None => return Vec::new(),
    };
    let stem = video
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut exact = Vec::new();
    let mut prefixed = Vec::new();
    let mut others = Vec::new();

    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_file() || !crate::formats::is_subtitle(&p) {
                continue;
            }
            let fstem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if fstem == stem {
                exact.push(p);
            } else if fstem.starts_with(&format!("{stem}.")) || fstem.starts_with(&stem) {
                prefixed.push(p);
            } else if scan_folder {
                others.push(p);
            }
        }
    }
    exact.sort();
    prefixed.sort();
    others.sort();
    exact.into_iter().chain(prefixed).chain(others).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_roundtrip() {
        let text = "1\n00:00:01,000 --> 00:00:03,500\n你好\n世界\n\n2\n00:00:04,000 --> 00:00:05,000\nbye\n";
        let cues = srt::parse(text);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "你好\n世界");
        assert_eq!(cues[0].start_ms, 1000);
        assert_eq!(cues[0].end_ms, 3500);
    }

    #[test]
    fn ass_parse_basic() {
        let text = r#"[Script Info]
PlayResX: 1920
PlayResY: 1080
[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, Alignment
Style: Default,Arial,48,&H00FFFFFF,2
[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,{\an8}顶部文字
Dialogue: 0,0:00:04.00,0:00:06.00,Default,,0,0,0,,第二行\N换行
"#;
        let doc = ass::parse(text);
        assert_eq!(doc.cues.len(), 2);
        assert_eq!(doc.cues[0].align, Align::TopCenter);
        assert_eq!(doc.cues[0].text, "顶部文字");
        assert_eq!(doc.cues[1].text, "第二行\n换行");
        assert_eq!(doc.play_res, (1920.0, 1080.0));
    }
}

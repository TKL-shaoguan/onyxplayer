//! Media container / format knowledge.
//!
//! The lists below drive the file picker filters, drag-and-drop acceptance and
//! the "is this playable?" check. They intentionally mirror what the reference
//! product (QQ影音) advertises through its file-type icons, but the actual
//! decoding capability is whatever the linked FFmpeg build supports — this
//! module only decides what we *offer* to the user.

use std::path::Path;

/// Video container extensions we advertise.
pub const VIDEO_EXTS: &[&str] = &[
    "mp4", "mkv", "avi", "flv", "mov", "wmv", "mpg", "mpeg", "m2ts", "ts", "webm", "ogv", "3gp",
    "rm", "rmvb", "vob", "m4v", "asf", "divx", "f4v", "mts", "m2v",
];

/// Audio-only extensions we advertise.
pub const AUDIO_EXTS: &[&str] = &[
    "mp3", "flac", "aac", "m4a", "wav", "wma", "ogg", "opus", "ape", "alac", "ac3", "dts", "amr",
    "mka", "wv", "tta",
];

/// Subtitle extensions (external tracks).
pub const SUBTITLE_EXTS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "idx", "sup", "smi"];

/// Playlist extensions we can read (M3U family) and write.
pub const PLAYLIST_EXTS: &[&str] = &["m3u", "m3u8", "pls"];

fn ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

/// True when the extension is one we advertise as playable (video or audio).
pub fn is_media(path: &Path) -> bool {
    is_video(path) || is_audio(path)
}

pub fn is_video(path: &Path) -> bool {
    ext_lower(path)
        .map(|e| VIDEO_EXTS.contains(&e.as_str()))
        .unwrap_or(false)
}

pub fn is_audio(path: &Path) -> bool {
    ext_lower(path)
        .map(|e| AUDIO_EXTS.contains(&e.as_str()))
        .unwrap_or(false)
}

pub fn is_subtitle(path: &Path) -> bool {
    ext_lower(path)
        .map(|e| SUBTITLE_EXTS.contains(&e.as_str()))
        .unwrap_or(false)
}

pub fn is_playlist(path: &Path) -> bool {
    ext_lower(path)
        .map(|e| PLAYLIST_EXTS.contains(&e.as_str()))
        .unwrap_or(false)
}

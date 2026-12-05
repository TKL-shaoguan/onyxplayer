//! Playlist: an ordered list of local files plus M3U import/export.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::LoopMode;
use crate::formats;

#[derive(Debug, Clone)]
pub struct PlaylistItem {
    pub path: PathBuf,
    /// Title shown in the list (file stem unless an M3U gave us one).
    pub title: String,
    /// Duration in seconds, filled in after the file has been opened once.
    pub duration: Option<f64>,
    /// Set when the file disappeared between sessions.
    pub missing: bool,
}

impl PlaylistItem {
    pub fn new(path: PathBuf) -> Self {
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("(unknown)")
            .to_string();
        let missing = !path.exists();
        Self {
            path,
            title,
            duration: None,
            missing,
        }
    }
}

#[derive(Debug, Default)]
pub struct Playlist {
    pub items: Vec<PlaylistItem>,
    /// Index of the item currently loaded, if any.
    pub current: Option<usize>,
    /// Play items in random order instead of list order.
    pub shuffle: bool,
    /// Seed-less xorshift state; avoids pulling in `rand` for one shuffle.
    rng: u64,
}

impl Playlist {
    pub fn new() -> Self {
        Self {
            rng: 0x9E37_79B9_7F4A_7C15,
            ..Default::default()
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Append files, skipping duplicates and non-media extensions.
    /// Returns how many were actually added.
    pub fn add_files<I: IntoIterator<Item = PathBuf>>(&mut self, files: I) -> usize {
        let mut added = 0;
        for path in files {
            if !formats::is_media(&path) {
                continue;
            }
            if self.items.iter().any(|i| i.path == path) {
                continue;
            }
            self.items.push(PlaylistItem::new(path));
            added += 1;
        }
        added
    }

    /// Non-recursive folder scan, sorted by name for a predictable order.
    pub fn add_folder(&mut self, dir: &Path) -> usize {
        let mut found = Vec::new();
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() && formats::is_media(&p) {
                    found.push(p);
                }
            }
        }
        found.sort_by(|a, b| natural_cmp(a, b));
        self.add_files(found)
    }

    pub fn remove(&mut self, idx: usize) {
        if idx >= self.items.len() {
            return;
        }
        self.items.remove(idx);
        self.current = match self.current {
            Some(c) if c == idx => None,
            Some(c) if c > idx => Some(c - 1),
            other => other,
        };
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.current = None;
    }

    pub fn current_item(&self) -> Option<&PlaylistItem> {
        self.current.and_then(|i| self.items.get(i))
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.current_item().map(|i| i.path.clone())
    }

    /// Select an index; returns the path so the caller can start playback.
    pub fn select(&mut self, idx: usize) -> Option<PathBuf> {
        if idx < self.items.len() {
            self.current = Some(idx);
            Some(self.items[idx].path.clone())
        } else {
            None
        }
    }

    /// Where to go after the current item ends.
    ///
    /// `None` means "stop": either the list is exhausted (loop off) or it is
    /// empty. Manual next/prev uses `step`, which always wraps.
    pub fn next_after_end(&mut self, mode: LoopMode) -> Option<PathBuf> {
        match mode {
            LoopMode::One => self.current_path(),
            LoopMode::All => self.step(1),
            LoopMode::Off => {
                let next = self.current.map(|c| c + 1).unwrap_or(0);
                if next < self.items.len() {
                    self.select(next)
                } else {
                    None
                }
            }
        }
    }

    /// Move `delta` items (usually +1/-1) with wrapping, honouring shuffle.
    pub fn step(&mut self, delta: isize) -> Option<PathBuf> {
        if self.items.is_empty() {
            return None;
        }
        let n = self.items.len();
        let target = if self.shuffle && n > 1 {
            // Random but never the same index twice in a row.
            let cur = self.current.unwrap_or(0);
            let mut pick = self.next_rand() % (n as u64 - 1);
            if pick as usize >= cur {
                pick += 1;
            }
            pick as usize
        } else {
            let cur = self.current.unwrap_or(0) as isize;
            (((cur + delta) % n as isize) + n as isize) as usize % n
        };
        self.select(target)
    }

    fn next_rand(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn move_item(&mut self, from: usize, to: usize) {
        if from >= self.items.len() || to >= self.items.len() || from == to {
            return;
        }
        let item = self.items.remove(from);
        self.items.insert(to, item);
        // Keep `current` pointing at the same logical item.
        self.current = match self.current {
            Some(c) if c == from => Some(to),
            Some(c) if from < c && to >= c => Some(c - 1),
            Some(c) if from > c && to <= c => Some(c + 1),
            other => other,
        };
    }

    /// Replace a file's known duration (called after opening it).
    pub fn set_duration(&mut self, path: &Path, secs: f64) {
        if let Some(i) = self.items.iter_mut().find(|i| i.path == path) {
            if secs > 0.0 {
                i.duration = Some(secs);
            }
        }
    }

    // ---- M3U I/O -------------------------------------------------------

    /// Parse an M3U/M3U8 file. Relative paths resolve against the playlist.
    pub fn load_m3u(&mut self, file: &Path) -> Result<usize> {
        let f = fs::File::open(file).with_context(|| format!("open {}", file.display()))?;
        let reader = BufReader::new(f);
        let base = file.parent().unwrap_or(Path::new("."));
        let mut pending_title: Option<String> = None;
        let mut pending_dur: Option<f64> = None;
        let mut added = 0;

        for line in reader.lines() {
            let line = line?;
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if let Some(rest) = t.strip_prefix("#EXTINF:") {
                // #EXTINF:123.4,Title
                let (dur, title) = match rest.split_once(',') {
                    Some((d, ti)) => (d.trim().parse::<f64>().ok(), Some(ti.to_string())),
                    None => (rest.trim().parse::<f64>().ok(), None),
                };
                pending_dur = dur.filter(|d| *d > 0.0);
                pending_title = title.filter(|s| !s.is_empty());
                continue;
            }
            if t.starts_with('#') {
                continue;
            }
            let path = PathBuf::from(t);
            let path = if path.is_relative() {
                base.join(path)
            } else {
                path
            };
            if self.items.iter().any(|i| i.path == path) {
                continue;
            }
            let mut item = PlaylistItem::new(path);
            if let Some(title) = pending_title.take() {
                item.title = title;
            }
            item.duration = pending_dur.take();
            self.items.push(item);
            added += 1;
        }
        Ok(added)
    }

    /// Write the list as UTF-8 M3U (widely supported, human readable).
    pub fn save_m3u(&self, file: &Path) -> Result<()> {
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir).ok();
        }
        let mut out = String::from("#EXTM3U\n");
        for item in &self.items {
            let dur = item.duration.unwrap_or(0.0);
            out.push_str(&format!("#EXTINF:{dur:.3},{}\n", item.title));
            out.push_str(&format!("{}\n", item.path.display()));
        }
        let mut f = fs::File::create(file)?;
        f.write_all(out.as_bytes())?;
        Ok(())
    }
}

/// Compare paths so that "ep2" sorts before "ep10" (numeric-aware).
fn natural_cmp(a: &Path, b: &Path) -> std::cmp::Ordering {
    let sa = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let sb = b.file_name().and_then(|s| s.to_str()).unwrap_or("");
    natural_cmp_str(sa, sb)
}

fn natural_cmp_str(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(ca), Some(cb)) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let na = take_number(&mut ai);
                    let nb = take_number(&mut bi);
                    match na.cmp(&nb) {
                        std::cmp::Ordering::Equal => continue,
                        other => return other,
                    }
                } else {
                    let la = ca.to_ascii_lowercase();
                    let lb = cb.to_ascii_lowercase();
                    match la.cmp(&lb) {
                        std::cmp::Ordering::Equal => {
                            ai.next();
                            bi.next();
                        }
                        other => return other,
                    }
                }
            }
        }
    }
}

fn take_number(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> u64 {
    let mut n: u64 = 0;
    while let Some(c) = it.peek().copied() {
        if let Some(d) = c.to_digit(10) {
            n = n.saturating_mul(10).saturating_add(d as u64);
            it.next();
        } else {
            break;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sorting() {
        use std::cmp::Ordering;
        assert_eq!(natural_cmp_str("ep2.mkv", "ep10.mkv"), Ordering::Less);
        assert_eq!(natural_cmp_str("Ep10.mkv", "ep9.mkv"), Ordering::Greater);
    }

    #[test]
    fn step_wraps() {
        let mut p = Playlist::new();
        p.add_files(vec![
            PathBuf::from("/tmp/a.mkv"),
            PathBuf::from("/tmp/b.mkv"),
            PathBuf::from("/tmp/c.mkv"),
        ]);
        p.select(2);
        assert_eq!(p.step(1), Some(PathBuf::from("/tmp/a.mkv")));
        assert_eq!(p.step(-1), Some(PathBuf::from("/tmp/c.mkv")));
    }
}

//! Playback history / resume points.
//!
//! Stored as JSON in `$XDG_DATA_HOME/onyx/history.json`. The file is small
//! (bounded to the most recent 500 entries) so loading it at startup costs
//! well under a millisecond.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config;

const MAX_ENTRIES: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub path: PathBuf,
    /// Last known duration, seconds.
    pub duration: f64,
    /// Last position, seconds.
    pub position: f64,
    /// Unix seconds of the last play.
    pub last_played: u64,
    pub plays: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct History {
    /// Keyed by the path string so JSON stays a flat object.
    #[serde(default)]
    entries: BTreeMap<String, HistoryEntry>,
}

impl History {
    pub fn path() -> PathBuf {
        config::data_dir().join("history.json")
    }

    pub fn load() -> Self {
        match fs::read_to_string(Self::path()) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let text = match serde_json::to_string_pretty(self) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("history serialize: {e}");
                return;
            }
        };
        if let Err(e) = config::write_atomic(&Self::path(), &text) {
            log::warn!("history save: {e:#}");
        }
    }

    /// Record (or update) the position of a file.
    pub fn record(&mut self, path: &Path, position: f64, duration: f64) {
        if duration <= 0.0 {
            return;
        }
        // Treat the last 3 seconds as "finished" so a re-open starts at 0.
        let position = if duration - position < 3.0 {
            0.0
        } else {
            position
        };
        let key = path.to_string_lossy().to_string();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let e = self.entries.entry(key).or_insert_with(|| HistoryEntry {
            path: path.to_path_buf(),
            duration,
            position,
            last_played: now,
            plays: 0,
        });
        e.duration = duration;
        e.position = position;
        e.last_played = now;
        e.plays = e.plays.saturating_add(1);
        self.trim();
    }

    /// Update the resume point without counting another play.
    ///
    /// Called by the 10-second autosave so `plays` stays a real play count.
    pub fn touch(&mut self, path: &Path, position: f64, duration: f64) {
        if duration <= 0.0 {
            return;
        }
        let position = if duration - position < 3.0 {
            0.0
        } else {
            position
        };
        let key = path.to_string_lossy().to_string();
        if let Some(e) = self.entries.get_mut(&key) {
            e.duration = duration;
            e.position = position;
        } else {
            self.record(path, position, duration);
        }
    }

    /// Drop the stored resume point but keep the "recently played" record.
    pub fn clear_position(&mut self, path: &Path) {
        if let Some(e) = self.entries.get_mut(&path.to_string_lossy().to_string()) {
            e.position = 0.0;
        }
    }

    pub fn forget(&mut self, path: &Path) {
        self.entries.remove(&path.to_string_lossy().to_string());
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Resume position for a file, if any.
    pub fn position_for(&self, path: &Path) -> Option<f64> {
        self.entries
            .get(&path.to_string_lossy().to_string())
            .map(|e| e.position)
            .filter(|p| *p > 1.0)
    }

    /// Most recent entries first.
    pub fn recent(&self, n: usize) -> Vec<&HistoryEntry> {
        let mut v: Vec<&HistoryEntry> = self.entries.values().collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.last_played));
        v.truncate(n);
        v
    }

    /// Keep only the newest `MAX_ENTRIES` records.
    fn trim(&mut self) {
        if self.entries.len() <= MAX_ENTRIES {
            return;
        }
        let mut keys: Vec<(String, u64)> = self
            .entries
            .iter()
            .map(|(k, e)| (k.clone(), e.last_played))
            .collect();
        keys.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (k, _) in keys.into_iter().skip(MAX_ENTRIES) {
            self.entries.remove(&k);
        }
    }
}

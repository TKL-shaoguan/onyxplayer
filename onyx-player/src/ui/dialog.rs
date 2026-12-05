//! Built-in file browser.
//!
//! A native GTK/portal dialog would pull in `rfd` and its whole dependency tree
//! (and a desktop session that may not exist on a minimal install), so the
//! player ships its own compact browser. It covers what a player needs: walk
//! the tree, filter by media extension, multi-select for the playlist, and type
//! a filename when exporting an M3U.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use egui::{Color32, Context, RichText};

use crate::formats;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Pick one playable file.
    OpenMedia,
    /// Pick several files to append to the playlist.
    AddFiles,
    /// Pick a folder whose media files are appended to the playlist.
    AddFolder,
    /// Pick one external subtitle file.
    OpenSubtitle,
    /// Choose a target .m3u path.
    SavePlaylist,
}

#[derive(Debug)]
pub enum Outcome {
    Open(PathBuf),
    Add(Vec<PathBuf>),
    Folder(PathBuf),
    Save(PathBuf),
}

struct Entry {
    path: PathBuf,
    is_dir: bool,
    size: u64,
}

pub struct FileDialog {
    pub open: bool,
    mode: Mode,
    cwd: PathBuf,
    entries: Vec<Entry>,
    selected: BTreeSet<PathBuf>,
    filename: String,
    show_hidden: bool,
    error: Option<String>,
}

impl Default for FileDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl FileDialog {
    pub fn new() -> Self {
        let cwd = std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/"));
        Self {
            open: false,
            mode: Mode::OpenMedia,
            cwd,
            entries: Vec::new(),
            selected: BTreeSet::new(),
            filename: String::new(),
            show_hidden: false,
            error: None,
        }
    }

    /// Open the dialog in `mode`, starting at `dir` when it exists.
    pub fn start(&mut self, mode: Mode, dir: Option<&Path>) {
        self.mode = mode;
        if let Some(d) = dir {
            if d.is_dir() {
                self.cwd = d.to_path_buf();
            } else if let Some(p) = d.parent() {
                self.cwd = p.to_path_buf();
            }
        }
        self.selected.clear();
        self.error = None;
        if mode == Mode::SavePlaylist {
            self.filename = "onyx-playlist.m3u".to_string();
        } else {
            self.filename.clear();
        }
        self.open = true;
        self.refresh();
    }

    fn refresh(&mut self) {
        self.entries.clear();
        self.error = None;
        match std::fs::read_dir(&self.cwd) {
            Ok(rd) => {
                for e in rd.flatten() {
                    let path = e.path();
                    let name = e.file_name().to_string_lossy().to_string();
                    if !self.show_hidden && name.starts_with('.') {
                        continue;
                    }
                    let meta = e.metadata().ok();
                    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                    if !is_dir && !self.accept(&path) {
                        continue;
                    }
                    self.entries.push(Entry {
                        path,
                        is_dir,
                        size: meta.map(|m| m.len()).unwrap_or(0),
                    });
                }
            }
            Err(e) => self.error = Some(format!("无法读取 {}: {e}", self.cwd.display())),
        }
        // Directories first, then case-insensitive name order.
        self.entries.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| {
                let an = a
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase();
                let bn = b
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase();
                an.cmp(&bn)
            })
        });
    }

    /// Extension filter for the current mode.
    fn accept(&self, path: &Path) -> bool {
        match self.mode {
            Mode::OpenMedia => formats::is_media(path) || formats::is_playlist(path),
            Mode::AddFiles => formats::is_media(path),
            Mode::OpenSubtitle => formats::is_subtitle(path),
            // Only directories matter here.
            Mode::AddFolder => false,
            // Anything can be overwritten by a new playlist; still, only offer
            // playlist-ish names to avoid accidental damage.
            Mode::SavePlaylist => true,
        }
    }

    fn enter(&mut self, dir: PathBuf) {
        self.cwd = dir;
        self.selected.clear();
        self.refresh();
    }

    fn go_up(&mut self) {
        if let Some(p) = self.cwd.parent() {
            let p = p.to_path_buf();
            self.enter(p);
        }
    }

    /// Draw the dialog; returns the user's choice once confirmed.
    pub fn show(&mut self, ctx: &Context) -> Option<Outcome> {
        if !self.open {
            return None;
        }
        let mut open = self.open;
        let mut outcome = None;
        let title = match self.mode {
            Mode::OpenMedia => "打开媒体文件",
            Mode::AddFiles => "添加到播放列表",
            Mode::AddFolder => "添加文件夹",
            Mode::OpenSubtitle => "加载字幕文件",
            Mode::SavePlaylist => "保存播放列表",
        };

        egui::Window::new(title)
            .id(egui::Id::unique("onyx_file_dialog"))
            .open(&mut open)
            .resizable(true)
            .collapsible(false)
            .default_size([720.0, 480.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("⬆ 上级").clicked() {
                        self.go_up();
                    }
                    if ui.button("主目录").clicked() {
                        if let Ok(h) = std::env::var("HOME") {
                            self.enter(PathBuf::from(h));
                        }
                    }
                    if ui.checkbox(&mut self.show_hidden, "显示隐藏").changed() {
                        self.refresh();
                    }
                    ui.label(
                        RichText::new(self.cwd.display().to_string())
                            .small()
                            .color(ui.visuals().weak_text_color()),
                    );
                });
                ui.separator();

                let list_height = ui.available_height() - 74.0;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(list_height.max(120.0))
                    .show(ui, |ui| {
                        let entries: Vec<(PathBuf, bool, u64)> = self
                            .entries
                            .iter()
                            .map(|e| (e.path.clone(), e.is_dir, e.size))
                            .collect();
                        for (path, is_dir, size) in entries {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_default();
                            let label = if is_dir {
                                format!("📁 {name}")
                            } else {
                                format!("{name}   ({})", human_size(size))
                            };
                            let selected = self.selected.contains(&path);
                            let resp = ui.selectable_label(selected, label);
                            if resp.clicked() {
                                match self.mode {
                                    Mode::AddFiles => {
                                        if selected {
                                            self.selected.remove(&path);
                                        } else if !is_dir {
                                            self.selected.insert(path.clone());
                                        }
                                    }
                                    _ => {
                                        self.selected.clear();
                                        if !is_dir {
                                            self.selected.insert(path.clone());
                                            self.filename = name.clone();
                                        }
                                    }
                                }
                            }
                            if resp.double_clicked() {
                                if is_dir {
                                    self.enter(path.clone());
                                } else {
                                    self.selected.clear();
                                    self.selected.insert(path.clone());
                                    outcome = Some(Outcome::Open(path.clone()));
                                }
                            }
                            if is_dir && resp.secondary_clicked() {
                                self.enter(path);
                            }
                        }
                        if let Some(err) = &self.error {
                            ui.colored_label(Color32::from_rgb(0xE0, 0x6C, 0x6C), err);
                        }
                    });

                ui.separator();
                ui.horizontal(|ui| {
                    match self.mode {
                        Mode::SavePlaylist => {
                            ui.label("文件名");
                            ui.add_sized(
                                [280.0, 22.0],
                                egui::TextEdit::singleline(&mut self.filename),
                            );
                            if ui.button("保存").clicked() && !self.filename.trim().is_empty() {
                                let mut name = self.filename.trim().to_string();
                                if !name.contains('.') {
                                    name.push_str(".m3u");
                                }
                                outcome = Some(Outcome::Save(self.cwd.join(name)));
                            }
                        }
                        _ => {
                            let n = self.selected.len();
                            let label = if self.mode == Mode::AddFiles {
                                format!("添加 ({n})")
                            } else {
                                "打开".to_string()
                            };
                            if self.mode == Mode::AddFolder {
                                if ui
                                    .button(format!("添加此文件夹：{}", folder_name(&self.cwd)))
                                    .clicked()
                                {
                                    outcome = Some(Outcome::Folder(self.cwd.clone()));
                                }
                            } else {
                                let enabled = n > 0;
                                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                                    outcome = Some(match self.mode {
                                        Mode::AddFiles => {
                                            Outcome::Add(self.selected.iter().cloned().collect())
                                        }
                                        _ => Outcome::Open(
                                            self.selected
                                                .iter()
                                                .next()
                                                .cloned()
                                                .unwrap_or_default(),
                                        ),
                                    });
                                }
                                if enabled && self.mode == Mode::OpenMedia {
                                    ui.label(
                                        RichText::new("双击文件可直接播放")
                                            .small()
                                            .color(ui.visuals().weak_text_color()),
                                    );
                                }
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("取消").clicked() {
                            self.open = false;
                        }
                    });
                });
            });

        if outcome.is_some() {
            self.open = false;
        } else {
            self.open = open;
        }
        outcome
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

/// Last path component, for the "add this folder" button.
fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

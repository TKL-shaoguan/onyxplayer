//! Playlist side panel: add / remove / reorder, double-click to play.

use egui::{Color32, RichText};

use crate::app::OnyxApp;

use super::format_duration;
use super::icons::{icon_button, Icon};

/// Slim, always-visible handle that collapses or expands the playlist.
///
/// It stays at the far right whether the panel is open or closed, so the
/// playlist is always one click away and this control never disappears.
pub fn toggle_handle(app: &mut OnyxApp, ui: &mut egui::Ui) {
    let expanded = app.settings.show_playlist;
    // Point right to push the panel away when open, left to pull it back in.
    let glyph = if expanded { '\u{203A}' } else { '\u{2039}' };
    let tip = if expanded {
        "收起播放列表"
    } else {
        "展开播放列表"
    };

    ui.with_layout(
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            let response = ui
                .add(
                    egui::Button::new(egui::RichText::new(glyph).size(18.0).color(super::ACCENT))
                        .frame(false),
                )
                .on_hover_text(tip)
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked() {
                app.settings.show_playlist = !expanded;
            }
        },
    );
}

pub fn show(app: &mut OnyxApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("播放列表").strong());
        ui.label(
            RichText::new(format!("{} 项", app.playlist.len()))
                .small()
                .color(ui.visuals().weak_text_color()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("清空").clicked() {
                app.playlist.clear();
                app.toast(ui.ctx(), "播放列表已清空");
            }
            if ui.small_button("保存").clicked() {
                app.save_playlist_dialog();
            }
        });
    });

    ui.horizontal_wrapped(|ui| {
        if ui.button("添加文件").clicked() {
            app.pick_files();
        }
        if icon_button(ui, Icon::Folder, 20.0, false, "添加文件夹").clicked() {
            app.pick_folder();
        }
        let has_sel = app.playlist.current.is_some();
        if ui.add_enabled(has_sel, egui::Button::new("上移")).clicked() {
            if let Some(i) = app.playlist.current {
                if i > 0 {
                    app.playlist.move_item(i, i - 1);
                    app.playlist.current = Some(i - 1);
                }
            }
        }
        if ui.add_enabled(has_sel, egui::Button::new("下移")).clicked() {
            if let Some(i) = app.playlist.current {
                if i + 1 < app.playlist.len() {
                    app.playlist.move_item(i, i + 1);
                    app.playlist.current = Some(i + 1);
                }
            }
        }
        if ui.add_enabled(has_sel, egui::Button::new("移除")).clicked() {
            if let Some(i) = app.playlist.current {
                app.playlist.remove(i);
            }
        }
        ui.checkbox(&mut app.playlist.shuffle, "随机");
    });
    ui.separator();

    // Snapshot the rows first: painting must not hold a borrow on the playlist
    // while the action below mutates it.
    let rows: Vec<(usize, String, Option<f64>, bool, bool)> = app
        .playlist
        .items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            (
                i,
                item.title.clone(),
                item.duration,
                app.playlist.current == Some(i),
                item.missing,
            )
        })
        .collect();

    if app.playlist.is_empty() {
        ui.add_space(12.0);
        ui.label(
            RichText::new("列表为空。\n拖入文件，或点击「添加文件」。")
                .small()
                .color(ui.visuals().weak_text_color()),
        );
        return;
    }

    let mut play: Option<usize> = None;
    let mut remove: Option<usize> = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (i, title, duration, current, missing) in rows {
                let label = format!(
                    "{}{}    {}",
                    if current { "▶ " } else { "" },
                    title,
                    format_duration(duration)
                );
                let text = if missing {
                    RichText::new(label).color(Color32::from_rgb(0xC0, 0x5B, 0x5B))
                } else if current {
                    RichText::new(label).strong()
                } else {
                    RichText::new(label)
                };
                let resp = ui.selectable_label(current, text);
                if resp.double_clicked() {
                    play = Some(i);
                }
                if resp.clicked() {
                    app.playlist.current = Some(i);
                }
                resp.context_menu(|ui| {
                    if ui.button("播放").clicked() {
                        play = Some(i);
                    }
                    if ui.button("从列表移除").clicked() {
                        remove = Some(i);
                    }
                    if ui.button("在文件管理器中显示").clicked() {
                        if let Some(item) = app.playlist.items.get(i) {
                            reveal(&item.path);
                        }
                        ui.close();
                    }
                });
            }
        });

    if let Some(i) = remove {
        app.playlist.remove(i);
    }
    if let Some(i) = play {
        app.play_index(i, ui.ctx());
    }
}

/// Best-effort "open containing folder" without pulling in a file-manager crate.
fn reveal(path: &std::path::Path) {
    let Some(dir) = path.parent() else { return };
    for cmd in ["xdg-open", "gio"] {
        let mut c = std::process::Command::new(cmd);
        if cmd == "gio" {
            c.args(["open", &dir.to_string_lossy()]);
        } else {
            c.arg(dir);
        }
        if c.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }
    }
}

//! Top menu bar and the read-only shortcut cheat-sheet.

use egui::{Context, RichText};

use crate::app::OnyxApp;
use crate::config::{LoopMode, ZoomMode};
use crate::hotkeys::Action;

pub fn show(app: &mut OnyxApp, ui: &mut egui::Ui) {
    egui::MenuBar::new().ui(ui, |ui| {
        ui.menu_button("文件", |ui| {
            if ui.button("打开文件…    Ctrl+O").clicked() {
                app.pick_file();
                ui.close();
            }
            if ui.button("添加文件到列表…").clicked() {
                app.pick_files();
                ui.close();
            }
            if ui.button("添加文件夹…").clicked() {
                app.pick_folder();
                ui.close();
            }
            ui.separator();
            ui.menu_button("最近播放", |ui| {
                let recent: Vec<(String, String)> = app
                    .history
                    .recent(12)
                    .into_iter()
                    .map(|e| {
                        (
                            e.path.display().to_string(),
                            e.path
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| e.path.display().to_string()),
                        )
                    })
                    .collect();
                if recent.is_empty() {
                    ui.label(
                        RichText::new("暂无记录")
                            .small()
                            .color(ui.visuals().weak_text_color()),
                    );
                }
                for (path, name) in recent {
                    let resp = ui.button(name);
                    if resp.clicked() {
                        app.open_path(std::path::PathBuf::from(&path), ui.ctx());
                        ui.close();
                    }
                    // Right-click removes a single entry without touching the file.
                    resp.context_menu(|ui| {
                        if ui.button("从记录中移除").clicked() {
                            app.history.forget(std::path::Path::new(&path));
                            app.history.save();
                            ui.close();
                        }
                    });
                }
                if !app.history.recent(1).is_empty() {
                    ui.separator();
                    if ui.button("清空历史记录").clicked() {
                        app.history.clear();
                        app.history.save();
                        app.toast(ui.ctx(), "播放历史已清空");
                        ui.close();
                    }
                }
            });
            ui.separator();
            if ui.button("导入播放列表…").clicked() {
                app.pick_playlist();
                ui.close();
            }
            if ui.button("导出播放列表…").clicked() {
                app.save_playlist_dialog();
                ui.close();
            }
            ui.separator();
            if ui.button("退出    Ctrl+Q").clicked() {
                app.request_quit(ui.ctx());
            }
        });

        ui.menu_button("播放", |ui| {
            let label = if app.is_playing() { "暂停" } else { "播放" };
            if ui.button(format!("{label}    空格")).clicked() {
                app.toggle_play();
                ui.close();
            }
            if ui.button("停止    S").clicked() {
                app.stop();
                ui.close();
            }
            ui.separator();
            if ui.button("上一个    Ctrl+←").clicked() {
                app.prev_track();
                ui.close();
            }
            if ui.button("下一个    Ctrl+→").clicked() {
                app.next_track();
                ui.close();
            }
            ui.separator();
            if ui.button("后退 5 秒    ←").clicked() {
                app.seek_rel(-5.0);
                ui.close();
            }
            if ui.button("前进 5 秒    →").clicked() {
                app.seek_rel(5.0);
                ui.close();
            }
            ui.menu_button("倍速", |ui| {
                for s in [0.5f32, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0] {
                    if ui
                        .selectable_label((app.settings.speed - s).abs() < 0.01, format!("{s:.2}x"))
                        .clicked()
                    {
                        app.set_speed(s);
                        ui.close();
                    }
                }
            });
            ui.menu_button("播放模式", |ui| {
                for m in [LoopMode::Off, LoopMode::One, LoopMode::All] {
                    if ui
                        .selectable_label(app.settings.loop_mode == m, m.label())
                        .clicked()
                    {
                        app.settings.loop_mode = m;
                        ui.close();
                    }
                }
            });
        });

        ui.menu_button("视频", |ui| {
            let mut full = app.fullscreen;
            if ui.checkbox(&mut full, "全屏    F").clicked() {
                app.toggle_fullscreen(ui.ctx());
                ui.close();
            }
            ui.menu_button("画面缩放", |ui| {
                for z in [
                    ZoomMode::Fit,
                    ZoomMode::Original,
                    ZoomMode::Stretch,
                    ZoomMode::Crop,
                ] {
                    if ui
                        .selectable_label(app.settings.zoom == z, z.label())
                        .clicked()
                    {
                        app.settings.zoom = z;
                        ui.close();
                    }
                }
            });
            ui.separator();
            let mut hw = app.settings.hw_decode;
            if ui.checkbox(&mut hw, "硬件解码").changed() {
                app.set_hw(hw);
            }
            let filters_on = !app.settings.filters.is_identity();
            let mut on = filters_on;
            if ui.checkbox(&mut on, "画面滤镜").changed() {
                if on {
                    app.settings.filters.brightness = 1.1;
                } else {
                    app.settings.filters.reset();
                }
            }
            if ui.button("截图    Ctrl+S").clicked() {
                app.screenshot(ui.ctx());
                ui.close();
            }
            if ui.button("更多画质设置…").clicked() {
                app.show_settings = true;
                app.settings_tab = crate::ui::settings_panel::Tab::Video;
                ui.close();
            }
        });

        ui.menu_button("音频", |ui| {
            let mut muted = app.settings.muted;
            if ui.checkbox(&mut muted, "静音    M").changed() {
                app.apply_mute();
            }
            let mut vol = app.settings.volume;
            if ui
                .add(egui::Slider::new(&mut vol, 0.0..=1.0).text("音量"))
                .changed()
            {
                app.set_volume(vol);
            }
            ui.separator();
            let mut eq = app.settings.eq_enabled;
            if ui.checkbox(&mut eq, "均衡器").changed() {
                app.apply_eq();
            }
            if ui.button("均衡器设置…").clicked() {
                app.show_settings = true;
                app.settings_tab = crate::ui::settings_panel::Tab::Audio;
                ui.close();
            }
            ui.label(
                RichText::new(format!("输出：{}", app.audio_note))
                    .small()
                    .color(ui.visuals().weak_text_color()),
            );
        });

        ui.menu_button("字幕", |ui| {
            if ui
                .checkbox(&mut app.settings.subtitle_visible, "显示字幕    C")
                .changed()
            {
                app.apply_subtitle_visibility();
            }
            ui.separator();
            if ui.button("加载字幕文件…").clicked() {
                app.pick_subtitle();
                ui.close();
            }
            if ui.button("下一个字幕轨道    V").clicked() {
                app.cycle_subtitle();
                ui.close();
            }
            if ui.button("卸载全部字幕").clicked() {
                app.clear_subtitles();
                ui.close();
            }
            ui.separator();
            if ui.button("字幕提前 0.5 秒    ,").clicked() {
                app.nudge_subtitle_delay(-500);
            }
            if ui.button("字幕延后 0.5 秒    .").clicked() {
                app.nudge_subtitle_delay(500);
            }
            ui.label(
                RichText::new(format!(
                    "当前延迟 {:+.1}s",
                    app.settings.subtitle_delay_ms as f32 / 1000.0
                ))
                .small()
                .color(ui.visuals().weak_text_color()),
            );
        });

        ui.menu_button("帮助", |ui| {
            if ui.button("快捷键一览").clicked() {
                app.show_hotkeys = true;
                ui.close();
            }
            if ui.button("设置…").clicked() {
                app.show_settings = true;
                ui.close();
            }
            if ui.button("关于 Onyx").clicked() {
                app.show_about = true;
                ui.close();
            }
        });

        // Right-aligned state summary: resolution / codec / decode mode.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if app.hw_active {
                ui.label(RichText::new("硬解").small().color(crate::ui::ACCENT));
            }
            if let Some(info) = &app.info {
                ui.label(
                    RichText::new(format!(
                        "{}×{}  {}",
                        info.width, info.height, info.video_codec
                    ))
                    .small()
                    .color(ui.visuals().weak_text_color()),
                );
            }
        });
    });
}

/// Modal-ish cheat sheet listing every binding (read-only).
pub fn hotkey_window(app: &mut OnyxApp, ctx: &Context) {
    if !app.show_hotkeys {
        return;
    }
    let mut open = true;
    egui::Window::new("快捷键")
        .id(egui::Id::unique("onyx_hotkeys"))
        .open(&mut open)
        .resizable(false)
        .collapsible(false)
        .default_width(360.0)
        .show(ctx, |ui| {
            ui.label(
                RichText::new("可在「设置 → 快捷键」中修改")
                    .small()
                    .color(ui.visuals().weak_text_color()),
            );
            egui::Grid::new("cheat_sheet")
                .num_columns(2)
                .striped(true)
                .spacing([16.0, 3.0])
                .show(ui, |ui| {
                    for action in Action::all() {
                        ui.label(action.label());
                        let combo = app
                            .settings
                            .hotkeys
                            .combo_for(*action)
                            .map(|c| c.display())
                            .unwrap_or_else(|| "—".to_string());
                        ui.label(RichText::new(combo).monospace());
                        ui.end_row();
                    }
                });
        });
    if !open {
        app.show_hotkeys = false;
    }
}

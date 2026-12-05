//! Bottom control bar: seek bar plus transport, volume, speed and view toggles.
//!
//! Everything here is a thin shell over [`OnyxApp`] methods, so hotkeys and the
//! menu bar produce exactly the same behaviour as clicking.

use egui::{Color32, Pos2, Rect, Sense, Vec2};

use crate::app::OnyxApp;
use crate::config::LoopMode;

use super::format_time;
use super::icons::{icon_button, Icon};
use super::ACCENT;

pub fn show(app: &mut OnyxApp, ui: &mut egui::Ui) {
    ui.add_space(2.0);
    seek_bar(app, ui);
    ui.add_space(2.0);
    transport(app, ui);
    ui.add_space(2.0);
}

/// Draggable progress bar with a hover tooltip and time labels.
fn seek_bar(app: &mut OnyxApp, ui: &mut egui::Ui) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::click_and_drag());
    let duration = app.duration_secs();
    let position = app.position_secs();

    let pos_frac = if duration > 0.0 {
        (position / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

    // ---- interaction
    let mut commit: Option<f32> = None;
    if response.clicked() || response.dragged() {
        if let Some(p) = response.interact_pointer_pos() {
            let f = ((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
            app.dragging = Some(f);
            if response.clicked() && !response.dragged() {
                commit = Some(f);
            }
        }
    }
    if response.drag_stopped() {
        commit = app.dragging;
    }
    if let Some(f) = commit {
        app.dragging = None;
        if duration > 0.0 {
            app.seek_to(f as f64 * duration);
        }
    }
    let shown = app.dragging.unwrap_or(pos_frac);

    // ---- painting
    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        let track = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 4.0));
        painter.rect_filled(track, 2.0, Color32::from_gray(64));
        let filled =
            Rect::from_min_size(track.min, Vec2::new(track.width() * shown, track.height()));
        painter.rect_filled(filled, 2.0, ACCENT);

        let knob_x = track.left() + track.width() * shown;
        let radius = if response.hovered() || response.dragged() {
            5.5
        } else {
            4.0
        };
        painter.circle_filled(Pos2::new(knob_x, track.center().y), radius, Color32::WHITE);

        // Buffered audio, drawn as a thin lighter band to the right of the knob.
        let buffered = app.buffered_secs();
        if buffered > 0.0 && duration > 0.0 {
            let start = knob_x;
            let end =
                track.left() + track.width() * ((position + buffered) / duration).min(1.0) as f32;
            if end > start {
                let band = Rect::from_min_max(
                    Pos2::new(start, track.center().y - 1.0),
                    Pos2::new(end, track.center().y + 1.0),
                );
                painter.rect_filled(band, 1.0, ACCENT.gamma_multiply(0.30));
            }
        }
    }

    // ---- labels under the bar are drawn on the same row as the buttons, so the
    // bar itself only needs the hover read-out.
    if let Some(p) = response.hover_pos() {
        if duration > 0.0 && !response.dragged() {
            let f = ((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
            let target = format_time(f as f64 * duration);
            response.on_hover_text(target);
        }
    }
}

fn transport(app: &mut OnyxApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        let playing = app.is_playing();
        let icon = if playing { Icon::Pause } else { Icon::Play };
        let tip = if playing {
            "暂停 (空格)"
        } else {
            "播放 (空格)"
        };
        if icon_button(ui, icon, 26.0, false, tip).clicked() {
            app.toggle_play();
        }
        if icon_button(ui, Icon::Stop, 24.0, false, "停止 (S)").clicked() {
            app.stop();
        }
        if icon_button(ui, Icon::Prev, 24.0, false, "上一个 (Ctrl+←)").clicked() {
            app.prev_track();
        }
        if icon_button(ui, Icon::Next, 24.0, false, "下一个 (Ctrl+→)").clicked() {
            app.next_track();
        }

        ui.add_space(4.0);
        let total = app.duration_secs();
        let now = app
            .dragging
            .map(|f| f as f64 * total)
            .unwrap_or_else(|| app.position_secs());
        ui.label(
            egui::RichText::new(format!("{} / {}", format_time(now), format_time(total)))
                .monospace()
                .size(12.0),
        );

        // ---- right-aligned cluster
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let full = app.fullscreen;
            if icon_button(
                ui,
                if full {
                    Icon::FullscreenExit
                } else {
                    Icon::Fullscreen
                },
                24.0,
                full,
                "全屏 (F)",
            )
            .clicked()
            {
                app.toggle_fullscreen(ui.ctx());
            }

            if icon_button(ui, Icon::Settings, 24.0, app.show_settings, "设置").clicked() {
                app.show_settings = !app.show_settings;
            }

            let list_on = app.settings.show_playlist;
            if icon_button(ui, Icon::Playlist, 24.0, list_on, "播放列表 (L)").clicked() {
                app.settings.show_playlist = !list_on;
            }

            if icon_button(ui, Icon::Camera, 24.0, false, "截图 (Ctrl+S)").clicked() {
                app.screenshot(ui.ctx());
            }

            subtitle_button(app, ui);

            // loop mode: icon reflects the current mode through the tooltip
            let loop_mode = app.settings.loop_mode;
            if icon_button(
                ui,
                Icon::Loop,
                24.0,
                loop_mode != LoopMode::Off,
                format!("播放模式：{}（点击切换）", loop_mode.label()),
            )
            .clicked()
            {
                app.settings.loop_mode = loop_mode.next();
                app.toast(
                    ui.ctx(),
                    format!("播放模式：{}", app.settings.loop_mode.label()),
                );
            }

            // speed
            let speed = app.settings.speed;
            egui::ComboBox::from_id_salt("speed_box")
                .selected_text(format!("{speed:.2}x"))
                .width(64.0)
                .show_ui(ui, |ui| {
                    for s in [0.25f32, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0] {
                        if ui
                            .selectable_label((speed - s).abs() < 0.01, format!("{s:.2}x"))
                            .clicked()
                        {
                            app.set_speed(s);
                        }
                    }
                });

            // volume
            let muted = app.settings.muted;
            if icon_button(
                ui,
                if muted { Icon::Mute } else { Icon::Volume },
                24.0,
                muted,
                "静音 (M)",
            )
            .clicked()
            {
                app.toggle_mute();
            }
            let mut vol = app.settings.volume;
            let slider = egui::Slider::new(&mut vol, 0.0..=1.0)
                .show_value(false)
                .handle_shape(egui::style::HandleShape::Circle);
            if ui.add_sized([86.0, 18.0], slider).changed() {
                app.set_volume(vol);
            }
        });
    });
}

/// Subtitle toggle: left-click flips visibility, right-click opens the track
/// picker. That is the same two-level affordance the reference player puts on
/// its toolbar, and it keeps one slot instead of a text button plus a menu.
fn subtitle_button(app: &mut OnyxApp, ui: &mut egui::Ui) {
    let active = !app.tracks.is_empty() && app.settings.subtitle_visible;
    let resp = icon_button(ui, Icon::Subtitle, 24.0, active, "字幕 (C) · 右键更多");
    if resp.clicked() {
        if app.tracks.is_empty() {
            // Nothing loaded yet: make the click useful.
            app.pick_subtitle();
        } else {
            app.settings.subtitle_visible = !app.settings.subtitle_visible;
            app.apply_subtitle_visibility();
        }
    }
    resp.context_menu(|ui| subtitle_menu_contents(app, ui));
}

/// Body of the subtitle popup (used by the right-click menu).
fn subtitle_menu_contents(app: &mut OnyxApp, ui: &mut egui::Ui) {
    ui.set_min_width(230.0);
    if ui
        .checkbox(&mut app.settings.subtitle_visible, "显示字幕 (C)")
        .changed()
    {
        app.apply_subtitle_visibility();
    }
    ui.separator();
    if app.tracks.is_empty() {
        ui.label(
            egui::RichText::new("未加载字幕")
                .small()
                .color(ui.visuals().weak_text_color()),
        );
    }
    let tracks: Vec<String> = app.tracks.iter().map(|t| t.display_name()).collect();
    for (i, name) in tracks.iter().enumerate() {
        let selected = app.sub_index == Some(i);
        if ui.selectable_label(selected, name).clicked() {
            app.select_subtitle(Some(i));
            ui.close();
        }
    }
    ui.separator();
    if ui.button("加载字幕文件…").clicked() {
        app.pick_subtitle();
        ui.close();
    }
    if !app.tracks.is_empty() {
        if ui.button("卸载全部字幕").clicked() {
            app.clear_subtitles();
            ui.close();
        }
        ui.horizontal(|ui| {
            if ui.button("提前 0.5s").clicked() {
                app.nudge_subtitle_delay(-500);
            }
            if ui.button("延后 0.5s").clicked() {
                app.nudge_subtitle_delay(500);
            }
        });
        ui.label(
            egui::RichText::new(format!(
                "延迟 {:+.1}s （. / , 调整）",
                app.settings.subtitle_delay_ms as f32 / 1000.0
            ))
            .small()
            .color(ui.visuals().weak_text_color()),
        );
    }
}

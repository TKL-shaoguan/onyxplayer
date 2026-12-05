//! Settings window: playback, audio, video, subtitles, hotkeys, about.

use egui::{Context, RichText};

use crate::app::OnyxApp;
use crate::config::{LoopMode, ZoomMode};
use crate::hotkeys::Action;

use super::ACCENT;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Playback,
    Audio,
    Video,
    Subtitle,
    Hotkeys,
    About,
}

pub fn show(app: &mut OnyxApp, ctx: &Context) {
    if !app.show_settings {
        return;
    }
    let mut open = true;
    egui::Window::new("设置")
        .id(egui::Id::unique("onyx_settings"))
        .open(&mut open)
        .resizable(true)
        .collapsible(false)
        .default_width(580.0)
        .default_height(460.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                for (tab, label) in [
                    (Tab::Playback, "播放"),
                    (Tab::Audio, "音频"),
                    (Tab::Video, "视频"),
                    (Tab::Subtitle, "字幕"),
                    (Tab::Hotkeys, "快捷键"),
                    (Tab::About, "关于"),
                ] {
                    if ui
                        .selectable_label(app.settings_tab == tab, label)
                        .clicked()
                    {
                        app.settings_tab = tab;
                    }
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(390.0)
                .show(ui, |ui| match app.settings_tab {
                    Tab::Playback => playback(app, ui),
                    Tab::Audio => audio(app, ui),
                    Tab::Video => video(app, ui),
                    Tab::Subtitle => subtitle(app, ui),
                    Tab::Hotkeys => hotkeys(app, ui),
                    Tab::About => about(ui),
                });
        });
    if !open {
        app.show_settings = false;
    }
}

fn playback(app: &mut OnyxApp, ui: &mut egui::Ui) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label("播放模式");
        egui::ComboBox::from_id_salt("loop_mode")
            .selected_text(app.settings.loop_mode.label())
            .show_ui(ui, |ui| {
                for m in [LoopMode::Off, LoopMode::One, LoopMode::All] {
                    ui.selectable_value(&mut app.settings.loop_mode, m, m.label());
                }
            });
    });
    ui.checkbox(&mut app.settings.auto_play_next, "结束后自动播放下一个");
    ui.checkbox(&mut app.settings.resume_on_open, "打开文件时从上次位置继续");
    ui.checkbox(&mut app.settings.pause_on_minimize, "窗口最小化时暂停");
    ui.checkbox(&mut app.settings.remember_window, "记住窗口大小");
    ui.checkbox(
        &mut app.settings.open_in_same_window,
        "新打开的视频在原窗口播放",
    );
    ui.label(
        RichText::new(
            "关闭此项后，从文件管理器再次打开视频会新开一个窗口；\
             开启时新视频会接手当前正在播放的窗口。",
        )
        .small()
        .color(ui.visuals().weak_text_color()),
    );

    ui.add_space(8.0);
    ui.label(RichText::new("性能").strong());
    let mut threads = app.settings.decoder_threads;
    if ui
        .add(
            egui::Slider::new(&mut threads, 0..=16)
                .text("解码线程")
                .custom_formatter(|n, _| {
                    if n <= 0.0 {
                        "自动".to_string()
                    } else {
                        format!("{n:.0}")
                    }
                }),
        )
        .changed()
    {
        app.settings.decoder_threads = threads;
    }
    ui.label(
        RichText::new("0 = 自动（CPU 核数的一半，最多 4）。修改后下一次打开文件生效。")
            .small()
            .color(ui.visuals().weak_text_color()),
    );

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label("输出采样率");
        let mut rate = app.settings.output_sample_rate;
        egui::ComboBox::from_id_salt("out_rate")
            .selected_text(if rate == 0 {
                "跟随设备".to_string()
            } else {
                format!("{rate} Hz")
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut rate, 0, "跟随设备");
                for r in [44_100u32, 48_000, 96_000] {
                    ui.selectable_value(&mut rate, r, format!("{r} Hz"));
                }
            });
        if rate != app.settings.output_sample_rate {
            app.settings.output_sample_rate = rate;
            app.restart_audio();
        }
    });
    ui.label(
        RichText::new(format!("当前设备：{}", app.audio_note))
            .small()
            .color(ui.visuals().weak_text_color()),
    );
}

fn audio(app: &mut OnyxApp, ui: &mut egui::Ui) {
    ui.add_space(4.0);
    let mut changed = false;
    changed |= ui
        .checkbox(&mut app.settings.eq_enabled, "启用均衡器")
        .changed();

    let mut vol = app.settings.volume;
    if ui
        .add(egui::Slider::new(&mut vol, 0.0..=1.0).text("音量"))
        .changed()
    {
        app.set_volume(vol);
    }
    ui.checkbox(&mut app.settings.muted, "静音");
    if app.settings.muted {
        app.apply_mute();
    }

    ui.add_space(6.0);
    ui.separator();
    ui.label(RichText::new("10 段均衡器").strong());
    ui.label(
        RichText::new("±24 dB，实时生效；关闭开关时信号直通，不增加 CPU 开销。")
            .small()
            .color(ui.visuals().weak_text_color()),
    );
    egui::Grid::new("eq_grid")
        .num_columns(2)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            for (i, band) in crate::config::EQ_BANDS.iter().enumerate() {
                let label = if *band >= 1000.0 {
                    format!("{:.0} kHz", band / 1000.0)
                } else {
                    format!("{band:.0} Hz")
                };
                ui.label(RichText::new(label).small());
                let mut g = app.settings.eq_gains[i];
                if ui
                    .add(
                        egui::Slider::new(&mut g, -24.0..=24.0)
                            .suffix(" dB")
                            .show_value(true),
                    )
                    .changed()
                {
                    app.settings.eq_gains[i] = g;
                    changed = true;
                }
                ui.end_row();
            }
        });
    if ui.button("全部归零").clicked() {
        app.settings.eq_gains = [0.0; 10];
        changed = true;
    }
    if changed {
        app.apply_eq();
    }
}

fn video(app: &mut OnyxApp, ui: &mut egui::Ui) {
    ui.add_space(4.0);
    let mut hw = app.settings.hw_decode;
    if ui
        .checkbox(&mut hw, "硬件解码（VA-API 优先，NVDEC 次之）")
        .changed()
    {
        app.set_hw(hw);
    }
    ui.label(
        RichText::new(format!("当前状态：{}", app.hw_label))
            .small()
            .color(if app.hw_active {
                ACCENT
            } else {
                ui.visuals().weak_text_color()
            }),
    );
    ui.label(
        RichText::new("切换硬件解码会以相同位置重新打开当前文件；失败时自动回退到软件解码。")
            .small()
            .color(ui.visuals().weak_text_color()),
    );
    // What this FFmpeg build can offer; whether a driver is present is decided
    // at open time and reported in the status line above.
    let backends = crate::media::hardware_backends();
    if backends.is_empty() {
        ui.label(
            RichText::new("本机 FFmpeg 未编译任何硬解后端")
                .small()
                .color(ui.visuals().weak_text_color()),
        );
    } else {
        ui.label(
            RichText::new(format!(
                "可用后端：{}（启动偏好：{}）",
                backends.join(" / "),
                if crate::media::hw_preference() {
                    "开"
                } else {
                    "关"
                }
            ))
            .small()
            .color(ui.visuals().weak_text_color()),
        );
    }

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label("画面缩放");
        egui::ComboBox::from_id_salt("zoom_mode")
            .selected_text(app.settings.zoom.label())
            .show_ui(ui, |ui| {
                for z in [
                    ZoomMode::Fit,
                    ZoomMode::Original,
                    ZoomMode::Stretch,
                    ZoomMode::Crop,
                ] {
                    ui.selectable_value(&mut app.settings.zoom, z, z.label());
                }
            });
    });
    let mut on_top = app.settings.always_on_top;
    if ui.checkbox(&mut on_top, "窗口置顶").changed() {
        app.set_always_on_top(on_top, ui.ctx());
    }

    ui.add_space(6.0);
    ui.separator();
    ui.label(RichText::new("画面滤镜").strong());
    let sliders: [(&str, f32, f32); 5] = [
        ("亮度", 0.0, 2.0),
        ("对比度", 0.0, 2.0),
        ("饱和度", 0.0, 2.0),
        ("伽马", 0.5, 2.0),
        ("锐化", 0.0, 2.0),
    ];
    egui::Grid::new("filter_grid")
        .num_columns(2)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            for (label, min, max) in sliders {
                ui.label(RichText::new(label).small());
                let value = match label {
                    "亮度" => &mut app.settings.filters.brightness,
                    "对比度" => &mut app.settings.filters.contrast,
                    "饱和度" => &mut app.settings.filters.saturation,
                    "伽马" => &mut app.settings.filters.gamma,
                    _ => &mut app.settings.filters.sharpen,
                };
                ui.add(egui::Slider::new(value, min..=max).fixed_decimals(2));
                ui.end_row();
            }
            ui.label(RichText::new("灰度").small());
            ui.add(egui::Slider::new(
                &mut app.settings.filters.grayscale,
                0.0..=1.0,
            ));
            ui.end_row();
        });
    ui.horizontal(|ui| {
        if ui.button("重置滤镜").clicked() {
            app.settings.filters.reset();
        }
        ui.label(
            RichText::new("滤镜在 CPU 上逐帧应用，参数为中性时完全跳过。")
                .small()
                .color(ui.visuals().weak_text_color()),
        );
    });
}

fn subtitle(app: &mut OnyxApp, ui: &mut egui::Ui) {
    ui.add_space(4.0);
    if ui
        .checkbox(&mut app.settings.subtitle_visible, "显示字幕")
        .changed()
    {
        app.apply_subtitle_visibility();
    }
    let mut scale = app.settings.subtitle_font_scale;
    if ui
        .add(egui::Slider::new(&mut scale, 0.5..=2.5).text("字号倍率"))
        .changed()
    {
        app.settings.subtitle_font_scale = scale;
    }
    let mut delay = app.settings.subtitle_delay_ms;
    if ui
        .add(
            egui::Slider::new(&mut delay, -10_000..=10_000)
                .text("延迟 (ms)")
                .step_by(50.0),
        )
        .changed()
    {
        app.settings.subtitle_delay_ms = delay;
    }
    ui.checkbox(
        &mut app.settings.auto_load_subtitles,
        "打开视频时自动加载同名字幕",
    );
    ui.checkbox(
        &mut app.settings.scan_folder_subtitles,
        "同名字幕不存在时，扫描所在文件夹",
    );

    ui.add_space(8.0);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("已加载字幕").strong());
        if ui.button("加载…").clicked() {
            app.pick_subtitle();
        }
        if ui.button("全部卸载").clicked() {
            app.clear_subtitles();
        }
    });
    if app.tracks.is_empty() {
        ui.label(
            RichText::new("没有字幕轨道")
                .small()
                .color(ui.visuals().weak_text_color()),
        );
    }
    let names: Vec<(String, String)> = app
        .tracks
        .iter()
        .map(|t| (t.display_name(), t.format.label().to_string()))
        .collect();
    for (i, (name, fmt)) in names.iter().enumerate() {
        ui.horizontal(|ui| {
            let selected = app.sub_index == Some(i);
            if ui.selectable_label(selected, name).clicked() {
                app.select_subtitle(Some(i));
            }
            ui.label(
                RichText::new(fmt)
                    .small()
                    .color(ui.visuals().weak_text_color()),
            );
        });
    }
}

fn hotkeys(app: &mut OnyxApp, ui: &mut egui::Ui) {
    ui.add_space(4.0);
    ui.label(
        RichText::new("点击「修改」后按下新的组合键；Esc 取消。")
            .small()
            .color(ui.visuals().weak_text_color()),
    );
    if ui.button("恢复默认快捷键").clicked() {
        app.settings.hotkeys = crate::hotkeys::HotkeyMap::default();
        app.toast(ui.ctx(), "快捷键已恢复默认");
    }
    ui.add_space(4.0);

    let mut rebind: Option<Action> = None;
    let mut clear: Option<Action> = None;
    egui::Grid::new("hotkey_grid")
        .num_columns(3)
        .striped(true)
        .spacing([10.0, 3.0])
        .show(ui, |ui| {
            for action in Action::all() {
                ui.label(action.label());
                let combo = app
                    .settings
                    .hotkeys
                    .combo_for(*action)
                    .map(|c| c.display())
                    .unwrap_or_else(|| "—".to_string());
                let capturing = app.capture_hotkey == Some(*action);
                if capturing {
                    ui.label(RichText::new("请按新键…").color(ACCENT));
                } else {
                    ui.label(RichText::new(combo).monospace());
                }
                ui.horizontal(|ui| {
                    if ui.small_button("修改").clicked() {
                        rebind = Some(*action);
                    }
                    if ui.small_button("清除").clicked() {
                        clear = Some(*action);
                    }
                });
                ui.end_row();
            }
        });
    if let Some(a) = rebind {
        app.capture_hotkey = Some(a);
    }
    if let Some(a) = clear {
        app.settings.hotkeys.clear(a);
        app.capture_hotkey = None;
    }
}

fn about(ui: &mut egui::Ui) {
    ui.add_space(4.0);
    ui.label(RichText::new(format!("Onyx 播放器 {}", env!("CARGO_PKG_VERSION"))).strong());
    ui.label(format!(
        "Rust + egui/eframe + FFmpeg {}（系统库）+ cpal/ALSA",
        ffmpeg_version()
    ));
    ui.add_space(6.0);
    ui.label("许可：MIT OR Apache-2.0");
    ui.add_space(6.0);
    ui.label(RichText::new("第三方组件").strong());
    ui.label(
        RichText::new(
            "• FFmpeg（LGPL/GPL，按发行版构建）—— 解复用、解码、色彩转换\n\
             • egui / eframe / epaint（MIT OR Apache-2.0）—— 界面与 OpenGL 渲染\n\
             • cpal、ringbuf（Apache-2.0 / MIT）—— 音频输出与环形缓冲\n\
             • image（MIT OR Apache-2.0）—— PNG 截图编码\n\
             • Serde / anyhow / log（MIT OR Apache-2.0）",
        )
        .small(),
    );
    ui.add_space(6.0);
    ui.label(RichText::new("素材").strong());
    ui.label(
        RichText::new(
            "本项目不含任何二进制图片或图标资源：所有图标由 src/ui/icons.rs 用几何图形绘制，\
             字体使用系统已安装的 Noto Sans CJK（SIL OFL 1.1）作为中文回退字体。",
        )
        .small(),
    );
}

/// FFmpeg version string, resolved at runtime from the linked library.
fn ffmpeg_version() -> String {
    crate::media::ffmpeg_version_string()
}

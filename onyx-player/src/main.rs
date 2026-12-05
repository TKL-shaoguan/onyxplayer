//! Onyx — a native Linux local audio/video player.
//!
//! Layout of the crate:
//!
//! * [`media`]  — libav demuxing, decoding, hardware acceleration, decode thread
//! * [`audio`]  — cpal output, 10-band EQ, pitch-preserving time stretch
//! * [`subtitle`] — SRT / ASS parsing and track discovery
//! * [`video`]  — CPU colour filter chain
//! * [`ui`]     — egui panels, icons, dialogs
//! * [`app`]    — state and the glue between the three above
//!
//! Command line:
//!
//! ```text
//! onyx [FILE]            play FILE (or a .m3u playlist) on start
//! onyx --selftest FILE   decode FILE headlessly and print a report
//! onyx --version
//! onyx --help
//! ```

mod app;
mod audio;
mod bench;
mod config;
mod formats;
mod history;
mod hotkeys;
mod instance;
mod media;
mod playlist;
mod screenshot;
mod selftest;
mod subtitle;
mod ui;
mod video;

use std::path::PathBuf;

const HELP: &str = "\
Onyx 播放器 — Linux 原生本地音视频播放器

用法:
  onyx [文件]                启动并播放指定文件（或 .m3u 播放列表）
  onyx --selftest <文件>     无界面解码自检（用于验证安装）
  onyx --bench <文件>        无界面解码基准（延迟 / 吞吐 / CPU）
  onyx --version             显示版本
  onyx --help                显示本帮助

环境变量:
  RUST_LOG=onyx=debug        详细日志
  ONYX_AV1_BACKEND=auto|dav1d|ffmpeg    AV1 解码后端（auto 优先原生 dav1d）
  ONYX_AV1_DECODER=ffmpeg|dav1d         FFmpeg 后端内部使用哪个 AV1 解码器
  ONYX_VIDEO_DECODER=<名字>             对所有视频流强制指定 libav 解码器
  XDG_CONFIG_HOME / XDG_DATA_HOME  配置与历史记录位置

快捷键:
  空格 播放/暂停   S 停止   ←/→ 快退/快进 5 秒   Shift+←/→ 30 秒
  上下 音量        M 静音   F 全屏               ] / [ 倍速
  Ctrl+O 打开      L 播放列表   Ctrl+S 截图      V 切换字幕
  C 显示/隐藏字幕  . / , 字幕延迟   Z 缩放       D 逐帧
  E 滤镜开关       Ctrl+Q 退出
";

fn main() {
    // `warn` keeps the console quiet unless something is actually wrong; the
    // player is meant to be started from a launcher.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut file: Option<PathBuf> = None;
    let mut selftest = false;
    let mut bench = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return;
            }
            "--version" | "-V" => {
                println!("onyx {}", env!("CARGO_PKG_VERSION"));
                println!("ffmpeg {}", media::ffmpeg_version_string());
                return;
            }
            "--selftest" => selftest = true,
            "--bench" => bench = true,
            other if other.starts_with('-') => {
                eprintln!("未知参数: {other}\n\n{HELP}");
                std::process::exit(2);
            }
            other => file = Some(PathBuf::from(other)),
        }
        i += 1;
    }

    if bench || selftest {
        let code = match file {
            Some(path) if bench => bench::run(&path),
            Some(path) => selftest::run(&path),
            None => {
                eprintln!("--bench / --selftest 需要一个媒体文件路径");
                2
            }
        };
        std::process::exit(code);
    }

    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!(
            "没有检测到图形会话（DISPLAY / WAYLAND_DISPLAY 均未设置）。\n\
             若只想验证解码链路，请使用: onyx --selftest <文件>"
        );
        std::process::exit(3);
    }

    let settings = config::Settings::load();

    // A file opened from the file manager arrives as a fresh process. When the
    // user prefers a single window, hand the path to the running instance and
    // exit quietly instead of opening a second window.
    if settings.open_in_same_window {
        if let Some(path) = file.as_deref() {
            if instance::hand_off(path) {
                log::info!("已交给正在运行的窗口: {}", path.display());
                return;
            }
        }
    }

    // No other instance answered: listen for the next launch. The server must
    // outlive `run_native`, otherwise files opened during this session would
    // start new windows again.
    let (instance_server, instance_rx) = match instance::Server::start() {
        Some((server, rx)) => (Some(server), Some(rx)),
        None => (None, None),
    };

    let viewport = egui::ViewportBuilder::default()
        .with_title("Onyx 播放器")
        .with_inner_size(settings.window_size)
        .with_min_inner_size([640.0, 400.0]);

    let options = eframe::NativeOptions {
        viewport,
        // OpenGL is the best fit for old integrated GPUs and adds no shader
        // compiler to the binary; the wgpu backend is disabled in Cargo.toml.
        renderer: eframe::Renderer::Glow,
        multisampling: 0,
        dithering: false,
        ..Default::default()
    };

    let start_file = file;
    let result = eframe::run_native(
        "Onyx",
        options,
        Box::new(move |cc| {
            let mut app = app::OnyxApp::new(cc);
            if let Some(path) = start_file {
                app.queue_startup_file(path);
            }
            if let Some(rx) = instance_rx {
                app.set_file_receiver(rx);
            }
            Ok(Box::new(app))
        }),
    );
    drop(instance_server);

    if let Err(e) = result {
        eprintln!("启动失败: {e}");
        std::process::exit(1);
    }
}

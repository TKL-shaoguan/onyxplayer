//! Headless decode self-test (`onyx --selftest FILE`).
//!
//! Checks everything that can be verified without a display: container
//! parsing, video decode + RGBA conversion, audio decode + resample, the CPU
//! filter chain and subtitle parsing. `scripts/verify.sh` runs it on generated
//! test media, and it is also handy after a distro upgrade changed FFmpeg.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::Instant;

use crate::config::VideoFilters;
use crate::media::{
    AudioDecoder, DecoderChoice, Demuxer, EncodedPacket, FrameData, FramePool, VideoDecodeBackend,
    VideoPath,
};
use crate::{subtitle, video};

/// FNV-1a over every 64th byte of every frame.
fn checksum_frames(frames: &[(i64, Vec<u8>)]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for (_, buf) in frames {
        for &byte in buf.iter().step_by(64) {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    hash
}

/// Collect every frame the backend currently holds.
fn drain(
    backend: &mut dyn VideoDecodeBackend,
    pool: &FramePool,
    out: &mut Vec<(i64, Vec<u8>)>,
) -> Result<(), String> {
    loop {
        match backend.receive_frame(pool) {
            Ok(Some(frame)) => match frame.data {
                FrameData::Cpu { buf } => out.push((frame.pts_us, buf)),
            },
            Ok(None) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Run all checks; returns the process exit code (0 = everything passed).
pub fn run(path: &Path) -> i32 {
    println!("Onyx 自检 — {}", path.display());
    println!("FFmpeg {}", crate::media::ffmpeg_version_string());
    if !path.exists() {
        println!("✗ 文件不存在");
        return 1;
    }
    let mut failures = 0u32;

    // ---- 1. container -------------------------------------------------
    let mut demux = match Demuxer::open(path) {
        Ok(d) => d,
        Err(e) => {
            println!("✗ 打开失败：{e}");
            return 1;
        }
    };
    let info = demux.info.clone();
    report(
        true,
        "容器解析",
        format!(
            "{} · 时长 {:.2}s · {}×{} · {} fps · 视频 {} / 音频 {}",
            if info.has_video {
                "含视频"
            } else {
                "无视频"
            },
            info.duration_secs,
            info.width,
            info.height,
            info.fps,
            if info.video_codec.is_empty() {
                "-"
            } else {
                &info.video_codec
            },
            if info.audio_codec.is_empty() {
                "-"
            } else {
                &info.audio_codec
            },
        ),
        &mut failures,
    );

    // ---- 2. video -----------------------------------------------------
    // Drives the same backend the engine uses, so the adapter (send / receive /
    // end-of-stream) is covered rather than just `VideoDecoder` in isolation.
    if let Some(vi) = demux.video_index {
        let par = demux.codecpar(vi);
        let tb = demux.time_base(vi);
        match VideoPath::open(
            par,
            tb,
            demux.start_us(),
            false,
            2,
            DecoderChoice::Auto,
            None,
        ) {
            Ok(mut dec) => {
                let pool = FramePool::new(4);
                let mut frames: Vec<(i64, Vec<u8>)> = Vec::new();
                let started = Instant::now();
                let mut packets = 0;
                let mut failure: Option<String> = None;
                while frames.len() < 30 && packets < 600 && failure.is_none() {
                    match demux.read_packet() {
                        Ok(Some(idx)) => {
                            packets += 1;
                            if idx == vi {
                                // SAFETY: the demuxer owns this packet and keeps
                                // it alive until `unref_packet` below.
                                let raw = demux.packet_ptr();
                                let ts = unsafe { (*raw).pts };
                                let pts_us = if ts == i64::MIN {
                                    -1
                                } else {
                                    (ts as f64 * tb.num as f64 / tb.den as f64 * 1e6) as i64
                                        - demux.start_us()
                                };
                                let pkt = unsafe { EncodedPacket::new(raw, pts_us) };
                                match dec.send_packet(&pkt) {
                                    Ok(()) => {
                                        failure =
                                            drain(dec.backend_mut(), &pool, &mut frames).err();
                                    }
                                    Err(e) => failure = Some(e.to_string()),
                                }
                            }
                            demux.unref_packet();
                        }
                        Ok(None) => break,
                        Err(e) => {
                            println!("  ! 读包失败：{e}");
                            break;
                        }
                    }
                }
                // Exercise the end-of-stream path the engine uses on EOF.
                if failure.is_none() && frames.len() < 30 {
                    match dec.flush() {
                        Ok(()) => failure = drain(dec.backend_mut(), &pool, &mut frames).err(),
                        Err(e) => failure = Some(e.to_string()),
                    }
                }
                let elapsed = started.elapsed();
                let (w, h) = dec.output_size();
                let expected = w * h * 4;
                let sized = frames.iter().all(|(_, b)| b.len() >= expected);
                let monotonic = frames.windows(2).all(|p| p[0].0 <= p[1].0);
                // Sampled checksum: enough to catch a wrong pixel layout or a
                // conversion regression when comparing backends, cheap enough
                // to run on every self-test.
                let checksum = checksum_frames(&frames);
                let message = match &failure {
                    Some(e) => format!("解码失败：{e}"),
                    None => format!(
                        "{} · {} 帧 {}×{} RGBA · {} 包 · {:.1} ms/帧 · 时间戳{} · 校验 {checksum:016x}",
                        dec.name(),
                        frames.len(),
                        w,
                        h,
                        packets,
                        elapsed.as_secs_f64() * 1000.0 / frames.len().max(1) as f64,
                        if monotonic { "递增" } else { "乱序" },
                    ),
                };
                report(
                    failure.is_none() && !frames.is_empty() && sized && w > 0 && h > 0,
                    "视频解码",
                    message,
                    &mut failures,
                );

                // ---- 3. filter chain on a real frame
                if let Some((_, buf)) = frames.first() {
                    let mut chain = video::FilterChain::new();
                    let mut filtered = buf[..expected].to_vec();
                    let before = mean_luma(&filtered);
                    let params = VideoFilters {
                        brightness: 1.4,
                        ..Default::default()
                    };
                    chain.apply(&params, &mut filtered, w, h);
                    let after = mean_luma(&filtered);
                    report(
                        after > before + 1.0,
                        "滤镜链路",
                        format!("亮度 1.0→1.4：平均亮度 {before:.1}→{after:.1}"),
                        &mut failures,
                    );
                }
            }
            Err(e) => report(
                false,
                "视频解码",
                format!("打开解码器失败：{e}"),
                &mut failures,
            ),
        }
    } else {
        report(
            true,
            "视频解码",
            "该文件无视频流（跳过）".into(),
            &mut failures,
        );
    }

    // ---- 4. audio (separate pass so the video pass above stays simple)
    if info.has_audio {
        match audio_pass(path) {
            Ok((frames, peak, rms, elapsed)) => report(
                frames > 0,
                "音频解码",
                format!(
                    "{} 采样帧（立体声）· 峰值 {:.2} · RMS {:.3} · {:.0} ms",
                    frames,
                    peak,
                    rms,
                    elapsed.as_secs_f64() * 1000.0
                ),
                &mut failures,
            ),
            Err(e) => report(false, "音频解码", format!("失败：{e}"), &mut failures),
        }
    } else {
        report(
            true,
            "音频解码",
            "该文件无音频流（跳过）".into(),
            &mut failures,
        );
    }

    // ---- 5. audio device + clock wiring
    // The player derives media time from the callback's frame counter, so a
    // device that opens but never pulls frames would freeze the UI clock. Feed
    // it 250 ms of silence and check that the shared counter moved.
    let clock = crate::audio::AudioClock {
        played: Arc::new(AtomicU64::new(0)),
        running: Arc::new(AtomicBool::new(false)),
        reset: Arc::new(AtomicU64::new(0)),
    };
    match crate::audio::AudioSink::open(0, 250, clock.clone()) {
        Ok((sink, mut handle)) => {
            println!(
                "✓ 音频设备 — {} @ {} Hz / {} ch，环形缓冲 {} 帧",
                sink.device_name,
                sink.rate,
                sink.control.channels,
                handle.buffered_frames()
            );
            let frames = (sink.rate as usize / 4).max(512);
            handle.push(&vec![0.0f32; frames * 2]);
            clock.running.store(true, AtomicOrdering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(180));
            clock.running.store(false, AtomicOrdering::Relaxed);
            let played = clock.played.load(AtomicOrdering::Relaxed);
            if played > 0 {
                println!("✓ 音频时钟 — 180 ms 内回调消费 {played} 帧，引擎时钟可推进");
            } else {
                println!(
                    "• 音频时钟 — 设备未在拉取数据（无 PulseAudio/PipeWire 会话时正常），\
                     界面此时仍能播放视频"
                );
            }
        }
        Err(e) => println!("• 音频设备 — 不可用（{e}），界面仍可播放视频"),
    }

    // ---- 6. subtitles next to the file
    let subs = subtitle::discover(path, true);
    if subs.is_empty() {
        println!("• 字幕 — 目录内没有字幕文件（用 --selftest 前可先放一个 .srt）");
    } else {
        for p in subs.iter().take(4) {
            match subtitle::Track::load(p) {
                Ok(t) => println!(
                    "✓ 字幕解析 — {}（{}）{} 条，首条 {:.2}s",
                    t.display_name(),
                    t.format.label(),
                    t.cues.len(),
                    t.cues
                        .first()
                        .map(|c| c.start_ms as f64 / 1000.0)
                        .unwrap_or(0.0)
                ),
                Err(e) => {
                    println!("✗ 字幕解析 — {}：{e}", p.display());
                    failures += 1;
                }
            }
        }
    }

    println!();
    if failures == 0 {
        println!("结论：全部检查通过");
        0
    } else {
        println!("结论：{failures} 项失败");
        1
    }
}

/// Decode ~1 second of audio and return (frames, peak, rms, elapsed).
fn audio_pass(path: &Path) -> Result<(usize, f32, f32, std::time::Duration), String> {
    let mut demux = Demuxer::open(path)?;
    let ai = demux.audio_index.ok_or_else(|| "没有音频流".to_string())?;
    let par = demux.codecpar(ai);
    let mut dec = AudioDecoder::open(par, 48_000, 2)?;
    let mut samples: Vec<f32> = Vec::new();
    let started = Instant::now();
    let mut packets = 0;
    while samples.len() < 48_000 * 2 && packets < 800 {
        match demux.read_packet()? {
            Some(idx) => {
                packets += 1;
                if idx == ai {
                    dec.send_packet(demux.packet_ptr())?;
                    dec.receive_samples(&mut samples)?;
                }
                demux.unref_packet();
            }
            None => break,
        }
    }
    let peak = samples.iter().fold(0.0f32, |a, b| a.max(b.abs()));
    let rms = if samples.is_empty() {
        0.0
    } else {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    };
    Ok((samples.len() / 2, peak, rms, started.elapsed()))
}

fn mean_luma(rgba: &[u8]) -> f64 {
    if rgba.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0f64;
    for px in rgba.chunks_exact(4) {
        sum += 0.299 * px[0] as f64 + 0.587 * px[1] as f64 + 0.114 * px[2] as f64;
    }
    sum / (rgba.len() / 4) as f64
}

fn report(ok: bool, label: &str, detail: String, failures: &mut u32) {
    println!("{} {label} — {detail}", if ok { "✓" } else { "✗" });
    if !ok {
        *failures += 1;
    }
}

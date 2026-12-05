//! Headless decode benchmark (`onyx --bench FILE`).
//!
//! Decodes as fast as the machine allows and reports send-to-frame latency,
//! CPU time and throughput for whichever backend the normal policy selects.
//! Timing at this level isolates the decoder from the player's clock;
//! playback-side drops are reported by the engine when a file ends (see the
//! log line "播放结束"). CPU time per frame is the metric to compare across
//! machines: wall time and latency move with whatever else the host is doing.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use crate::config::resolve_threads;
use crate::media::{DecoderChoice, Demuxer, EncodedPacket, FramePool, VideoPath};

/// CPU seconds (user + system) consumed by this process so far.
fn cpu_seconds() -> f64 {
    // SAFETY: getrusage only writes into the struct we pass; RUSAGE_SELF is
    // always a valid 'who' value.
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) != 0 {
            return 0.0;
        }
        usage.ru_utime.tv_sec as f64
            + usage.ru_utime.tv_usec as f64 / 1e6
            + usage.ru_stime.tv_sec as f64
            + usage.ru_stime.tv_usec as f64 / 1e6
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx]
}

/// Run the benchmark; returns a process exit code.
pub fn run(path: &Path) -> i32 {
    let mut demux = match Demuxer::open(path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("无法打开 {}: {e}", path.display());
            return 1;
        }
    };
    let Some(vi) = demux.video_index else {
        eprintln!("没有视频流");
        return 1;
    };
    let info = demux.info.clone();
    let par = demux.codecpar(vi);
    let tb = demux.time_base(vi);
    let start_us = demux.start_us();

    // Decode with the same thread count playback would use, so the numbers are
    // not flattered by an "auto" that differs from the player. The env override
    // exists for thread-scaling measurements.
    let threads = std::env::var("ONYX_BENCH_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| resolve_threads(0));
    // Hardware decoding is off in the player by default, but a benchmark of
    // the VA-API/NVDEC path is exactly what this harness is for.
    let hw_enabled = std::env::var("ONYX_BENCH_HW")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let mut dec = match VideoPath::open(
        par,
        tb,
        start_us,
        hw_enabled,
        threads,
        DecoderChoice::Auto,
        None,
    ) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("打开解码器失败: {e}");
            return 1;
        }
    };

    let pool = FramePool::new(8);
    let mut frames = 0usize;
    let mut packets = 0usize;
    // Send instant per packet PTS, so a frame's latency is measured from the
    // packet that carried it rather than from whichever packet happens to be
    // in flight when a batch of frames is drained.
    let mut sent_at: HashMap<i64, Instant> = HashMap::new();
    let mut latency_ms: Vec<f64> = Vec::new();
    let cpu_start = cpu_seconds();
    let wall_start = Instant::now();

    loop {
        match demux.read_packet() {
            Ok(Some(idx)) => {
                if idx == vi {
                    packets += 1;
                    let raw = demux.packet_ptr();
                    // SAFETY: the demuxer owns the packet until unref below.
                    let ts = unsafe { (*raw).pts };
                    let pts_us = if ts == i64::MIN {
                        -1
                    } else {
                        (ts as f64 * tb.num as f64 / tb.den as f64 * 1e6) as i64 - start_us
                    };
                    let pkt = unsafe { EncodedPacket::new(raw, pts_us) };
                    let t0 = Instant::now();
                    if pts_us >= 0 {
                        sent_at.insert(pts_us, t0);
                    }
                    if let Err(e) = dec.send_packet(&pkt) {
                        eprintln!("送包失败: {e}");
                        return 1;
                    }
                    loop {
                        match dec.receive_frame(&pool) {
                            Ok(Some(frame)) => {
                                frames += 1;
                                let start = sent_at.remove(&frame.pts_us).unwrap_or(t0);
                                latency_ms.push(start.elapsed().as_secs_f64() * 1000.0);
                            }
                            Ok(None) => break,
                            Err(e) => {
                                eprintln!("取帧失败: {e}");
                                return 1;
                            }
                        }
                    }
                }
                demux.unref_packet();
            }
            Ok(None) => break,
            Err(e) => {
                eprintln!("读包失败: {e}");
                return 1;
            }
        }
    }

    // Drain whatever the decoder still holds.
    if let Err(e) = dec.flush() {
        eprintln!("刷新失败: {e}");
    }
    let flush_start = Instant::now();
    loop {
        match dec.receive_frame(&pool) {
            Ok(Some(frame)) => {
                frames += 1;
                let start = sent_at.remove(&frame.pts_us).unwrap_or(flush_start);
                latency_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            Ok(None) => break,
            Err(e) => {
                eprintln!("取帧失败: {e}");
                break;
            }
        }
    }

    let wall = wall_start.elapsed().as_secs_f64();
    let cpu = cpu_seconds() - cpu_start;
    latency_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let latency_avg = if latency_ms.is_empty() {
        0.0
    } else {
        latency_ms.iter().sum::<f64>() / latency_ms.len() as f64
    };
    let realtime = info.duration_secs / wall.max(1e-9);

    println!(
        "素材   {}  {}x{}  {} fps  {}",
        info.title, info.width, info.height, info.fps, info.video_codec
    );
    println!("后端   {}（{threads} 线程）", dec.name());
    println!(
        "帧数   {frames} 帧 / {packets} 包（时长 {:.2}s）",
        info.duration_secs
    );
    println!("耗时   {wall:.3}s");
    println!(
        "延迟   送包→出帧 平均 {latency_avg:.2} ms   p50 {:.2}   p95 {:.2}   p99 {:.2}",
        percentile(&latency_ms, 0.50),
        percentile(&latency_ms, 0.95),
        percentile(&latency_ms, 0.99)
    );
    println!(
        "吞吐   {:.1} fps   实时余量 {realtime:.2}x",
        frames as f64 / wall.max(1e-9)
    );
    // CPU seconds per frame is the load-independent metric: on a contended
    // host wall time (and thus the percentage above) swings with how much CPU
    // the scheduler hands out, while the work done per frame stays put.
    println!(
        "CPU    {:.1}%（单进程，含 swscale 与 RGBA 转换）  {:.2} ms CPU/帧",
        cpu / wall.max(1e-9) * 100.0,
        cpu * 1000.0 / frames.max(1) as f64
    );
    0
}

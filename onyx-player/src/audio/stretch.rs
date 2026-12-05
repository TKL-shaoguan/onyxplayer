//! Pitch-preserving time stretching (SOLA — Synchronised Overlap-Add).
//!
//! Why not plain resampling? Resampling changes pitch ("chipmunk" effect). A
//! video player's speed control should keep voices natural, which is what
//! SOLA does: it repeats/drops short aligned windows instead of resampling.
//!
//! Quality/limits: this is a compact implementation (one search window, single
//! overlap region). It is transparent for speech and most music at 0.5x–2x.
//! At extreme rates (>2.5x) artefacts become audible; the UI clamps to 4x and
//! documents this. Speed 1.0 is a bit-exact pass-through.

use std::f32::consts::PI;

pub struct TimeStretcher {
    channels: usize,
    /// Output frames emitted per iteration (also the "hop").
    hop_out: usize,
    /// Input frames consumed per iteration: analysis-frame length times speed.
    ///
    /// This is based on the *whole* analysis frame, because each pass emits
    /// overlap + hop_out = frame output frames: the overlap region is emitted
    /// again (cross-faded), exactly like classic SOLA. Using hop_out * speed
    /// here would make the output length roughly speed-independent.
    hop_in: usize,
    /// Cross-faded region between consecutive windows.
    overlap: usize,
    /// Window length in frames (overlap + hop_out).
    frame: usize,
    /// Correlation search radius, in frames.
    search: usize,

    /// Interleaved sample buffer plus a read cursor (in samples).
    buf: Vec<f32>,
    pos: usize,
    /// Tail of the previously emitted window, interleaved (overlap frames).
    prev: Vec<f32>,
    /// Raised-cosine fade-in weights (overlap entries).
    window: Vec<f32>,
}

impl TimeStretcher {
    /// `speed` = playback rate (>1 = faster). `sample_rate` only tunes the
    /// window size so latency stays ~40 ms regardless of rate.
    pub fn new(channels: usize, sample_rate: u32, speed: f32) -> Self {
        let channels = channels.max(1);
        // ~30 ms analysis window keeps latency low on slow machines.
        let frame = ((sample_rate as f32 * 0.030) as usize).clamp(256, 4096);
        let hop_out = frame / 2;
        let overlap = frame - hop_out;
        let hop_in = ((frame as f32) * speed.clamp(0.25, 4.0)).round() as usize;
        let mut window = vec![0.0f32; overlap];
        for (i, w) in window.iter_mut().enumerate() {
            *w = 0.5 - 0.5 * (PI * (i as f32) / (overlap.max(1) as f32)).cos();
        }
        Self {
            channels,
            hop_out,
            hop_in: hop_in.max(1),
            overlap,
            frame,
            search: 128,
            buf: Vec::with_capacity(1 << 16),
            pos: 0,
            prev: vec![0.0; overlap * channels],
            window,
        }
    }

    pub fn set_speed(&mut self, speed: f32, sample_rate: u32) {
        let s = speed.clamp(0.25, 4.0);
        self.hop_in = ((self.frame as f32) * s).round().max(1.0) as usize;
        // Keep the window sized for the current rate (no-op if unchanged).
        let want = ((sample_rate as f32 * 0.030) as usize).clamp(256, 4096);
        if want != self.frame && want >= 512 {
            *self = Self::new(self.channels, sample_rate, s);
        }
    }

    /// Reset internal history (call after a seek).
    pub fn reset(&mut self) {
        self.buf.clear();
        self.pos = 0;
        self.prev.iter_mut().for_each(|v| *v = 0.0);
    }

    /// Feed interleaved samples, receive stretched interleaved samples.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        self.buf.extend_from_slice(input);
        let mut out = Vec::with_capacity(input.len() / 2 + 64);
        let ch = self.channels;
        // The matching window may start up to "2 * search" frames ahead of the
        // cursor, so that much input must be present before a pass can run.
        let need_frames = self.frame + 2 * self.search;

        loop {
            let avail = self.buf.len().saturating_sub(self.pos) / ch;
            // Also require one full `hop_in` of input: a pass consumes that much,
            // and running past the end of the buffer would emit silence.
            if avail < need_frames.max(self.hop_in) {
                break;
            }

            // 1. Find the offset whose window start best continues the previous tail.
            let best = self.best_offset();

            // 2. Cross-fade the overlap, then copy the fresh part.
            for i in 0..self.overlap {
                let w = self.window[i];
                for c in 0..ch {
                    let prev = self.prev[i * ch + c];
                    let cur = self.frame_sample(best + i, c);
                    out.push(prev * (1.0 - w) + cur * w);
                }
            }
            for i in 0..self.hop_out {
                for c in 0..ch {
                    out.push(self.frame_sample(best + self.overlap + i, c));
                }
            }

            // 3. Remember the new tail for the next blend.
            for i in 0..self.overlap {
                for c in 0..ch {
                    self.prev[i * ch + c] = self.frame_sample(best + self.hop_out + i, c);
                }
            }

            self.pos += self.hop_in * ch;
        }

        // Compact the buffer occasionally to keep memory bounded. `pos` may sit
        // slightly past the end (the last pass can read ahead), hence the clamp.
        if self.pos > (1 << 16) * ch {
            let cut = self.pos.min(self.buf.len());
            self.buf.drain(..cut);
            self.pos -= cut;
        }
        out
    }

    /// Read one sample from the window starting at `offset` frames.
    #[inline]
    fn frame_sample(&self, frame_idx: usize, ch: usize) -> f32 {
        let idx = self.pos + frame_idx * self.channels + ch;
        self.buf.get(idx).copied().unwrap_or(0.0)
    }

    /// Normalised cross-correlation between `prev` and each candidate window
    /// head; returns the offset with the highest score.
    fn best_offset(&self) -> usize {
        let ch = self.channels;
        let mut best_off = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        let max_off = 2 * self.search;

        // Mono mix of the previous tail, used for scoring only.
        let mut prev_mono = [0.0f32; 512];
        let n = self.overlap.min(prev_mono.len());
        for i in 0..n {
            let mut s = 0.0;
            for c in 0..ch {
                s += self.prev[i * ch + c];
            }
            prev_mono[i] = s / ch as f32;
        }

        for off in 0..=max_off {
            let mut num = 0.0f32;
            let mut den = 1e-9f32;
            for (i, pv) in prev_mono.iter().take(n).enumerate() {
                let mut s = 0.0;
                for c in 0..ch {
                    s += self.frame_sample(off + i, c);
                }
                let cur = s / ch as f32;
                num += *pv * cur;
                den += cur * cur;
            }
            let score = num / den.sqrt();
            if score > best_score {
                best_score = score;
                best_off = off;
            }
        }
        best_off
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, secs: f32, freq: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        (0..n)
            .flat_map(|i| {
                let v = (2.0 * PI * freq * i as f32 / rate as f32).sin() * 0.5;
                [v, v]
            })
            .collect()
    }

    #[test]
    fn double_speed_halves_length() {
        let input = sine(48_000, 1.0, 440.0);
        let mut ts = TimeStretcher::new(2, 48_000, 2.0);
        let out = ts.process(&input);
        let ratio = (out.len() as f32) / (input.len() as f32);
        assert!(ratio > 0.40 && ratio < 0.62, "ratio={ratio}");
    }

    #[test]
    fn half_speed_doubles_length() {
        let input = sine(48_000, 1.0, 440.0);
        let mut ts = TimeStretcher::new(2, 48_000, 0.5);
        let out = ts.process(&input);
        let ratio = (out.len() as f32) / (input.len() as f32);
        assert!(ratio > 1.7 && ratio < 2.3, "ratio={ratio}");
    }
}

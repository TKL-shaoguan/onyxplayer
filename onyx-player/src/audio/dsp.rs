//! Real-time audio DSP: smoothed gain + a 10-band peaking equalizer.
//!
//! Everything here is allocation-free after construction, because it runs
//! inside the audio callback where malloc is forbidden (it can block and cause
//! drop-outs). Coefficients are recomputed only when the user moves a slider,
//! not per sample.

use std::f32::consts::PI;

/// Biquad coefficients in transposed direct form II.
#[derive(Debug, Clone, Copy)]
pub struct Coeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coeffs {
    /// RBJ cookbook peaking EQ.
    pub fn peaking(sample_rate: f32, freq: f32, q: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (freq / sample_rate).clamp(20.0 / sample_rate, 0.45);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha / a;

        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * cos_w0) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha / a) / a0,
        }
    }

    #[inline]
    fn process(&self, x: f32, z1: &mut f32, z2: &mut f32) -> f32 {
        let y = self.b0 * x + *z1;
        *z1 = self.b1 * x - self.a1 * y + *z2;
        *z2 = self.b2 * x - self.a2 * y;
        y
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct State {
    z1: f32,
    z2: f32,
}

/// One peaking band per channel.
const BANDS: usize = crate::config::EQ_BANDS.len();

/// 10-band equalizer with per-channel state.
pub struct Equalizer {
    sample_rate: f32,
    coeffs: [Coeffs; BANDS],
    /// `state[channel][band]`
    state: Vec<[State; BANDS]>,
    pub enabled: bool,
}

impl Equalizer {
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let mut eq = Self {
            sample_rate,
            coeffs: [Coeffs::peaking(48_000.0, 1000.0, 1.0, 0.0); BANDS],
            state: vec![[State::default(); BANDS]; channels.max(1)],
            enabled: false,
        };
        eq.set_gains(&[0.0; BANDS]);
        eq
    }

    /// Recompute coefficients. Gains are in dB (-24..=24).
    pub fn set_gains(&mut self, gains: &[f32; BANDS]) {
        for (i, g) in gains.iter().enumerate() {
            // A zero gain is still a valid peaking filter with 0 dB (identity-ish);
            // recomputing is cheap and avoids state discontinuities.
            self.coeffs[i] = Coeffs::peaking(self.sample_rate, crate::config::EQ_BANDS[i], 1.0, *g);
        }
        // Clear state so a big gain change cannot ring.
        for ch in self.state.iter_mut() {
            *ch = [State::default(); BANDS];
        }
    }

    #[inline]
    pub fn process(&mut self, channel: usize, mut x: f32) -> f32 {
        if !self.enabled {
            return x;
        }
        let Some(states) = self.state.get_mut(channel) else {
            return x;
        };
        for band in 0..BANDS {
            let s = &mut states[band];
            x = self.coeffs[band].process(x, &mut s.z1, &mut s.z2);
        }
        x
    }
}

/// Gain with a one-pole smoother so volume changes never click.
pub struct SmoothGain {
    current: f32,
    target: f32,
    /// Per-sample approach coefficient (~15 ms time constant at 48 kHz).
    coeff: f32,
}

impl SmoothGain {
    pub fn new(sample_rate: f32) -> Self {
        let tau = 0.015;
        Self {
            current: 1.0,
            target: 1.0,
            coeff: 1.0 - (-1.0 / (tau * sample_rate)).exp(),
        }
    }

    pub fn set_target(&mut self, v: f32) {
        self.target = v.clamp(0.0, 2.0);
    }

    /// Snap immediately (used after a seek to avoid a ramp from stale state).
    pub fn reset(&mut self, v: f32) {
        self.current = v;
        self.target = v;
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        self.current += (self.target - self.current) * self.coeff;
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq_passthrough_at_zero_gain() {
        let mut eq = Equalizer::new(48_000.0, 2);
        eq.enabled = true;
        eq.set_gains(&[0.0; BANDS]);
        // A DC-ish input should stay close to itself (peaking filters are flat at 0 dB).
        let mut last = 0.0;
        for _ in 0..2000 {
            last = eq.process(0, 0.5);
        }
        assert!((last - 0.5).abs() < 0.05, "last={last}");
    }

    #[test]
    fn smooth_gain_converges() {
        let mut g = SmoothGain::new(48_000.0);
        g.set_target(0.0);
        for _ in 0..48_000 {
            g.next();
        }
        assert!(g.next() < 0.01);
    }
}

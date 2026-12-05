//! CPU video filter chain (brightness / contrast / gamma / saturation /
//! grayscale / sharpen) operating on packed RGBA8 frames.
//!
//! Design notes:
//! * Tone mapping is baked into a 256-entry LUT, so per-pixel cost is one
//!   lookup per channel instead of `powf`.
//! * The whole chain is skipped when the parameters are neutral (`is_identity`),
//!   which is the common case and matters a lot on low-end CPUs.
//! * Sharpen needs a source copy; we keep a reusable scratch buffer so steady
//!   state playback does not allocate per frame.

use crate::config::VideoFilters;

pub struct FilterChain {
    lut: [u8; 256],
    scratch: Vec<u8>,
}

impl Default for FilterChain {
    fn default() -> Self {
        Self {
            lut: std::array::from_fn(|i| i as u8),
            scratch: Vec::new(),
        }
    }
}

impl FilterChain {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply `params` to `rgba` (width*height*4 bytes).
    pub fn apply(&mut self, params: &VideoFilters, rgba: &mut [u8], width: usize, height: usize) {
        if params.is_identity() || width == 0 || height == 0 {
            return;
        }
        let expected = width * height * 4;
        if rgba.len() < expected {
            return;
        }

        self.build_lut(params);

        // ---- pass 1: LUT + saturation/grayscale
        let sat = params.saturation;
        let gray_mix = params.grayscale;
        let need_color = (sat - 1.0).abs() > 1e-4 || gray_mix > 1e-4;
        for px in rgba[..expected].chunks_exact_mut(4) {
            let r = self.lut[px[0] as usize];
            let g = self.lut[px[1] as usize];
            let b = self.lut[px[2] as usize];
            if need_color {
                let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
                let mut nr = luma + (r as f32 - luma) * sat;
                let mut ng = luma + (g as f32 - luma) * sat;
                let mut nb = luma + (b as f32 - luma) * sat;
                if gray_mix > 0.0 {
                    nr = nr + (luma - nr) * gray_mix;
                    ng = ng + (luma - ng) * gray_mix;
                    nb = nb + (luma - nb) * gray_mix;
                }
                px[0] = nr.clamp(0.0, 255.0) as u8;
                px[1] = ng.clamp(0.0, 255.0) as u8;
                px[2] = nb.clamp(0.0, 255.0) as u8;
            } else {
                px[0] = r;
                px[1] = g;
                px[2] = b;
            }
        }

        // ---- pass 2: unsharp mask
        if params.sharpen > 0.0001 {
            self.sharpen(rgba, width, height, params.sharpen);
        }
    }

    fn build_lut(&mut self, p: &VideoFilters) {
        let gamma_inv = 1.0 / p.gamma.max(0.01);
        for (i, slot) in self.lut.iter_mut().enumerate() {
            let v = i as f32 / 255.0;
            // contrast around mid-grey, then brightness, then gamma
            let mut out = (v - 0.5) * p.contrast + 0.5;
            out *= p.brightness;
            out = out.clamp(0.0, 1.0).powf(gamma_inv);
            *slot = (out * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
    }

    /// 3x3 unsharp: `out = src*(1+4k) - k*(up+down+left+right)`.
    fn sharpen(&mut self, rgba: &mut [u8], width: usize, height: usize, amount: f32) {
        let len = width * height * 4;
        self.scratch.clear();
        self.scratch.extend_from_slice(&rgba[..len]);
        let src = &self.scratch;
        let k = amount.clamp(0.0, 2.0);

        // Interior pixels only: the border keeps its tone-mapped value, which is
        // visually invisible and avoids branch-heavy edge handling.
        for y in 1..height.saturating_sub(1) {
            for x in 1..width.saturating_sub(1) {
                let i = (y * width + x) * 4;
                for c in 0..3 {
                    let center = src[i + c] as f32;
                    let up = src[i - width * 4 + c] as f32;
                    let down = src[i + width * 4 + c] as f32;
                    let left = src[i - 4 + c] as f32;
                    let right = src[i + 4 + c] as f32;
                    let v = center * (1.0 + 4.0 * k) - k * (up + down + left + right);
                    rgba[i + c] = v.clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_noop() {
        let mut f = FilterChain::new();
        let mut px = vec![10u8, 20, 30, 255, 200, 100, 50, 255];
        let orig = px.clone();
        f.apply(&VideoFilters::default(), &mut px, 2, 1);
        assert_eq!(px, orig);
    }

    #[test]
    fn brightness_raises_values() {
        let mut f = FilterChain::new();
        let mut px = vec![100u8, 100, 100, 255];
        let p = VideoFilters {
            brightness: 1.5,
            ..Default::default()
        };
        f.apply(&p, &mut px, 1, 1);
        assert!(px[0] > 100);
    }

    #[test]
    fn grayscale_equalises_channels() {
        let mut f = FilterChain::new();
        let mut px = vec![255u8, 0, 0, 255];
        let p = VideoFilters {
            grayscale: 1.0,
            ..Default::default()
        };
        f.apply(&p, &mut px, 1, 1);
        assert_eq!(px[0], px[1]);
        assert_eq!(px[1], px[2]);
    }
}

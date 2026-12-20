use crate::models::EQ_BANDS_HZ;
use std::f32::consts::PI;

/// Direct Form II Transposed biquad filter for a single peaking EQ band.
#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn set_peaking(&mut self, sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) {
        if gain_db.abs() < 0.01 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let freq = freq_hz.min(sample_rate * 0.48).max(10.0);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let omega = 2.0 * PI * freq / sample_rate;
        let sin_w = omega.sin();
        let cos_w = omega.cos();
        let alpha = sin_w / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w;
        let a2 = 1.0 - alpha / a;

        let inv_a0 = 1.0 / a0;
        self.b0 = b0 * inv_a0;
        self.b1 = b1 * inv_a0;
        self.b2 = b2 * inv_a0;
        self.a1 = a1 * inv_a0;
        self.a2 = a2 * inv_a0;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// Maximum supported audio channels (up to 7.1 surround) with zero heap allocations.
const MAX_EQ_CHANNELS: usize = 8;

/// 10-band multi-channel peaking equalizer bank.
#[derive(Debug, Clone)]
pub struct TenBandEq {
    sample_rate: f32,
    channels: usize,
    gains_db: [f32; 10],
    enabled: bool,
    /// [band][channel]
    filters: [[Biquad; MAX_EQ_CHANNELS]; 10],
}

impl TenBandEq {
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let mut eq = Self {
            sample_rate: sample_rate.max(8000.0),
            channels: channels.clamp(1, MAX_EQ_CHANNELS),
            gains_db: [0.0; 10],
            enabled: false,
            filters: [[Biquad::default(); MAX_EQ_CHANNELS]; 10],
        };
        eq.recompute();
        eq
    }

    pub fn update(&mut self, enabled: bool, gains_db: [f32; 10], sample_rate: f32) {
        let sr = sample_rate.max(8000.0);
        let sr_changed = (self.sample_rate - sr).abs() >= 1.0;
        let toggled = self.enabled != enabled;
        if !toggled && self.gains_db == gains_db && !sr_changed {
            return;
        }
        self.enabled = enabled;
        self.gains_db = gains_db;
        self.sample_rate = sr;
        if sr_changed || toggled {
            self.reset();
        }
        self.recompute();
    }

    fn recompute(&mut self) {
        // Constant-Q peaking filters tuned for smooth octave-spaced bands.
        const Q: f32 = 1.414;
        for (i, &freq) in EQ_BANDS_HZ.iter().enumerate() {
            let gain = self.gains_db[i].clamp(-12.0, 12.0);
            for ch in 0..self.channels {
                self.filters[i][ch].set_peaking(self.sample_rate, freq, Q, gain);
            }
        }
    }

    #[inline]
    pub fn process_sample(&mut self, sample: f32, channel: usize) -> f32 {
        if !self.enabled {
            return sample;
        }
        let ch = channel.min(self.channels - 1);
        let mut y = sample;
        for band in &mut self.filters {
            y = band[ch].process(y);
        }
        // Soft clamp prevents harsh digital clipping on high positive boosts.
        y.clamp(-1.0, 1.0)
    }

    pub fn reset(&mut self) {
        for band in &mut self.filters {
            for f in band {
                f.reset();
            }
        }
    }

    #[allow(dead_code)]
    pub fn channels(&self) -> usize {
        self.channels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_eq_passes_signal_unchanged() {
        let mut eq = TenBandEq::new(48000.0, 2);
        eq.update(true, [0.0; 10], 48000.0);
        let input = 0.42_f32;
        let output = eq.process_sample(input, 0);
        assert!((output - input).abs() < 1e-5);
    }

    #[test]
    fn disabled_eq_is_transparent() {
        let mut eq = TenBandEq::new(48000.0, 2);
        eq.update(false, [12.0; 10], 48000.0);
        assert_eq!(eq.process_sample(0.25, 0), 0.25);
    }

    #[test]
    fn bass_boost_amplifies_low_frequency_sine() {
        let sr = 48000.0;
        let mut eq = TenBandEq::new(sr, 1);
        let mut gains = [0.0; 10];
        gains[0] = 9.0; // 32 Hz
        gains[1] = 9.0; // 64 Hz
        eq.update(true, gains, sr);

        let mut in_energy = 0.0_f32;
        let mut out_energy = 0.0_f32;
        for i in 0..4800 {
            let t = i as f32 / sr;
            let x = 0.2 * (2.0 * PI * 60.0 * t).sin();
            let y = eq.process_sample(x, 0);
            if i > 1000 {
                in_energy += x * x;
                out_energy += y * y;
            }
        }
        assert!(out_energy > in_energy * 2.0, "expected bass boost amplification");
    }
}

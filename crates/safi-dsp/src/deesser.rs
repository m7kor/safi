use crate::biquad::Biquad;
use safi_core::{db_to_linear, linear_to_db};

/// True split-band De-esser with a 2nd-order crossover at `5.2 kHz`.
/// Leaves low/mid vowel energy (`< 5.2 kHz`) untouched and applies dynamic gain
/// reduction **only** to the sibilant high band (`>= 5.2 kHz`).
/// `last_gain_reduction_db()` reports the exact attenuation applied to the high band.
pub struct DeEsser {
    lp: Biquad,
    env_attack_coeff: f32,
    env_release_coeff: f32,
    gain_attack_coeff: f32,
    gain_release_coeff: f32,
    env_db: f32,
    high_gain: f32,
    last_gr_db: f32,
}

impl DeEsser {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        // 2nd-order Butterworth low-pass at 5.2 kHz; complementary high = x - low
        // guarantees exact reconstruction (`low + high == x`) when `high_gain == 1.0`.
        let mut lp = Biquad::identity();
        set_lowpass_2nd(&mut lp, sr, 5200.0, std::f32::consts::FRAC_1_SQRT_2);

        Self {
            lp,
            env_attack_coeff: 1.0 - (-1.0 / (0.0015 * sr)).exp(),
            env_release_coeff: 1.0 - (-1.0 / (0.050 * sr)).exp(),
            gain_attack_coeff: 1.0 - (-1.0 / (0.002 * sr)).exp(),
            gain_release_coeff: 1.0 - (-1.0 / (0.065 * sr)).exp(),
            env_db: -120.0,
            high_gain: 1.0,
            last_gr_db: 0.0,
        }
    }

    /// Exact gain reduction currently applied to the sibilant high band (in dB, `<= 0.0`).
    #[inline]
    pub fn last_gain_reduction_db(&self) -> f32 {
        self.last_gr_db
    }

    #[inline]
    pub fn process(&mut self, sample: f32, threshold_db: f32, amount: f32) -> f32 {
        let amt = amount.clamp(0.0, 1.0);
        let low = self.lp.process(sample);
        let high = sample - low;

        let sib_db = linear_to_db(high.abs());
        let env_coeff = if sib_db > self.env_db {
            self.env_attack_coeff
        } else {
            self.env_release_coeff
        };
        self.env_db += (sib_db - self.env_db) * env_coeff;

        let over_db = (self.env_db - threshold_db).max(0.0);
        let target_gr_db = -(over_db * amt).clamp(0.0, 18.0);
        let target_gain = db_to_linear(target_gr_db);

        let g_coeff = if target_gain < self.high_gain {
            self.gain_attack_coeff
        } else {
            self.gain_release_coeff
        };
        self.high_gain += (target_gain - self.high_gain) * g_coeff;
        // Report the ACTUAL applied attenuation (matches `high * self.high_gain`).
        self.last_gr_db = linear_to_db(self.high_gain).min(0.0);

        low + high * self.high_gain
    }

    pub fn reset(&mut self) {
        self.lp.reset();
        self.env_db = -120.0;
        self.high_gain = 1.0;
        self.last_gr_db = 0.0;
    }
}

fn set_lowpass_2nd(b: &mut Biquad, sample_rate: f32, cutoff_hz: f32, q: f32) {
    // Reuse highpass identity complement or set standard RBJ lowpass via peaking trick
    // Actually implement cleanly through Biquad::set_lowpass
    b.set_lowpass(sample_rate, cutoff_hz, q);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn vowel_200hz_passes_untouched_while_7khz_sibilance_attenuates() {
        let sr = 48_000.0;
        let mut d_low = DeEsser::new(sr);
        let mut d_high = DeEsser::new(sr);

        let mut low_out_max = 0.0_f32;
        let mut high_out_max = 0.0_f32;
        for i in 0..4800 {
            let low_in = 0.5 * (2.0 * PI * 200.0 * i as f32 / sr).sin();
            let high_in = 0.5 * (2.0 * PI * 7500.0 * i as f32 / sr).sin();
            let y_l = d_low.process(low_in, -24.0, 0.85);
            let y_h = d_high.process(high_in, -24.0, 0.85);
            if i >= 2400 {
                low_out_max = low_out_max.max(y_l.abs());
                high_out_max = high_out_max.max(y_h.abs());
            }
        }
        assert!(
            low_out_max > 0.47,
            "Low vowel was attenuated too much: {low_out_max}"
        );
        assert!(
            high_out_max < 0.30,
            "High sibilance was not reduced enough: {high_out_max}"
        );
        assert!(
            d_high.last_gain_reduction_db() < -3.0,
            "GR meter should reflect real attenuation: {}",
            d_high.last_gain_reduction_db()
        );
    }
}

use safi_core::{db_to_linear, linear_to_db};

/// EasyEffects-inspired smooth downward expander with sample-rate-derived attack/release
/// gain smoothing and 4 dB hysteresis so quiet speech endings remain natural.
pub struct DownwardExpander {
    env_attack_coeff: f32,
    env_release_coeff: f32,
    gain_attack_coeff: f32,
    gain_release_coeff: f32,
    env_db: f32,
    gain: f32,
    active: bool,
}

impl DownwardExpander {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        Self {
            env_attack_coeff: 1.0 - (-1.0 / (0.004 * sr)).exp(), // 4 ms detector attack
            env_release_coeff: 1.0 - (-1.0 / (0.140 * sr)).exp(), // 140 ms detector release
            gain_attack_coeff: 1.0 - (-1.0 / (0.005 * sr)).exp(), // 5 ms gain open
            gain_release_coeff: 1.0 - (-1.0 / (0.160 * sr)).exp(), // 160 ms smooth gain close
            env_db: -120.0,
            gain: 1.0,
            active: false,
        }
    }

    #[inline]
    pub fn process(&mut self, sample: f32, threshold_db: f32, ratio: f32) -> f32 {
        let level_db = linear_to_db(sample.abs());
        let env_coeff = if level_db > self.env_db {
            self.env_attack_coeff
        } else {
            self.env_release_coeff
        };
        self.env_db += (level_db - self.env_db) * env_coeff;

        // 4 dB hysteresis prevents chatter near threshold
        if self.env_db >= threshold_db {
            self.active = true;
        } else if self.env_db < threshold_db - 4.0 {
            self.active = false;
        }

        let r = ratio.max(1.0);
        let below_db = if self.active {
            0.0
        } else {
            (threshold_db - self.env_db).max(0.0)
        };
        // Standard downward expansion R:1: every 1 dB below threshold becomes R dB below,
        // so gain reduction is (R - 1) * (threshold - input), capped at -24 dB.
        let atten_db = -(below_db * (r - 1.0)).clamp(0.0, 24.0);
        let target_gain = db_to_linear(atten_db);

        let g_coeff = if target_gain > self.gain {
            self.gain_attack_coeff
        } else {
            self.gain_release_coeff
        };
        self.gain += (target_gain - self.gain) * g_coeff;
        sample * self.gain
    }

    pub fn reset(&mut self) {
        self.env_db = -120.0;
        self.gain = 1.0;
        self.active = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loud_speech_passes_cleanly_while_low_noise_is_attenuated() {
        let sr = 48_000.0;
        let mut exp = DownwardExpander::new(sr);
        let mut loud_out = 0.0_f32;
        for i in 0..4800 {
            let y = exp.process(0.4, -36.0, 3.0);
            if i > 2400 {
                loud_out = y;
            }
        }
        assert!(loud_out > 0.39, "Loud speech attenuated: {loud_out}");

        let mut quiet_out = 1.0_f32;
        for _ in 0..48_000 {
            quiet_out = exp.process(0.001, -36.0, 3.0); // -60 dBFS
        }
        assert!(quiet_out < 0.0004, "Low noise not reduced: {quiet_out}");
    }

    #[test]
    fn higher_ratio_applies_more_downward_expansion() {
        let sr = 48_000.0;
        let level = db_to_linear(-46.0); // 6 dB below -40 dBFS threshold
        let run = |ratio: f32| {
            let mut exp = DownwardExpander::new(sr);
            let mut out = 0.0_f32;
            for _ in 0..96_000 {
                out = exp.process(level, -40.0, ratio);
            }
            linear_to_db(out / level)
        };
        let gr_2 = run(2.0); // ~ -6 dB
        let gr_3 = run(3.0); // ~ -12 dB
        let gr_4 = run(4.0); // ~ -18 dB
        assert!((gr_2 + 6.0).abs() < 0.5, "2:1 expected ~-6 dB, got {gr_2}");
        assert!(
            (gr_3 + 12.0).abs() < 0.5,
            "3:1 expected ~-12 dB, got {gr_3}"
        );
        assert!(
            (gr_4 + 18.0).abs() < 0.5,
            "4:1 expected ~-18 dB, got {gr_4}"
        );
    }
}

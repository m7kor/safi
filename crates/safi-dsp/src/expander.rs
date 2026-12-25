use safi_core::{db_to_linear, linear_to_db};

/// EasyEffects-inspired smooth downward expander.
/// Gently attenuates low-level background noise below `threshold_db` without
/// slamming to zero mid-sentence like a hard noise gate.
pub struct DownwardExpander {
    attack_coeff: f32,
    release_coeff: f32,
    env_db: f32,
    gain: f32,
}

impl DownwardExpander {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        Self {
            attack_coeff: 1.0 - (-1.0 / (0.004 * sr)).exp(), // 4 ms smooth open
            release_coeff: 1.0 - (-1.0 / (0.140 * sr)).exp(), // 140 ms natural tail
            env_db: -120.0,
            gain: 1.0,
        }
    }

    #[inline]
    pub fn process(&mut self, sample: f32, threshold_db: f32, ratio: f32) -> f32 {
        let level_db = linear_to_db(sample.abs());
        let coeff = if level_db > self.env_db {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env_db += (level_db - self.env_db) * coeff;

        let r = ratio.max(1.0);
        let below_db = (threshold_db - self.env_db).max(0.0);
        // Cap maximum downward attenuation at -24 dB so transitions always stay organic.
        let atten_db = -(below_db * (1.0 - 1.0 / r)).clamp(0.0, 24.0);
        let target_gain = db_to_linear(atten_db);
        self.gain += (target_gain - self.gain) * 0.08;
        sample * self.gain
    }

    pub fn reset(&mut self) {
        self.env_db = -120.0;
        self.gain = 1.0;
    }
}

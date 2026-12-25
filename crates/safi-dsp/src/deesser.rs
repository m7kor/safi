use crate::biquad::Biquad;
use safi_core::linear_to_db;

/// EasyEffects-inspired split-band De-esser targeting vocal sibilance (`~5.8 kHz`).
/// Detects excess harsh `s / sh / س / ش` energy and smoothly ducks only the sibilant band.
pub struct DeEsser {
    sib_filter: Biquad,
    env_attack_coeff: f32,
    env_release_coeff: f32,
    env_db: f32,
    last_gr_db: f32,
}

impl DeEsser {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let mut sib_filter = Biquad::identity();
        sib_filter.set_high_shelf(sr, 5800.0, 0.9, 6.0);
        Self {
            sib_filter,
            env_attack_coeff: 1.0 - (-1.0 / (0.002 * sr)).exp(), // 2 ms fast detection
            env_release_coeff: 1.0 - (-1.0 / (0.060 * sr)).exp(), // 60 ms smooth recovery
            env_db: -120.0,
            last_gr_db: 0.0,
        }
    }

    #[inline]
    pub fn last_gain_reduction_db(&self) -> f32 {
        self.last_gr_db
    }

    #[inline]
    pub fn process(&mut self, sample: f32, threshold_db: f32, amount: f32) -> f32 {
        let amt = amount.clamp(0.0, 1.0);
        let high = self.sib_filter.process(sample);
        let sib_db = linear_to_db(high.abs());

        let coeff = if sib_db > self.env_db {
            self.env_attack_coeff
        } else {
            self.env_release_coeff
        };
        self.env_db += (sib_db - self.env_db) * coeff;

        let over_db = (self.env_db - threshold_db).max(0.0);
        let gr_db = -(over_db * amt * 0.75).clamp(0.0, 12.0);
        self.last_gr_db = gr_db;

        let atten = 10.0_f32.powf(gr_db * 0.05);
        // Apply attenuation gently to the detected signal
        sample * (1.0 - amt * 0.5 + amt * 0.5 * atten)
    }

    pub fn reset(&mut self) {
        self.sib_filter.reset();
        self.env_db = -120.0;
        self.last_gr_db = 0.0;
    }
}

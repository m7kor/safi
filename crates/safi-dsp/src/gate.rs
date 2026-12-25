use safi_core::db_to_linear;

/// Smooth envelope-follower noise gate with sample-rate-derived coefficients,
/// 6 dB hysteresis, and 180 ms hold time to prevent syllable chopping.
pub struct NoiseGate {
    sample_rate: f32,
    env_attack_coeff: f32,
    env_release_coeff: f32,
    envelope: f32,
    gain: f32,
    hold_counter: usize,
    hold_samples: usize,
    open: bool,
}

impl NoiseGate {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        Self {
            sample_rate: sr,
            // 1.5 ms fast detector attack, 45 ms smooth detector release derived from sample rate
            env_attack_coeff: 1.0 - (-1.0 / (0.0015 * sr)).exp(),
            env_release_coeff: 1.0 - (-1.0 / (0.045 * sr)).exp(),
            envelope: 0.0,
            gain: 0.0,
            hold_counter: 0,
            hold_samples: (sr * 0.18) as usize,
            open: false,
        }
    }

    #[inline]
    pub fn is_open(&self) -> bool {
        self.open
    }

    #[inline]
    pub fn process(
        &mut self,
        sample: f32,
        threshold_db: f32,
        attack_ms: f32,
        release_ms: f32,
    ) -> f32 {
        let open_thresh = db_to_linear(threshold_db);
        let close_thresh = db_to_linear(threshold_db - 6.0);

        let abs = sample.abs();
        let env_coeff = if abs > self.envelope {
            self.env_attack_coeff
        } else {
            self.env_release_coeff
        };
        self.envelope += (abs - self.envelope) * env_coeff;

        if self.envelope >= open_thresh {
            self.open = true;
            self.hold_counter = self.hold_samples;
        } else if self.open && self.envelope < close_thresh {
            if self.hold_counter > 0 {
                self.hold_counter -= 1;
            } else {
                self.open = false;
            }
        }

        let target = if self.open { 1.0 } else { 0.0 };
        let time_ms = if target > self.gain {
            attack_ms.max(0.5)
        } else {
            release_ms.max(10.0)
        };
        let coeff = 1.0 - (-1.0 / (0.001 * time_ms * self.sample_rate)).exp();
        self.gain += (target - self.gain) * coeff;

        sample * self.gain
    }

    pub fn reset(&mut self) {
        self.envelope = 0.0;
        self.gain = 0.0;
        self.hold_counter = 0;
        self.open = false;
    }
}

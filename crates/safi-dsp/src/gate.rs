use safi_core::db_to_linear;

/// Smooth envelope-follower noise gate with hysteresis and hold.
pub struct NoiseGate {
    sample_rate: f32,
    envelope: f32,
    gain: f32,
    hold_counter: usize,
    hold_samples: usize,
    open: bool,
}

impl NoiseGate {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            envelope: 0.0,
            gain: 0.0,
            hold_counter: 0,
            hold_samples: (sample_rate * 0.18) as usize, // 180 ms hold prevents syllable chopping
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
        let close_thresh = db_to_linear(threshold_db - 6.0); // 6 dB hysteresis keeps soft endings smooth

        let abs = sample.abs();
        let env_coeff = if abs > self.envelope { 0.35 } else { 0.002 };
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

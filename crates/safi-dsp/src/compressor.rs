use safi_core::{db_to_linear, linear_to_db};

/// Broadcast vocal compressor with soft-knee detection and brickwall output limiter.
pub struct CompressorLimiter {
    sample_rate: f32,
    env_db: f32,
    last_gr_db: f32,
}

impl CompressorLimiter {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            env_db: -120.0,
            last_gr_db: 0.0,
        }
    }

    #[inline]
    pub fn last_gain_reduction_db(&self) -> f32 {
        self.last_gr_db
    }

    #[inline]
    pub fn process(
        &mut self,
        sample: f32,
        threshold_db: f32,
        ratio: f32,
        makeup_db: f32,
        limiter_ceiling_db: f32,
    ) -> f32 {
        let level_db = linear_to_db(sample.abs());
        let attack_coeff = 1.0 - (-1.0 / (0.008 * self.sample_rate)).exp(); // 8 ms
        let release_coeff = 1.0 - (-1.0 / (0.120 * self.sample_rate)).exp(); // 120 ms

        let coeff = if level_db > self.env_db {
            attack_coeff
        } else {
            release_coeff
        };
        self.env_db += (level_db - self.env_db) * coeff;

        let knee_db = 4.0;
        let diff = self.env_db - threshold_db;
        let r = ratio.max(1.0);
        let gr_db = if diff <= -knee_db * 0.5 {
            0.0
        } else if diff >= knee_db * 0.5 {
            -(diff * (1.0 - 1.0 / r))
        } else {
            let x = diff + knee_db * 0.5;
            -((1.0 - 1.0 / r) * x * x / (2.0 * knee_db))
        };

        self.last_gr_db = gr_db;
        let makeup = db_to_linear(makeup_db + gr_db);
        let ceiling = db_to_linear(limiter_ceiling_db.clamp(-6.0, -0.1));
        (sample * makeup).clamp(-ceiling, ceiling)
    }

    pub fn reset(&mut self) {
        self.env_db = -120.0;
        self.last_gr_db = 0.0;
    }
}

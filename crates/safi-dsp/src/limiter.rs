use safi_core::{db_to_linear, linear_to_db};

/// Look-ahead transparent brickwall limiter (5 ms delay line @ 48 kHz = 240 samples)
/// with a true sliding-window peak detector spanning the entire look-ahead buffer.
pub struct LookAheadLimiter {
    delay_buf: Vec<f32>,
    write_pos: usize,
    gain: f32,
    attack_coeff: f32,
    release_coeff: f32,
    last_gr_db: f32,
    safety_clamps: u64,
}

impl LookAheadLimiter {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let lookahead_samples = ((sr * 0.005).round() as usize).clamp(16, 1024);
        Self {
            delay_buf: vec![0.0; lookahead_samples],
            write_pos: 0,
            gain: 1.0,
            attack_coeff: 1.0 - (-1.0 / (0.0008 * sr)).exp(), // 0.8 ms fast pre-ramp
            release_coeff: 1.0 - (-1.0 / (0.080 * sr)).exp(), // 80 ms transparent release
            last_gr_db: 0.0,
            safety_clamps: 0,
        }
    }

    #[inline]
    pub fn last_gain_reduction_db(&self) -> f32 {
        self.last_gr_db
    }

    #[inline]
    pub fn safety_clamps(&self) -> u64 {
        self.safety_clamps
    }

    #[inline]
    pub fn process(&mut self, sample: f32, ceiling_db: f32) -> (f32, bool) {
        let ceiling = db_to_linear(ceiling_db.clamp(-6.0, -0.1));
        let safe_in = if sample.is_finite() { sample } else { 0.0 };

        let delayed = self.delay_buf[self.write_pos];
        self.delay_buf[self.write_pos] = safe_in;
        self.write_pos += 1;
        if self.write_pos >= self.delay_buf.len() {
            self.write_pos = 0;
        }

        // True full-window peak detector across the entire 5 ms look-ahead buffer.
        let mut window_peak = 0.0_f32;
        for &v in &self.delay_buf {
            let a = v.abs();
            if a > window_peak {
                window_peak = a;
            }
        }

        let target_gain = if window_peak > ceiling && window_peak > 1e-6 {
            (ceiling / window_peak).clamp(0.0, 1.0)
        } else {
            1.0
        };

        let coeff = if target_gain < self.gain {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.gain += (target_gain - self.gain) * coeff;
        self.last_gr_db = linear_to_db(self.gain).min(0.0);

        let mut out = delayed * self.gain;
        let hit_ceiling = out.abs() > ceiling;
        if hit_ceiling {
            self.safety_clamps += 1;
            out = out.clamp(-ceiling, ceiling);
        }
        (out, hit_ceiling)
    }

    pub fn reset(&mut self) {
        self.delay_buf.fill(0.0);
        self.write_pos = 0;
        self.gain = 1.0;
        self.last_gr_db = 0.0;
        self.safety_clamps = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_is_contained_below_ceiling() {
        let mut lim = LookAheadLimiter::new(48_000.0);
        let ceiling_db = -1.0;
        let ceiling = db_to_linear(ceiling_db);
        let mut max_out = 0.0_f32;

        for i in 0..1024 {
            let x = if i == 100 { 4.0 } else { 0.0 };
            let (y, _) = lim.process(x, ceiling_db);
            max_out = max_out.max(y.abs());
        }
        assert!(
            max_out <= ceiling + 1e-4,
            "Impulse exceeded ceiling: {max_out} > {ceiling}"
        );
        assert!(lim.last_gain_reduction_db() < 0.0);
    }
}

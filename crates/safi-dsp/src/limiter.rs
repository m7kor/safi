use safi_core::{db_to_linear, linear_to_db};

/// Look-ahead transparent brickwall limiter (5 ms delay line @ 48 kHz = 240 samples).
/// Smoothly reduces gain *before* peaks arrive, then guarantees output never exceeds `ceiling_db`.
pub struct LookAheadLimiter {
    delay_buf: Vec<f32>,
    write_pos: usize,
    gain: f32,
    attack_coeff: f32,
    release_coeff: f32,
    last_gr_db: f32,
}

impl LookAheadLimiter {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let lookahead_samples = ((sr * 0.005).round() as usize).clamp(16, 1024);
        Self {
            delay_buf: vec![0.0; lookahead_samples],
            write_pos: 0,
            gain: 1.0,
            attack_coeff: 1.0 - (-1.0 / (0.001 * sr)).exp(), // 1 ms look-ahead ramp
            release_coeff: 1.0 - (-1.0 / (0.080 * sr)).exp(), // 80 ms transparent release
            last_gr_db: 0.0,
        }
    }

    #[inline]
    pub fn last_gain_reduction_db(&self) -> f32 {
        self.last_gr_db
    }

    #[inline]
    pub fn process(&mut self, sample: f32, ceiling_db: f32) -> (f32, bool) {
        let ceiling = db_to_linear(ceiling_db.clamp(-6.0, -0.1));
        let safe_in = if sample.is_finite() { sample } else { 0.0 };

        // Read delayed sample while inspecting incoming peak ahead of time
        let delayed = self.delay_buf[self.write_pos];
        self.delay_buf[self.write_pos] = safe_in;
        self.write_pos += 1;
        if self.write_pos >= self.delay_buf.len() {
            self.write_pos = 0;
        }

        let peak = safe_in.abs().max(delayed.abs());
        let target_gain = if peak > ceiling && peak > 1e-6 {
            (ceiling / peak).clamp(0.0, 1.0)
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
            out = out.clamp(-ceiling, ceiling);
        }
        (out, hit_ceiling)
    }

    pub fn reset(&mut self) {
        self.delay_buf.fill(0.0);
        self.write_pos = 0;
        self.gain = 1.0;
        self.last_gr_db = 0.0;
    }
}

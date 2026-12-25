use safi_core::{db_to_linear, linear_to_db};
use std::collections::VecDeque;

/// Look-ahead transparent sample-peak brickwall limiter (5 ms delay line @ 48 kHz = 240 samples)
/// with an O(1) amortized monotonic-deque sliding-window peak detector.
///
/// Note: operates at the chain sample rate (sample-peak limiting, not oversampled true-peak).
pub struct LookAheadLimiter {
    delay_buf: Vec<f32>,
    peak_deque: VecDeque<(u64, f32)>,
    sample_idx: u64,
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
            peak_deque: VecDeque::with_capacity(lookahead_samples + 1),
            sample_idx: 0,
            write_pos: 0,
            gain: 1.0,
            attack_coeff: 1.0 - (-1.0 / (0.0004 * sr)).exp(), // 0.4 ms pre-ramp (>12 time constants in 5 ms)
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
        self.process_with_ceiling_linear(sample, ceiling)
    }

    /// Hot-path variant accepting a precomputed linear ceiling (`db_to_linear(ceiling_db)`).
    #[inline]
    pub fn process_with_ceiling_linear(&mut self, sample: f32, ceiling: f32) -> (f32, bool) {
        let safe_in = if sample.is_finite() { sample } else { 0.0 };
        let abs_in = safe_in.abs();

        let delayed = self.delay_buf[self.write_pos];
        self.delay_buf[self.write_pos] = safe_in;
        self.write_pos += 1;
        if self.write_pos >= self.delay_buf.len() {
            self.write_pos = 0;
        }

        // O(1) amortized sliding-window maximum via monotonic decreasing deque.
        // Expire out-of-window entries BEFORE pushing so capacity never grows past `lookahead_samples`.
        let win_len = self.delay_buf.len() as u64;
        let idx = self.sample_idx;
        self.sample_idx = idx.wrapping_add(1);
        let expire_before = idx.saturating_sub(win_len.saturating_sub(1));
        while let Some(&(old_idx, _)) = self.peak_deque.front() {
            if old_idx < expire_before {
                self.peak_deque.pop_front();
            } else {
                break;
            }
        }
        while let Some(&(_, v)) = self.peak_deque.back() {
            if v <= abs_in {
                self.peak_deque.pop_back();
            } else {
                break;
            }
        }
        self.peak_deque.push_back((idx, abs_in));
        let window_peak = self.peak_deque.front().map(|&(_, v)| v).unwrap_or(0.0);

        // Small 0.09 dB internal headroom lets the exponential attack ramp finish strictly
        // below `ceiling` before the transient exits the 5 ms look-ahead line.
        let target_ceiling = ceiling * 0.99;
        let target_gain = if window_peak > target_ceiling && window_peak > 1e-6 {
            (target_ceiling / window_peak).clamp(0.0, 1.0)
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
        self.peak_deque.clear();
        self.sample_idx = 0;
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
    fn impulse_is_contained_below_ceiling_without_safety_clamp() {
        let mut lim = LookAheadLimiter::new(48_000.0);
        let ceiling_db = -1.0;
        let ceiling = db_to_linear(ceiling_db);
        let mut max_out = 0.0_f32;

        // 5 ms look-ahead (240 samples) gives > 6 time constants at 0.8 ms attack,
        // so the monotonic deque peak detector should prevent the impulse cleanly
        // with zero emergency safety clamps.
        for i in 0..1024 {
            let x = if i == 100 { 2.0 } else { 0.0 };
            let (y, _) = lim.process_with_ceiling_linear(x, ceiling);
            max_out = max_out.max(y.abs());
        }
        assert!(
            max_out <= ceiling + 1e-4,
            "Impulse exceeded ceiling: {max_out} > {ceiling}"
        );
        assert_eq!(
            lim.safety_clamps(),
            0,
            "Look-ahead should catch the peak before emergency clamp!"
        );
        assert!(lim.last_gain_reduction_db() < 0.0);
    }
}

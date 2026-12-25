/// Pure Rust streaming resampler with optional anti-aliasing 1-pole low-pass pre-filter
/// when downsampling (`input_rate > output_rate`). Zero heap allocations per sample.
pub struct StreamingResampler {
    ratio: f64, // input_sr / output_sr
    frac_pos: f64,
    prev_sample: f32,
    has_prev: bool,
    lp_alpha: f32,
    lp_state: f32,
    downsample: bool,
}

impl StreamingResampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        let in_sr = input_rate.max(1) as f64;
        let out_sr = output_rate.max(1) as f64;
        let downsample = input_rate > output_rate;
        let lp_alpha = if downsample {
            // Simple anti-aliasing RC low-pass around 0.45 * output_nyquist
            let cutoff = (output_rate as f64) * 0.42;
            let dt = 1.0 / in_sr;
            let rc = 1.0 / (2.0 * std::f64::consts::PI * cutoff);
            (dt / (rc + dt)) as f32
        } else {
            1.0
        };

        Self {
            ratio: in_sr / out_sr,
            frac_pos: 0.0,
            prev_sample: 0.0,
            has_prev: false,
            lp_alpha,
            lp_state: 0.0,
            downsample,
        }
    }

    #[inline]
    pub fn is_passthrough(&self) -> bool {
        (self.ratio - 1.0).abs() < 1e-6
    }

    pub fn reset(&mut self) {
        self.frac_pos = 0.0;
        self.prev_sample = 0.0;
        self.has_prev = false;
        self.lp_state = 0.0;
    }

    /// Push a single input sample and invoke `emit` with 0, 1, or more resampled output samples.
    /// Does NOT double-emit the first sample.
    #[inline]
    pub fn process_sample(&mut self, sample: f32, mut emit: impl FnMut(f32)) {
        if self.is_passthrough() {
            emit(sample);
            return;
        }
        let filtered = if self.downsample {
            self.lp_state += self.lp_alpha * (sample - self.lp_state);
            self.lp_state
        } else {
            sample
        };

        if !self.has_prev {
            self.prev_sample = filtered;
            self.has_prev = true;
            // Start fractional position at 0.0; interpolation begins on the second sample.
            return;
        }

        while self.frac_pos < 1.0 {
            let t = self.frac_pos as f32;
            let interp = self.prev_sample + (filtered - self.prev_sample) * t;
            emit(interp);
            self.frac_pos += self.ratio;
        }
        self.frac_pos -= 1.0;
        self.prev_sample = filtered;
    }
}

/// Convenience helper to resample a complete slice for test playback or WAV export.
pub fn resample_buffer(input: &[f32], input_rate: u32, output_rate: u32) -> Vec<f32> {
    if input.is_empty() || input_rate == output_rate {
        return input.to_vec();
    }
    let expected =
        ((input.len() as f64) * (output_rate as f64) / (input_rate as f64)).ceil() as usize;
    let mut out = Vec::with_capacity(expected + 4);
    let mut rs = StreamingResampler::new(input_rate, output_rate);
    for &s in input {
        rs.process_sample(s, |y| out.push(y));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_44100_to_48000_exact_length() {
        let input: Vec<f32> = (0..44_100)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44_100.0).sin())
            .collect();
        let output = resample_buffer(&input, 44_100, 48_000);
        let diff = (output.len() as isize - 48_000).abs();
        assert!(diff <= 2, "Unexpected output length: {}", output.len());
        assert!(output.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn resamples_96000_to_48000_exact_length() {
        let input = vec![0.5_f32; 96_000];
        let output = resample_buffer(&input, 96_000, 48_000);
        let diff = (output.len() as isize - 48_000).abs();
        assert!(diff <= 2, "Unexpected output length: {}", output.len());
    }

    #[test]
    fn resamples_48000_to_44100_exact_length() {
        let input = vec![0.25_f32; 48_000];
        let output = resample_buffer(&input, 48_000, 44_100);
        let diff = (output.len() as isize - 44_100).abs();
        assert!(diff <= 2, "Unexpected output length: {}", output.len());
    }
}

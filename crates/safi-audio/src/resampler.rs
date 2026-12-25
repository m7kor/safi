/// Pure Rust, zero-allocation-per-sample streaming linear resampler.
/// Used to normalize arbitrary hardware sample rates (e.g., 44.1 kHz / 96 kHz)
/// to the 48,000 Hz internal DSP clock required by `nnnoiseless`.
pub struct StreamingResampler {
    ratio: f64, // input_sr / output_sr
    frac_pos: f64,
    prev_sample: f32,
    has_prev: bool,
}

impl StreamingResampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        let in_sr = input_rate.max(1) as f64;
        let out_sr = output_rate.max(1) as f64;
        Self {
            ratio: in_sr / out_sr,
            frac_pos: 0.0,
            prev_sample: 0.0,
            has_prev: false,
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
    }

    /// Push a single input sample and invoke `emit` with 0, 1, or more resampled output samples.
    #[inline]
    pub fn process_sample(&mut self, sample: f32, mut emit: impl FnMut(f32)) {
        if self.is_passthrough() {
            emit(sample);
            return;
        }
        if !self.has_prev {
            self.prev_sample = sample;
            self.has_prev = true;
            emit(sample);
            return;
        }
        while self.frac_pos <= 1.0 {
            let t = self.frac_pos as f32;
            let interp = self.prev_sample + (sample - self.prev_sample) * t;
            emit(interp);
            self.frac_pos += self.ratio;
        }
        self.frac_pos -= 1.0;
        self.prev_sample = sample;
    }
}

/// Convenience helper to resample a complete slice for test playback or WAV export.
pub fn resample_buffer(input: &[f32], input_rate: u32, output_rate: u32) -> Vec<f32> {
    if input.is_empty() || input_rate == output_rate {
        return input.to_vec();
    }
    let expected =
        ((input.len() as f64) * (output_rate as f64) / (input_rate as f64)).ceil() as usize;
    let mut out = Vec::with_capacity(expected + 16);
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
    fn resamples_44100_to_48000_accurately() {
        let input: Vec<f32> = (0..44_100)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44_100.0).sin())
            .collect();
        let output = resample_buffer(&input, 44_100, 48_000);
        let diff = (output.len() as isize - 48_000).abs();
        assert!(diff <= 8, "Unexpected output length: {}", output.len());
        assert!(output.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn resamples_96000_to_48000_accurately() {
        let input = vec![0.5_f32; 96_000];
        let output = resample_buffer(&input, 96_000, 48_000);
        let diff = (output.len() as isize - 48_000).abs();
        assert!(diff <= 8, "Unexpected output length: {}", output.len());
    }
}

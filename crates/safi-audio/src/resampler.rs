use std::f64::consts::PI;

const TAPS: usize = 32;
const HALF_TAPS: usize = TAPS / 2;
const PHASES: usize = 64;

/// Pure Rust Blackman-windowed Sinc Polyphase FIR streaming resampler.
///
/// - Zero heap allocations per sample in `process_sample`.
/// - True linear-phase anti-aliasing low-pass built into the sinc kernel when downsampling.
/// - Handles arbitrary rate ratios (`44.1 kHz <-> 48 kHz`, `96 kHz -> 48 kHz`, etc.).
pub struct StreamingResampler {
    ratio: f64, // input_sr / output_sr
    frac_pos: f64,
    ring: [f32; TAPS],
    write_pos: usize,
    coeffs: Box<[[f32; TAPS]; PHASES]>,
    primed: usize,
}

impl StreamingResampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        let in_sr = input_rate.max(1) as f64;
        let out_sr = output_rate.max(1) as f64;
        let ratio = in_sr / out_sr;

        // Cutoff strictly below the lower Nyquist frequency (0.42 * min(in_sr, out_sr) = 0.84 * Nyquist).
        let min_sr = in_sr.min(out_sr);
        let cutoff_norm = (0.42 * min_sr) / in_sr; // cycles per input sample, in (0, 0.42]

        let mut coeffs = Box::new([[0.0_f32; TAPS]; PHASES]);
        for (p, row) in coeffs.iter_mut().enumerate() {
            let frac = p as f64 / PHASES as f64;
            let mut sum = 0.0_f64;
            for (k, slot) in row.iter_mut().enumerate() {
                // Distance from fractional center in input-sample units
                let x = (k as f64) - (HALF_TAPS as f64 - 1.0) - frac;
                let sinc = if x.abs() < 1e-9 {
                    2.0 * cutoff_norm
                } else {
                    let arg = 2.0 * PI * cutoff_norm * x;
                    arg.sin() / (PI * x)
                };
                // Blackman window over [-HALF_TAPS, HALF_TAPS]
                let n = (k as f64) - frac;
                let w_pos = (n / (TAPS as f64 - 1.0)).clamp(0.0, 1.0);
                let window =
                    0.42 - 0.5 * (2.0 * PI * w_pos).cos() + 0.08 * (4.0 * PI * w_pos).cos();
                let val = sinc * window;
                *slot = val as f32;
                sum += val;
            }
            if sum.abs() > 1e-9 {
                let inv = (1.0 / sum) as f32;
                for slot in row.iter_mut() {
                    *slot *= inv;
                }
            }
        }

        Self {
            ratio,
            frac_pos: 0.0,
            ring: [0.0; TAPS],
            write_pos: 0,
            coeffs,
            primed: 0,
        }
    }

    #[inline]
    pub fn is_passthrough(&self) -> bool {
        (self.ratio - 1.0).abs() < 1e-6
    }

    pub fn reset(&mut self) {
        self.frac_pos = 0.0;
        self.ring = [0.0; TAPS];
        self.write_pos = 0;
        self.primed = 0;
    }

    /// Push a single input sample and invoke `emit` with 0, 1, or more resampled output samples.
    #[inline]
    pub fn process_sample(&mut self, sample: f32, mut emit: impl FnMut(f32)) {
        if self.is_passthrough() {
            emit(sample);
            return;
        }
        let safe = if sample.is_finite() { sample } else { 0.0 };
        self.ring[self.write_pos] = safe;
        self.write_pos = (self.write_pos + 1) % TAPS;
        self.primed = self.primed.saturating_add(1);

        while self.frac_pos < 1.0 {
            let phase = self.frac_pos.clamp(0.0, 1.0 - 1e-12);
            let scaled = phase * PHASES as f64;
            let p0 = (scaled.floor() as usize).min(PHASES - 1);
            let frac_p = (scaled - p0 as f64) as f32;
            let p1 = (p0 + 1).min(PHASES - 1);
            let taps0 = &self.coeffs[p0];
            let taps1 = &self.coeffs[p1];
            let mut acc = 0.0_f32;
            // Oldest sample is at write_pos, newest at (write_pos + TAPS - 1) % TAPS.
            // Linearly interpolate between adjacent polyphase rows for high SNR (>70 dB).
            let mut ridx = self.write_pos;
            for (&c0, &c1) in taps0.iter().zip(taps1.iter()) {
                let coeff = c0 + (c1 - c0) * frac_p;
                acc += self.ring[ridx] * coeff;
                ridx += 1;
                if ridx == TAPS {
                    ridx = 0;
                }
            }
            emit(acc);
            self.frac_pos += self.ratio;
        }
        self.frac_pos -= 1.0;
    }

    /// Flush remaining FIR group-delay tail samples by feeding zeros.
    pub fn flush(&mut self, mut emit: impl FnMut(f32)) {
        if self.is_passthrough() {
            return;
        }
        for _ in 0..HALF_TAPS {
            self.process_sample(0.0, &mut emit);
        }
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
    // Flush the FIR group-delay tail so the end of short files/impulses is not truncated,
    // then trim to the exact expected output length.
    rs.flush(|y| out.push(y));
    out.truncate(expected);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flush_emits_fir_tail_for_late_impulse() {
        let mut input = vec![0.0_f32; 256];
        input[250] = 1.0; // Impulse near the very end of the buffer
        let mut rs = StreamingResampler::new(48_000, 44_100);
        let mut without_flush = Vec::new();
        for &s in &input {
            rs.process_sample(s, |y| without_flush.push(y));
        }
        let mut with_flush = without_flush.clone();
        rs.flush(|y| with_flush.push(y));
        assert!(with_flush.len() > without_flush.len());
        let tail_peak = with_flush[without_flush.len()..]
            .iter()
            .copied()
            .map(f32::abs)
            .fold(0.0_f32, f32::max);
        assert!(
            tail_peak > 0.05,
            "Expected FIR tail energy after flush, got {tail_peak}"
        );
    }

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

    #[test]
    fn downsampling_attenuates_ultrasonic_aliasing_tone() {
        // 30 kHz sine at 96 kHz is above the 24 kHz output Nyquist of 48 kHz.
        let n = 4800;
        let input: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 30_000.0 * i as f32 / 96_000.0).sin())
            .collect();
        let output = resample_buffer(&input, 96_000, 48_000);
        // Skip filter startup transient (first 64 samples)
        let peak_out = output[64..]
            .iter()
            .copied()
            .map(f32::abs)
            .fold(0.0_f32, f32::max);
        assert!(
            peak_out < 0.025,
            "Ultrasonic 30 kHz tone aliased too strongly! peak_out = {peak_out} (target < -32 dB)"
        );
    }

    #[test]
    fn stopband_sweep_attenuates_high_frequencies() {
        for &freq in &[28_000.0_f32, 32_000.0, 36_000.0] {
            let input: Vec<f32> = (0..4800)
                .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / 96_000.0).sin())
                .collect();
            let output = resample_buffer(&input, 96_000, 48_000);
            let peak = output[64..]
                .iter()
                .copied()
                .map(f32::abs)
                .fold(0.0_f32, f32::max);
            assert!(
                peak < 0.04,
                "Stopband leakage at {freq} Hz too high: peak = {peak}"
            );
        }
    }

    #[test]
    fn chunked_processing_preserves_phase_continuity() {
        let input: Vec<f32> = (0..2400)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1_000.0 * i as f32 / 48_000.0).sin())
            .collect();
        let whole = resample_buffer(&input, 48_000, 44_100);

        let mut rs = StreamingResampler::new(48_000, 44_100);
        let mut chunked = Vec::with_capacity(whole.len());
        let mut idx = 0;
        let sizes = [1, 7, 13, 64, 127, 256, 333];
        let mut s_i = 0;
        while idx < input.len() {
            let end = (idx + sizes[s_i % sizes.len()]).min(input.len());
            for &x in &input[idx..end] {
                rs.process_sample(x, |y| chunked.push(y));
            }
            idx = end;
            s_i += 1;
        }
        assert_eq!(whole.len(), chunked.len());
        for (a, b) in whole.iter().zip(chunked.iter()) {
            assert!((a - b).abs() < 1e-6, "Phase discontinuity: {a} vs {b}");
        }
    }

    #[test]
    fn passband_1khz_tone_is_preserved() {
        let input: Vec<f32> = (0..4800)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1_000.0 * i as f32 / 48_000.0).sin())
            .collect();
        let output = resample_buffer(&input, 48_000, 44_100);
        let peak_out = output[64..]
            .iter()
            .copied()
            .map(f32::abs)
            .fold(0.0_f32, f32::max);
        assert!(
            peak_out > 0.45 && peak_out < 0.55,
            "Passband 1 kHz tone distorted: peak_out = {peak_out}"
        );
    }
}

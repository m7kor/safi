use realfft::{RealFftPlanner, RealToComplex};
use safi_core::{FRAME_SIZE_SAMPLES, SPECTRUM_BARS};
use std::f32::consts::PI;
use std::sync::Arc;

/// 2048-point FFT gives `48000 / 2048 = 23.4 Hz` bin spacing (4× finer bass resolution).
const FFT_SIZE: usize = 2048;

/// Real-time 32-band logarithmic FFT spectrum analyzer powered by `realfft`.
/// Uses a 2048-sample sliding window, Hann window coherent gain compensation,
/// and RMS energy averaging per band calibrated to `-72..=0 dBFS`.
pub struct SpectrumAnalyzer {
    fft: Arc<dyn RealToComplex<f32>>,
    ring: [f32; FFT_SIZE],
    window: [f32; FFT_SIZE],
    window_gain: f32,
    time_buf: Vec<f32>,
    freq_buf: Vec<realfft::num_complex::Complex<f32>>,
    scratch: Vec<realfft::num_complex::Complex<f32>>,
    smoothed: [f32; SPECTRUM_BARS],
    sample_rate: f32,
}

impl SpectrumAnalyzer {
    pub fn new(sample_rate: u32) -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let freq_buf = fft.make_output_vec();
        let scratch = fft.make_scratch_vec();
        let mut window = [0.0_f32; FFT_SIZE];
        let mut win_sum = 0.0_f32;
        for (i, w) in window.iter_mut().enumerate() {
            let val = 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_SIZE - 1) as f32).cos());
            *w = val;
            win_sum += val;
        }

        Self {
            fft,
            ring: [0.0; FFT_SIZE],
            window,
            window_gain: (win_sum / 2.0).max(1.0),
            time_buf: vec![0.0; FFT_SIZE],
            freq_buf,
            scratch,
            smoothed: [0.0; SPECTRUM_BARS],
            sample_rate: sample_rate.max(1) as f32,
        }
    }

    /// Push a 480-sample frame into the 2048-sample sliding window and compute 32 log bands.
    pub fn analyze(&mut self, frame: &[f32; FRAME_SIZE_SAMPLES]) -> [f32; SPECTRUM_BARS] {
        // Slide ring buffer left by FRAME_SIZE_SAMPLES and append new samples
        self.ring.copy_within(FRAME_SIZE_SAMPLES..FFT_SIZE, 0);
        let tail = FFT_SIZE - FRAME_SIZE_SAMPLES;
        for (i, &s) in frame.iter().enumerate() {
            self.ring[tail + i] = if s.is_finite() { s } else { 0.0 };
        }

        for (dst, (&x, &w)) in self
            .time_buf
            .iter_mut()
            .zip(self.ring.iter().zip(self.window.iter()))
        {
            *dst = x * w;
        }

        if self
            .fft
            .process_with_scratch(&mut self.time_buf, &mut self.freq_buf, &mut self.scratch)
            .is_err()
        {
            return self.smoothed;
        }

        let min_freq = 80.0_f32;
        let max_freq = (self.sample_rate * 0.45).min(16_000.0);
        let log_min = min_freq.ln();
        let log_max = max_freq.ln();
        let bin_hz = self.sample_rate / FFT_SIZE as f32;
        let max_bin = self.freq_buf.len().saturating_sub(1);

        for band in 0..SPECTRUM_BARS {
            let f0 = (log_min + (log_max - log_min) * (band as f32 / SPECTRUM_BARS as f32)).exp();
            let f1 =
                (log_min + (log_max - log_min) * ((band + 1) as f32 / SPECTRUM_BARS as f32)).exp();
            let b0 = ((f0 / bin_hz).floor() as usize).clamp(1, max_bin);
            let b1 = ((f1 / bin_hz).ceil() as usize).clamp(b0, max_bin);

            // Total band power integration (Parseval energy sum) so a single tone
            // reports a consistent level regardless of how many bins sit in its log band.
            let mut sum_sq = 0.0_f32;
            for c in &self.freq_buf[b0..=b1] {
                let mag = (c.re * c.re + c.im * c.im).sqrt() / self.window_gain;
                sum_sq += mag * mag;
            }
            let band_amp = sum_sq.sqrt();
            let db = if band_amp <= 1e-6 {
                -72.0
            } else {
                20.0 * band_amp.log10()
            };
            let norm = ((db + 72.0) / 72.0).clamp(0.0, 1.0);

            let prev = self.smoothed[band];
            self.smoothed[band] = if norm > prev {
                prev + (norm - prev) * 0.65
            } else {
                prev * 0.80 + norm * 0.20
            };
        }

        self.smoothed
    }

    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.smoothed.fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peak_band_and_level_for_freq(freq_hz: f32) -> (usize, f32) {
        let mut analyzer = SpectrumAnalyzer::new(48_000);
        let mut out = [0.0; SPECTRUM_BARS];
        let mut frame = [0.0_f32; FRAME_SIZE_SAMPLES];
        let mut phase = 0usize;
        for _ in 0..8 {
            for s in frame.iter_mut() {
                *s = 0.5 * (2.0 * PI * freq_hz * phase as f32 / 48_000.0).sin();
                phase += 1;
            }
            out = analyzer.analyze(&frame);
        }
        out.iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .map(|(i, &v)| (i, v))
            .unwrap()
    }

    #[test]
    fn silence_produces_zero_spectrum() {
        let mut analyzer = SpectrumAnalyzer::new(48_000);
        let out = analyzer.analyze(&[0.0; FRAME_SIZE_SAMPLES]);
        assert!(out.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn frequency_bands_increase_monotonically() {
        let (b100, _) = peak_band_and_level_for_freq(100.0);
        let (b1k, _) = peak_band_and_level_for_freq(1_000.0);
        let (b5k, _) = peak_band_and_level_for_freq(5_000.0);
        let (b15k, _) = peak_band_and_level_for_freq(15_000.0);
        assert!(
            b100 < b1k && b1k < b5k && b5k < b15k,
            "Unexpected band order: 100Hz={b100}, 1kHz={b1k}, 5kHz={b5k}, 15kHz={b15k}"
        );
    }

    #[test]
    fn equal_amplitude_tones_have_consistent_band_levels() {
        let (_, l100) = peak_band_and_level_for_freq(100.0);
        let (_, l1k) = peak_band_and_level_for_freq(1_000.0);
        let (_, l5k) = peak_band_and_level_for_freq(5_000.0);
        let spread = l100.max(l1k).max(l5k) - l100.min(l1k).min(l5k);
        assert!(
            spread < 0.08,
            "Expected consistent amplitude across bands, got 100Hz={l100:.3}, 1kHz={l1k:.3}, 5kHz={l5k:.3}"
        );
    }
}

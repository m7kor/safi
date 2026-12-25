use realfft::{RealFftPlanner, RealToComplex};
use safi_core::{FRAME_SIZE_SAMPLES, SPECTRUM_BARS};
use std::f32::consts::PI;
use std::sync::Arc;

const FFT_SIZE: usize = 512;

/// Real-time 32-band logarithmic FFT spectrum analyzer powered by `realfft`.
/// Maps `80 Hz → 16 kHz` with Hann windowing and smooth peak decay for studio UI metering.
pub struct SpectrumAnalyzer {
    fft: Arc<dyn RealToComplex<f32>>,
    window: [f32; FFT_SIZE],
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
        for (i, w) in window.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_SIZE - 1) as f32).cos());
        }

        Self {
            fft,
            window,
            time_buf: vec![0.0; FFT_SIZE],
            freq_buf,
            scratch,
            smoothed: [0.0; SPECTRUM_BARS],
            sample_rate: sample_rate.max(1) as f32,
        }
    }

    /// Analyze a 480-sample frame (zero-padded to 512) and return normalized `0.0..=1.0` bars.
    pub fn analyze(&mut self, frame: &[f32; FRAME_SIZE_SAMPLES]) -> [f32; SPECTRUM_BARS] {
        for (i, dst) in self.time_buf.iter_mut().enumerate() {
            let s = frame.get(i).copied().unwrap_or(0.0);
            *dst = (if s.is_finite() { s } else { 0.0 }) * self.window[i];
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

            let mut mag_max = 0.0_f32;
            for c in &self.freq_buf[b0..=b1] {
                let m = (c.re * c.re + c.im * c.im).sqrt() / (FFT_SIZE as f32 * 0.25);
                if m > mag_max {
                    mag_max = m;
                }
            }
            let db = if mag_max <= 1e-6 {
                -70.0
            } else {
                20.0 * mag_max.log10()
            };
            let norm = ((db + 66.0) / 66.0).clamp(0.0, 1.0);

            // Fast rise, smooth studio decay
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
        self.smoothed.fill(0.0);
    }
}

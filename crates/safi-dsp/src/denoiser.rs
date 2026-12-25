use nnnoiseless::DenoiseState;
use safi_core::FRAME_SIZE_SAMPLES;

const RNNOISE_SCALE: f32 = 32768.0;
const INV_RNNOISE_SCALE: f32 = 1.0 / 32768.0;

/// Pure Rust AI noise suppressor wrapping `nnnoiseless` (RNNoise architecture).
/// Supports standard 1-pass and Ultra 2-pass cascaded denoising for noisy rooms,
/// plus smooth VAD-threshold residual attenuation. Zero heap allocations per frame.
pub struct Denoiser {
    stage1: Box<DenoiseState<'static>>,
    stage2: Box<DenoiseState<'static>>,
    input_frame: [f32; FRAME_SIZE_SAMPLES],
    mid_frame: [f32; FRAME_SIZE_SAMPLES],
    output_frame: [f32; FRAME_SIZE_SAMPLES],
    last_vad: f32,
    vad_gain: f32,
}

impl Default for Denoiser {
    fn default() -> Self {
        Self::new()
    }
}

impl Denoiser {
    pub fn new() -> Self {
        Self {
            stage1: DenoiseState::new(),
            stage2: DenoiseState::new(),
            input_frame: [0.0; FRAME_SIZE_SAMPLES],
            mid_frame: [0.0; FRAME_SIZE_SAMPLES],
            output_frame: [0.0; FRAME_SIZE_SAMPLES],
            last_vad: 0.0,
            vad_gain: 1.0,
        }
    }

    #[inline]
    pub fn last_vad(&self) -> f32 {
        self.last_vad
    }

    /// Full cold reset (allocates new `DenoiseState` boxes).
    /// Use **only** outside real-time audio callbacks (e.g. `IAudioProcessingObject::Reset`).
    pub fn reset(&mut self) {
        self.stage1 = DenoiseState::new();
        self.stage2 = DenoiseState::new();
        self.input_frame.fill(0.0);
        self.mid_frame.fill(0.0);
        self.output_frame.fill(0.0);
        self.last_vad = 0.0;
        self.vad_gain = 1.0;
    }

    /// Zero-allocation real-time reset safe inside `APOProcess` / DSP worker threads.
    /// Clears scratch buffers and flushes RNNoise overlap-add windows with silent frames
    /// without allocating or freeing any `Box<DenoiseState>`.
    pub fn reset_rt(&mut self) {
        self.input_frame.fill(0.0);
        self.mid_frame.fill(0.0);
        self.output_frame.fill(0.0);
        // Two silent 480-sample passes drain the overlap-add synthesis buffer without reallocating.
        for _ in 0..2 {
            let _ = self
                .stage1
                .process_frame(&mut self.mid_frame, &self.input_frame);
            let _ = self
                .stage2
                .process_frame(&mut self.output_frame, &self.input_frame);
        }
        self.mid_frame.fill(0.0);
        self.output_frame.fill(0.0);
        self.last_vad = 0.0;
        self.vad_gain = 1.0;
    }

    /// Process exactly 480 samples in place with configurable wet/dry strength (0.0..=1.0),
    /// optional cascaded second pass (`ultra = true`), and smooth VAD attenuation threshold.
    pub fn process_frame(
        &mut self,
        samples: &mut [f32; FRAME_SIZE_SAMPLES],
        strength: f32,
        vad_threshold: f32,
        ultra: bool,
    ) {
        let mix = strength.clamp(0.0, 1.0);
        let thresh = vad_threshold.clamp(0.0, 1.0);

        for (dst, &src) in self.input_frame.iter_mut().zip(samples.iter()) {
            let safe = if src.is_finite() { src } else { 0.0 };
            *dst = (safe * RNNOISE_SCALE).clamp(-32767.0, 32767.0);
        }

        let vad1 = self
            .stage1
            .process_frame(&mut self.mid_frame, &self.input_frame);

        let (final_buf, vad) = if ultra {
            let vad2 = self
                .stage2
                .process_frame(&mut self.output_frame, &self.mid_frame);
            (
                &self.output_frame,
                (vad1 * 0.5 + vad2 * 0.5).clamp(0.0, 1.0),
            )
        } else {
            (&self.mid_frame, vad1.clamp(0.0, 1.0))
        };

        self.last_vad = vad;

        // Smooth VAD residual attenuation (never hard-mutes to 0 so consonants stay natural).
        let target_vad_gain = if thresh <= 0.01 || vad >= thresh {
            1.0
        } else {
            let ratio = (vad / thresh).clamp(0.0, 1.0);
            0.35 + 0.65 * ratio * ratio
        };
        let dry_mix = 1.0 - mix;
        let step = (target_vad_gain - self.vad_gain) / FRAME_SIZE_SAMPLES as f32;

        for (idx, sample) in samples.iter_mut().enumerate() {
            self.vad_gain += step;
            let wet = final_buf[idx] * INV_RNNOISE_SCALE * self.vad_gain;
            *sample = *sample * dry_mix + wet * mix;
        }
    }
}

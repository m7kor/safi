use nnnoiseless::DenoiseState;
use safi_core::FRAME_SIZE_SAMPLES;

const RNNOISE_SCALE: f32 = 32768.0;
const INV_RNNOISE_SCALE: f32 = 1.0 / 32768.0;

/// Pure Rust AI noise suppressor wrapping `nnnoiseless` (RNNoise architecture).
/// Supports standard 1-pass and Ultra 2-pass cascaded denoising for noisy rooms.
/// Processes fixed 480-sample frames (10 ms @ 48 kHz) with zero heap allocations.
pub struct Denoiser {
    stage1: Box<DenoiseState<'static>>,
    stage2: Box<DenoiseState<'static>>,
    input_frame: [f32; FRAME_SIZE_SAMPLES],
    mid_frame: [f32; FRAME_SIZE_SAMPLES],
    output_frame: [f32; FRAME_SIZE_SAMPLES],
    last_vad: f32,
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
        }
    }

    #[inline]
    pub fn last_vad(&self) -> f32 {
        self.last_vad
    }

    /// Process exactly 480 samples in place with configurable wet/dry strength (0.0..=1.0)
    /// and optional cascaded second pass (`ultra = true`) for aggressive room/fan/keyboard removal.
    pub fn process_frame(
        &mut self,
        samples: &mut [f32; FRAME_SIZE_SAMPLES],
        strength: f32,
        ultra: bool,
    ) {
        let mix = strength.clamp(0.0, 1.0);

        for (dst, &src) in self.input_frame.iter_mut().zip(samples.iter()) {
            *dst = (src * RNNOISE_SCALE).clamp(-32767.0, 32767.0);
        }

        let vad1 = self
            .stage1
            .process_frame(&mut self.mid_frame, &self.input_frame);

        let (final_buf, vad) = if ultra {
            let vad2 = self
                .stage2
                .process_frame(&mut self.output_frame, &self.mid_frame);
            (&self.output_frame, (vad1 * 0.5 + vad2 * 0.5).clamp(0.0, 1.0))
        } else {
            (&self.mid_frame, vad1.clamp(0.0, 1.0))
        };

        self.last_vad = vad;

        let dry_mix = 1.0 - mix;
        for (idx, sample) in samples.iter_mut().enumerate() {
            let wet = final_buf[idx] * INV_RNNOISE_SCALE;
            *sample = *sample * dry_mix + wet * mix;
        }
    }
}

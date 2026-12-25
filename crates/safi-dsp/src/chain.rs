use crate::compressor::CompressorLimiter;
use crate::denoiser::Denoiser;
use crate::eq::VoiceEq;
use crate::gate::NoiseGate;
use crate::highpass::HighPassFilter;
use crate::meter::measure_block;
use safi_core::{
    db_to_linear, AtomicParams, TelemetrySnapshot, FRAME_SIZE_SAMPLES, WAVEFORM_BARS,
};
use std::time::Instant;

/// Unified, zero-allocation Pure Rust voice processing signal chain:
/// `Input Gain -> High-Pass -> AI Denoise (nnnoiseless) -> Gate -> 4-Band EQ -> Comp/Limiter -> Output Gain`.
pub struct SignalChain {
    sample_rate: f32,
    hpf: HighPassFilter,
    denoiser: Denoiser,
    gate: NoiseGate,
    eq: VoiceEq,
    comp: CompressorLimiter,
}

impl SignalChain {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f32;
        Self {
            sample_rate: sr,
            hpf: HighPassFilter::new(sr, 80.0),
            denoiser: Denoiser::new(),
            gate: NoiseGate::new(sr),
            eq: VoiceEq::new(sr),
            comp: CompressorLimiter::new(sr),
        }
    }

    /// Process exactly one 480-sample mono frame (10 ms @ 48 kHz) in place.
    /// Returns real-time telemetry for the GPUI studio console.
    pub fn process_frame(
        &mut self,
        frame: &mut [f32; FRAME_SIZE_SAMPLES],
        params: &AtomicParams,
    ) -> TelemetrySnapshot {
        let start = Instant::now();
        let cfg = params.snapshot();

        // 1. Input gain & metering
        let in_gain = db_to_linear(cfg.input_gain_db);
        for s in frame.iter_mut() {
            *s *= in_gain;
        }
        let (input_peak_db, input_rms_db) = measure_block(frame);

        if cfg.muted {
            frame.fill(0.0);
            return TelemetrySnapshot {
                input_peak_db,
                input_rms_db,
                output_peak_db: -120.0,
                output_rms_db: -120.0,
                vad_probability: 0.0,
                denoise_reduction_db: 0.0,
                gate_open: false,
                comp_gr_db: 0.0,
                cpu_load_pct: 0.0,
                clipping: false,
                waveform: [0.0; WAVEFORM_BARS],
            };
        }

        let mut denoise_reduction_db = 0.0_f32;
        if !cfg.master_bypass {
            // 2. High-pass filter
            if cfg.hpf_enabled {
                self.hpf.update_cutoff(cfg.hpf_cutoff_hz);
                for s in frame.iter_mut() {
                    *s = self.hpf.process(*s);
                }
            }

            // 3. AI Noise Suppressor (nnnoiseless — 1x Standard or 2x Ultra)
            if cfg.denoise_enabled {
                let (_, pre_rms_db) = measure_block(frame);
                self.denoiser
                    .process_frame(frame, cfg.denoise_strength, cfg.denoise_ultra);
                let (_, post_rms_db) = measure_block(frame);
                denoise_reduction_db = (post_rms_db - pre_rms_db).min(0.0);
            }

            // 4. Noise Gate
            if cfg.gate_enabled {
                for s in frame.iter_mut() {
                    *s = self.gate.process(
                        *s,
                        cfg.gate_threshold_db,
                        cfg.gate_attack_ms,
                        cfg.gate_release_ms,
                    );
                }
            }

            // 5. 4-Band Voice EQ
            if cfg.eq_enabled {
                self.eq
                    .update(cfg.eq_low_db, cfg.eq_mud_db, cfg.eq_presence_db, cfg.eq_air_db);
                for s in frame.iter_mut() {
                    *s = self.eq.process(*s);
                }
            }

            // 6. Broadcast Compressor & Brickwall Limiter
            if cfg.comp_enabled {
                for s in frame.iter_mut() {
                    *s = self.comp.process(
                        *s,
                        cfg.comp_threshold_db,
                        cfg.comp_ratio,
                        cfg.comp_makeup_db,
                        cfg.limiter_ceiling_db,
                    );
                }
            }
        }

        // 7. Output gain & metering
        let out_gain = db_to_linear(cfg.output_gain_db);
        let mut clipping = false;
        for s in frame.iter_mut() {
            *s *= out_gain;
            if s.abs() >= 0.995 {
                clipping = true;
            }
        }
        let (output_peak_db, output_rms_db) = measure_block(frame);

        // Downsample 480 samples -> 32 peak bars for live GPUI waveform visualizer
        let mut waveform = [0.0_f32; WAVEFORM_BARS];
        let chunk = FRAME_SIZE_SAMPLES / WAVEFORM_BARS;
        for (i, dst) in waveform.iter_mut().enumerate() {
            let start_idx = i * chunk;
            let mut max_a = 0.0_f32;
            for &s in &frame[start_idx..(start_idx + chunk).min(FRAME_SIZE_SAMPLES)] {
                let a = s.abs();
                if a > max_a {
                    max_a = a;
                }
            }
            // Mild visual curve so conversational levels read clearly
            *dst = max_a.sqrt().clamp(0.0, 1.0);
        }

        let frame_budget_us = (FRAME_SIZE_SAMPLES as f32 / self.sample_rate) * 1_000_000.0;
        let elapsed_us = start.elapsed().as_secs_f32() * 1_000_000.0;
        let cpu_load_pct = (elapsed_us / frame_budget_us * 100.0).clamp(0.0, 100.0);

        TelemetrySnapshot {
            input_peak_db,
            input_rms_db,
            output_peak_db,
            output_rms_db,
            vad_probability: if cfg.denoise_enabled && !cfg.master_bypass {
                self.denoiser.last_vad()
            } else {
                0.0
            },
            denoise_reduction_db,
            gate_open: if cfg.gate_enabled && !cfg.master_bypass {
                self.gate.is_open()
            } else {
                true
            },
            comp_gr_db: if cfg.comp_enabled && !cfg.master_bypass {
                self.comp.last_gain_reduction_db()
            } else {
                0.0
            },
            cpu_load_pct,
            clipping,
            waveform,
        }
    }

    pub fn reset(&mut self) {
        self.hpf.reset();
        self.gate.reset();
        self.eq.reset();
        self.comp.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use safi_core::{DspConfig, TARGET_SAMPLE_RATE};

    #[test]
    fn silence_stays_silent() {
        let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
        let params = AtomicParams::from_config(&DspConfig::default());
        let mut frame = [0.0_f32; FRAME_SIZE_SAMPLES];
        let tele = chain.process_frame(&mut frame, &params);
        assert!(tele.output_peak_db < -90.0);
        assert!(!tele.clipping);
    }

    #[test]
    fn mute_zeros_output() {
        let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
        let cfg = DspConfig {
            muted: true,
            ..DspConfig::default()
        };
        let params = AtomicParams::from_config(&cfg);
        let mut frame = [0.5_f32; FRAME_SIZE_SAMPLES];
        let tele = chain.process_frame(&mut frame, &params);
        assert!(frame.iter().all(|&s| s == 0.0));
        assert_eq!(tele.output_peak_db, -120.0);
    }

    #[test]
    fn process_sine_wave_finite_and_limited() {
        let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
        let params = AtomicParams::from_config(&DspConfig::default());
        let mut frame = [0.0_f32; FRAME_SIZE_SAMPLES];
        for (i, s) in frame.iter_mut().enumerate() {
            *s = 0.8 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin();
        }
        let tele = chain.process_frame(&mut frame, &params);
        assert!(frame.iter().all(|s| s.is_finite()));
        assert!(tele.cpu_load_pct >= 0.0);
    }
}

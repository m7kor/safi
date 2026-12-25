use crate::compressor::CompressorLimiter;
use crate::deesser::DeEsser;
use crate::denoiser::Denoiser;
use crate::eq::VoiceEq;
use crate::expander::DownwardExpander;
use crate::gate::NoiseGate;
use crate::highpass::HighPassFilter;
use crate::limiter::LookAheadLimiter;
use crate::meter::measure_block;
use crate::spectrum::SpectrumAnalyzer;
use safi_core::{
    db_to_linear, AtomicParams, TelemetrySnapshot, FRAME_SIZE_SAMPLES, SPECTRUM_BARS, WAVEFORM_BARS,
};
use std::time::Instant;

/// Unified, zero-allocation Pure Rust voice processing signal chain:
/// `Sanitize -> DC Block -> Input Gain -> HPF -> AI Denoise (nnnoiseless) -> Expander -> Gate -> De-esser -> 4-Band EQ -> Compressor -> Output Gain -> Look-Ahead Limiter`.
pub struct SignalChain {
    sample_rate: f32,
    dc_prev_in: f32,
    dc_prev_out: f32,
    smoothed_in_gain: f32,
    smoothed_out_gain: f32,
    hpf: HighPassFilter,
    denoiser: Denoiser,
    expander: DownwardExpander,
    gate: NoiseGate,
    deesser: DeEsser,
    eq: VoiceEq,
    comp: CompressorLimiter,
    limiter: LookAheadLimiter,
    spectrum: SpectrumAnalyzer,
}

impl SignalChain {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f32;
        Self {
            sample_rate: sr,
            dc_prev_in: 0.0,
            dc_prev_out: 0.0,
            smoothed_in_gain: 1.0,
            smoothed_out_gain: 1.0,
            hpf: HighPassFilter::new(sr, 80.0),
            denoiser: Denoiser::new(),
            expander: DownwardExpander::new(sr),
            gate: NoiseGate::new(sr),
            deesser: DeEsser::new(sr),
            eq: VoiceEq::new(sr),
            comp: CompressorLimiter::new(sr),
            limiter: LookAheadLimiter::new(sr),
            spectrum: SpectrumAnalyzer::new(sample_rate),
        }
    }

    #[inline]
    fn dc_block(&mut self, x: f32) -> f32 {
        let y = x - self.dc_prev_in + 0.9985 * self.dc_prev_out;
        self.dc_prev_in = x;
        self.dc_prev_out = y;
        y
    }

    /// Process exactly one 480-sample mono frame (10 ms @ 48 kHz) in place.
    pub fn process_frame(
        &mut self,
        frame: &mut [f32; FRAME_SIZE_SAMPLES],
        params: &AtomicParams,
    ) -> TelemetrySnapshot {
        let start = Instant::now();
        let cfg = params.snapshot();

        for s in frame.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            }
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
                deesser_gr_db: 0.0,
                limiter_gr_db: 0.0,
                cpu_load_pct: 0.0,
                clipping: false,
                waveform: [0.0; WAVEFORM_BARS],
                spectrum: [0.0; SPECTRUM_BARS],
            };
        }

        let mut denoise_reduction_db = 0.0_f32;
        let mut clipping = false;

        if !cfg.master_bypass {
            // 1. DC Offset Removal + Smoothed Input Gain
            let target_in = db_to_linear(cfg.input_gain_db);
            let in_step = (target_in - self.smoothed_in_gain) / FRAME_SIZE_SAMPLES as f32;
            for s in frame.iter_mut() {
                self.smoothed_in_gain += in_step;
                *s = self.dc_block(*s) * self.smoothed_in_gain;
            }

            // 2. High-pass filter
            if cfg.hpf_enabled {
                self.hpf.update_cutoff(cfg.hpf_cutoff_hz);
                for s in frame.iter_mut() {
                    *s = self.hpf.process(*s);
                }
            }

            // 3. AI Noise Suppressor (nnnoiseless — 1x Standard or 2x Ultra + VAD threshold)
            if cfg.denoise_enabled {
                let (_, pre_rms_db) = measure_block(frame);
                self.denoiser.process_frame(
                    frame,
                    cfg.denoise_strength,
                    cfg.denoise_vad_threshold,
                    cfg.denoise_ultra,
                );
                let (_, post_rms_db) = measure_block(frame);
                denoise_reduction_db = (post_rms_db - pre_rms_db).min(0.0);
            }

            // 4. EasyEffects-inspired Soft Downward Expander
            if cfg.expander_enabled {
                for s in frame.iter_mut() {
                    *s = self
                        .expander
                        .process(*s, cfg.expander_threshold_db, cfg.expander_ratio);
                }
            }

            // 5. Optional Hard Noise Gate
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

            // 6. EasyEffects-inspired Split-Band De-esser
            if cfg.deesser_enabled {
                for s in frame.iter_mut() {
                    *s = self
                        .deesser
                        .process(*s, cfg.deesser_threshold_db, cfg.deesser_amount);
                }
            }

            // 7. 4-Band Voice EQ
            if cfg.eq_enabled {
                self.eq.update(
                    cfg.eq_low_db,
                    cfg.eq_mud_db,
                    cfg.eq_presence_db,
                    cfg.eq_air_db,
                );
                for s in frame.iter_mut() {
                    *s = self.eq.process(*s);
                }
            }

            // 8. Broadcast Compressor
            if cfg.comp_enabled {
                for s in frame.iter_mut() {
                    *s = self.comp.process(
                        *s,
                        cfg.comp_threshold_db,
                        cfg.comp_ratio,
                        cfg.comp_makeup_db,
                    );
                }
            }

            // 9. Smoothed Output Gain + TRUE Look-Ahead Brickwall Limiter (5 ms)
            let target_out = db_to_linear(cfg.output_gain_db);
            let out_step = (target_out - self.smoothed_out_gain) / FRAME_SIZE_SAMPLES as f32;
            for s in frame.iter_mut() {
                self.smoothed_out_gain += out_step;
                let mut v = *s * self.smoothed_out_gain;
                if !v.is_finite() {
                    v = 0.0;
                }
                if cfg.limiter_enabled {
                    let (limited, hit) = self.limiter.process(v, cfg.limiter_ceiling_db);
                    if hit {
                        clipping = true;
                    }
                    v = limited;
                } else if v.abs() >= 0.995 {
                    clipping = true;
                }
                *s = v;
            }
        }

        let (output_peak_db, output_rms_db) = measure_block(frame);

        // Live 32-bar waveform visualizer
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
            *dst = max_a.sqrt().clamp(0.0, 1.0);
        }

        // Live 32-band logarithmic FFT spectrum analyzer (skipped in pure bypass to save CPU)
        let spectrum = if cfg.master_bypass {
            [0.0; SPECTRUM_BARS]
        } else {
            self.spectrum.analyze(frame)
        };

        let frame_budget_us = (FRAME_SIZE_SAMPLES as f32 / self.sample_rate) * 1_000_000.0;
        let elapsed_us = start.elapsed().as_secs_f32() * 1_000_000.0;
        let cpu_load_pct = (elapsed_us / frame_budget_us * 100.0).max(0.0);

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
            deesser_gr_db: if cfg.deesser_enabled && !cfg.master_bypass {
                self.deesser.last_gain_reduction_db()
            } else {
                0.0
            },
            limiter_gr_db: if cfg.limiter_enabled && !cfg.master_bypass {
                self.limiter.last_gain_reduction_db()
            } else {
                0.0
            },
            cpu_load_pct,
            clipping,
            waveform,
            spectrum,
        }
    }

    pub fn reset(&mut self) {
        self.dc_prev_in = 0.0;
        self.dc_prev_out = 0.0;
        self.smoothed_in_gain = 1.0;
        self.smoothed_out_gain = 1.0;
        self.hpf.reset();
        self.denoiser.reset();
        self.expander.reset();
        self.gate.reset();
        self.deesser.reset();
        self.eq.reset();
        self.comp.reset();
        self.limiter.reset();
        self.spectrum.reset();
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
    fn lookahead_limiter_enforces_ceiling_after_output_gain() {
        let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
        let cfg = DspConfig {
            output_gain_db: 12.0,
            comp_enabled: false,
            expander_enabled: false,
            deesser_enabled: false,
            limiter_enabled: true,
            limiter_ceiling_db: -1.0,
            denoise_enabled: false,
            gate_enabled: false,
            ..DspConfig::default()
        };
        let params = AtomicParams::from_config(&cfg);
        let mut frame = [0.0_f32; FRAME_SIZE_SAMPLES];
        for (i, s) in frame.iter_mut().enumerate() {
            *s = 0.9 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin();
        }
        let tele = chain.process_frame(&mut frame, &params);
        assert!(frame.iter().all(|s| s.is_finite()));
        assert!(
            tele.output_peak_db <= -0.95,
            "Limiter failed! output_peak_db = {}",
            tele.output_peak_db
        );
    }

    #[test]
    fn fft_spectrum_detects_active_tone() {
        let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
        let cfg = DspConfig {
            master_bypass: false,
            denoise_enabled: false,
            expander_enabled: false,
            gate_enabled: false,
            deesser_enabled: false,
            eq_enabled: false,
            comp_enabled: false,
            limiter_enabled: false,
            ..DspConfig::default()
        };
        let params = AtomicParams::from_config(&cfg);
        let mut frame = [0.0_f32; FRAME_SIZE_SAMPLES];
        let mut tele = TelemetrySnapshot::default();
        let mut phase = 0usize;
        for _ in 0..6 {
            for s in frame.iter_mut() {
                *s = 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * phase as f32 / 48_000.0).sin();
                phase += 1;
            }
            tele = chain.process_frame(&mut frame, &params);
        }
        let max_bin = tele.spectrum.iter().copied().fold(0.0_f32, f32::max);
        assert!(max_bin > 0.3, "Expected strong FFT peak, got {max_bin}");
    }

    #[test]
    fn master_bypass_is_truly_pure() {
        let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
        let cfg = DspConfig {
            master_bypass: true,
            input_gain_db: 12.0,
            output_gain_db: -12.0,
            ..DspConfig::default()
        };
        let params = AtomicParams::from_config(&cfg);
        let mut frame = [0.25_f32; FRAME_SIZE_SAMPLES];
        let original = frame;
        let _ = chain.process_frame(&mut frame, &params);
        assert_eq!(frame, original);
    }

    #[test]
    fn nan_samples_are_sanitized() {
        let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
        let params = AtomicParams::from_config(&DspConfig::default());
        let mut frame = [0.0_f32; FRAME_SIZE_SAMPLES];
        frame[10] = f32::NAN;
        frame[20] = f32::INFINITY;
        let _ = chain.process_frame(&mut frame, &params);
        assert!(frame.iter().all(|s| s.is_finite()));
    }
}

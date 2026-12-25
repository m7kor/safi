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
    db_to_linear, AtomicParams, DenoiserModel, TelemetrySnapshot, FRAME_SIZE_SAMPLES,
    SPECTRUM_BARS, WAVEFORM_BARS,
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
    // Track previous enable states so re-enabling a module never replays stale buffers/envelopes.
    prev_master_bypass: bool,
    prev_muted: bool,
    prev_hpf_enabled: bool,
    prev_denoise_enabled: bool,
    prev_expander_enabled: bool,
    prev_gate_enabled: bool,
    prev_deesser_enabled: bool,
    prev_eq_enabled: bool,
    prev_comp_enabled: bool,
    prev_limiter_enabled: bool,
    prev_denoiser_model: DenoiserModel,
    #[cfg(feature = "dpdfnet")]
    dpdfnet2: Option<crate::dpdfnet::runtime::DpdfNetSession>,
    #[cfg(feature = "dpdfnet")]
    dpdfnet8: Option<crate::dpdfnet::runtime::DpdfNetSession>,
    // HushMic-inspired Adaptive CPU Ladder: steps down Ultra -> Standard under sustained load.
    cpu_ema_pct: f32,
    high_cpu_streak: u16,
    low_cpu_streak: u16,
    ultra_throttled: bool,
    adaptive_cpu_enabled: bool,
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
            prev_master_bypass: false,
            prev_muted: false,
            prev_hpf_enabled: false,
            prev_denoise_enabled: false,
            prev_expander_enabled: false,
            prev_gate_enabled: false,
            prev_deesser_enabled: false,
            prev_eq_enabled: false,
            prev_comp_enabled: false,
            prev_limiter_enabled: false,
            prev_denoiser_model: DenoiserModel::Rnnoise,
            #[cfg(feature = "dpdfnet")]
            dpdfnet2: None,
            #[cfg(feature = "dpdfnet")]
            dpdfnet8: None,
            cpu_ema_pct: 0.0,
            high_cpu_streak: 0,
            low_cpu_streak: 0,
            ultra_throttled: false,
            adaptive_cpu_enabled: true,
        }
    }

    /// Enable or disable automatic Ultra -> Standard adaptive CPU throttling
    /// (useful for disabling throttling during fixed-mode benchmarks).
    #[inline]
    pub fn set_adaptive_cpu_enabled(&mut self, enabled: bool) {
        self.adaptive_cpu_enabled = enabled;
        if !enabled {
            self.ultra_throttled = false;
            self.high_cpu_streak = 0;
            self.low_cpu_streak = 0;
        }
    }

    /// Preload optional DPDFNet ONNX models from disk **before** entering the real-time loop.
    /// Zero disk I/O ever occurs inside `process_frame()`.
    pub fn preload_dpdfnet_models(&mut self) {
        #[cfg(feature = "dpdfnet")]
        {
            if let Some((path, true)) = crate::dpdfnet::resolve_model_path(DenoiserModel::DpdfNet2)
            {
                match crate::dpdfnet::runtime::DpdfNetSession::load(DenoiserModel::DpdfNet2, &path)
                {
                    Ok(sess) => {
                        self.dpdfnet2 = Some(sess);
                    }
                    Err(e) => {
                        eprintln!("SAFI: failed to load DPDFNet-2: {e}");
                    }
                }
            }
            if let Some((path, true)) = crate::dpdfnet::resolve_model_path(DenoiserModel::DpdfNet8)
            {
                match crate::dpdfnet::runtime::DpdfNetSession::load(DenoiserModel::DpdfNet8, &path)
                {
                    Ok(sess) => {
                        self.dpdfnet8 = Some(sess);
                    }
                    Err(e) => {
                        eprintln!("SAFI: failed to load DPDFNet-8: {e}");
                    }
                }
            }
        }
    }

    /// Returns `true` when the adaptive CPU ladder temporarily stepped Ultra (2x) down to Standard (1x).
    #[inline]
    pub fn is_ultra_throttled(&self) -> bool {
        self.ultra_throttled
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
            if !self.prev_muted {
                // Zero-allocation RT flush so pre-mute audio never replays on unmute.
                self.reset_rt();
                self.prev_muted = true;
            }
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
        if self.prev_muted {
            self.reset_rt();
            self.prev_muted = false;
        }

        let mut denoise_reduction_db = 0.0_f32;
        let mut clipping = false;

        if cfg.master_bypass {
            self.prev_master_bypass = true;
        } else {
            if self.prev_master_bypass {
                // Zero-allocation RT reset when leaving bypass.
                self.reset_rt();
                self.prev_master_bypass = false;
            }

            // 1. DC Offset Removal + Smoothed Input Gain
            let target_in = db_to_linear(cfg.input_gain_db);
            let in_step = (target_in - self.smoothed_in_gain) / FRAME_SIZE_SAMPLES as f32;
            for s in frame.iter_mut() {
                self.smoothed_in_gain += in_step;
                *s = self.dc_block(*s) * self.smoothed_in_gain;
            }

            // 2. High-pass filter
            if cfg.hpf_enabled {
                if !self.prev_hpf_enabled {
                    self.hpf.reset();
                }
                self.hpf.update_cutoff(cfg.hpf_cutoff_hz);
                for s in frame.iter_mut() {
                    *s = self.hpf.process(*s);
                }
            }
            self.prev_hpf_enabled = cfg.hpf_enabled;

            // 3. AI Noise Suppressor (nnnoiseless RNNoise or preloaded DPDFNet-2/8 ONNX model)
            if cfg.denoise_enabled {
                if !self.prev_denoise_enabled || self.prev_denoiser_model != cfg.denoiser_model {
                    self.denoiser.reset_rt();
                    #[cfg(feature = "dpdfnet")]
                    {
                        if let Some(s) = self.dpdfnet2.as_mut() {
                            s.reset();
                        }
                        if let Some(s) = self.dpdfnet8.as_mut() {
                            s.reset();
                        }
                    }
                }
                let (_, pre_rms_db) = measure_block(frame);
                #[cfg_attr(not(feature = "dpdfnet"), allow(unused_mut))]
                let mut used_dpdfnet = false;
                #[cfg(feature = "dpdfnet")]
                {
                    let target = match cfg.denoiser_model {
                        DenoiserModel::DpdfNet2 => self.dpdfnet2.as_mut(),
                        DenoiserModel::DpdfNet8 => self.dpdfnet8.as_mut(),
                        DenoiserModel::Rnnoise => None,
                    };
                    if let Some(sess) = target {
                        if sess.process_frame(frame, cfg.denoise_strength).is_ok() {
                            used_dpdfnet = true;
                        }
                    }
                }
                if !used_dpdfnet {
                    let effective_ultra = cfg.denoise_ultra && !self.ultra_throttled;
                    self.denoiser.process_frame(
                        frame,
                        cfg.denoise_strength,
                        cfg.denoise_vad_threshold,
                        effective_ultra,
                    );
                }
                let (_, post_rms_db) = measure_block(frame);
                denoise_reduction_db = (post_rms_db - pre_rms_db).min(0.0);
            }
            self.prev_denoise_enabled = cfg.denoise_enabled;
            self.prev_denoiser_model = cfg.denoiser_model;

            // 4. EasyEffects-inspired Soft Downward Expander
            if cfg.expander_enabled {
                if !self.prev_expander_enabled {
                    self.expander.reset();
                }
                for s in frame.iter_mut() {
                    *s = self
                        .expander
                        .process(*s, cfg.expander_threshold_db, cfg.expander_ratio);
                }
            }
            self.prev_expander_enabled = cfg.expander_enabled;

            // 5. Optional Hard Noise Gate
            if cfg.gate_enabled {
                if !self.prev_gate_enabled {
                    self.gate.reset();
                }
                for s in frame.iter_mut() {
                    *s = self.gate.process(
                        *s,
                        cfg.gate_threshold_db,
                        cfg.gate_attack_ms,
                        cfg.gate_release_ms,
                    );
                }
            }
            self.prev_gate_enabled = cfg.gate_enabled;

            // 6. EasyEffects-inspired Split-Band De-esser
            if cfg.deesser_enabled {
                if !self.prev_deesser_enabled {
                    self.deesser.reset();
                }
                for s in frame.iter_mut() {
                    *s = self
                        .deesser
                        .process(*s, cfg.deesser_threshold_db, cfg.deesser_amount);
                }
            }
            self.prev_deesser_enabled = cfg.deesser_enabled;

            // 7. 4-Band Voice EQ
            if cfg.eq_enabled {
                if !self.prev_eq_enabled {
                    self.eq.reset();
                }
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
            self.prev_eq_enabled = cfg.eq_enabled;

            // 8. Broadcast Compressor
            if cfg.comp_enabled {
                if !self.prev_comp_enabled {
                    self.comp.reset();
                }
                for s in frame.iter_mut() {
                    *s = self.comp.process(
                        *s,
                        cfg.comp_threshold_db,
                        cfg.comp_ratio,
                        cfg.comp_makeup_db,
                    );
                }
            }
            self.prev_comp_enabled = cfg.comp_enabled;

            // 9. Smoothed Output Gain + Look-Ahead Brickwall Limiter (5 ms)
            if cfg.limiter_enabled && !self.prev_limiter_enabled {
                self.limiter.reset();
            }
            self.prev_limiter_enabled = cfg.limiter_enabled;

            let target_out = db_to_linear(cfg.output_gain_db);
            let out_step = (target_out - self.smoothed_out_gain) / FRAME_SIZE_SAMPLES as f32;
            let limiter_ceiling = db_to_linear(cfg.limiter_ceiling_db.clamp(-6.0, -0.1));
            for s in frame.iter_mut() {
                self.smoothed_out_gain += out_step;
                let mut v = *s * self.smoothed_out_gain;
                if !v.is_finite() {
                    v = 0.0;
                }
                if cfg.limiter_enabled {
                    let (limited, hit) =
                        self.limiter.process_with_ceiling_linear(v, limiter_ceiling);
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

        // Adaptive CPU ladder with hysteresis: step down Ultra -> Standard if load > 75% for 5 frames;
        // recover back to Ultra when EMA load < 45% for 20 consecutive frames.
        self.cpu_ema_pct = self.cpu_ema_pct * 0.8 + cpu_load_pct * 0.2;
        if self.adaptive_cpu_enabled
            && cfg.denoise_enabled
            && cfg.denoise_ultra
            && !cfg.master_bypass
        {
            if !self.ultra_throttled {
                if self.cpu_ema_pct > 75.0 {
                    self.high_cpu_streak = self.high_cpu_streak.saturating_add(1);
                    if self.high_cpu_streak >= 5 {
                        self.ultra_throttled = true;
                        self.high_cpu_streak = 0;
                        self.low_cpu_streak = 0;
                    }
                } else {
                    self.high_cpu_streak = 0;
                }
            } else if self.cpu_ema_pct < 45.0 {
                self.low_cpu_streak = self.low_cpu_streak.saturating_add(1);
                if self.low_cpu_streak >= 20 {
                    self.ultra_throttled = false;
                    self.low_cpu_streak = 0;
                }
            } else {
                self.low_cpu_streak = 0;
            }
        } else {
            self.ultra_throttled = false;
            self.high_cpu_streak = 0;
            self.low_cpu_streak = 0;
        }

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

    /// Full cold reset (safe outside real-time audio callbacks; reallocates RNNoise state).
    pub fn reset(&mut self) {
        self.reset_common();
        self.denoiser.reset();
    }

    /// Zero-allocation real-time reset safe inside `APOProcess` / DSP worker threads.
    pub fn reset_rt(&mut self) {
        self.reset_common();
        self.denoiser.reset_rt();
    }

    fn reset_common(&mut self) {
        self.dc_prev_in = 0.0;
        self.dc_prev_out = 0.0;
        self.smoothed_in_gain = 1.0;
        self.smoothed_out_gain = 1.0;
        self.hpf.reset();
        self.expander.reset();
        self.gate.reset();
        self.deesser.reset();
        self.eq.reset();
        self.comp.reset();
        self.limiter.reset();
        self.spectrum.reset();
        #[cfg(feature = "dpdfnet")]
        {
            if let Some(s) = self.dpdfnet2.as_mut() {
                s.reset();
            }
            if let Some(s) = self.dpdfnet8.as_mut() {
                s.reset();
            }
        }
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

    #[test]
    fn reenabling_limiter_does_not_replay_stale_delay_buffer() {
        let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
        let on_cfg = DspConfig {
            denoise_enabled: false,
            hpf_enabled: false,
            expander_enabled: false,
            gate_enabled: false,
            deesser_enabled: false,
            eq_enabled: false,
            comp_enabled: false,
            limiter_enabled: true,
            ..DspConfig::default()
        };
        let off_cfg = DspConfig {
            limiter_enabled: false,
            ..on_cfg.clone()
        };
        let params = AtomicParams::from_config(&on_cfg);

        // Put a loud AC tone at the tail of frame 1 (sits inside the 240-sample limiter delay buffer).
        let mut burst = [0.0_f32; FRAME_SIZE_SAMPLES];
        for (i, s) in burst.iter_mut().enumerate().skip(280) {
            *s = 0.8 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin();
        }
        let _ = chain.process_frame(&mut burst, &params);

        // Toggle limiter OFF and flush DC blocker with silence.
        params.apply_config(&off_cfg);
        let mut silent = [0.0_f32; FRAME_SIZE_SAMPLES];
        let _ = chain.process_frame(&mut silent, &params);

        // Toggle limiter back ON with silence: the old delayed burst must NOT replay.
        params.apply_config(&on_cfg);
        let mut silent_after = [0.0_f32; FRAME_SIZE_SAMPLES];
        let _ = chain.process_frame(&mut silent_after, &params);
        let max_stale = silent_after
            .iter()
            .copied()
            .map(f32::abs)
            .fold(0.0, f32::max);
        assert!(
            max_stale < 0.01,
            "Stale audio leaked from limiter delay buffer: {max_stale}"
        );
    }

    #[test]
    fn unmuting_does_not_replay_stale_pre_mute_audio() {
        let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
        let active_cfg = DspConfig {
            denoise_enabled: false,
            hpf_enabled: false,
            expander_enabled: false,
            gate_enabled: false,
            deesser_enabled: false,
            eq_enabled: false,
            comp_enabled: false,
            limiter_enabled: true,
            muted: false,
            ..DspConfig::default()
        };
        let muted_cfg = DspConfig {
            muted: true,
            ..active_cfg.clone()
        };
        let params = AtomicParams::from_config(&active_cfg);

        // Fill limiter delay buffer with loud AC signal.
        let mut burst = [0.0_f32; FRAME_SIZE_SAMPLES];
        for (i, s) in burst.iter_mut().enumerate() {
            *s = 0.8 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin();
        }
        let _ = chain.process_frame(&mut burst, &params);

        // Engage mute with silence.
        params.apply_config(&muted_cfg);
        let mut muted_frame = [0.5_f32; FRAME_SIZE_SAMPLES];
        let _ = chain.process_frame(&mut muted_frame, &params);
        assert!(muted_frame.iter().all(|&s| s == 0.0));

        // Unmute with silence: no pre-mute samples may replay!
        params.apply_config(&active_cfg);
        let mut after_unmute = [0.0_f32; FRAME_SIZE_SAMPLES];
        let _ = chain.process_frame(&mut after_unmute, &params);
        let max_leak = after_unmute
            .iter()
            .copied()
            .map(f32::abs)
            .fold(0.0, f32::max);
        assert!(
            max_leak < 1e-5,
            "Pre-mute audio leaked after unmute: {max_leak}"
        );
    }

    #[test]
    fn unmuting_with_denoiser_enabled_stays_clean() {
        let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
        let active_cfg = DspConfig {
            denoise_enabled: true,
            denoise_ultra: true,
            limiter_enabled: true,
            muted: false,
            ..DspConfig::default()
        };
        let muted_cfg = DspConfig {
            muted: true,
            ..active_cfg.clone()
        };
        let params = AtomicParams::from_config(&active_cfg);

        let mut speech_like = [0.0_f32; FRAME_SIZE_SAMPLES];
        for (i, s) in speech_like.iter_mut().enumerate() {
            *s = 0.4 * (2.0 * std::f32::consts::PI * 300.0 * i as f32 / 48_000.0).sin();
        }
        let _ = chain.process_frame(&mut speech_like, &params);

        params.apply_config(&muted_cfg);
        let mut muted_frame = [0.3_f32; FRAME_SIZE_SAMPLES];
        let _ = chain.process_frame(&mut muted_frame, &params);
        assert!(muted_frame.iter().all(|&s| s == 0.0));

        params.apply_config(&active_cfg);
        let mut after_unmute = [0.0_f32; FRAME_SIZE_SAMPLES];
        let _ = chain.process_frame(&mut after_unmute, &params);
        let max_leak = after_unmute
            .iter()
            .copied()
            .map(f32::abs)
            .fold(0.0, f32::max);
        assert!(after_unmute.iter().all(|s| s.is_finite()));
        assert!(
            max_leak < 0.01,
            "Pre-mute audio leaked through denoiser after unmute: {max_leak}"
        );
    }
}

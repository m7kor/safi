//! Optional **DPDFNet** model discovery, status, and ONNX Runtime inference engine.
//!
//! Models are by Ceva (`ceva-ip/DPDFNet`, Apache-2.0) and distributed in ONNX format
//! via `Fovty/HushMic` releases (`dpdfnet2_48khz_hr.onnx` ~10.5 MB and
//! `dpdfnet8_48khz_hr.onnx` ~14.9 MB). Both operate natively at **48 kHz mono, 480-sample
//! (10 ms) hops**, matching SAFI's internal pipeline.
//!
//! Use `scripts/download_dpdfnet.ps1` to download and SHA-256 verify the models into
//! `%APPDATA%\SAFI\models\`.
//!
//! Build with `--features safi-dsp/dpdfnet` to enable real ONNX Runtime CPU inference via `ort`.

use safi_core::DenoiserModel;
use std::path::PathBuf;

/// Runtime availability status for an optional DPDFNet model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DpdfNetStatus {
    /// Built-in Pure Rust RNNoise model (always available).
    BuiltIn,
    /// Model file exists and the `dpdfnet` inference feature is compiled in.
    Ready(PathBuf),
    /// Model file exists on disk, but binary was built without `--features dpdfnet`.
    FilePresentFeatureDisabled(PathBuf),
    /// Expected `.onnx` model file was not found yet (run `scripts/download_dpdfnet.ps1`).
    MissingModel(PathBuf),
}

impl DpdfNetStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::BuiltIn | Self::Ready(_))
    }

    pub fn short_text(&self) -> &'static str {
        match self {
            Self::BuiltIn => "Built-in • Pure Rust",
            Self::Ready(_) => "ONNX Ready",
            Self::FilePresentFeatureDisabled(_) => "Model found (build w/ --features dpdfnet)",
            Self::MissingModel(_) => "Model missing (→ RNNoise fallback)",
        }
    }
}

/// Resolve the expected local path for a DPDFNet model file.
/// Checks `%APPDATA%\SAFI\models\<file>` first, then `./models/<file>` next to the exe.
pub fn resolve_model_path(model: DenoiserModel) -> Option<(PathBuf, bool)> {
    let filename = model.onnx_filename()?;
    let appdata_path = DenoiserModel::models_dir().join(filename);
    if appdata_path.exists() {
        return Some((appdata_path, true));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local = dir.join("models").join(filename);
            if local.exists() {
                return Some((local, true));
            }
        }
    }
    let cwd_local = PathBuf::from("models").join(filename);
    if cwd_local.exists() {
        return Some((cwd_local, true));
    }
    Some((appdata_path, false))
}

/// Check the runtime status of a `DenoiserModel`.
pub fn check_model_status(model: DenoiserModel) -> DpdfNetStatus {
    if model == DenoiserModel::Rnnoise {
        return DpdfNetStatus::BuiltIn;
    }
    match resolve_model_path(model) {
        Some((path, true)) => {
            if cfg!(feature = "dpdfnet") {
                DpdfNetStatus::Ready(path)
            } else {
                DpdfNetStatus::FilePresentFeatureDisabled(path)
            }
        }
        Some((path, false)) => DpdfNetStatus::MissingModel(path),
        None => DpdfNetStatus::BuiltIn,
    }
}

/// Return status for all supported denoiser models (for UI & `--doctor`).
pub fn model_inventory() -> Vec<(DenoiserModel, DpdfNetStatus)> {
    DenoiserModel::ALL
        .into_iter()
        .map(|m| (m, check_model_status(m)))
        .collect()
}

// ---------------------------------------------------------------------------
// Real ONNX Runtime DPDFNet Engine (behind `--features dpdfnet`)
// ---------------------------------------------------------------------------

#[cfg(feature = "dpdfnet")]
pub mod runtime {
    use super::*;
    use ort::session::{builder::GraphOptimizationLevel, Session};
    use ort::value::TensorRef;
    use rustfft::{num_complex::Complex32, Fft, FftPlanner};
    use safi_core::FRAME_SIZE_SAMPLES;
    use std::path::Path;
    use std::sync::Arc;

    pub const N_FFT: usize = 960;
    pub const HOP: usize = FRAME_SIZE_SAMPLES; // 480
    pub const FREQ_BINS: usize = N_FFT / 2 + 1; // 481
    pub const SPEC_LEN: usize = FREQ_BINS * 2; // 962

    /// Vorbis COLA window at 50% overlap (`N_FFT = 960`, `HOP = 480`).
    fn vorbis_window() -> [f32; N_FFT] {
        let h = (N_FFT as f32) * 0.5;
        let mut w = [0.0_f32; N_FFT];
        for (n, wn) in w.iter_mut().enumerate() {
            let s = (0.5 * std::f32::consts::PI * (n as f32 + 0.5) / h).sin();
            *wn = (0.5 * std::f32::consts::PI * s * s).sin();
        }
        w
    }

    fn parse_csv_f32(s: &str) -> Vec<f32> {
        s.split(',')
            .filter_map(|t| t.trim().parse::<f32>().ok())
            .collect()
    }

    /// Real-time 48 kHz mono DPDFNet ONNX Runtime denoiser session.
    pub struct DpdfNetSession {
        session: Session,
        model: DenoiserModel,
        state_in: Vec<f32>,
        state_out: Vec<f32>,
        init_state: Vec<f32>,
        window: [f32; N_FFT],
        in_ring: [f32; N_FFT],
        ola: [f32; N_FFT],
        /// 1-frame (10 ms) delay line keeping the dry path phase-aligned with DPDFNet STFT output
        /// so dry/wet blending never causes comb filtering.
        dry_delay: [f32; FRAME_SIZE_SAMPLES],
        spec: [f32; SPEC_LEN],
        spec_e: [f32; SPEC_LEN],
        fft: Arc<dyn Fft<f32>>,
        ifft: Arc<dyn Fft<f32>>,
        scratch: Vec<Complex32>,
    }

    impl DpdfNetSession {
        /// Load a DPDFNet ONNX model from disk (`dpdfnet2_48khz_hr.onnx` or `dpdfnet8_48khz_hr.onnx`).
        pub fn load(model: DenoiserModel, path: &Path) -> Result<Self, String> {
            let session = Session::builder()
                .map_err(|e| e.to_string())?
                .with_execution_providers([ort::ep::CPU::default().build()])
                .map_err(|e| e.to_string())?
                .with_intra_threads(1)
                .map_err(|e| e.to_string())?
                .with_inter_threads(1)
                .map_err(|e| e.to_string())?
                .with_optimization_level(GraphOptimizationLevel::All)
                .map_err(|e| e.to_string())?
                .commit_from_file(path)
                .map_err(|e| format!("commit_from_file({}): {e}", path.display()))?;

            let meta = session.metadata().map_err(|e| e.to_string())?;
            let state_size: usize = meta
                .custom("state_size")
                .and_then(|s| s.trim().parse().ok())
                .or_else(|| {
                    session
                        .inputs()
                        .get(1)
                        .and_then(|outlet| outlet.dtype().tensor_shape())
                        .and_then(|shape| shape.last().copied())
                        .filter(|&d| d > 0)
                        .map(|d| d as usize)
                })
                .ok_or("could not determine DPDFNet state_size")?;

            let erb_sz: usize = meta
                .custom("erb_norm_state_size")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(481);
            let spec_sz: usize = meta
                .custom("spec_norm_state_size")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(96);
            let erb_init = meta
                .custom("erb_norm_init")
                .map(|s| parse_csv_f32(&s))
                .unwrap_or_default();
            let spec_init = meta
                .custom("spec_norm_init")
                .map(|s| parse_csv_f32(&s))
                .unwrap_or_default();
            drop(meta);

            let mut init_state = vec![0.0_f32; state_size];
            if erb_init.len() == erb_sz && erb_sz <= state_size {
                init_state[0..erb_sz].copy_from_slice(&erb_init);
            }
            if spec_init.len() == spec_sz && erb_sz + spec_sz <= state_size {
                init_state[erb_sz..erb_sz + spec_sz].copy_from_slice(&spec_init);
            }

            let mut planner = FftPlanner::<f32>::new();
            let fft = planner.plan_fft_forward(N_FFT);
            let ifft = planner.plan_fft_inverse(N_FFT);

            Ok(Self {
                session,
                model,
                state_in: init_state.clone(),
                state_out: vec![0.0_f32; state_size],
                init_state,
                window: vorbis_window(),
                in_ring: [0.0; N_FFT],
                ola: [0.0; N_FFT],
                dry_delay: [0.0; FRAME_SIZE_SAMPLES],
                spec: [0.0; SPEC_LEN],
                spec_e: [0.0; SPEC_LEN],
                fft,
                ifft,
                scratch: vec![Complex32::new(0.0, 0.0); N_FFT],
            })
        }

        pub fn model(&self) -> DenoiserModel {
            self.model
        }

        pub fn state_size(&self) -> usize {
            self.init_state.len()
        }

        /// Zero-allocation reset of recurrent state and overlap-add STFT buffers.
        pub fn reset(&mut self) {
            self.state_in.copy_from_slice(&self.init_state);
            self.state_out.fill(0.0);
            self.in_ring.fill(0.0);
            self.ola.fill(0.0);
            self.dry_delay.fill(0.0);
        }

        /// Process one 480-sample (10 ms @ 48 kHz) mono hop in place.
        pub fn process_frame(
            &mut self,
            samples: &mut [f32; FRAME_SIZE_SAMPLES],
            strength: f32,
        ) -> Result<(), String> {
            let mix = strength.clamp(0.0, 1.0);
            let dry_mix = 1.0 - mix;

            // 1. Causal Vorbis-windowed STFT analysis
            self.in_ring.copy_within(HOP.., 0);
            for (dst, &s) in self.in_ring[N_FFT - HOP..].iter_mut().zip(samples.iter()) {
                *dst = if s.is_finite() { s } else { 0.0 };
            }
            for i in 0..N_FFT {
                self.scratch[i] = Complex32::new(self.in_ring[i] * self.window[i], 0.0);
            }
            self.fft.process(&mut self.scratch);
            for k in 0..FREQ_BINS {
                self.spec[2 * k] = self.scratch[k].re;
                self.spec[2 * k + 1] = self.scratch[k].im;
            }

            // 2. ONNX Runtime recurrent step
            let spec_t =
                TensorRef::from_array_view(([1usize, 1, FREQ_BINS, 2], self.spec.as_slice()))
                    .map_err(|e| e.to_string())?;
            let state_t =
                TensorRef::from_array_view(([self.state_in.len()], self.state_in.as_slice()))
                    .map_err(|e| e.to_string())?;
            let outputs = self
                .session
                .run(ort::inputs! { "spec" => spec_t, "state_in" => state_t })
                .map_err(|e| e.to_string())?;

            let (_, e_slice) = outputs
                .get("spec_e")
                .ok_or("DPDFNet model missing output 'spec_e'")?
                .try_extract_tensor::<f32>()
                .map_err(|e| e.to_string())?;
            if e_slice.len() != self.spec_e.len() {
                return Err(format!(
                    "Unexpected spec_e len {}, expected {}",
                    e_slice.len(),
                    self.spec_e.len()
                ));
            }
            self.spec_e.copy_from_slice(e_slice);

            let (_, s_slice) = outputs
                .get("state_out")
                .ok_or("DPDFNet model missing output 'state_out'")?
                .try_extract_tensor::<f32>()
                .map_err(|e| e.to_string())?;
            if s_slice.len() != self.state_out.len() {
                return Err(format!(
                    "Unexpected state_out len {}, expected {}",
                    s_slice.len(),
                    self.state_out.len()
                ));
            }
            self.state_out.copy_from_slice(s_slice);
            drop(outputs);
            std::mem::swap(&mut self.state_in, &mut self.state_out);

            // 3. Hermitian ISTFT + overlap-add synthesis
            for k in 0..FREQ_BINS {
                self.scratch[k] = Complex32::new(self.spec_e[2 * k], self.spec_e[2 * k + 1]);
            }
            for j in FREQ_BINS..N_FFT {
                self.scratch[j] = self.scratch[N_FFT - j].conj();
            }
            self.ifft.process(&mut self.scratch);
            let norm = 1.0 / (N_FFT as f32);
            self.ola.copy_within(HOP.., 0);
            self.ola[N_FFT - HOP..].fill(0.0);
            for i in 0..N_FFT {
                self.ola[i] += self.scratch[i].re * norm * self.window[i];
            }

            // 4. Phase-aligned dry/wet blend
            for (idx, dst) in samples.iter_mut().enumerate() {
                let delayed_dry = self.dry_delay[idx];
                self.dry_delay[idx] = *dst;
                let wet = self.ola[idx];
                let w = if wet.is_finite() { wet } else { 0.0 };
                *dst = delayed_dry * dry_mix + w * mix;
            }
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn loads_and_runs_dpdfnet2_and_dpdfnet8_if_downloaded() {
            for &model in &[DenoiserModel::DpdfNet2, DenoiserModel::DpdfNet8] {
                let Some((path, true)) = resolve_model_path(model) else {
                    eprintln!("Skipping {model:?}: model file not downloaded");
                    continue;
                };
                let mut sess = DpdfNetSession::load(model, &path).expect("load DPDFNet ONNX");
                let expected_state = match model {
                    DenoiserModel::DpdfNet2 => 56_436,
                    DenoiserModel::DpdfNet8 => 90_228,
                    _ => unreachable!(),
                };
                assert_eq!(sess.state_size(), expected_state);
                let mut frame = [0.0_f32; FRAME_SIZE_SAMPLES];
                for (i, s) in frame.iter_mut().enumerate() {
                    *s = 0.25 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin();
                }
                sess.process_frame(&mut frame, 1.0).expect("run hop");
                assert!(frame.iter().all(|s| s.is_finite()));
                sess.reset();
                let mut silence = [0.0_f32; FRAME_SIZE_SAMPLES];
                sess.process_frame(&mut silence, 1.0).expect("run silence");
                assert!(silence.iter().all(|s| s.is_finite()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rnnoise_is_always_built_in() {
        assert_eq!(
            check_model_status(DenoiserModel::Rnnoise),
            DpdfNetStatus::BuiltIn
        );
        assert!(check_model_status(DenoiserModel::Rnnoise).is_ready());
    }

    #[test]
    fn model_inventory_lists_all_three_models() {
        let inv = model_inventory();
        assert_eq!(inv.len(), 3);
        assert_eq!(inv[0].0, DenoiserModel::Rnnoise);
        assert_eq!(inv[1].0, DenoiserModel::DpdfNet2);
        assert_eq!(inv[2].0, DenoiserModel::DpdfNet8);
    }

    #[test]
    fn dpdfnet_filenames_match_hushmic_releases() {
        assert_eq!(
            DenoiserModel::DpdfNet2.onnx_filename(),
            Some("dpdfnet2_48khz_hr.onnx")
        );
        assert_eq!(
            DenoiserModel::DpdfNet8.onnx_filename(),
            Some("dpdfnet8_48khz_hr.onnx")
        );
    }
}

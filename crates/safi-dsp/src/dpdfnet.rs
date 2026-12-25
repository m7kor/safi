//! Optional **DPDFNet** model discovery and status module.
//!
//! Models are by Ceva (`ceva-ip/DPDFNet`, Apache-2.0) and distributed in ONNX format
//! via `Fovty/HushMic` releases (`dpdfnet2_48khz_hr.onnx` ~10.5 MB and
//! `dpdfnet8_48khz_hr.onnx` ~14.9 MB). Both operate natively at **48 kHz mono, 480-sample
//! (10 ms) hops**, matching SAFI's internal pipeline.
//!
//! Use `scripts/download_dpdfnet.ps1` to download and SHA-256 verify the models into
//! `%APPDATA%\SAFI\models\`.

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
            Self::FilePresentFeatureDisabled(_) => "Model found (ONNX feature off → RNNoise)",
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

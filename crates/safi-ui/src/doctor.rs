//! System diagnostic report (`safi --doctor`) and live Windows APO registration check.

use safi_audio::enumerate_devices;
use safi_core::{AppSettings, DenoiserModel};
use std::path::PathBuf;

/// Check the official Windows `AudioEngine\AudioProcessingObjects` registration key.
pub fn is_apo_registered() -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("reg")
            .args([
                "query",
                r"HKLM\SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{8B7E4E5A-9C12-4A4E-B71D-5AF1A0D10001}",
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Print a complete diagnostic snapshot of settings, models, devices, and APO state.
pub fn run_doctor() {
    let (settings, warnings) = AppSettings::load_with_warnings();
    let inv = enumerate_devices();
    let cfg_path = AppSettings::settings_path();
    let shared_path = AppSettings::shared_settings_path();
    let cfg = &settings.dsp_config;

    println!(
        "SAFI v{} — System Diagnostic Report (--doctor)",
        env!("CARGO_PKG_VERSION")
    );
    println!("Config path   : {}", cfg_path.display());
    println!(
        "Shared config : {} ({})",
        shared_path.display(),
        if shared_path.exists() {
            "synced for audiodg.exe"
        } else {
            "not created yet"
        }
    );
    println!("Schema version: {}", settings.schema_version);
    println!("Latency mode  : {:?}", settings.latency_mode);
    println!(
        "DSP flags     : bypass={} muted={} denoise={} (model={} ultra={} str={:.0}% vad={:.0}%) exp={} deess={} eq={} comp={} lim={}",
        cfg.master_bypass,
        cfg.muted,
        cfg.denoise_enabled,
        cfg.denoiser_model.short_label(),
        cfg.denoise_ultra,
        cfg.denoise_strength * 100.0,
        cfg.denoise_vad_threshold * 100.0,
        cfg.expander_enabled,
        cfg.deesser_enabled,
        cfg.eq_enabled,
        cfg.comp_enabled,
        cfg.limiter_enabled,
    );
    println!("AI models dir : {}", DenoiserModel::models_dir().display());
    for (model, status) in safi_dsp::dpdfnet::model_inventory() {
        println!("  - {:<10}: {}", model.short_label(), status.short_text());
    }
    if !warnings.is_empty() {
        println!("Warnings      :");
        for w in warnings {
            println!("  - {w}");
        }
    }
    println!("Selected input : {:?}", settings.selected_input);
    println!("Selected output: {:?}", settings.selected_output);
    println!("Input devices  ({}):", inv.inputs.len());
    for d in &inv.inputs {
        let def = if d.is_default { " [default]" } else { "" };
        println!(
            "  - {}{def} ({} Hz, {} ch)",
            d.name, d.sample_rate, d.channels
        );
    }
    println!("Output devices ({}):", inv.outputs.len());
    for d in &inv.outputs {
        let def = if d.is_default { " [default]" } else { "" };
        println!(
            "  - {}{def} ({} Hz, {} ch)",
            d.name, d.sample_rate, d.channels
        );
    }
    let dll_rel = PathBuf::from("target/release/safi_apo.dll");
    let protected_dll = std::env::var("ProgramFiles")
        .map(|pf| PathBuf::from(pf).join("SAFI").join("safi_apo.dll"))
        .ok();
    println!(
        "Local APO DLL : {} ({})",
        dll_rel.display(),
        if dll_rel.exists() {
            "found"
        } else {
            "not found in cwd"
        }
    );
    if let Some(p) = protected_dll {
        println!(
            "Protected DLL : {} ({})",
            p.display(),
            if p.exists() {
                "installed"
            } else {
                "not installed"
            }
        );
    }
    println!(
        "APO Registered: {}",
        if is_apo_registered() {
            "yes (AudioEngine)"
        } else {
            "no"
        }
    );
}

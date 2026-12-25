use crate::params::DspConfig;
use crate::settings::AppSettings;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// A named studio processing profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub config: DspConfig,
}

impl Preset {
    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }

    pub fn from_toml(src: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(src)
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, self.to_toml()?)?;
        Ok(())
    }

    pub fn load_from_file(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let src = std::fs::read_to_string(path)?;
        Ok(Self::from_toml(&src)?)
    }
}

/// Load any user-saved TOML presets from `%APPDATA%\SAFI\presets`.
pub fn load_custom_presets() -> Vec<Preset> {
    let dir = AppSettings::presets_dir();
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("toml") {
                if let Ok(preset) = Preset::load_from_file(&path) {
                    out.push(preset);
                }
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Delete a user-saved custom preset TOML file by ID.
pub fn delete_custom_preset(id: &str) -> Result<(), Box<dyn std::error::Error>> {
    let path = AppSettings::presets_dir().join(format!("{id}.toml"));
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// Curated factory presets engineered for common voice setups.
pub fn builtin_presets() -> Vec<Preset> {
    vec![
        Preset {
            id: "broadcast_clean".into(),
            name: "Broadcast Clean".into(),
            description: "Warm, balanced studio tone with natural AI noise reduction.".into(),
            config: DspConfig::default(),
        },
        Preset {
            id: "discord_crisp".into(),
            name: "Discord Crisp".into(),
            description: "Tight noise gate and forward vocal presence for voice chat.".into(),
            config: DspConfig {
                hpf_cutoff_hz: 95.0,
                denoise_strength: 0.95,
                denoise_vad_threshold: 0.72,
                gate_threshold_db: -38.0,
                gate_release_ms: 110.0,
                eq_low_db: 0.5,
                eq_mud_db: -3.0,
                eq_presence_db: 3.5,
                eq_air_db: 2.0,
                comp_threshold_db: -20.0,
                comp_ratio: 3.5,
                comp_makeup_db: 4.0,
                ..DspConfig::default()
            },
        },
        Preset {
            id: "kb_kill".into(),
            name: "KB Kill".into(),
            description: "Aggressive suppression tailored for mechanical keyboards and fans.".into(),
            config: DspConfig {
                hpf_cutoff_hz: 115.0,
                denoise_strength: 1.0,
                denoise_vad_threshold: 0.82,
                gate_threshold_db: -34.0,
                gate_attack_ms: 3.0,
                gate_release_ms: 85.0,
                eq_low_db: -0.5,
                eq_mud_db: -3.5,
                eq_presence_db: 2.5,
                eq_air_db: 1.0,
                comp_threshold_db: -18.0,
                comp_ratio: 4.0,
                comp_makeup_db: 3.5,
                ..DspConfig::default()
            },
        },
        Preset {
            id: "podcast_warm".into(),
            name: "Podcast Warm".into(),
            description: "Rich low-end body, gentle leveling, and smooth silky top end.".into(),
            config: DspConfig {
                hpf_cutoff_hz: 70.0,
                denoise_strength: 0.80,
                denoise_vad_threshold: 0.60,
                gate_threshold_db: -46.0,
                gate_attack_ms: 6.0,
                gate_release_ms: 200.0,
                eq_low_db: 3.0,
                eq_mud_db: -2.0,
                eq_presence_db: 1.5,
                eq_air_db: 2.5,
                comp_threshold_db: -21.0,
                comp_ratio: 2.8,
                comp_makeup_db: 3.5,
                ..DspConfig::default()
            },
        },
        Preset {
            id: "studio_raw".into(),
            name: "Studio Raw".into(),
            description: "All DSP modules bypassed for pure A/B reference comparison.".into(),
            config: DspConfig {
                master_bypass: true,
                hpf_enabled: false,
                denoise_enabled: false,
                gate_enabled: false,
                eq_enabled: false,
                comp_enabled: false,
                ..DspConfig::default()
            },
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_roundtrip_toml() {
        let presets = builtin_presets();
        assert_eq!(presets.len(), 5);
        for p in presets {
            let encoded = p.to_toml().expect("serialize preset");
            let decoded = Preset::from_toml(&encoded).expect("deserialize preset");
            assert_eq!(p, decoded);
        }
    }
}

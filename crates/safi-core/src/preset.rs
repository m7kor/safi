use crate::params::DspConfig;
use crate::settings::AppSettings;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static PRESET_SEQ: AtomicU64 = AtomicU64::new(0);

/// Validate that a preset ID is strictly safe (`[a-zA-Z0-9_-]+`, 1..=64 chars)
/// to prevent path traversal attacks like `../important`.
pub fn validate_preset_id(id: &str) -> Result<&str, &'static str> {
    if id.is_empty() || id.len() > 64 {
        return Err("Preset ID must be 1..=64 characters");
    }
    if id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Ok(id)
    } else {
        Err("Preset ID contains invalid characters")
    }
}

/// Generate a collision-free custom preset ID even when called multiple times within the same ms.
pub fn generate_unique_preset_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = PRESET_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("custom_{millis}_{seq}")
}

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
        let mut p: Self = toml::from_str(src)?;
        p.config = p.config.validate_and_normalize();
        Ok(p)
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        validate_preset_id(&self.id)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, self.to_toml()?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn load_from_file(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let src = std::fs::read_to_string(path)?;
        let preset = Self::from_toml(&src)?;
        validate_preset_id(&preset.id)?;
        Ok(preset)
    }
}

/// Load any valid user-saved TOML presets from `%APPDATA%\SAFI\presets`.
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

/// Delete a user-saved custom preset TOML file strictly inside `presets_dir()`.
pub fn delete_custom_preset(id: &str) -> Result<(), Box<dyn std::error::Error>> {
    validate_preset_id(id)?;
    let dir = AppSettings::presets_dir();
    let path = dir.join(format!("{id}.toml"));
    if path.parent() != Some(dir.as_path()) {
        return Err("Refusing to delete path outside presets directory".into());
    }
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// Curated factory presets engineered for common voice setups.
pub fn builtin_presets() -> Vec<Preset> {
    vec![
        Preset {
            id: "voice_focus".into(),
            name: "Voice Focus Pro".into(),
            description:
                "Zero mid-sentence chopping: hard gate OFF, AI Denoise 85%, smooth leveling.".into(),
            config: DspConfig {
                input_gain_db: 2.5,
                hpf_cutoff_hz: 75.0,
                denoise_strength: 0.85,
                denoise_vad_threshold: 0.45,
                gate_enabled: false,
                eq_low_db: 1.5,
                eq_mud_db: -3.0,
                eq_presence_db: 3.5,
                eq_air_db: 1.5,
                comp_threshold_db: -24.0,
                comp_ratio: 2.8,
                comp_makeup_db: 6.0,
                ..DspConfig::default()
            },
        },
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
                denoise_strength: 0.92,
                denoise_vad_threshold: 0.60,
                gate_enabled: true,
                gate_threshold_db: -44.0,
                gate_release_ms: 180.0,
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
            description: "Aggressive 2-pass suppression for mechanical keyboards and fans.".into(),
            config: DspConfig {
                hpf_cutoff_hz: 110.0,
                denoise_strength: 0.98,
                denoise_vad_threshold: 0.72,
                denoise_ultra: true,
                gate_enabled: true,
                gate_threshold_db: -40.0,
                gate_attack_ms: 2.0,
                gate_release_ms: 140.0,
                eq_low_db: -0.5,
                eq_mud_db: -3.5,
                eq_presence_db: 2.5,
                eq_air_db: 1.0,
                comp_threshold_db: -18.0,
                comp_ratio: 4.0,
                comp_makeup_db: 4.0,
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
                denoise_vad_threshold: 0.40,
                gate_enabled: false,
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
            description: "True pure bypass for honest A/B reference comparison.".into(),
            config: DspConfig {
                master_bypass: true,
                hpf_enabled: false,
                denoise_enabled: false,
                gate_enabled: false,
                eq_enabled: false,
                comp_enabled: false,
                limiter_enabled: false,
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
        assert_eq!(presets.len(), 6);
        for p in presets {
            let encoded = p.to_toml().expect("serialize preset");
            let decoded = Preset::from_toml(&encoded).expect("deserialize preset");
            assert_eq!(p, decoded);
        }
    }

    #[test]
    fn preset_id_rejects_path_traversal() {
        assert!(validate_preset_id("../evil").is_err());
        assert!(validate_preset_id("foo/bar").is_err());
        assert!(validate_preset_id("foo\\bar").is_err());
        assert!(validate_preset_id("").is_err());
        assert!(validate_preset_id("voice_focus-1").is_ok());
    }

    #[test]
    fn unique_preset_ids_never_collide() {
        let a = generate_unique_preset_id();
        let b = generate_unique_preset_id();
        assert_ne!(a, b);
    }
}

use crate::params::DspConfig;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Selectable studio accent theme persisted in `settings.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentTheme {
    Teal,
    Amber,
    Ice,
}

impl Default for AccentTheme {
    fn default() -> Self {
        Self::Teal
    }
}

/// Latency profile selector (persisted for DSP worker scheduling).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LatencyMode {
    UltraLow, // 10 ms frame budget
    Balanced, // 20 ms scheduling comfort
    Safe,     // 40 ms maximum stability
}

impl Default for LatencyMode {
    fn default() -> Self {
        Self::UltraLow
    }
}

impl LatencyMode {
    pub fn label(self) -> &'static str {
        match self {
            LatencyMode::UltraLow => "Ultra-Low (10 ms)",
            LatencyMode::Balanced => "Balanced (20 ms)",
            LatencyMode::Safe => "Safe (40 ms)",
        }
    }
}

/// Full persisted application settings stored at `%APPDATA%\SAFI\settings.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    pub selected_input: Option<String>,
    pub selected_output: Option<String>,
    pub monitor_enabled: bool,
    pub auto_start_engine: bool,
    pub active_preset_id: String,
    pub accent_theme: AccentTheme,
    pub latency_mode: LatencyMode,
    pub compact_meters: bool,
    pub dsp_config: DspConfig,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            selected_input: None,
            selected_output: None,
            monitor_enabled: false,
            auto_start_engine: false,
            active_preset_id: "broadcast_clean".into(),
            accent_theme: AccentTheme::Teal,
            latency_mode: LatencyMode::UltraLow,
            compact_meters: false,
            dsp_config: DspConfig::default(),
        }
    }
}

impl AppSettings {
    /// Resolve `%APPDATA%\SAFI` (or `./.safi` fallback if APPDATA is unavailable).
    pub fn config_dir() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            PathBuf::from(appdata).join("SAFI")
        } else {
            PathBuf::from(".safi")
        }
    }

    pub fn settings_path() -> PathBuf {
        Self::config_dir().join("settings.toml")
    }

    pub fn presets_dir() -> PathBuf {
        Self::config_dir().join("presets")
    }

    pub fn load() -> Self {
        let path = Self::settings_path();
        if let Ok(src) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = toml::from_str::<AppSettings>(&src) {
                return parsed;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let path = Self::settings_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self)?;
        std::fs::write(&path, body)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_toml_roundtrip() {
        let original = AppSettings {
            auto_start_engine: true,
            accent_theme: AccentTheme::Ice,
            latency_mode: LatencyMode::Balanced,
            ..AppSettings::default()
        };
        let encoded = toml::to_string_pretty(&original).expect("serialize settings");
        let decoded: AppSettings = toml::from_str(&encoded).expect("deserialize settings");
        assert_eq!(original, decoded);
    }
}

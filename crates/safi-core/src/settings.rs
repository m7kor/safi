use crate::params::DspConfig;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// Selectable studio accent theme persisted in `settings.toml`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentTheme {
    #[default]
    Teal,
    Amber,
    Ice,
}

/// Latency profile selector genuinely controlling ring buffer headroom and worker scheduling.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LatencyMode {
    #[default]
    UltraLow, // 10 ms frame budget, tight buffer
    Balanced, // 20 ms comfort buffer
    Safe,     // 40 ms maximum stability
}

impl LatencyMode {
    pub fn label(self) -> &'static str {
        match self {
            LatencyMode::UltraLow => "Ultra-Low (10 ms)",
            LatencyMode::Balanced => "Balanced (20 ms)",
            LatencyMode::Safe => "Safe (40 ms)",
        }
    }

    /// Number of 480-sample (10 ms) frames pre-buffered for output stability.
    pub fn prefill_frames(self) -> usize {
        match self {
            LatencyMode::UltraLow => 1,
            LatencyMode::Balanced => 2,
            LatencyMode::Safe => 4,
        }
    }

    /// Ring buffer capacity in multiples of 480-sample frames.
    pub fn ring_capacity_frames(self) -> usize {
        match self {
            LatencyMode::UltraLow => 16, // ~160 ms ceiling
            LatencyMode::Balanced => 32, // ~320 ms ceiling
            LatencyMode::Safe => 64,     // ~640 ms ceiling
        }
    }

    /// DSP worker poll sleep duration when waiting for next 480-sample frame.
    pub fn poll_sleep(self) -> Duration {
        match self {
            LatencyMode::UltraLow => Duration::from_micros(500),
            LatencyMode::Balanced => Duration::from_millis(1),
            LatencyMode::Safe => Duration::from_millis(2),
        }
    }
}

/// Full persisted application settings stored atomically at `%APPDATA%\SAFI\settings.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub schema_version: u32,
    pub selected_input: Option<String>,
    pub selected_output: Option<String>,
    pub monitor_enabled: bool,
    pub auto_start_engine: bool,
    pub active_preset_id: String,
    pub accent_theme: AccentTheme,
    pub latency_mode: LatencyMode,
    pub compact_meters: bool,
    /// EasyEffects-inspired Preset Autoloading: maps microphone device name -> preset id.
    #[serde(default)]
    pub autoload_presets: BTreeMap<String, String>,
    pub dsp_config: DspConfig,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            selected_input: None,
            selected_output: None,
            monitor_enabled: false,
            auto_start_engine: false,
            active_preset_id: "voice_focus".into(),
            accent_theme: AccentTheme::Teal,
            latency_mode: LatencyMode::UltraLow,
            compact_meters: false,
            autoload_presets: BTreeMap::new(),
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

    /// Resolve shared config dir accessible to BOTH the user UI and `audiodg.exe` (`LOCAL SERVICE`).
    pub fn shared_config_dir() -> PathBuf {
        if let Ok(pd) = std::env::var("ProgramData") {
            PathBuf::from(pd).join("SAFI")
        } else {
            Self::config_dir()
        }
    }

    pub fn shared_settings_path() -> PathBuf {
        Self::shared_config_dir().join("settings.toml")
    }

    pub fn settings_path() -> PathBuf {
        // Prefer %ProgramData%\SAFI\settings.toml when present so LOCAL SERVICE (audiodg.exe)
        // and the desktop UI always read the exact same live config.
        let shared = Self::shared_settings_path();
        if shared.exists() {
            shared
        } else {
            Self::config_dir().join("settings.toml")
        }
    }

    pub fn presets_dir() -> PathBuf {
        Self::config_dir().join("presets")
    }

    /// Load settings and return any migration/parse warnings instead of swallowing errors silently.
    pub fn load_with_warnings() -> (Self, Vec<String>) {
        let path = Self::settings_path();
        let mut warnings = Vec::new();
        if !path.exists() {
            return (Self::default(), warnings);
        }
        match std::fs::read_to_string(&path) {
            Ok(src) => match toml::from_str::<AppSettings>(&src) {
                Ok(mut parsed) => {
                    if parsed.schema_version < CURRENT_SCHEMA_VERSION {
                        warnings.push(format!(
                            "Migrated settings from schema v{} to v{CURRENT_SCHEMA_VERSION}",
                            parsed.schema_version
                        ));
                        parsed.schema_version = CURRENT_SCHEMA_VERSION;
                    }
                    parsed.dsp_config = parsed.dsp_config.validate_and_normalize();
                    (parsed, warnings)
                }
                Err(err) => {
                    warnings.push(format!(
                        "Could not parse settings.toml ({err}); using safe defaults"
                    ));
                    (Self::default(), warnings)
                }
            },
            Err(err) => {
                warnings.push(format!(
                    "Could not read settings.toml ({err}); using safe defaults"
                ));
                (Self::default(), warnings)
            }
        }
    }

    pub fn load() -> Self {
        Self::load_with_warnings().0
    }

    /// Atomically write settings via temporary file + rename to prevent torn TOML reads in APO sync.
    pub fn save(&self) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let path = Self::settings_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut normalized = self.clone();
        normalized.schema_version = CURRENT_SCHEMA_VERSION;
        normalized.dsp_config = normalized.dsp_config.validate_and_normalize();

        let body = toml::to_string_pretty(&normalized)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, &body)?;
        std::fs::rename(&tmp, &path)?;
        // Best-effort mirror to %ProgramData%\SAFI\settings.toml for audiodg.exe (LOCAL SERVICE).
        let shared = Self::shared_settings_path();
        if shared != path {
            if let Some(parent) = shared.parent() {
                if std::fs::create_dir_all(parent).is_ok() {
                    let s_tmp = shared.with_extension("toml.tmp");
                    if std::fs::write(&s_tmp, &body).is_ok() {
                        let _ = std::fs::rename(&s_tmp, &shared);
                    }
                }
            }
        }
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

    #[test]
    fn legacy_settings_without_schema_version_deserialize() {
        let legacy = r#"
monitor_enabled = true
auto_start_engine = false
active_preset_id = "broadcast_clean"
accent_theme = "teal"
latency_mode = "ultra_low"
compact_meters = false

[dsp_config]
hpf_cutoff_hz = 85.0
"#;
        let parsed: AppSettings = toml::from_str(legacy).expect("legacy parse");
        assert_eq!(parsed.dsp_config.hpf_cutoff_hz, 85.0);
        assert!(parsed.dsp_config.limiter_enabled);
    }
}

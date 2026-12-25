pub mod params;
pub mod preset;
pub mod settings;
pub mod telemetry;

pub use params::{sanitize_f32, AtomicParams, DenoiserModel, DspConfig};
pub use preset::{
    builtin_presets, delete_custom_preset, generate_unique_preset_id, load_custom_presets,
    validate_preset_id, Preset,
};
pub use settings::{AccentTheme, AppSettings, LatencyMode};
pub use telemetry::{AtomicTelemetry, TelemetrySnapshot, SPECTRUM_BARS, WAVEFORM_BARS};

/// Target sample rate required natively by `nnnoiseless` (RNNoise).
pub const TARGET_SAMPLE_RATE: u32 = 48_000;

/// Fixed frame size in samples for 10 ms at 48 kHz.
pub const FRAME_SIZE_SAMPLES: usize = 480;

/// Convert decibels to linear gain multiplier.
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return 1.0;
    }
    10.0_f32.powf(db * 0.05)
}

/// Convert linear amplitude to decibels (clamped at -120 dBFS floor).
#[inline]
pub fn linear_to_db(linear: f32) -> f32 {
    if !linear.is_finite() || linear <= 1e-6 {
        -120.0
    } else {
        (20.0 * linear.log10()).max(-120.0)
    }
}

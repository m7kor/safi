pub mod params;
pub mod preset;
pub mod settings;
pub mod telemetry;

pub use params::{AtomicParams, DspConfig};
pub use preset::{builtin_presets, delete_custom_preset, load_custom_presets, Preset};
pub use settings::{AccentTheme, AppSettings, LatencyMode};
pub use telemetry::{AtomicTelemetry, TelemetrySnapshot, WAVEFORM_BARS};

/// Target sample rate required natively by `nnnoiseless` (RNNoise).
pub const TARGET_SAMPLE_RATE: u32 = 48_000;

/// Fixed frame size in samples for 10 ms at 48 kHz.
pub const FRAME_SIZE_SAMPLES: usize = 480;

/// Convert decibels to linear gain multiplier.
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db * 0.05)
}

/// Convert linear amplitude to decibels (clamped at -120 dBFS floor).
#[inline]
pub fn linear_to_db(linear: f32) -> f32 {
    if linear <= 1e-6 {
        -120.0
    } else {
        (20.0 * linear.log10()).max(-120.0)
    }
}

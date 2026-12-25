use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;

/// Selectable AI noise suppression model backend.
///
/// - `Rnnoise`: built-in 100% Pure Rust (`nnnoiseless`), zero external files or DLLs.
/// - `DpdfNet2`: Ceva DPDFNet-2 48 kHz (`dpdfnet2_48khz_hr.onnx`, Apache-2.0, ~10.5 MB, lighter).
/// - `DpdfNet8`: Ceva DPDFNet-8 48 kHz (`dpdfnet8_48khz_hr.onnx`, Apache-2.0, ~14.9 MB, highest quality).
///
/// When a DPDFNet model is selected without the optional `dpdfnet` runtime feature or its
/// `.onnx` file present, SAFI gracefully falls back to `Rnnoise` with zero audio interruption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenoiserModel {
    #[default]
    Rnnoise,
    DpdfNet2,
    DpdfNet8,
}

impl DenoiserModel {
    pub const ALL: [DenoiserModel; 3] = [Self::Rnnoise, Self::DpdfNet2, Self::DpdfNet8];

    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Rnnoise => 0,
            Self::DpdfNet2 => 1,
            Self::DpdfNet8 => 2,
        }
    }

    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::DpdfNet2,
            2 => Self::DpdfNet8,
            _ => Self::Rnnoise,
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Rnnoise => "RNNoise",
            Self::DpdfNet2 => "DPDFNet-2",
            Self::DpdfNet8 => "DPDFNet-8",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Rnnoise => "RNNoise (Pure Rust, built-in)",
            Self::DpdfNet2 => "DPDFNet-2 (48 kHz, Light, Apache-2.0)",
            Self::DpdfNet8 => "DPDFNet-8 (48 kHz, HQ, Apache-2.0)",
        }
    }

    pub const fn onnx_filename(self) -> Option<&'static str> {
        match self {
            Self::Rnnoise => None,
            Self::DpdfNet2 => Some("dpdfnet2_48khz_hr.onnx"),
            Self::DpdfNet8 => Some("dpdfnet8_48khz_hr.onnx"),
        }
    }

    /// Default directory where optional DPDFNet `.onnx` models are stored (`%APPDATA%\SAFI\models`).
    pub fn models_dir() -> PathBuf {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("SAFI").join("models");
        }
        PathBuf::from("models")
    }
}

/// Guard against NaN / Infinity and clamp to `[min, max]`.
#[inline]
pub fn sanitize_f32(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}

/// Plain serializable DSP configuration snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DspConfig {
    /// True pure bypass (bypasses input/output gain and every DSP stage).
    pub master_bypass: bool,
    /// Input gain in dB (-24.0..=+24.0).
    pub input_gain_db: f32,
    /// Output makeup/monitor gain in dB (-24.0..=+24.0).
    pub output_gain_db: f32,
    /// Mute microphone output.
    pub muted: bool,

    // High-pass filter
    pub hpf_enabled: bool,
    pub hpf_cutoff_hz: f32,

    // AI Noise Suppressor (nnnoiseless or optional DPDFNet model)
    pub denoise_enabled: bool,
    pub denoiser_model: DenoiserModel,
    /// Wet/dry suppression amount (0.0 = dry, 1.0 = full suppression).
    pub denoise_strength: f32,
    /// Voice activity attenuation threshold (0.0..=1.0).
    pub denoise_vad_threshold: f32,
    /// Cascaded 2-pass neural denoising for loud/noisy rooms.
    pub denoise_ultra: bool,

    // EasyEffects-inspired Soft Downward Expander (gentler than hard Gate)
    pub expander_enabled: bool,
    pub expander_threshold_db: f32,
    pub expander_ratio: f32,

    // EasyEffects-inspired Split-Band De-esser (tames s / sh / س / ش sibilance)
    pub deesser_enabled: bool,
    pub deesser_threshold_db: f32,
    pub deesser_amount: f32,

    // Noise Gate
    pub gate_enabled: bool,
    pub gate_threshold_db: f32,
    pub gate_attack_ms: f32,
    pub gate_release_ms: f32,

    // 4-band Parametric Voice EQ
    pub eq_enabled: bool,
    pub eq_low_db: f32,      // Low shelf ~110 Hz
    pub eq_mud_db: f32,      // Bell cut/boost ~320 Hz
    pub eq_presence_db: f32, // Bell ~3200 Hz
    pub eq_air_db: f32,      // High shelf ~9500 Hz

    // Broadcast Compressor & Independent Final-Stage Limiter
    pub comp_enabled: bool,
    pub comp_threshold_db: f32,
    pub comp_ratio: f32,
    pub comp_makeup_db: f32,
    pub limiter_enabled: bool,
    pub limiter_ceiling_db: f32,
}

impl Default for DspConfig {
    fn default() -> Self {
        Self {
            master_bypass: false,
            input_gain_db: 0.0,
            output_gain_db: 0.0,
            muted: false,

            hpf_enabled: true,
            hpf_cutoff_hz: 80.0,

            denoise_enabled: true,
            denoiser_model: DenoiserModel::Rnnoise,
            denoise_strength: 0.90,
            denoise_vad_threshold: 0.55,
            denoise_ultra: false,

            expander_enabled: true,
            expander_threshold_db: -44.0,
            expander_ratio: 2.2,

            deesser_enabled: true,
            deesser_threshold_db: -24.0,
            deesser_amount: 0.45,

            gate_enabled: false,
            gate_threshold_db: -48.0,
            gate_attack_ms: 2.0,
            gate_release_ms: 220.0,

            eq_enabled: true,
            eq_low_db: 1.5,
            eq_mud_db: -2.5,
            eq_presence_db: 2.5,
            eq_air_db: 1.5,

            comp_enabled: true,
            comp_threshold_db: -18.0,
            comp_ratio: 3.0,
            comp_makeup_db: 3.0,
            limiter_enabled: true,
            limiter_ceiling_db: -1.0,
        }
    }
}

impl DspConfig {
    /// Validate, reject NaN/Infinity, and clamp every parameter to safe engineering bounds.
    pub fn validate_and_normalize(mut self) -> Self {
        let def = Self::default();
        self.input_gain_db = sanitize_f32(self.input_gain_db, def.input_gain_db, -24.0, 24.0);
        self.output_gain_db = sanitize_f32(self.output_gain_db, def.output_gain_db, -24.0, 24.0);

        self.hpf_cutoff_hz = sanitize_f32(self.hpf_cutoff_hz, def.hpf_cutoff_hz, 20.0, 300.0);

        self.denoise_strength = sanitize_f32(self.denoise_strength, def.denoise_strength, 0.0, 1.0);
        self.denoise_vad_threshold = sanitize_f32(
            self.denoise_vad_threshold,
            def.denoise_vad_threshold,
            0.0,
            1.0,
        );

        self.expander_threshold_db = sanitize_f32(
            self.expander_threshold_db,
            def.expander_threshold_db,
            -70.0,
            -12.0,
        );
        self.expander_ratio = sanitize_f32(self.expander_ratio, def.expander_ratio, 1.0, 8.0);

        self.deesser_threshold_db = sanitize_f32(
            self.deesser_threshold_db,
            def.deesser_threshold_db,
            -45.0,
            -6.0,
        );
        self.deesser_amount = sanitize_f32(self.deesser_amount, def.deesser_amount, 0.0, 1.0);

        self.gate_threshold_db =
            sanitize_f32(self.gate_threshold_db, def.gate_threshold_db, -80.0, -6.0);
        self.gate_attack_ms = sanitize_f32(self.gate_attack_ms, def.gate_attack_ms, 0.5, 50.0);
        self.gate_release_ms = sanitize_f32(self.gate_release_ms, def.gate_release_ms, 10.0, 800.0);

        self.eq_low_db = sanitize_f32(self.eq_low_db, def.eq_low_db, -12.0, 12.0);
        self.eq_mud_db = sanitize_f32(self.eq_mud_db, def.eq_mud_db, -12.0, 12.0);
        self.eq_presence_db = sanitize_f32(self.eq_presence_db, def.eq_presence_db, -12.0, 12.0);
        self.eq_air_db = sanitize_f32(self.eq_air_db, def.eq_air_db, -12.0, 12.0);

        self.comp_threshold_db =
            sanitize_f32(self.comp_threshold_db, def.comp_threshold_db, -40.0, 0.0);
        self.comp_ratio = sanitize_f32(self.comp_ratio, def.comp_ratio, 1.0, 12.0);
        self.comp_makeup_db = sanitize_f32(self.comp_makeup_db, def.comp_makeup_db, 0.0, 18.0);
        self.limiter_ceiling_db =
            sanitize_f32(self.limiter_ceiling_db, def.limiter_ceiling_db, -6.0, -0.1);
        self
    }
}

#[inline]
fn store_f32(atom: &AtomicU32, value: f32) {
    atom.store(value.to_bits(), Ordering::Relaxed);
}

#[inline]
fn load_f32(atom: &AtomicU32) -> f32 {
    f32::from_bits(atom.load(Ordering::Relaxed))
}

/// Lock-free reader parameter bank protected by a serialized writer mutex + even/odd seqlock.
/// Writers serialize via `writer_lock` (never acquired by the real-time audio reader), so
/// concurrent writers can never corrupt the seqlock generation counter.
pub struct AtomicParams {
    writer_lock: Mutex<()>,
    version: AtomicU64,

    master_bypass: AtomicBool,
    input_gain_db: AtomicU32,
    output_gain_db: AtomicU32,
    muted: AtomicBool,

    hpf_enabled: AtomicBool,
    hpf_cutoff_hz: AtomicU32,

    denoise_enabled: AtomicBool,
    denoiser_model: AtomicU8,
    denoise_strength: AtomicU32,
    denoise_vad_threshold: AtomicU32,
    denoise_ultra: AtomicBool,

    expander_enabled: AtomicBool,
    expander_threshold_db: AtomicU32,
    expander_ratio: AtomicU32,

    deesser_enabled: AtomicBool,
    deesser_threshold_db: AtomicU32,
    deesser_amount: AtomicU32,

    gate_enabled: AtomicBool,
    gate_threshold_db: AtomicU32,
    gate_attack_ms: AtomicU32,
    gate_release_ms: AtomicU32,

    eq_enabled: AtomicBool,
    eq_low_db: AtomicU32,
    eq_mud_db: AtomicU32,
    eq_presence_db: AtomicU32,
    eq_air_db: AtomicU32,

    comp_enabled: AtomicBool,
    comp_threshold_db: AtomicU32,
    comp_ratio: AtomicU32,
    comp_makeup_db: AtomicU32,
    limiter_enabled: AtomicBool,
    limiter_ceiling_db: AtomicU32,
}

impl Default for AtomicParams {
    fn default() -> Self {
        Self::from_config(&DspConfig::default())
    }
}

impl AtomicParams {
    /// Constructs a validated and normalized atomic parameter bank.
    pub fn from_config(cfg: &DspConfig) -> Self {
        let c = cfg.clone().validate_and_normalize();
        Self {
            writer_lock: Mutex::new(()),
            version: AtomicU64::new(0),
            master_bypass: AtomicBool::new(c.master_bypass),
            input_gain_db: AtomicU32::new(c.input_gain_db.to_bits()),
            output_gain_db: AtomicU32::new(c.output_gain_db.to_bits()),
            muted: AtomicBool::new(c.muted),

            hpf_enabled: AtomicBool::new(c.hpf_enabled),
            hpf_cutoff_hz: AtomicU32::new(c.hpf_cutoff_hz.to_bits()),

            denoise_enabled: AtomicBool::new(c.denoise_enabled),
            denoiser_model: AtomicU8::new(c.denoiser_model.as_u8()),
            denoise_strength: AtomicU32::new(c.denoise_strength.to_bits()),
            denoise_vad_threshold: AtomicU32::new(c.denoise_vad_threshold.to_bits()),
            denoise_ultra: AtomicBool::new(c.denoise_ultra),

            expander_enabled: AtomicBool::new(c.expander_enabled),
            expander_threshold_db: AtomicU32::new(c.expander_threshold_db.to_bits()),
            expander_ratio: AtomicU32::new(c.expander_ratio.to_bits()),

            deesser_enabled: AtomicBool::new(c.deesser_enabled),
            deesser_threshold_db: AtomicU32::new(c.deesser_threshold_db.to_bits()),
            deesser_amount: AtomicU32::new(c.deesser_amount.to_bits()),

            gate_enabled: AtomicBool::new(c.gate_enabled),
            gate_threshold_db: AtomicU32::new(c.gate_threshold_db.to_bits()),
            gate_attack_ms: AtomicU32::new(c.gate_attack_ms.to_bits()),
            gate_release_ms: AtomicU32::new(c.gate_release_ms.to_bits()),

            eq_enabled: AtomicBool::new(c.eq_enabled),
            eq_low_db: AtomicU32::new(c.eq_low_db.to_bits()),
            eq_mud_db: AtomicU32::new(c.eq_mud_db.to_bits()),
            eq_presence_db: AtomicU32::new(c.eq_presence_db.to_bits()),
            eq_air_db: AtomicU32::new(c.eq_air_db.to_bits()),

            comp_enabled: AtomicBool::new(c.comp_enabled),
            comp_threshold_db: AtomicU32::new(c.comp_threshold_db.to_bits()),
            comp_ratio: AtomicU32::new(c.comp_ratio.to_bits()),
            comp_makeup_db: AtomicU32::new(c.comp_makeup_db.to_bits()),
            limiter_enabled: AtomicBool::new(c.limiter_enabled),
            limiter_ceiling_db: AtomicU32::new(c.limiter_ceiling_db.to_bits()),
        }
    }

    /// Atomically apply an entire validated configuration using a writer-serialized seqlock.
    pub fn apply_config(&self, cfg: &DspConfig) {
        let c = cfg.clone().validate_and_normalize();
        let _guard = self.writer_lock.lock().unwrap_or_else(|e| e.into_inner());
        // Enter write (odd version)
        self.version.fetch_add(1, Ordering::AcqRel);

        self.master_bypass.store(c.master_bypass, Ordering::Relaxed);
        store_f32(&self.input_gain_db, c.input_gain_db);
        store_f32(&self.output_gain_db, c.output_gain_db);
        self.muted.store(c.muted, Ordering::Relaxed);

        self.hpf_enabled.store(c.hpf_enabled, Ordering::Relaxed);
        store_f32(&self.hpf_cutoff_hz, c.hpf_cutoff_hz);

        self.denoise_enabled
            .store(c.denoise_enabled, Ordering::Relaxed);
        self.denoiser_model
            .store(c.denoiser_model.as_u8(), Ordering::Relaxed);
        store_f32(&self.denoise_strength, c.denoise_strength);
        store_f32(&self.denoise_vad_threshold, c.denoise_vad_threshold);
        self.denoise_ultra.store(c.denoise_ultra, Ordering::Relaxed);

        self.expander_enabled
            .store(c.expander_enabled, Ordering::Relaxed);
        store_f32(&self.expander_threshold_db, c.expander_threshold_db);
        store_f32(&self.expander_ratio, c.expander_ratio);

        self.deesser_enabled
            .store(c.deesser_enabled, Ordering::Relaxed);
        store_f32(&self.deesser_threshold_db, c.deesser_threshold_db);
        store_f32(&self.deesser_amount, c.deesser_amount);

        self.gate_enabled.store(c.gate_enabled, Ordering::Relaxed);
        store_f32(&self.gate_threshold_db, c.gate_threshold_db);
        store_f32(&self.gate_attack_ms, c.gate_attack_ms);
        store_f32(&self.gate_release_ms, c.gate_release_ms);

        self.eq_enabled.store(c.eq_enabled, Ordering::Relaxed);
        store_f32(&self.eq_low_db, c.eq_low_db);
        store_f32(&self.eq_mud_db, c.eq_mud_db);
        store_f32(&self.eq_presence_db, c.eq_presence_db);
        store_f32(&self.eq_air_db, c.eq_air_db);

        self.comp_enabled.store(c.comp_enabled, Ordering::Relaxed);
        store_f32(&self.comp_threshold_db, c.comp_threshold_db);
        store_f32(&self.comp_ratio, c.comp_ratio);
        store_f32(&self.comp_makeup_db, c.comp_makeup_db);
        self.limiter_enabled
            .store(c.limiter_enabled, Ordering::Relaxed);
        store_f32(&self.limiter_ceiling_db, c.limiter_ceiling_db);

        // Exit write (even version)
        self.version.fetch_add(1, Ordering::Release);
    }

    /// Read a coherent snapshot via a bounded seqlock loop with an acquire fence.
    /// Bounded to `MAX_RETRIES` so the real-time audio thread can never spin indefinitely
    /// even if a non-RT writer thread is preempted mid-update.
    pub fn snapshot(&self) -> DspConfig {
        const MAX_RETRIES: usize = 1024;
        for _ in 0..MAX_RETRIES {
            let v1 = self.version.load(Ordering::Acquire);
            if v1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let cfg = self.read_raw();
            std::sync::atomic::fence(Ordering::Acquire);
            let v2 = self.version.load(Ordering::Relaxed);
            if v1 == v2 {
                return cfg;
            }
            std::hint::spin_loop();
        }
        // Extreme contention fallback: return a sanitized configuration without blocking.
        self.read_raw().validate_and_normalize()
    }

    #[inline]
    fn read_raw(&self) -> DspConfig {
        DspConfig {
            master_bypass: self.master_bypass.load(Ordering::Relaxed),
            input_gain_db: load_f32(&self.input_gain_db),
            output_gain_db: load_f32(&self.output_gain_db),
            muted: self.muted.load(Ordering::Relaxed),

            hpf_enabled: self.hpf_enabled.load(Ordering::Relaxed),
            hpf_cutoff_hz: load_f32(&self.hpf_cutoff_hz),

            denoise_enabled: self.denoise_enabled.load(Ordering::Relaxed),
            denoiser_model: DenoiserModel::from_u8(self.denoiser_model.load(Ordering::Relaxed)),
            denoise_strength: load_f32(&self.denoise_strength),
            denoise_vad_threshold: load_f32(&self.denoise_vad_threshold),
            denoise_ultra: self.denoise_ultra.load(Ordering::Relaxed),

            expander_enabled: self.expander_enabled.load(Ordering::Relaxed),
            expander_threshold_db: load_f32(&self.expander_threshold_db),
            expander_ratio: load_f32(&self.expander_ratio),

            deesser_enabled: self.deesser_enabled.load(Ordering::Relaxed),
            deesser_threshold_db: load_f32(&self.deesser_threshold_db),
            deesser_amount: load_f32(&self.deesser_amount),

            gate_enabled: self.gate_enabled.load(Ordering::Relaxed),
            gate_threshold_db: load_f32(&self.gate_threshold_db),
            gate_attack_ms: load_f32(&self.gate_attack_ms),
            gate_release_ms: load_f32(&self.gate_release_ms),

            eq_enabled: self.eq_enabled.load(Ordering::Relaxed),
            eq_low_db: load_f32(&self.eq_low_db),
            eq_mud_db: load_f32(&self.eq_mud_db),
            eq_presence_db: load_f32(&self.eq_presence_db),
            eq_air_db: load_f32(&self.eq_air_db),

            comp_enabled: self.comp_enabled.load(Ordering::Relaxed),
            comp_threshold_db: load_f32(&self.comp_threshold_db),
            comp_ratio: load_f32(&self.comp_ratio),
            comp_makeup_db: load_f32(&self.comp_makeup_db),
            limiter_enabled: self.limiter_enabled.load(Ordering::Relaxed),
            limiter_ceiling_db: load_f32(&self.limiter_ceiling_db),
        }
    }

    #[inline]
    fn write_single(&self, f: impl FnOnce()) {
        let _guard = self.writer_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.version.fetch_add(1, Ordering::AcqRel);
        f();
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn set_master_bypass(&self, v: bool) {
        self.write_single(|| self.master_bypass.store(v, Ordering::Relaxed));
    }
    pub fn set_muted(&self, v: bool) {
        self.write_single(|| self.muted.store(v, Ordering::Relaxed));
    }
    pub fn set_input_gain_db(&self, v: f32) {
        self.write_single(|| store_f32(&self.input_gain_db, sanitize_f32(v, 0.0, -24.0, 24.0)));
    }
    pub fn set_output_gain_db(&self, v: f32) {
        self.write_single(|| store_f32(&self.output_gain_db, sanitize_f32(v, 0.0, -24.0, 24.0)));
    }
    pub fn set_hpf_enabled(&self, v: bool) {
        self.write_single(|| self.hpf_enabled.store(v, Ordering::Relaxed));
    }
    pub fn set_hpf_cutoff_hz(&self, v: f32) {
        self.write_single(|| store_f32(&self.hpf_cutoff_hz, sanitize_f32(v, 80.0, 20.0, 300.0)));
    }
    pub fn set_denoise_enabled(&self, v: bool) {
        self.write_single(|| self.denoise_enabled.store(v, Ordering::Relaxed));
    }
    pub fn set_denoiser_model(&self, model: DenoiserModel) {
        self.write_single(|| self.denoiser_model.store(model.as_u8(), Ordering::Relaxed));
    }
    pub fn set_denoise_strength(&self, v: f32) {
        self.write_single(|| store_f32(&self.denoise_strength, sanitize_f32(v, 0.9, 0.0, 1.0)));
    }
    pub fn set_denoise_vad_threshold(&self, v: f32) {
        self.write_single(|| {
            store_f32(&self.denoise_vad_threshold, sanitize_f32(v, 0.55, 0.0, 1.0))
        });
    }
    pub fn set_denoise_ultra(&self, v: bool) {
        self.write_single(|| self.denoise_ultra.store(v, Ordering::Relaxed));
    }
    pub fn set_expander_enabled(&self, v: bool) {
        self.write_single(|| self.expander_enabled.store(v, Ordering::Relaxed));
    }
    pub fn set_expander_threshold_db(&self, v: f32) {
        self.write_single(|| {
            store_f32(
                &self.expander_threshold_db,
                sanitize_f32(v, -44.0, -70.0, -12.0),
            )
        });
    }
    pub fn set_expander_ratio(&self, v: f32) {
        self.write_single(|| store_f32(&self.expander_ratio, sanitize_f32(v, 2.2, 1.0, 8.0)));
    }
    pub fn set_deesser_enabled(&self, v: bool) {
        self.write_single(|| self.deesser_enabled.store(v, Ordering::Relaxed));
    }
    pub fn set_deesser_threshold_db(&self, v: f32) {
        self.write_single(|| {
            store_f32(
                &self.deesser_threshold_db,
                sanitize_f32(v, -24.0, -45.0, -6.0),
            )
        });
    }
    pub fn set_deesser_amount(&self, v: f32) {
        self.write_single(|| store_f32(&self.deesser_amount, sanitize_f32(v, 0.45, 0.0, 1.0)));
    }
    pub fn set_gate_enabled(&self, v: bool) {
        self.write_single(|| self.gate_enabled.store(v, Ordering::Relaxed));
    }
    pub fn set_gate_threshold_db(&self, v: f32) {
        self.write_single(|| {
            store_f32(&self.gate_threshold_db, sanitize_f32(v, -48.0, -80.0, -6.0))
        });
    }
    pub fn set_gate_release_ms(&self, v: f32) {
        self.write_single(|| store_f32(&self.gate_release_ms, sanitize_f32(v, 220.0, 10.0, 800.0)));
    }
    pub fn set_eq_enabled(&self, v: bool) {
        self.write_single(|| self.eq_enabled.store(v, Ordering::Relaxed));
    }
    pub fn set_eq_low_db(&self, v: f32) {
        self.write_single(|| store_f32(&self.eq_low_db, sanitize_f32(v, 0.0, -12.0, 12.0)));
    }
    pub fn set_eq_mud_db(&self, v: f32) {
        self.write_single(|| store_f32(&self.eq_mud_db, sanitize_f32(v, 0.0, -12.0, 12.0)));
    }
    pub fn set_eq_presence_db(&self, v: f32) {
        self.write_single(|| store_f32(&self.eq_presence_db, sanitize_f32(v, 0.0, -12.0, 12.0)));
    }
    pub fn set_eq_air_db(&self, v: f32) {
        self.write_single(|| store_f32(&self.eq_air_db, sanitize_f32(v, 0.0, -12.0, 12.0)));
    }
    pub fn set_comp_enabled(&self, v: bool) {
        self.write_single(|| self.comp_enabled.store(v, Ordering::Relaxed));
    }
    pub fn set_comp_threshold_db(&self, v: f32) {
        self.write_single(|| {
            store_f32(&self.comp_threshold_db, sanitize_f32(v, -18.0, -40.0, 0.0))
        });
    }
    pub fn set_comp_ratio(&self, v: f32) {
        self.write_single(|| store_f32(&self.comp_ratio, sanitize_f32(v, 3.0, 1.0, 12.0)));
    }
    pub fn set_comp_makeup_db(&self, v: f32) {
        self.write_single(|| store_f32(&self.comp_makeup_db, sanitize_f32(v, 3.0, 0.0, 18.0)));
    }
    pub fn set_limiter_enabled(&self, v: bool) {
        self.write_single(|| self.limiter_enabled.store(v, Ordering::Relaxed));
    }
    pub fn set_limiter_ceiling_db(&self, v: f32) {
        self.write_single(|| {
            store_f32(&self.limiter_ceiling_db, sanitize_f32(v, -1.0, -6.0, -0.1))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_config_sanitizes_nan_and_clamps() {
        let bad = DspConfig {
            input_gain_db: f32::NAN,
            output_gain_db: 999.0,
            hpf_cutoff_hz: f32::INFINITY,
            limiter_ceiling_db: 5.0,
            ..DspConfig::default()
        };
        let params = AtomicParams::from_config(&bad);
        let snap = params.snapshot();
        assert_eq!(snap.input_gain_db, 0.0);
        assert_eq!(snap.output_gain_db, 24.0);
        assert_eq!(snap.hpf_cutoff_hz, 80.0);
        assert_eq!(snap.limiter_ceiling_db, -0.1);
    }

    #[test]
    fn concurrent_writers_preserve_coherent_snapshots() {
        use std::sync::Arc;
        use std::thread;

        let preset_a = DspConfig {
            hpf_cutoff_hz: 60.0,
            input_gain_db: -6.0,
            ..DspConfig::default()
        };
        let preset_b = DspConfig {
            hpf_cutoff_hz: 140.0,
            input_gain_db: 6.0,
            ..DspConfig::default()
        };

        let bank = Arc::new(AtomicParams::from_config(&preset_a));
        let mut handles = Vec::new();
        for tid in 0..4 {
            let b = Arc::clone(&bank);
            let p = if tid % 2 == 0 {
                preset_a.clone()
            } else {
                preset_b.clone()
            };
            handles.push(thread::spawn(move || {
                for _ in 0..500 {
                    b.apply_config(&p);
                }
            }));
        }

        for _ in 0..1000 {
            let s = bank.snapshot();
            let valid_a = s.hpf_cutoff_hz == 60.0 && s.input_gain_db == -6.0;
            let valid_b = s.hpf_cutoff_hz == 140.0 && s.input_gain_db == 6.0;
            assert!(valid_a || valid_b, "Torn snapshot observed: {s:?}");
        }

        for h in handles {
            h.join().expect("writer thread finished");
        }
    }
}

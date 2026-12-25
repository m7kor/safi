use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Plain serializable DSP configuration snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DspConfig {
    /// Master bypass for instant A/B comparison.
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

    // AI Noise Suppressor (nnnoiseless)
    pub denoise_enabled: bool,
    /// Wet/dry suppression amount (0.0 = dry, 1.0 = full suppression).
    pub denoise_strength: f32,
    /// Voice activity threshold hint (0.0..=1.0).
    pub denoise_vad_threshold: f32,
    /// Cascaded 2-pass neural denoising for loud/noisy rooms.
    #[serde(default)]
    pub denoise_ultra: bool,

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

    // Broadcast Compressor & Limiter
    pub comp_enabled: bool,
    pub comp_threshold_db: f32,
    pub comp_ratio: f32,
    pub comp_makeup_db: f32,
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
            denoise_strength: 0.90,
            denoise_vad_threshold: 0.65,
            denoise_ultra: false,

            gate_enabled: true,
            gate_threshold_db: -42.0,
            gate_attack_ms: 4.0,
            gate_release_ms: 140.0,

            eq_enabled: true,
            eq_low_db: 1.5,
            eq_mud_db: -2.5,
            eq_presence_db: 2.5,
            eq_air_db: 1.5,

            comp_enabled: true,
            comp_threshold_db: -18.0,
            comp_ratio: 3.0,
            comp_makeup_db: 3.0,
            limiter_ceiling_db: -1.0,
        }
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

/// Lock-free atomic parameter bank shared between the GPUI UI thread
/// and the real-time DSP audio thread (zero mutexes, zero allocations).
pub struct AtomicParams {
    master_bypass: AtomicBool,
    input_gain_db: AtomicU32,
    output_gain_db: AtomicU32,
    muted: AtomicBool,

    hpf_enabled: AtomicBool,
    hpf_cutoff_hz: AtomicU32,

    denoise_enabled: AtomicBool,
    denoise_strength: AtomicU32,
    denoise_vad_threshold: AtomicU32,
    denoise_ultra: AtomicBool,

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
    limiter_ceiling_db: AtomicU32,
}

impl Default for AtomicParams {
    fn default() -> Self {
        Self::from_config(&DspConfig::default())
    }
}

impl AtomicParams {
    pub fn from_config(cfg: &DspConfig) -> Self {
        Self {
            master_bypass: AtomicBool::new(cfg.master_bypass),
            input_gain_db: AtomicU32::new(cfg.input_gain_db.to_bits()),
            output_gain_db: AtomicU32::new(cfg.output_gain_db.to_bits()),
            muted: AtomicBool::new(cfg.muted),

            hpf_enabled: AtomicBool::new(cfg.hpf_enabled),
            hpf_cutoff_hz: AtomicU32::new(cfg.hpf_cutoff_hz.to_bits()),

            denoise_enabled: AtomicBool::new(cfg.denoise_enabled),
            denoise_strength: AtomicU32::new(cfg.denoise_strength.to_bits()),
            denoise_vad_threshold: AtomicU32::new(cfg.denoise_vad_threshold.to_bits()),
            denoise_ultra: AtomicBool::new(cfg.denoise_ultra),

            gate_enabled: AtomicBool::new(cfg.gate_enabled),
            gate_threshold_db: AtomicU32::new(cfg.gate_threshold_db.to_bits()),
            gate_attack_ms: AtomicU32::new(cfg.gate_attack_ms.to_bits()),
            gate_release_ms: AtomicU32::new(cfg.gate_release_ms.to_bits()),

            eq_enabled: AtomicBool::new(cfg.eq_enabled),
            eq_low_db: AtomicU32::new(cfg.eq_low_db.to_bits()),
            eq_mud_db: AtomicU32::new(cfg.eq_mud_db.to_bits()),
            eq_presence_db: AtomicU32::new(cfg.eq_presence_db.to_bits()),
            eq_air_db: AtomicU32::new(cfg.eq_air_db.to_bits()),

            comp_enabled: AtomicBool::new(cfg.comp_enabled),
            comp_threshold_db: AtomicU32::new(cfg.comp_threshold_db.to_bits()),
            comp_ratio: AtomicU32::new(cfg.comp_ratio.to_bits()),
            comp_makeup_db: AtomicU32::new(cfg.comp_makeup_db.to_bits()),
            limiter_ceiling_db: AtomicU32::new(cfg.limiter_ceiling_db.to_bits()),
        }
    }

    pub fn apply_config(&self, cfg: &DspConfig) {
        self.master_bypass.store(cfg.master_bypass, Ordering::Relaxed);
        store_f32(&self.input_gain_db, cfg.input_gain_db.clamp(-24.0, 24.0));
        store_f32(&self.output_gain_db, cfg.output_gain_db.clamp(-24.0, 24.0));
        self.muted.store(cfg.muted, Ordering::Relaxed);

        self.hpf_enabled.store(cfg.hpf_enabled, Ordering::Relaxed);
        store_f32(&self.hpf_cutoff_hz, cfg.hpf_cutoff_hz.clamp(20.0, 300.0));

        self.denoise_enabled.store(cfg.denoise_enabled, Ordering::Relaxed);
        store_f32(&self.denoise_strength, cfg.denoise_strength.clamp(0.0, 1.0));
        store_f32(&self.denoise_vad_threshold, cfg.denoise_vad_threshold.clamp(0.0, 1.0));
        self.denoise_ultra.store(cfg.denoise_ultra, Ordering::Relaxed);

        self.gate_enabled.store(cfg.gate_enabled, Ordering::Relaxed);
        store_f32(&self.gate_threshold_db, cfg.gate_threshold_db.clamp(-80.0, -6.0));
        store_f32(&self.gate_attack_ms, cfg.gate_attack_ms.clamp(0.5, 50.0));
        store_f32(&self.gate_release_ms, cfg.gate_release_ms.clamp(10.0, 800.0));

        self.eq_enabled.store(cfg.eq_enabled, Ordering::Relaxed);
        store_f32(&self.eq_low_db, cfg.eq_low_db.clamp(-12.0, 12.0));
        store_f32(&self.eq_mud_db, cfg.eq_mud_db.clamp(-12.0, 12.0));
        store_f32(&self.eq_presence_db, cfg.eq_presence_db.clamp(-12.0, 12.0));
        store_f32(&self.eq_air_db, cfg.eq_air_db.clamp(-12.0, 12.0));

        self.comp_enabled.store(cfg.comp_enabled, Ordering::Relaxed);
        store_f32(&self.comp_threshold_db, cfg.comp_threshold_db.clamp(-40.0, 0.0));
        store_f32(&self.comp_ratio, cfg.comp_ratio.clamp(1.0, 12.0));
        store_f32(&self.comp_makeup_db, cfg.comp_makeup_db.clamp(0.0, 18.0));
        store_f32(&self.limiter_ceiling_db, cfg.limiter_ceiling_db.clamp(-6.0, -0.1));
    }

    pub fn snapshot(&self) -> DspConfig {
        DspConfig {
            master_bypass: self.master_bypass.load(Ordering::Relaxed),
            input_gain_db: load_f32(&self.input_gain_db),
            output_gain_db: load_f32(&self.output_gain_db),
            muted: self.muted.load(Ordering::Relaxed),

            hpf_enabled: self.hpf_enabled.load(Ordering::Relaxed),
            hpf_cutoff_hz: load_f32(&self.hpf_cutoff_hz),

            denoise_enabled: self.denoise_enabled.load(Ordering::Relaxed),
            denoise_strength: load_f32(&self.denoise_strength),
            denoise_vad_threshold: load_f32(&self.denoise_vad_threshold),
            denoise_ultra: self.denoise_ultra.load(Ordering::Relaxed),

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
            limiter_ceiling_db: load_f32(&self.limiter_ceiling_db),
        }
    }

    // Targeted setters for crisp zero-overhead UI controls
    pub fn set_master_bypass(&self, v: bool) {
        self.master_bypass.store(v, Ordering::Relaxed);
    }
    pub fn set_muted(&self, v: bool) {
        self.muted.store(v, Ordering::Relaxed);
    }
    pub fn set_input_gain_db(&self, v: f32) {
        store_f32(&self.input_gain_db, v.clamp(-24.0, 24.0));
    }
    pub fn set_output_gain_db(&self, v: f32) {
        store_f32(&self.output_gain_db, v.clamp(-24.0, 24.0));
    }
    pub fn set_hpf_enabled(&self, v: bool) {
        self.hpf_enabled.store(v, Ordering::Relaxed);
    }
    pub fn set_hpf_cutoff_hz(&self, v: f32) {
        store_f32(&self.hpf_cutoff_hz, v.clamp(20.0, 300.0));
    }
    pub fn set_denoise_enabled(&self, v: bool) {
        self.denoise_enabled.store(v, Ordering::Relaxed);
    }
    pub fn set_denoise_strength(&self, v: f32) {
        store_f32(&self.denoise_strength, v.clamp(0.0, 1.0));
    }
    pub fn set_denoise_ultra(&self, v: bool) {
        self.denoise_ultra.store(v, Ordering::Relaxed);
    }
    pub fn set_gate_enabled(&self, v: bool) {
        self.gate_enabled.store(v, Ordering::Relaxed);
    }
    pub fn set_gate_threshold_db(&self, v: f32) {
        store_f32(&self.gate_threshold_db, v.clamp(-80.0, -6.0));
    }
    pub fn set_gate_release_ms(&self, v: f32) {
        store_f32(&self.gate_release_ms, v.clamp(10.0, 800.0));
    }
    pub fn set_eq_enabled(&self, v: bool) {
        self.eq_enabled.store(v, Ordering::Relaxed);
    }
    pub fn set_eq_low_db(&self, v: f32) {
        store_f32(&self.eq_low_db, v.clamp(-12.0, 12.0));
    }
    pub fn set_eq_mud_db(&self, v: f32) {
        store_f32(&self.eq_mud_db, v.clamp(-12.0, 12.0));
    }
    pub fn set_eq_presence_db(&self, v: f32) {
        store_f32(&self.eq_presence_db, v.clamp(-12.0, 12.0));
    }
    pub fn set_eq_air_db(&self, v: f32) {
        store_f32(&self.eq_air_db, v.clamp(-12.0, 12.0));
    }
    pub fn set_comp_enabled(&self, v: bool) {
        self.comp_enabled.store(v, Ordering::Relaxed);
    }
    pub fn set_comp_threshold_db(&self, v: f32) {
        store_f32(&self.comp_threshold_db, v.clamp(-40.0, 0.0));
    }
    pub fn set_comp_ratio(&self, v: f32) {
        store_f32(&self.comp_ratio, v.clamp(1.0, 12.0));
    }
    pub fn set_comp_makeup_db(&self, v: f32) {
        store_f32(&self.comp_makeup_db, v.clamp(0.0, 18.0));
    }
    pub fn set_limiter_ceiling_db(&self, v: f32) {
        store_f32(&self.limiter_ceiling_db, v.clamp(-6.0, -0.1));
    }
}

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

/// Number of vertical bars rendered in the live studio waveform meter.
pub const WAVEFORM_BARS: usize = 32;
pub const SPECTRUM_BARS: usize = 32;

/// Plain UI-readable telemetry snapshot.
#[derive(Debug, Clone, Copy)]
pub struct TelemetrySnapshot {
    pub input_peak_db: f32,
    pub input_rms_db: f32,
    pub output_peak_db: f32,
    pub output_rms_db: f32,
    pub vad_probability: f32,
    pub denoise_reduction_db: f32,
    pub gate_open: bool,
    pub comp_gr_db: f32,
    pub deesser_gr_db: f32,
    pub limiter_gr_db: f32,
    pub cpu_load_pct: f32,
    pub clipping: bool,
    pub waveform: [f32; WAVEFORM_BARS],
    pub spectrum: [f32; SPECTRUM_BARS],
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            input_peak_db: -120.0,
            input_rms_db: -120.0,
            output_peak_db: -120.0,
            output_rms_db: -120.0,
            vad_probability: 0.0,
            denoise_reduction_db: 0.0,
            gate_open: false,
            comp_gr_db: 0.0,
            deesser_gr_db: 0.0,
            limiter_gr_db: 0.0,
            cpu_load_pct: 0.0,
            clipping: false,
            waveform: [0.0; WAVEFORM_BARS],
            spectrum: [0.0; SPECTRUM_BARS],
        }
    }
}

/// Lock-free telemetry bridge written by the DSP thread and read by GPUI at ~30 Hz.
pub struct AtomicTelemetry {
    input_peak_db: AtomicU32,
    input_rms_db: AtomicU32,
    output_peak_db: AtomicU32,
    output_rms_db: AtomicU32,
    vad_probability: AtomicU32,
    denoise_reduction_db: AtomicU32,
    gate_open: AtomicBool,
    comp_gr_db: AtomicU32,
    deesser_gr_db: AtomicU32,
    limiter_gr_db: AtomicU32,
    cpu_load_pct: AtomicU32,
    clipping: AtomicBool,
    waveform: [AtomicU8; WAVEFORM_BARS],
    spectrum: [AtomicU8; SPECTRUM_BARS],
}

impl Default for AtomicTelemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl AtomicTelemetry {
    pub fn new() -> Self {
        Self {
            input_peak_db: AtomicU32::new((-120.0_f32).to_bits()),
            input_rms_db: AtomicU32::new((-120.0_f32).to_bits()),
            output_peak_db: AtomicU32::new((-120.0_f32).to_bits()),
            output_rms_db: AtomicU32::new((-120.0_f32).to_bits()),
            vad_probability: AtomicU32::new(0.0_f32.to_bits()),
            denoise_reduction_db: AtomicU32::new(0.0_f32.to_bits()),
            gate_open: AtomicBool::new(false),
            comp_gr_db: AtomicU32::new(0.0_f32.to_bits()),
            deesser_gr_db: AtomicU32::new(0.0_f32.to_bits()),
            limiter_gr_db: AtomicU32::new(0.0_f32.to_bits()),
            cpu_load_pct: AtomicU32::new(0.0_f32.to_bits()),
            clipping: AtomicBool::new(false),
            waveform: std::array::from_fn(|_| AtomicU8::new(0)),
            spectrum: std::array::from_fn(|_| AtomicU8::new(0)),
        }
    }

    #[inline]
    pub fn publish(&self, s: TelemetrySnapshot) {
        self.input_peak_db
            .store(s.input_peak_db.to_bits(), Ordering::Relaxed);
        self.input_rms_db
            .store(s.input_rms_db.to_bits(), Ordering::Relaxed);
        self.output_peak_db
            .store(s.output_peak_db.to_bits(), Ordering::Relaxed);
        self.output_rms_db
            .store(s.output_rms_db.to_bits(), Ordering::Relaxed);
        self.vad_probability
            .store(s.vad_probability.to_bits(), Ordering::Relaxed);
        self.denoise_reduction_db
            .store(s.denoise_reduction_db.to_bits(), Ordering::Relaxed);
        self.gate_open.store(s.gate_open, Ordering::Relaxed);
        self.comp_gr_db
            .store(s.comp_gr_db.to_bits(), Ordering::Relaxed);
        self.deesser_gr_db
            .store(s.deesser_gr_db.to_bits(), Ordering::Relaxed);
        self.limiter_gr_db
            .store(s.limiter_gr_db.to_bits(), Ordering::Relaxed);
        self.cpu_load_pct
            .store(s.cpu_load_pct.to_bits(), Ordering::Relaxed);
        self.clipping.store(s.clipping, Ordering::Relaxed);
        for (slot, &val) in self.waveform.iter().zip(s.waveform.iter()) {
            slot.store((val.clamp(0.0, 1.0) * 255.0) as u8, Ordering::Relaxed);
        }
        for (slot, &val) in self.spectrum.iter().zip(s.spectrum.iter()) {
            slot.store((val.clamp(0.0, 1.0) * 255.0) as u8, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn snapshot(&self) -> TelemetrySnapshot {
        let mut waveform = [0.0_f32; WAVEFORM_BARS];
        for (dst, slot) in waveform.iter_mut().zip(self.waveform.iter()) {
            *dst = slot.load(Ordering::Relaxed) as f32 / 255.0;
        }
        let mut spectrum = [0.0_f32; SPECTRUM_BARS];
        for (dst, slot) in spectrum.iter_mut().zip(self.spectrum.iter()) {
            *dst = slot.load(Ordering::Relaxed) as f32 / 255.0;
        }
        TelemetrySnapshot {
            input_peak_db: f32::from_bits(self.input_peak_db.load(Ordering::Relaxed)),
            input_rms_db: f32::from_bits(self.input_rms_db.load(Ordering::Relaxed)),
            output_peak_db: f32::from_bits(self.output_peak_db.load(Ordering::Relaxed)),
            output_rms_db: f32::from_bits(self.output_rms_db.load(Ordering::Relaxed)),
            vad_probability: f32::from_bits(self.vad_probability.load(Ordering::Relaxed)),
            denoise_reduction_db: f32::from_bits(self.denoise_reduction_db.load(Ordering::Relaxed)),
            gate_open: self.gate_open.load(Ordering::Relaxed),
            comp_gr_db: f32::from_bits(self.comp_gr_db.load(Ordering::Relaxed)),
            deesser_gr_db: f32::from_bits(self.deesser_gr_db.load(Ordering::Relaxed)),
            limiter_gr_db: f32::from_bits(self.limiter_gr_db.load(Ordering::Relaxed)),
            cpu_load_pct: f32::from_bits(self.cpu_load_pct.load(Ordering::Relaxed)),
            clipping: self.clipping.load(Ordering::Relaxed),
            waveform,
            spectrum,
        }
    }
}

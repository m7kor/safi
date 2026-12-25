use crate::biquad::Biquad;

/// 2nd-order Butterworth high-pass filter for removing rumble, desk bumps, and AC hum.
pub struct HighPassFilter {
    sample_rate: f32,
    cutoff_hz: f32,
    filter: Biquad,
}

impl HighPassFilter {
    pub fn new(sample_rate: f32, cutoff_hz: f32) -> Self {
        let mut hpf = Self {
            sample_rate,
            cutoff_hz: -1.0,
            filter: Biquad::identity(),
        };
        hpf.update_cutoff(cutoff_hz);
        hpf
    }

    #[inline]
    pub fn update_cutoff(&mut self, cutoff_hz: f32) {
        let clamped = cutoff_hz.clamp(20.0, 300.0);
        if (clamped - self.cutoff_hz).abs() > 0.25 {
            self.cutoff_hz = clamped;
            self.filter
                .set_highpass(self.sample_rate, clamped, std::f32::consts::FRAC_1_SQRT_2);
        }
    }

    #[inline]
    pub fn process(&mut self, sample: f32) -> f32 {
        self.filter.process(sample)
    }

    pub fn reset(&mut self) {
        self.filter.reset();
    }
}

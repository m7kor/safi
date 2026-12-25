use crate::biquad::Biquad;

/// 4-band parametric voice EQ engineered for speech clarity and broadcast warmth.
pub struct VoiceEq {
    sample_rate: f32,
    low: Biquad,
    mud: Biquad,
    presence: Biquad,
    air: Biquad,
    last_gains: [f32; 4],
}

impl VoiceEq {
    pub fn new(sample_rate: f32) -> Self {
        let mut eq = Self {
            sample_rate,
            low: Biquad::identity(),
            mud: Biquad::identity(),
            presence: Biquad::identity(),
            air: Biquad::identity(),
            last_gains: [f32::NAN; 4],
        };
        eq.update(0.0, 0.0, 0.0, 0.0);
        eq
    }

    #[inline]
    pub fn update(&mut self, low_db: f32, mud_db: f32, presence_db: f32, air_db: f32) {
        if (low_db - self.last_gains[0]).abs() > 0.05 || self.last_gains[0].is_nan() {
            self.last_gains[0] = low_db;
            self.low.set_low_shelf(self.sample_rate, 110.0, 0.9, low_db);
        }
        if (mud_db - self.last_gains[1]).abs() > 0.05 || self.last_gains[1].is_nan() {
            self.last_gains[1] = mud_db;
            self.mud.set_peaking(self.sample_rate, 320.0, 1.4, mud_db);
        }
        if (presence_db - self.last_gains[2]).abs() > 0.05 || self.last_gains[2].is_nan() {
            self.last_gains[2] = presence_db;
            self.presence
                .set_peaking(self.sample_rate, 3200.0, 1.1, presence_db);
        }
        if (air_db - self.last_gains[3]).abs() > 0.05 || self.last_gains[3].is_nan() {
            self.last_gains[3] = air_db;
            self.air
                .set_high_shelf(self.sample_rate, 9500.0, 0.85, air_db);
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let x = self.low.process(x);
        let x = self.mud.process(x);
        let x = self.presence.process(x);
        self.air.process(x)
    }

    pub fn reset(&mut self) {
        self.low.reset();
        self.mud.reset();
        self.presence.reset();
        self.air.reset();
    }
}

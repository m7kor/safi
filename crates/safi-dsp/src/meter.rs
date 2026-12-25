use safi_core::linear_to_db;

/// Computes peak and RMS levels in dBFS for a block of mono samples.
#[inline]
pub fn measure_block(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (-120.0, -120.0);
    }
    let mut peak = 0.0_f32;
    let mut sum_sq = 0.0_f32;
    for &s in samples {
        let a = s.abs();
        if a > peak {
            peak = a;
        }
        sum_sq += s * s;
    }
    let rms = (sum_sq / samples.len() as f32).sqrt();
    (linear_to_db(peak), linear_to_db(rms))
}

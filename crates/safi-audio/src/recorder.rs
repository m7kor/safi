use safi_core::TARGET_SAMPLE_RATE;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

pub const MAX_TEST_SECONDS: usize = 15;

/// Snapshot of the mic-test recorder for the GPUI studio console.
#[derive(Debug, Clone, Copy, Default)]
pub struct RecorderStatus {
    pub is_recording: bool,
    pub is_playing: bool,
    pub recorded_secs: f32,
    pub progress_0_1: f32,
    pub has_recording: bool,
    pub playing_wet: bool,
    pub dropped_frames: u64,
}

/// Captures synchronized **RAW (Dry)** and **PROCESSED (Wet)** microphone takes
/// at the exact sample rate of the DSP pipeline (or hardware rate), with guaranteed
/// DRY/WET length alignment and sample-rate-accurate 15-second duration.
pub struct MicTestRecorder {
    recording: AtomicBool,
    playing: AtomicBool,
    playing_wet: AtomicBool,
    sample_rate: AtomicU32,
    recorded_len: AtomicU32,
    dropped_frames: AtomicU64,
    buffers: Mutex<TestBuffers>,
}

struct TestBuffers {
    dry: Vec<f32>,
    wet: Vec<f32>,
}

impl Default for MicTestRecorder {
    fn default() -> Self {
        Self::new(TARGET_SAMPLE_RATE)
    }
}

impl MicTestRecorder {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(1);
        let cap = sr as usize * MAX_TEST_SECONDS;
        Self {
            recording: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            playing_wet: AtomicBool::new(true),
            sample_rate: AtomicU32::new(sr),
            recorded_len: AtomicU32::new(0),
            dropped_frames: AtomicU64::new(0),
            buffers: Mutex::new(TestBuffers {
                dry: Vec::with_capacity(cap),
                wet: Vec::with_capacity(cap),
            }),
        }
    }

    pub fn max_samples(&self) -> usize {
        self.sample_rate.load(Ordering::Relaxed).max(1) as usize * MAX_TEST_SECONDS
    }

    pub fn set_sample_rate(&self, sr: u32) {
        self.sample_rate.store(sr.max(1), Ordering::Relaxed);
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate.load(Ordering::Relaxed).max(1)
    }

    /// Clear previous buffers cleanly before arming recording. Returns `false` if lock poisoned.
    pub fn start_recording(&self) -> bool {
        self.playing.store(false, Ordering::Release);
        match self.buffers.lock() {
            Ok(mut b) => {
                b.dry.clear();
                b.wet.clear();
                self.recorded_len.store(0, Ordering::Release);
                self.dropped_frames.store(0, Ordering::Release);
                self.recording.store(true, Ordering::Release);
                true
            }
            Err(_) => {
                self.recording.store(false, Ordering::Release);
                false
            }
        }
    }

    pub fn stop_recording(&self) {
        self.recording.store(false, Ordering::Release);
    }

    pub fn is_recording(&self) -> bool {
        self.recording.load(Ordering::Acquire)
    }

    pub fn set_playing(&self, playing: bool, wet: bool) {
        self.playing_wet.store(wet, Ordering::Relaxed);
        self.playing.store(playing, Ordering::Release);
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    /// Push one simultaneous dry/wet frame from the DSP worker thread using non-blocking `try_lock`
    /// so the real-time audio worker never stalls on UI buffer copies.
    pub fn push_frame(&self, dry: &[f32], wet: &[f32]) {
        if !self.recording.load(Ordering::Acquire) {
            return;
        }
        let max_len = self.max_samples();
        if let Ok(mut b) = self.buffers.try_lock() {
            let remaining = max_len.saturating_sub(b.dry.len());
            if remaining == 0 {
                self.recording.store(false, Ordering::Release);
                return;
            }
            let take = remaining.min(dry.len()).min(wet.len());
            b.dry.extend_from_slice(&dry[..take]);
            b.wet.extend_from_slice(&wet[..take]);
            self.recorded_len
                .store(b.dry.len() as u32, Ordering::Release);
            if b.dry.len() >= max_len {
                self.recording.store(false, Ordering::Release);
            }
        } else {
            self.dropped_frames.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames.load(Ordering::Relaxed)
    }

    pub fn clone_take(&self, wet: bool) -> (Vec<f32>, u32) {
        let sr = self.sample_rate();
        let data = if let Ok(b) = self.buffers.lock() {
            if wet {
                b.wet.clone()
            } else {
                b.dry.clone()
            }
        } else {
            Vec::new()
        };
        (data, sr)
    }

    pub fn status(&self) -> RecorderStatus {
        let len = self.recorded_len.load(Ordering::Relaxed) as usize;
        let max_len = self.max_samples().max(1);
        let sr = self.sample_rate() as f32;
        RecorderStatus {
            is_recording: self.recording.load(Ordering::Relaxed),
            is_playing: self.playing.load(Ordering::Relaxed),
            recorded_secs: len as f32 / sr,
            progress_0_1: (len as f32 / max_len as f32).clamp(0.0, 1.0),
            has_recording: len > 0,
            playing_wet: self.playing_wet.load(Ordering::Relaxed),
            dropped_frames: self.dropped_frames.load(Ordering::Relaxed),
        }
    }

    pub fn export_wav(&self, path: &Path, wet: bool) -> Result<(), Box<dyn std::error::Error>> {
        let (samples, sr) = self.clone_take(wet);
        if samples.is_empty() {
            return Err("No test recording available".into());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = encode_wav_i16_mono(&samples, sr);
        let tmp = path.with_extension("wav.tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Pure Rust 44-byte RIFF/WAVE header + 16-bit mono PCM encoder.
pub fn encode_wav_i16_mono(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);

    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in samples {
        let safe = if s.is_finite() { s } else { 0.0 };
        let clamped = (safe.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        out.extend_from_slice(&clamped.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_is_valid() {
        let wav = encode_wav_i16_mono(&[0.0, 0.5, -0.5, 1.0], 48_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + 8);
    }

    #[test]
    fn duration_scales_with_sample_rate() {
        let r44 = MicTestRecorder::new(44_100);
        assert_eq!(r44.max_samples(), 44_100 * 15);
        let r96 = MicTestRecorder::new(96_000);
        assert_eq!(r96.max_samples(), 96_000 * 15);
    }

    #[test]
    fn dry_and_wet_stay_synchronized() {
        let rec = MicTestRecorder::new(48_000);
        assert!(rec.start_recording());
        rec.push_frame(&[0.1; 480], &[0.2; 480]);
        let (dry, sr_d) = rec.clone_take(false);
        let (wet, sr_w) = rec.clone_take(true);
        assert_eq!(dry.len(), wet.len());
        assert_eq!(sr_d, sr_w);
    }
}

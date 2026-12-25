use safi_core::TARGET_SAMPLE_RATE;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

/// Maximum mic-test capture length: 15 seconds @ 48 kHz.
pub const MAX_TEST_SAMPLES: usize = TARGET_SAMPLE_RATE as usize * 15;

/// Snapshot of the mic-test recorder for the GPUI studio console.
#[derive(Debug, Clone, Copy, Default)]
pub struct RecorderStatus {
    pub is_recording: bool,
    pub is_playing: bool,
    pub recorded_secs: f32,
    pub progress_0_1: f32,
    pub has_recording: bool,
    pub playing_wet: bool,
}

/// Captures simultaneous **RAW (Dry)** and **PROCESSED (Wet)** microphone takes
/// for instant A/B voice auditing without speaker feedback loops.
pub struct MicTestRecorder {
    recording: AtomicBool,
    playing: AtomicBool,
    playing_wet: AtomicBool,
    sample_rate: AtomicU32,
    /// Dual buffers stored behind a mutex only accessed by control actions / DSP flush.
    buffers: Mutex<TestBuffers>,
    recorded_len: AtomicU32,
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
        Self {
            recording: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            playing_wet: AtomicBool::new(true),
            sample_rate: AtomicU32::new(sample_rate),
            buffers: Mutex::new(TestBuffers {
                dry: Vec::with_capacity(MAX_TEST_SAMPLES),
                wet: Vec::with_capacity(MAX_TEST_SAMPLES),
            }),
            recorded_len: AtomicU32::new(0),
        }
    }

    pub fn set_sample_rate(&self, sr: u32) {
        self.sample_rate.store(sr, Ordering::Relaxed);
    }

    pub fn start_recording(&self) {
        self.playing.store(false, Ordering::Release);
        if let Ok(mut b) = self.buffers.lock() {
            b.dry.clear();
            b.wet.clear();
        }
        self.recorded_len.store(0, Ordering::Release);
        self.recording.store(true, Ordering::Release);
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

    /// Push one simultaneous dry/wet frame from the DSP worker thread.
    /// Automatically stops recording once the 15-second studio buffer fills.
    pub fn push_frame(&self, dry: &[f32], wet: &[f32]) {
        if !self.recording.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut b) = self.buffers.try_lock() {
            let remaining = MAX_TEST_SAMPLES.saturating_sub(b.dry.len());
            if remaining == 0 {
                self.recording.store(false, Ordering::Release);
                return;
            }
            let take = remaining.min(dry.len()).min(wet.len());
            b.dry.extend_from_slice(&dry[..take]);
            b.wet.extend_from_slice(&wet[..take]);
            self.recorded_len.store(b.dry.len() as u32, Ordering::Release);
            if b.dry.len() >= MAX_TEST_SAMPLES {
                self.recording.store(false, Ordering::Release);
            }
        }
    }

    /// Copy the chosen buffer (`wet = true` for processed, `false` for raw dry).
    pub fn clone_take(&self, wet: bool) -> (Vec<f32>, u32) {
        let sr = self.sample_rate.load(Ordering::Relaxed);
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
        let sr = self.sample_rate.load(Ordering::Relaxed).max(1) as f32;
        let secs = len as f32 / sr;
        let progress = (len as f32 / MAX_TEST_SAMPLES as f32).clamp(0.0, 1.0);
        RecorderStatus {
            is_recording: self.recording.load(Ordering::Relaxed),
            is_playing: self.playing.load(Ordering::Relaxed),
            recorded_secs: secs,
            progress_0_1: progress,
            has_recording: len > 0,
            playing_wet: self.playing_wet.load(Ordering::Relaxed),
        }
    }

    /// Export a mono 16-bit PCM WAV file (Pure Rust, zero external crates).
    pub fn export_wav(&self, path: &Path, wet: bool) -> Result<(), Box<dyn std::error::Error>> {
        let (samples, sr) = self.clone_take(wet);
        if samples.is_empty() {
            return Err("No test recording available".into());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = encode_wav_i16_mono(&samples, sr);
        std::fs::write(path, bytes)?;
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
    out.extend_from_slice(&16_u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1_u16.to_le_bytes()); // Mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes()); // Block align
    out.extend_from_slice(&16_u16.to_le_bytes()); // Bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in samples {
        let clamped = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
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
}

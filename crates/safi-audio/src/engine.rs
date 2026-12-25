use crate::recorder::MicTestRecorder;
use crate::resampler::{resample_buffer, StreamingResampler};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;
use safi_core::{
    AtomicParams, AtomicTelemetry, LatencyMode, FRAME_SIZE_SAMPLES, TARGET_SAMPLE_RATE,
};
use safi_dsp::SignalChain;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum EngineError {
    DeviceNotFound(String),
    StreamError(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::DeviceNotFound(name) => write!(f, "Audio device not found: {name}"),
            EngineError::StreamError(msg) => write!(f, "Audio stream error: {msg}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// Real-time lock-free audio engine bridging WASAPI callbacks, sample-rate resampling,
/// `safi_dsp::SignalChain`, and the dual Dry/Wet studio Mic Test recorder & playback deck.
pub struct AudioEngine {
    params: Arc<AtomicParams>,
    telemetry: Arc<AtomicTelemetry>,
    recorder: Arc<MicTestRecorder>,
    running: Arc<AtomicBool>,
    dropped_input_samples: Arc<AtomicU64>,
    dropped_output_samples: Arc<AtomicU64>,
    output_underruns: Arc<AtomicU64>,
    last_stream_error: Arc<std::sync::Mutex<Option<String>>>,
    input_stream: Option<Stream>,
    output_stream: Option<Stream>,
    playback_stream: Option<Stream>,
    dsp_thread: Option<JoinHandle<()>>,
    active_input_name: Option<String>,
    active_output_name: Option<String>,
    active_sample_rate: u32,
}

impl AudioEngine {
    pub fn new(
        params: Arc<AtomicParams>,
        telemetry: Arc<AtomicTelemetry>,
        recorder: Arc<MicTestRecorder>,
    ) -> Self {
        Self {
            params,
            telemetry,
            recorder,
            running: Arc::new(AtomicBool::new(false)),
            dropped_input_samples: Arc::new(AtomicU64::new(0)),
            dropped_output_samples: Arc::new(AtomicU64::new(0)),
            output_underruns: Arc::new(AtomicU64::new(0)),
            last_stream_error: Arc::new(std::sync::Mutex::new(None)),
            input_stream: None,
            output_stream: None,
            playback_stream: None,
            dsp_thread: None,
            active_input_name: None,
            active_output_name: None,
            active_sample_rate: TARGET_SAMPLE_RATE,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub fn active_sample_rate(&self) -> u32 {
        self.active_sample_rate
    }

    pub fn dropped_input_samples(&self) -> u64 {
        self.dropped_input_samples.load(Ordering::Relaxed)
    }

    pub fn dropped_output_samples(&self) -> u64 {
        self.dropped_output_samples.load(Ordering::Relaxed)
    }

    pub fn output_underruns(&self) -> u64 {
        self.output_underruns.load(Ordering::Relaxed)
    }

    pub fn active_input_name(&self) -> Option<&str> {
        self.active_input_name.as_deref()
    }

    pub fn active_output_name(&self) -> Option<&str> {
        self.active_output_name.as_deref()
    }

    /// Consume the most recent microphone/stream error reported by CPAL (non-blocking).
    pub fn take_stream_error(&self) -> Option<String> {
        self.last_stream_error
            .try_lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    /// Start capturing from `input_name` (resampling to 48 kHz internally if needed)
    /// and optionally monitoring to `output_name` with the chosen `LatencyMode`.
    pub fn start(
        &mut self,
        input_name: Option<&str>,
        output_name: Option<&str>,
        monitor_enabled: bool,
        latency_mode: LatencyMode,
    ) -> Result<(), EngineError> {
        self.stop();
        self.dropped_input_samples.store(0, Ordering::Relaxed);
        self.dropped_output_samples.store(0, Ordering::Relaxed);
        self.output_underruns.store(0, Ordering::Relaxed);

        let host = cpal::default_host();

        let in_device = match input_name {
            Some(target) => host
                .input_devices()
                .map_err(|e| EngineError::StreamError(e.to_string()))?
                .find(|d| {
                    d.description()
                        .map(|desc| desc.name() == target)
                        .unwrap_or(false)
                })
                .ok_or_else(|| EngineError::DeviceNotFound(target.to_string()))?,
            None => host
                .default_input_device()
                .ok_or_else(|| EngineError::DeviceNotFound("Default Input".into()))?,
        };

        let in_desc_name = in_device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "Input Device".into());

        let default_in_cfg = in_device
            .default_input_config()
            .map_err(|e| EngineError::StreamError(e.to_string()))?;
        let in_channels = default_in_cfg.channels() as usize;
        let in_sr = default_in_cfg.sample_rate();
        let in_format = default_in_cfg.sample_format();
        let in_config: StreamConfig = default_in_cfg.into();

        // Internal DSP + recorder always run at 48,000 Hz cleanly
        self.recorder.set_sample_rate(TARGET_SAMPLE_RATE);

        let ring_capacity = FRAME_SIZE_SAMPLES * latency_mode.ring_capacity_frames();
        let prefill_samples = FRAME_SIZE_SAMPLES * latency_mode.prefill_frames();
        let poll_sleep = latency_mode.poll_sleep();

        let in_rb = HeapRb::<f32>::new(ring_capacity);
        let (mut in_prod, mut in_cons) = in_rb.split();

        let out_rb = HeapRb::<f32>::new(ring_capacity);
        let (mut out_prod, mut out_cons) = out_rb.split();
        for _ in 0..prefill_samples {
            let _ = out_prod.try_push(0.0);
        }

        let start_time = Instant::now();
        let dropped_f32 = Arc::clone(&self.dropped_input_samples);
        let dropped_i16 = Arc::clone(&self.dropped_input_samples);
        let dropped_i32 = Arc::clone(&self.dropped_input_samples);
        let err_f32 = Arc::clone(&self.last_stream_error);
        let err_i16 = Arc::clone(&self.last_stream_error);
        let err_i32 = Arc::clone(&self.last_stream_error);
        if let Ok(mut g) = self.last_stream_error.lock() {
            *g = None;
        }

        let input_stream = match in_format {
            SampleFormat::F32 => {
                let mut rs = StreamingResampler::new(in_sr, TARGET_SAMPLE_RATE);
                in_device
                    .build_input_stream(
                        in_config,
                        move |data: &[f32], _| {
                            for frame in data.chunks(in_channels.max(1)) {
                                let mono = frame.iter().copied().sum::<f32>() / frame.len() as f32;
                                rs.process_sample(mono, |s| {
                                    if in_prod.try_push(s).is_err() {
                                        dropped_f32.fetch_add(1, Ordering::Relaxed);
                                    }
                                });
                            }
                        },
                        move |err| {
                            if start_time.elapsed() > Duration::from_millis(300) {
                                tracing::error!("Input stream error: {err}");
                                if let Ok(mut g) = err_f32.try_lock() {
                                    *g = Some(err.to_string());
                                }
                            }
                        },
                        None,
                    )
                    .map_err(|e| EngineError::StreamError(e.to_string()))?
            }
            SampleFormat::I16 => {
                let mut rs = StreamingResampler::new(in_sr, TARGET_SAMPLE_RATE);
                in_device
                    .build_input_stream(
                        in_config,
                        move |data: &[i16], _| {
                            for frame in data.chunks(in_channels.max(1)) {
                                let mono = frame
                                    .iter()
                                    .map(|&s| s as f32 / i16::MAX as f32)
                                    .sum::<f32>()
                                    / frame.len() as f32;
                                rs.process_sample(mono, |s| {
                                    if in_prod.try_push(s).is_err() {
                                        dropped_i16.fetch_add(1, Ordering::Relaxed);
                                    }
                                });
                            }
                        },
                        move |err| {
                            if start_time.elapsed() > Duration::from_millis(300) {
                                tracing::error!("Input stream error: {err}");
                                if let Ok(mut g) = err_i16.try_lock() {
                                    *g = Some(err.to_string());
                                }
                            }
                        },
                        None,
                    )
                    .map_err(|e| EngineError::StreamError(e.to_string()))?
            }
            SampleFormat::I32 => {
                let mut rs = StreamingResampler::new(in_sr, TARGET_SAMPLE_RATE);
                in_device
                    .build_input_stream(
                        in_config,
                        move |data: &[i32], _| {
                            for frame in data.chunks(in_channels.max(1)) {
                                let mono = frame
                                    .iter()
                                    .map(|&s| s as f32 / i32::MAX as f32)
                                    .sum::<f32>()
                                    / frame.len() as f32;
                                rs.process_sample(mono, |s| {
                                    if in_prod.try_push(s).is_err() {
                                        dropped_i32.fetch_add(1, Ordering::Relaxed);
                                    }
                                });
                            }
                        },
                        move |err| {
                            if start_time.elapsed() > Duration::from_millis(300) {
                                tracing::error!("Input stream error: {err}");
                                if let Ok(mut g) = err_i32.try_lock() {
                                    *g = Some(err.to_string());
                                }
                            }
                        },
                        None,
                    )
                    .map_err(|e| EngineError::StreamError(e.to_string()))?
            }
            other => {
                return Err(EngineError::StreamError(format!(
                    "Unsupported input sample format: {other:?}"
                )));
            }
        };

        let mut active_out_name = None;
        let output_stream = if monitor_enabled {
            let out_device = match output_name {
                Some(target) => host
                    .output_devices()
                    .map_err(|e| EngineError::StreamError(e.to_string()))?
                    .find(|d| {
                        d.description()
                            .map(|desc| desc.name() == target)
                            .unwrap_or(false)
                    })
                    .ok_or_else(|| EngineError::DeviceNotFound(target.to_string()))?,
                None => host
                    .default_output_device()
                    .ok_or_else(|| EngineError::DeviceNotFound("Default Output".into()))?,
            };

            {
                let dev = out_device;
                active_out_name = dev.description().ok().map(|d| d.name().to_string());
                let out_cfg = dev
                    .default_output_config()
                    .map_err(|e| EngineError::StreamError(e.to_string()))?;
                let out_channels = out_cfg.channels() as usize;
                let out_sr = out_cfg.sample_rate();
                let out_format = out_cfg.sample_format();
                let out_config: StreamConfig = out_cfg.into();
                let underruns = Arc::clone(&self.output_underruns);

                let stream = match out_format {
                    SampleFormat::F32 => {
                        let mut out_rs = StreamingResampler::new(TARGET_SAMPLE_RATE, out_sr);
                        let mut pending: Vec<f32> = Vec::with_capacity(16);
                        dev.build_output_stream(
                            out_config,
                            move |data: &mut [f32], _| {
                                for frame in data.chunks_mut(out_channels.max(1)) {
                                    while pending.is_empty() {
                                        let sample = match out_cons.try_pop() {
                                            Some(s) => s,
                                            None => {
                                                underruns.fetch_add(1, Ordering::Relaxed);
                                                0.0
                                            }
                                        };
                                        out_rs.process_sample(sample, |y| pending.push(y));
                                    }
                                    let out_s = pending.remove(0);
                                    for ch in frame.iter_mut() {
                                        *ch = out_s;
                                    }
                                }
                            },
                            |err| tracing::error!("Output stream error: {err}"),
                            None,
                        )
                        .map_err(|e| EngineError::StreamError(e.to_string()))?
                    }
                    SampleFormat::I16 => {
                        let mut out_rs = StreamingResampler::new(TARGET_SAMPLE_RATE, out_sr);
                        let mut pending: Vec<f32> = Vec::with_capacity(16);
                        dev.build_output_stream(
                            out_config,
                            move |data: &mut [i16], _| {
                                for frame in data.chunks_mut(out_channels.max(1)) {
                                    while pending.is_empty() {
                                        let sample = match out_cons.try_pop() {
                                            Some(s) => s,
                                            None => {
                                                underruns.fetch_add(1, Ordering::Relaxed);
                                                0.0
                                            }
                                        };
                                        out_rs.process_sample(sample, |y| pending.push(y));
                                    }
                                    let out_s = pending.remove(0);
                                    let s16 = (out_s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                                    for ch in frame.iter_mut() {
                                        *ch = s16;
                                    }
                                }
                            },
                            |err| tracing::error!("Output stream error: {err}"),
                            None,
                        )
                        .map_err(|e| EngineError::StreamError(e.to_string()))?
                    }
                    SampleFormat::I32 => {
                        let mut out_rs = StreamingResampler::new(TARGET_SAMPLE_RATE, out_sr);
                        let mut pending: Vec<f32> = Vec::with_capacity(16);
                        dev.build_output_stream(
                            out_config,
                            move |data: &mut [i32], _| {
                                for frame in data.chunks_mut(out_channels.max(1)) {
                                    while pending.is_empty() {
                                        let sample = match out_cons.try_pop() {
                                            Some(s) => s,
                                            None => {
                                                underruns.fetch_add(1, Ordering::Relaxed);
                                                0.0
                                            }
                                        };
                                        out_rs.process_sample(sample, |y| pending.push(y));
                                    }
                                    let out_s = pending.remove(0);
                                    let s32 = (out_s.clamp(-1.0, 1.0) * i32::MAX as f32) as i32;
                                    for ch in frame.iter_mut() {
                                        *ch = s32;
                                    }
                                }
                            },
                            |err| tracing::error!("Output stream error: {err}"),
                            None,
                        )
                        .map_err(|e| EngineError::StreamError(e.to_string()))?
                    }
                    other => {
                        return Err(EngineError::StreamError(format!(
                            "Unsupported output sample format: {other:?}"
                        )));
                    }
                };
                Some(stream)
            }
        } else {
            None
        };

        let running = Arc::clone(&self.running);
        running.store(true, Ordering::Release);
        let params = Arc::clone(&self.params);
        let telemetry = Arc::clone(&self.telemetry);
        let recorder = Arc::clone(&self.recorder);
        let dropped_out = Arc::clone(&self.dropped_output_samples);
        let emit_output = output_stream.is_some();

        let dsp_thread = thread::Builder::new()
            .name("safi-dsp-worker".into())
            .spawn(move || {
                let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
                chain.preload_dpdfnet_models();
                let mut dry_frame = [0.0_f32; FRAME_SIZE_SAMPLES];
                let mut wet_frame = [0.0_f32; FRAME_SIZE_SAMPLES];

                while running.load(Ordering::Acquire) {
                    if in_cons.occupied_len() >= FRAME_SIZE_SAMPLES {
                        for slot in dry_frame.iter_mut() {
                            *slot = in_cons.try_pop().unwrap_or(0.0);
                        }
                        wet_frame.copy_from_slice(&dry_frame);
                        let snap = chain.process_frame(&mut wet_frame, &params);
                        telemetry.publish(snap);
                        recorder.push_frame(&dry_frame, &wet_frame);

                        if emit_output {
                            for &s in wet_frame.iter() {
                                if out_prod.try_push(s).is_err() {
                                    dropped_out.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                    } else {
                        thread::sleep(poll_sleep);
                    }
                }
            })
            .map_err(|e| {
                self.running.store(false, Ordering::Release);
                EngineError::StreamError(e.to_string())
            })?;

        // RAII-safe rollback: if play() fails, cleanly stop & join the spawned DSP worker!
        if let Err(err) = input_stream.play() {
            self.running.store(false, Ordering::Release);
            drop(input_stream);
            drop(output_stream);
            let _ = dsp_thread.join();
            return Err(EngineError::StreamError(err.to_string()));
        }
        if let Some(ref os) = output_stream {
            if let Err(err) = os.play() {
                self.running.store(false, Ordering::Release);
                drop(input_stream);
                drop(output_stream);
                let _ = dsp_thread.join();
                return Err(EngineError::StreamError(err.to_string()));
            }
        }

        self.input_stream = Some(input_stream);
        self.output_stream = output_stream;
        self.dsp_thread = Some(dsp_thread);
        self.active_input_name = Some(in_desc_name);
        self.active_output_name = active_out_name;
        self.active_sample_rate = in_sr;

        tracing::info!(
            "SAFI engine started (hw {in_sr} Hz -> DSP {TARGET_SAMPLE_RATE} Hz, mode={latency_mode:?})"
        );
        Ok(())
    }

    /// Play back the last recorded Mic Test, resampling automatically if output sample rate differs.
    pub fn play_test_take(
        &mut self,
        output_name: Option<&str>,
        wet: bool,
    ) -> Result<(), EngineError> {
        self.stop_playback();
        self.recorder.stop_recording();

        let (raw_samples, rec_sr) = self.recorder.clone_take(wet);
        if raw_samples.is_empty() {
            return Err(EngineError::StreamError(
                "No test recording yet — press REC first".into(),
            ));
        }

        let host = cpal::default_host();
        let dev = match output_name {
            Some(target) => host
                .output_devices()
                .map_err(|e| EngineError::StreamError(e.to_string()))?
                .find(|d| {
                    d.description()
                        .map(|desc| desc.name() == target)
                        .unwrap_or(false)
                })
                .ok_or_else(|| EngineError::DeviceNotFound(target.to_string()))?,
            None => host
                .default_output_device()
                .ok_or_else(|| EngineError::DeviceNotFound("Default Output".into()))?,
        };

        let out_cfg = dev
            .default_output_config()
            .map_err(|e| EngineError::StreamError(e.to_string()))?;
        let out_channels = out_cfg.channels() as usize;
        let out_sr = out_cfg.sample_rate();
        let out_format = out_cfg.sample_format();
        let out_config: StreamConfig = out_cfg.into();

        let samples = resample_buffer(&raw_samples, rec_sr, out_sr);

        let cursor = Arc::new(AtomicUsize::new(0));
        let samples = Arc::new(samples);
        let rec = Arc::clone(&self.recorder);

        // RAII guard ensures `is_playing` resets to false on any early error return.
        struct PlaybackGuard<'a> {
            rec: &'a MicTestRecorder,
            armed: bool,
        }
        impl Drop for PlaybackGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    self.rec.set_playing(false, true);
                }
            }
        }
        rec.set_playing(true, wet);
        let mut play_guard = PlaybackGuard {
            rec: &rec,
            armed: true,
        };

        let stream = match out_format {
            SampleFormat::F32 => {
                let c = Arc::clone(&cursor);
                let s = Arc::clone(&samples);
                let r = Arc::clone(&rec);
                dev.build_output_stream(
                    out_config,
                    move |data: &mut [f32], _| {
                        for frame in data.chunks_mut(out_channels.max(1)) {
                            let idx = c.fetch_add(1, Ordering::Relaxed);
                            let val = if idx < s.len() {
                                s[idx]
                            } else {
                                r.set_playing(false, wet);
                                0.0
                            };
                            for ch in frame.iter_mut() {
                                *ch = val;
                            }
                        }
                    },
                    |err| tracing::error!("Playback error: {err}"),
                    None,
                )
                .map_err(|e| EngineError::StreamError(e.to_string()))?
            }
            SampleFormat::I16 => {
                let c = Arc::clone(&cursor);
                let s = Arc::clone(&samples);
                let r = Arc::clone(&rec);
                dev.build_output_stream(
                    out_config,
                    move |data: &mut [i16], _| {
                        for frame in data.chunks_mut(out_channels.max(1)) {
                            let idx = c.fetch_add(1, Ordering::Relaxed);
                            let val = if idx < s.len() {
                                (s[idx].clamp(-1.0, 1.0) * i16::MAX as f32) as i16
                            } else {
                                r.set_playing(false, wet);
                                0.0 as i16
                            };
                            for ch in frame.iter_mut() {
                                *ch = val;
                            }
                        }
                    },
                    |err| tracing::error!("Playback error: {err}"),
                    None,
                )
                .map_err(|e| EngineError::StreamError(e.to_string()))?
            }
            SampleFormat::I32 => {
                let c = Arc::clone(&cursor);
                let s = Arc::clone(&samples);
                let r = Arc::clone(&rec);
                dev.build_output_stream(
                    out_config,
                    move |data: &mut [i32], _| {
                        for frame in data.chunks_mut(out_channels.max(1)) {
                            let idx = c.fetch_add(1, Ordering::Relaxed);
                            let val = if idx < s.len() {
                                (s[idx].clamp(-1.0, 1.0) * i32::MAX as f32) as i32
                            } else {
                                r.set_playing(false, wet);
                                0_i32
                            };
                            for ch in frame.iter_mut() {
                                *ch = val;
                            }
                        }
                    },
                    |err| tracing::error!("Playback error: {err}"),
                    None,
                )
                .map_err(|e| EngineError::StreamError(e.to_string()))?
            }
            other => {
                return Err(EngineError::StreamError(format!(
                    "Unsupported playback format: {other:?}"
                )));
            }
        };

        stream
            .play()
            .map_err(|e| EngineError::StreamError(e.to_string()))?;
        play_guard.armed = false;
        self.playback_stream = Some(stream);
        Ok(())
    }

    pub fn stop_playback(&mut self) {
        self.playback_stream.take();
        self.recorder.set_playing(false, true);
    }

    pub fn stop(&mut self) {
        self.stop_playback();
        self.recorder.stop_recording();
        self.running.store(false, Ordering::Release);
        self.input_stream.take();
        self.output_stream.take();
        if let Some(handle) = self.dsp_thread.take() {
            let _ = handle.join();
        }
        self.active_input_name = None;
        self.active_output_name = None;
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

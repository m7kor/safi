//! Real-Time Factor (RTF) and worst-case frame timing benchmark inspired by HushMic's `bench_rtf.rs`.
//! Run with: `cargo run --release -p safi-dsp --example bench_rtf`

use safi_core::{AtomicParams, DspConfig, FRAME_SIZE_SAMPLES, TARGET_SAMPLE_RATE};
use safi_dsp::SignalChain;
use std::time::Instant;

fn measure_mode(name: &str, cfg: &DspConfig, frames: usize) {
    let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
    chain.set_adaptive_cpu_enabled(false);
    let params = AtomicParams::from_config(cfg);
    let mut buf = [0.0_f32; FRAME_SIZE_SAMPLES];
    for (i, s) in buf.iter_mut().enumerate() {
        *s = 0.25 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin();
    }

    // Warmup
    for _ in 0..10 {
        let mut f = buf;
        let _ = chain.process_frame(&mut f, &params);
    }

    let mut times_us = Vec::with_capacity(frames);
    for _ in 0..frames {
        let mut f = buf;
        let t0 = Instant::now();
        let _ = chain.process_frame(&mut f, &params);
        times_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }

    times_us.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg: f64 = times_us.iter().sum::<f64>() / frames as f64;
    let p95 = times_us[((frames as f64 * 0.95) as usize).min(frames - 1)];
    let p99 = times_us[((frames as f64 * 0.99) as usize).min(frames - 1)];
    let max = *times_us.last().unwrap();
    let budget_us = (FRAME_SIZE_SAMPLES as f64 / TARGET_SAMPLE_RATE as f64) * 1_000_000.0;
    let rtf = avg / budget_us;

    assert!(
        !chain.is_ultra_throttled(),
        "Adaptive throttling must remain disabled during fixed-mode benchmark"
    );
    println!(
        "{name:<22} avg={avg:6.1}us  p95={p95:6.1}us  p99={p99:6.1}us  max={max:6.1}us  RTF={rtf:.4} ({:.2}% of 10ms budget)",
        rtf * 100.0
    );
}

fn main() {
    let frames = 500; // 5 seconds of 48 kHz mono audio
    println!("SAFI v0.9.1 DSP Benchmark ({frames} frames x 10ms @ 48 kHz, adaptive OFF)\n");

    let std_cfg = DspConfig {
        denoise_enabled: true,
        denoise_ultra: false,
        ..DspConfig::default()
    };
    let ultra_cfg = DspConfig {
        denoise_enabled: true,
        denoise_ultra: true,
        ..DspConfig::default()
    };
    let bypass_cfg = DspConfig {
        master_bypass: true,
        ..DspConfig::default()
    };

    measure_mode("Standard (1x RNNoise)", &std_cfg, frames);
    measure_mode("Ultra (2x RNNoise)", &ultra_cfg, frames);
    measure_mode("Master Bypass", &bypass_cfg, frames);
}

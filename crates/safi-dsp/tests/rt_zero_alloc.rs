//! Inspired by HushMic's `worker_alloc.rs`: proves that `SignalChain::process_frame`
//! performs **ZERO heap allocations** across steady-state processing and every live
//! state transition (Mute/Unmute, Bypass, Standard <-> Ultra, Denoiser OFF -> ON).

use safi_core::{AtomicParams, DspConfig, FRAME_SIZE_SAMPLES, TARGET_SAMPLE_RATE};
use safi_dsp::SignalChain;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct CountingAlloc;

static TRACKING: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn signal_chain_performs_zero_allocations_during_rt_processing_and_transitions() {
    let mut chain = SignalChain::new(TARGET_SAMPLE_RATE);
    let base = DspConfig {
        denoise_enabled: true,
        denoise_ultra: false,
        expander_enabled: true,
        deesser_enabled: true,
        eq_enabled: true,
        comp_enabled: true,
        limiter_enabled: true,
        ..DspConfig::default()
    };
    let ultra = DspConfig {
        denoise_ultra: true,
        ..base.clone()
    };
    let muted = DspConfig {
        muted: true,
        ..ultra.clone()
    };
    let bypass = DspConfig {
        master_bypass: true,
        ..base.clone()
    };
    let denoise_off = DspConfig {
        denoise_enabled: false,
        ..base.clone()
    };

    let params = AtomicParams::from_config(&base);
    let mut frame = [0.0_f32; FRAME_SIZE_SAMPLES];
    for (i, s) in frame.iter_mut().enumerate() {
        *s = 0.25 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin();
    }

    // Warm up once outside tracking so lazy thread-local init doesn't interfere.
    let _ = chain.process_frame(&mut frame, &params);

    ALLOC_COUNT.store(0, Ordering::SeqCst);
    TRACKING.store(true, Ordering::SeqCst);

    // Steady-state Standard
    for _ in 0..5 {
        let mut f = frame;
        let _ = chain.process_frame(&mut f, &params);
    }

    // Standard -> Ultra
    params.apply_config(&ultra);
    for _ in 0..5 {
        let mut f = frame;
        let _ = chain.process_frame(&mut f, &params);
    }

    // Mute -> Unmute
    params.apply_config(&muted);
    let mut mf = frame;
    let _ = chain.process_frame(&mut mf, &params);
    params.apply_config(&ultra);
    let mut uf = frame;
    let _ = chain.process_frame(&mut uf, &params);

    // Master Bypass -> Active
    params.apply_config(&bypass);
    let mut bf = frame;
    let _ = chain.process_frame(&mut bf, &params);
    params.apply_config(&base);
    let mut af = frame;
    let _ = chain.process_frame(&mut af, &params);

    // Denoiser OFF -> ON
    params.apply_config(&denoise_off);
    let mut df = frame;
    let _ = chain.process_frame(&mut df, &params);
    params.apply_config(&base);
    let mut df2 = frame;
    let _ = chain.process_frame(&mut df2, &params);

    TRACKING.store(false, Ordering::SeqCst);
    let allocs = ALLOC_COUNT.load(Ordering::SeqCst);
    assert_eq!(
        allocs, 0,
        "Expected ZERO heap allocations during RT processing & transitions, got {allocs}"
    );
}

//! SAFI Windows Audio Processing Object (APO) — **100% Pure Rust**.
//!
//! Compiles directly to `safi_apo.dll` embedding `safi_dsp::SignalChain` and
//! reading live tuning parameters from `%APPDATA%\SAFI\settings.toml`.
//!
//! Zero VB-Cable. Zero C++. Zero external runtimes.

pub mod com;
pub mod sync;

use com::{
    Guid, SafiClassFactory, CLASS_E_CLASSNOTAVAILABLE, CLSID_SAFI_APO, DLL_OBJECT_COUNT, E_POINTER,
    S_FALSE, S_OK,
};
use safi_core::{AppSettings, AtomicParams, FRAME_SIZE_SAMPLES, TARGET_SAMPLE_RATE};
use safi_dsp::SignalChain;
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use sync::shared_live_params;

/// Unique CLSID registered for the SAFI Audio Processing Object.
pub const SAFI_APO_CLSID_STR: &str = "{8B7E4E5A-9C12-4A4E-B71D-5AF1A0D10001}";

/// Opaque handle holding a Pure Rust DSP chain + atomic parameter bank.
pub struct SafiApoHandle {
    chain: SignalChain,
    params: Arc<AtomicParams>,
    in_buf: [f32; FRAME_SIZE_SAMPLES],
    out_buf: [f32; FRAME_SIZE_SAMPLES],
    pos: usize,
}

impl Default for SafiApoHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl SafiApoHandle {
    pub fn new() -> Self {
        Self {
            chain: SignalChain::new(TARGET_SAMPLE_RATE),
            params: shared_live_params(),
            in_buf: [0.0; FRAME_SIZE_SAMPLES],
            out_buf: [0.0; FRAME_SIZE_SAMPLES],
            pos: 0,
        }
    }

    pub fn reload_settings(&self) {
        let settings = AppSettings::load();
        self.params.apply_config(&settings.dsp_config);
    }

    /// Process an arbitrary-length mono buffer through a glitch-free double-buffered
    /// 480-sample FIFO (constant 10 ms latency, zero clicks, zero raw passthrough).
    pub fn process_mono(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            let out_sample = self.out_buf[self.pos];
            self.in_buf[self.pos] = *s;
            self.pos += 1;
            if self.pos == FRAME_SIZE_SAMPLES {
                self.out_buf.copy_from_slice(&self.in_buf);
                let _ = self.chain.process_frame(&mut self.out_buf, &self.params);
                self.pos = 0;
            }
            *s = out_sample;
        }
    }
}

// ---------------------------------------------------------------------------
// C-ABI Exports
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn safi_apo_create() -> *mut SafiApoHandle {
    Box::into_raw(Box::new(SafiApoHandle::new()))
}

/// Reload DSP parameters from `%APPDATA%\SAFI\settings.toml`.
///
/// # Safety
/// `handle` must be null or a valid pointer returned by `safi_apo_create`.
#[no_mangle]
pub unsafe extern "C" fn safi_apo_reload_settings(handle: *mut SafiApoHandle) {
    if let Some(h) = handle.as_ref() {
        h.reload_settings();
    }
}

/// Process `len` mono `f32` samples in place.
///
/// # Safety
/// `handle` must be a valid pointer from `safi_apo_create`, and `samples` must point to
/// `len` writable contiguous `f32` elements.
#[no_mangle]
pub unsafe extern "C" fn safi_apo_process_mono(
    handle: *mut SafiApoHandle,
    samples: *mut f32,
    len: usize,
) {
    if handle.is_null() || samples.is_null() || len == 0 {
        return;
    }
    let h = &mut *handle;
    let buf = std::slice::from_raw_parts_mut(samples, len);
    h.process_mono(buf);
}

/// Destroy a handle created by `safi_apo_create`.
///
/// # Safety
/// `handle` must be null or a valid pointer returned by `safi_apo_create` that has not been freed.
#[no_mangle]
pub unsafe extern "C" fn safi_apo_destroy(handle: *mut SafiApoHandle) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}

// ---------------------------------------------------------------------------
// Standard Windows COM DLL Exports (`PRIVATE` via `safi_apo.def`)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> i32 {
    if DLL_OBJECT_COUNT.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

/// Standard COM class factory export.
///
/// # Safety
/// `rclsid`, `riid`, and `ppv` must be valid pointers per the Windows COM `DllGetClassObject` contract.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() || rclsid.is_null() || riid.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if *rclsid != CLSID_SAFI_APO {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory = SafiClassFactory::new_boxed();
    let vtbl = &*(*(factory as *const *const com::IClassFactoryVtbl));
    let hr = (vtbl.query_interface)(factory as *mut c_void, riid, ppv);
    (vtbl.release)(factory as *mut c_void);
    hr
}

#[no_mangle]
pub extern "system" fn DllRegisterServer() -> i32 {
    // Transactional COM + AudioEngine\AudioProcessingObjects registration is performed
    // explicitly by install_apo.ps1 so backup/rollback metadata is always preserved.
    com::E_NOTIMPL
}

#[no_mangle]
pub extern "system" fn DllUnregisterServer() -> i32 {
    // Clean backup-verified removal is performed explicitly by uninstall_apo.ps1.
    com::E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use com::{
        IAudioProcessingObjectConfigVtbl, IAudioProcessingObjectRTVtbl, IAudioProcessingObjectVtbl,
        IClassFactoryVtbl, IID_IAPO, IID_IAPO_CONFIG, IID_IAPO_RT, IID_ICLASS_FACTORY,
    };

    #[test]
    fn apo_handle_processes_audio_block() {
        let mut apo = SafiApoHandle::new();
        let mut buf = [0.0_f32; FRAME_SIZE_SAMPLES * 2];
        apo.process_mono(&mut buf);
        assert!(buf.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn com_factory_creates_apo_with_all_interfaces() {
        unsafe {
            let mut cf_ptr: *mut c_void = std::ptr::null_mut();
            let hr = DllGetClassObject(&CLSID_SAFI_APO, &IID_ICLASS_FACTORY, &mut cf_ptr);
            assert_eq!(hr, S_OK);
            assert!(!cf_ptr.is_null());

            let cf_vtbl = &*(*(cf_ptr as *const *const IClassFactoryVtbl));
            let mut apo_ptr: *mut c_void = std::ptr::null_mut();
            let hr =
                (cf_vtbl.create_instance)(cf_ptr, std::ptr::null_mut(), &IID_IAPO, &mut apo_ptr);
            assert_eq!(hr, S_OK);

            let apo_vtbl = &*(*(apo_ptr as *const *const IAudioProcessingObjectVtbl));
            let mut latency: i64 = 0;
            assert_eq!((apo_vtbl.get_latency)(apo_ptr, &mut latency), S_OK);
            assert_eq!(latency, 350_000);

            // Default channel count must be 2 (Stereo) so Windows preserves stereo USB mics
            // prior to explicit Mono/Stereo format negotiation.
            let mut ch: u32 = 0;
            assert_eq!((apo_vtbl.get_input_channel_count)(apo_ptr, &mut ch), S_OK);
            assert_eq!(ch, 2);

            let mut rt_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                (apo_vtbl.query_interface)(apo_ptr, &IID_IAPO_RT, &mut rt_ptr),
                S_OK
            );
            let rt_vtbl = &*(*(rt_ptr as *const *const IAudioProcessingObjectRTVtbl));
            assert_eq!((rt_vtbl.calc_input_frames)(rt_ptr, 480), 480);
            (rt_vtbl.release)(rt_ptr);

            let mut cfg_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                (apo_vtbl.query_interface)(apo_ptr, &IID_IAPO_CONFIG, &mut cfg_ptr),
                S_OK
            );
            let cfg_vtbl = &*(*(cfg_ptr as *const *const IAudioProcessingObjectConfigVtbl));
            assert_eq!((cfg_vtbl.unlock_for_process)(cfg_ptr), S_OK);
            (cfg_vtbl.release)(cfg_ptr);

            let mut sysfx_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                (apo_vtbl.query_interface)(apo_ptr, &com::IID_ISYSTEM_EFFECTS, &mut sysfx_ptr),
                S_OK
            );
            let sysfx_vtbl = &*(*(sysfx_ptr as *const *const com::IAudioSystemEffectsVtbl));
            assert_eq!(
                (sysfx_vtbl.initialize)(sysfx_ptr, 0, std::ptr::null()),
                S_OK
            );
            (sysfx_vtbl.release)(sysfx_ptr);

            (apo_vtbl.release)(apo_ptr);
            (cf_vtbl.release)(cf_ptr);
            // Watcher thread holds 1 reference while active, so DLL stays pinned safely.
            let _ = DllCanUnloadNow();
        }
    }

    #[test]
    fn format_validator_accepts_only_mono_f32_48k() {
        let ok_fmt = com::WaveFormatEx {
            w_format_tag: 3, // IEEE_FLOAT
            n_channels: 1,
            n_samples_per_sec: 48_000,
            n_avg_bytes_per_sec: 48_000 * 4,
            n_block_align: 4,
            w_bits_per_sample: 32,
            cb_size: 0,
        };
        assert!(com::is_supported_mono_f32_48k(&ok_fmt));

        let mut stereo = ok_fmt;
        stereo.n_channels = 2;
        assert!(!com::is_supported_mono_f32_48k(&stereo));

        let mut sr44 = ok_fmt;
        sr44.n_samples_per_sec = 44_100;
        assert!(!com::is_supported_mono_f32_48k(&sr44));

        let mut pcm16 = ok_fmt;
        pcm16.w_format_tag = 1;
        pcm16.w_bits_per_sample = 16;
        assert!(!com::is_supported_mono_f32_48k(&pcm16));

        let valid_ext = com::WaveFormatExtensible {
            format: com::WaveFormatEx {
                w_format_tag: 0xFFFE,
                cb_size: 22,
                ..ok_fmt
            },
            w_valid_bits_per_sample: 32,
            dw_channel_mask: 4,
            sub_format: com::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        };
        assert!(unsafe { com::is_supported_mono_f32_48k_ptr(&valid_ext.format) });

        let mut bad_subformat = valid_ext;
        bad_subformat.sub_format = com::Guid::new(
            0x0000_0001,
            0x0000,
            0x0010,
            [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
        ); // PCM instead of IEEE_FLOAT
        assert!(!unsafe { com::is_supported_mono_f32_48k_ptr(&bad_subformat.format) });

        let mut bad_cb = valid_ext;
        bad_cb.format.cb_size = 0;
        assert!(!unsafe { com::is_supported_mono_f32_48k_ptr(&bad_cb.format) });

        let mut bad_align = ok_fmt;
        bad_align.n_block_align = 8;
        assert!(!com::is_supported_mono_f32_48k(&bad_align));
    }

    #[test]
    fn apo_handles_irregular_buffer_sizes() {
        for &size in &[1usize, 127, 479, 480, 481, 1024] {
            let mut apo = SafiApoHandle::new();
            let mut buf = vec![0.1_f32; size];
            apo.process_mono(&mut buf);
            assert!(buf.iter().all(|s| s.is_finite()), "Failed for size {size}");
        }
    }

    #[test]
    fn shared_live_params_reuses_same_atomic_bank() {
        let a = shared_live_params();
        let b = shared_live_params();
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn rt_process_inplace_same_pointer_and_silent_flag() {
        unsafe {
            let mut cf_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_SAFI_APO, &IID_ICLASS_FACTORY, &mut cf_ptr),
                S_OK
            );
            let cf_vtbl = &*(*(cf_ptr as *const *const IClassFactoryVtbl));
            let mut apo_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                (cf_vtbl.create_instance)(cf_ptr, std::ptr::null_mut(), &IID_IAPO, &mut apo_ptr),
                S_OK
            );
            let apo_vtbl = &*(*(apo_ptr as *const *const IAudioProcessingObjectVtbl));
            let mut rt_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                (apo_vtbl.query_interface)(apo_ptr, &IID_IAPO_RT, &mut rt_ptr),
                S_OK
            );
            let rt_vtbl = &*(*(rt_ptr as *const *const IAudioProcessingObjectRTVtbl));

            // Verify official Microsoft BUFFER_VALID (1) passes audio & BUFFER_SILENT (2) outputs silence.
            assert_eq!(com::BUFFER_INVALID, 0);
            assert_eq!(com::BUFFER_VALID, 1);
            assert_eq!(com::BUFFER_SILENT, 2);
            assert_eq!(com::IID_ISYSTEM_EFFECTS.data1, 0x5FA0_0F27);
            assert_eq!(com::IID_ISYSTEM_EFFECTS.data2, 0xADD6);
            assert_eq!(com::IID_ISYSTEM_EFFECTS.data3, 0x499A);

            // Identical in/out buffer pointers with BUFFER_VALID (1) (true APO_FLAG_INPLACE contract).
            // Use a real 440 Hz AC sine across 4 frames (interleaved Stereo 2 ch) so DC blocker + FIFO + RNNoise + limiter settle.
            let frames = FRAME_SIZE_SAMPLES * 4;
            let mut shared_buf = vec![0.0_f32; frames * 2];
            for f in 0..frames {
                let s = 0.4 * (2.0 * std::f32::consts::PI * 440.0 * f as f32 / 48_000.0).sin();
                shared_buf[f * 2] = s;
                shared_buf[f * 2 + 1] = s;
            }
            let mut in_prop = com::ApoConnectionProperty {
                p_buffer: shared_buf.as_mut_ptr(),
                u32_valid_frame_count: frames as u32,
                u32_buffer_flags: com::BUFFER_VALID,
                u32_signature: 0,
            };
            let mut out_prop = com::ApoConnectionProperty {
                p_buffer: shared_buf.as_mut_ptr(),
                u32_valid_frame_count: 0,
                u32_buffer_flags: 0,
                u32_signature: 0,
            };
            let in_ptrs = [&mut in_prop as *mut com::ApoConnectionProperty];
            let mut out_ptrs = [&mut out_prop as *mut com::ApoConnectionProperty];
            (rt_vtbl.apo_process)(rt_ptr, 1, in_ptrs.as_ptr(), 1, out_ptrs.as_mut_ptr());
            assert!(shared_buf.iter().all(|s| s.is_finite()));
            assert_eq!(out_prop.u32_valid_frame_count, frames as u32);
            assert_eq!(out_prop.u32_buffer_flags, com::BUFFER_VALID);
            // Final frames MUST contain non-zero processed audio (regression test for BUFFER_SILENT = 1 bug).
            let tail_peak = shared_buf[FRAME_SIZE_SAMPLES * 4..]
                .iter()
                .copied()
                .map(f32::abs)
                .fold(0.0_f32, f32::max);
            assert!(
                tail_peak > 0.05,
                "BUFFER_VALID audio was wrongly silenced! tail_peak = {tail_peak}"
            );

            // Reset & verify BUFFER_SILENT with null input pointer outputs valid silence.
            assert_eq!((apo_vtbl.reset)(apo_ptr), S_OK);
            let mut silent_out = vec![1.0_f32; FRAME_SIZE_SAMPLES * 2];
            let mut s_in = com::ApoConnectionProperty {
                p_buffer: std::ptr::null_mut(),
                u32_valid_frame_count: FRAME_SIZE_SAMPLES as u32,
                u32_buffer_flags: com::BUFFER_SILENT,
                u32_signature: 0,
            };
            let mut s_out = com::ApoConnectionProperty {
                p_buffer: silent_out.as_mut_ptr(),
                u32_valid_frame_count: 0,
                u32_buffer_flags: 0,
                u32_signature: 0,
            };
            let s_in_ptrs = [&mut s_in as *mut com::ApoConnectionProperty];
            let mut s_out_ptrs = [&mut s_out as *mut com::ApoConnectionProperty];
            (rt_vtbl.apo_process)(rt_ptr, 1, s_in_ptrs.as_ptr(), 1, s_out_ptrs.as_mut_ptr());
            assert_eq!(s_out.u32_buffer_flags, com::BUFFER_SILENT);
            assert!(silent_out.iter().all(|&s| s == 0.0));

            (rt_vtbl.release)(rt_ptr);
            (apo_vtbl.release)(apo_ptr);
            (cf_vtbl.release)(cf_ptr);
        }
    }

    #[test]
    fn extensible_channel_mask_is_validated() {
        let stereo_mask_ext = com::WaveFormatExtensible {
            format: com::WaveFormatEx {
                w_format_tag: 0xFFFE,
                n_channels: 1,
                n_samples_per_sec: 48_000,
                n_avg_bytes_per_sec: 48_000 * 4,
                n_block_align: 4,
                w_bits_per_sample: 32,
                cb_size: 22,
            },
            w_valid_bits_per_sample: 32,
            dw_channel_mask: 0x3, // SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT (invalid for mono!)
            sub_format: com::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        };
        assert!(!unsafe { com::is_supported_mono_f32_48k_ptr(&stereo_mask_ext.format) });

        // Stereo Float32 48 kHz with valid stereo channel mask (0x3) IS now supported!
        let valid_stereo_ext = com::WaveFormatExtensible {
            format: com::WaveFormatEx {
                w_format_tag: 0xFFFE,
                n_channels: 2,
                n_samples_per_sec: 48_000,
                n_avg_bytes_per_sec: 48_000 * 8,
                n_block_align: 8,
                w_bits_per_sample: 32,
                cb_size: 22,
            },
            w_valid_bits_per_sample: 32,
            dw_channel_mask: 0x3,
            sub_format: com::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        };
        assert_eq!(
            unsafe { com::supported_f32_48k_channels_ptr(&valid_stereo_ext.format) },
            Some(2)
        );
    }
}

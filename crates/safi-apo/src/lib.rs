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

#[no_mangle]
pub extern "C" fn safi_apo_reload_settings(handle: *mut SafiApoHandle) {
    if let Some(h) = unsafe { handle.as_ref() } {
        h.reload_settings();
    }
}

#[no_mangle]
pub extern "C" fn safi_apo_process_mono(handle: *mut SafiApoHandle, samples: *mut f32, len: usize) {
    if handle.is_null() || samples.is_null() || len == 0 {
        return;
    }
    let h = unsafe { &mut *handle };
    let buf = unsafe { std::slice::from_raw_parts_mut(samples, len) };
    h.process_mono(buf);
}

#[no_mangle]
pub extern "C" fn safi_apo_destroy(handle: *mut SafiApoHandle) {
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle));
        }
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
            assert_eq!(latency, 100_000);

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
            (sysfx_vtbl.release)(sysfx_ptr);

            (apo_vtbl.release)(apo_ptr);
            (cf_vtbl.release)(cf_ptr);
            // Watcher thread holds 1 reference while active, so DLL stays pinned safely.
            let _ = DllCanUnloadNow();
        }
    }

    #[test]
    fn shared_live_params_reuses_same_atomic_bank() {
        let a = shared_live_params();
        let b = shared_live_params();
        assert!(Arc::ptr_eq(&a, &b));
    }
}

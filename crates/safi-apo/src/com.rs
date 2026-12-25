//! Pure Rust Windows COM Audio Processing Object (APO) implementation.
//!
//! Strictly follows Microsoft `audioenginebaseapo.h` IIDs and vtable ordering:
//! - `IUnknown`
//! - `IClassFactory`
//! - `IAudioProcessingObject` (`FD7F2B29-24D0-4b5c-B177-592C39F9CA10`)
//! - `IAudioProcessingObjectRT` (`9E1D6A6D-DDBC-4E95-A4C7-AD64BA37846C`)
//! - `IAudioProcessingObjectConfiguration` (`0E5ED805-ABA6-49c3-8F9A-2B8C889C4FA8`)

use crate::sync::shared_live_params;
use safi_core::{AppSettings, AtomicParams, FRAME_SIZE_SAMPLES, TARGET_SAMPLE_RATE};
use safi_dsp::SignalChain;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;

/// Windows `APO_BUFFER_FLAGS` from `audioenginebaseapo.h`:
/// - `BUFFER_INVALID = 0`
/// - `BUFFER_VALID   = 1`
/// - `BUFFER_SILENT  = 2`
pub const BUFFER_INVALID: u32 = 0x0000_0000;
pub const BUFFER_VALID: u32 = 0x0000_0001;
pub const BUFFER_SILENT: u32 = 0x0000_0002;

/// Official Microsoft `IAudioSystemEffects` IID (`5FA00F27-ADD6-499a-8A9D-6B98521FA75B`).
pub const IID_ISYSTEM_EFFECTS: Guid = Guid::new(
    0x5FA0_0F27,
    0xADD6,
    0x499A,
    [0x8A, 0x9D, 0x6B, 0x98, 0x52, 0x1F, 0xA7, 0x5B],
);

/// Returned by `IsInputFormatSupported` / `IsOutputFormatSupported` for incompatible formats.
pub const APOERR_FORMAT_NOT_SUPPORTED: i32 = 0x887D_0003_u32 as i32;

/// Microsoft `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` (`00000003-0000-0010-8000-00aa00389b71`).
pub const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: Guid = Guid::new(
    0x0000_0003,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
);

/// Minimal `WAVEFORMATEX` header matching Windows `mmreg.h`.
#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub struct WaveFormatEx {
    pub w_format_tag: u16,
    pub n_channels: u16,
    pub n_samples_per_sec: u32,
    pub n_avg_bytes_per_sec: u32,
    pub n_block_align: u16,
    pub w_bits_per_sample: u16,
    pub cb_size: u16,
}

/// Full `WAVEFORMATEXTENSIBLE` header matching Windows `mmreg.h`.
#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub struct WaveFormatExtensible {
    pub format: WaveFormatEx,
    pub w_valid_bits_per_sample: u16,
    pub dw_channel_mask: u32,
    pub sub_format: Guid,
}

/// Official `IAudioMediaType` vtable prefix (slots 0..=5).
#[repr(C)]
pub struct IAudioMediaTypeVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub is_compressed_format: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
    pub is_equal: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut u32) -> i32,
    pub get_audio_format: unsafe extern "system" fn(*mut c_void) -> *const WaveFormatEx,
}

/// Validate a `WAVEFORMATEX` pointer (and `WAVEFORMATEXTENSIBLE` extension when `wFormatTag == 0xFFFE`).
/// Accepts **Mono (1 ch) or Stereo (2 ch), Float32 (32-bit IEEE_FLOAT), 48,000 Hz** with exact
/// block alignment, byte rate, and channel mask. Returns `Some(channels)` if supported.
///
/// # Safety
/// If `fmt_ptr` is non-null and has `w_format_tag == 0xFFFE && cb_size >= 22`, it must point to a
/// readable `WaveFormatExtensible`.
#[inline]
pub unsafe fn supported_f32_48k_channels_ptr(fmt_ptr: *const WaveFormatEx) -> Option<u32> {
    if fmt_ptr.is_null() {
        return None;
    }
    let fmt = *fmt_ptr;
    let tag = fmt.w_format_tag;
    let ch = fmt.n_channels;
    let sr = fmt.n_samples_per_sec;
    let bits = fmt.w_bits_per_sample;
    let align = fmt.n_block_align;
    let avg = fmt.n_avg_bytes_per_sec;
    let cb = fmt.cb_size;

    if (ch != 1 && ch != 2) || sr != TARGET_SAMPLE_RATE || bits != 32 {
        return None;
    }
    let expected_align = ch * 4;
    if align != expected_align || avg != TARGET_SAMPLE_RATE * expected_align as u32 {
        return None;
    }

    let ok = match tag {
        3 => true, // WAVE_FORMAT_IEEE_FLOAT
        0xFFFE => {
            if cb < 22 {
                return None;
            }
            let ext = *(fmt_ptr as *const WaveFormatExtensible);
            let valid_bits = ext.w_valid_bits_per_sample;
            let ch_mask = ext.dw_channel_mask;
            let sub = ext.sub_format;
            // Mono: 0 or SPEAKER_FRONT_CENTER (0x4); Stereo: 0 or SPEAKER_FRONT_LEFT|RIGHT (0x3).
            let valid_mask = if ch == 1 {
                ch_mask == 0 || ch_mask == 0x4
            } else {
                ch_mask == 0 || ch_mask == 0x3
            };
            valid_bits == 32 && valid_mask && sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        }
        _ => false,
    };
    ok.then_some(ch as u32)
}

/// Backward-compatible pointer check returning `true` for supported Mono/Stereo Float32 48 kHz.
///
/// # Safety
/// Same safety contract as `supported_f32_48k_channels_ptr`.
#[inline]
pub unsafe fn is_supported_mono_f32_48k_ptr(fmt_ptr: *const WaveFormatEx) -> bool {
    supported_f32_48k_channels_ptr(fmt_ptr) == Some(1)
}

/// Convenience safe helper for plain `WAVEFORMATEX` headers (`tag == 3`).
#[inline]
pub fn is_supported_mono_f32_48k(fmt: &WaveFormatEx) -> bool {
    if fmt.w_format_tag == 0xFFFE {
        return false; // Must use pointer check so `WAVEFORMATEXTENSIBLE` SubFormat is verified!
    }
    unsafe { is_supported_mono_f32_48k_ptr(fmt as *const WaveFormatEx) }
}

/// Official `IAudioSystemEffects` vtable from `audioenginebaseapo.h` (including `Initialize` at slot 3).
#[repr(C)]
pub struct IAudioSystemEffectsVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub initialize: unsafe extern "system" fn(*mut c_void, u32, *const u8) -> i32,
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemAlloc(cb: usize) -> *mut c_void;
}

/// Official Windows `APO_REG_PROPERTIES` structure from `audioenginebaseapo.h`.
#[repr(C)]
pub struct ApoRegProperties {
    pub clsid: Guid,
    pub flags: u32,
    pub sz_friendly_name: [u16; 256],
    pub sz_copyright_info: [u16; 256],
    pub u32_major_version: u32,
    pub u32_minor_version: u32,
    pub u32_min_input_connections: u32,
    pub u32_max_input_connections: u32,
    pub u32_min_output_connections: u32,
    pub u32_max_output_connections: u32,
    pub u32_max_instances: u32,
    pub u32_num_apo_interfaces: u32,
    pub iid_apo_interface_list: [Guid; 1],
}

fn write_utf16_fixed(dst: &mut [u16; 256], text: &str) {
    for (i, ch) in text.encode_utf16().take(255).enumerate() {
        dst[i] = ch;
    }
}

/// HRESULT constants.
pub const S_OK: i32 = 0;
pub const S_FALSE: i32 = 1;
pub const E_NOINTERFACE: i32 = 0x8000_4002_u32 as i32;
pub const E_POINTER: i32 = 0x8000_4003_u32 as i32;
pub const E_NOTIMPL: i32 = 0x8000_4001_u32 as i32;
pub const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110_u32 as i32;
pub const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111_u32 as i32;

/// Global count of live COM objects and server locks (for `DllCanUnloadNow`).
pub static DLL_OBJECT_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Diagnostic counter incremented whenever Windows passes an unsupported partially overlapping buffer.
pub static REJECTED_OVERLAP_BUFFERS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl Guid {
    pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Self {
        Self {
            data1,
            data2,
            data3,
            data4,
        }
    }
}

pub const CLSID_SAFI_APO: Guid = Guid::new(
    0x8B7E_4E5A,
    0x9C12,
    0x4A4E,
    [0xB7, 0x1D, 0x5A, 0xF1, 0xA0, 0xD1, 0x00, 0x01],
);
pub const IID_IUNKNOWN: Guid = Guid::new(
    0x0000_0000,
    0x0000,
    0x0000,
    [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
);
pub const IID_ICLASS_FACTORY: Guid = Guid::new(
    0x0000_0001,
    0x0000,
    0x0000,
    [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
);
pub const IID_IAPO: Guid = Guid::new(
    0xFD7F_2B29,
    0x24D0,
    0x4B5C,
    [0xB1, 0x77, 0x59, 0x2C, 0x39, 0xF9, 0xCA, 0x10],
);
pub const IID_IAPO_RT: Guid = Guid::new(
    0x9E1D_6A6D,
    0xDDBC,
    0x4E95,
    [0xA4, 0xC7, 0xAD, 0x64, 0xBA, 0x37, 0x84, 0x6C],
);
pub const IID_IAPO_CONFIG: Guid = Guid::new(
    0x0E5E_D805,
    0xABA6,
    0x49C3,
    [0x8F, 0x9A, 0x2B, 0x8C, 0x88, 0x9C, 0x4F, 0xA8],
);

#[repr(C)]
pub struct ApoConnectionProperty {
    pub p_buffer: *mut f32,
    pub u32_valid_frame_count: u32,
    pub u32_buffer_flags: u32,
    pub u32_signature: u32,
}

#[repr(C)]
pub struct IAudioProcessingObjectVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub reset: unsafe extern "system" fn(*mut c_void) -> i32,
    pub get_latency: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32,
    pub get_registration_properties:
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    pub initialize: unsafe extern "system" fn(*mut c_void, u32, *const u8) -> i32,
    pub is_input_format_supported:
        unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut *mut c_void) -> i32,
    pub is_output_format_supported:
        unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut *mut c_void) -> i32,
    pub get_input_channel_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
}

#[repr(C)]
pub struct IAudioProcessingObjectRTVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub apo_process: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *const *mut ApoConnectionProperty,
        u32,
        *mut *mut ApoConnectionProperty,
    ),
    pub calc_input_frames: unsafe extern "system" fn(*mut c_void, u32) -> u32,
    pub calc_output_frames: unsafe extern "system" fn(*mut c_void, u32) -> u32,
}

#[repr(C)]
pub struct IAudioProcessingObjectConfigVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub lock_for_process: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *const *const c_void,
        u32,
        *const *const c_void,
    ) -> i32,
    pub unlock_for_process: unsafe extern "system" fn(*mut c_void) -> i32,
}

#[repr(C)]
pub struct IClassFactoryVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    pub create_instance:
        unsafe extern "system" fn(*mut c_void, *mut c_void, *const Guid, *mut *mut c_void) -> i32,
    pub lock_server: unsafe extern "system" fn(*mut c_void, i32) -> i32,
}

/// Complete Pure Rust COM object exposing all 4 Windows APO interfaces:
/// `IAudioProcessingObject`, `IAudioProcessingObjectRT`,
/// `IAudioProcessingObjectConfiguration`, and `IAudioSystemEffects`.
#[repr(C)]
pub struct SafiApoComObject {
    apo_vtbl: *const IAudioProcessingObjectVtbl,
    rt_vtbl: *const IAudioProcessingObjectRTVtbl,
    cfg_vtbl: *const IAudioProcessingObjectConfigVtbl,
    sysfx_vtbl: *const IAudioSystemEffectsVtbl,
    ref_count: AtomicU32,
    channels: u32,
    chain: SignalChain,
    params: Arc<AtomicParams>,
    in_buf: [f32; FRAME_SIZE_SAMPLES],
    out_buf: [f32; FRAME_SIZE_SAMPLES],
    pos: usize,
}

impl SafiApoComObject {
    pub fn new_boxed() -> *mut Self {
        DLL_OBJECT_COUNT.fetch_add(1, Ordering::AcqRel);
        Box::into_raw(Box::new(Self {
            apo_vtbl: &APO_VTBL,
            rt_vtbl: &APO_RT_VTBL,
            cfg_vtbl: &APO_CFG_VTBL,
            sysfx_vtbl: &SYSFX_VTBL,
            ref_count: AtomicU32::new(1),
            // Default to Stereo (2 ch) so Windows does not force stereo USB mics down to Mono
            // before format negotiation; `apo_is_fmt` updates this to 1 or 2 to match the endpoint.
            channels: 2,
            chain: SignalChain::new(TARGET_SAMPLE_RATE),
            params: shared_live_params(),
            in_buf: [0.0; FRAME_SIZE_SAMPLES],
            out_buf: [0.0; FRAME_SIZE_SAMPLES],
            pos: 0,
        }))
    }

    unsafe fn from_rt<'a>(this: *mut c_void) -> &'a mut Self {
        let base = (this as *mut u8).sub(std::mem::size_of::<*const c_void>());
        &mut *(base as *mut Self)
    }

    unsafe fn from_cfg<'a>(this: *mut c_void) -> &'a mut Self {
        let base = (this as *mut u8).sub(std::mem::size_of::<*const c_void>() * 2);
        &mut *(base as *mut Self)
    }

    unsafe fn from_sysfx<'a>(this: *mut c_void) -> &'a mut Self {
        let base = (this as *mut u8).sub(std::mem::size_of::<*const c_void>() * 3);
        &mut *(base as *mut Self)
    }

    unsafe fn query_inner(&mut self, riid: *const Guid, ppv: *mut *mut c_void) -> i32 {
        if riid.is_null() || ppv.is_null() {
            return E_POINTER;
        }
        *ppv = ptr::null_mut();
        let iid = *riid;
        let base = self as *mut Self;

        if iid == IID_IUNKNOWN || iid == IID_IAPO {
            *ppv = base as *mut c_void;
        } else if iid == IID_IAPO_RT {
            *ppv = (&mut self.rt_vtbl) as *mut *const IAudioProcessingObjectRTVtbl as *mut c_void;
        } else if iid == IID_IAPO_CONFIG {
            *ppv =
                (&mut self.cfg_vtbl) as *mut *const IAudioProcessingObjectConfigVtbl as *mut c_void;
        } else if iid == IID_ISYSTEM_EFFECTS {
            *ppv = (&mut self.sysfx_vtbl) as *mut *const IAudioSystemEffectsVtbl as *mut c_void;
        } else {
            return E_NOINTERFACE;
        }

        self.ref_count.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe fn add_ref_inner(&self) -> u32 {
        self.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe fn release_inner(&mut self) -> u32 {
        let prev = self.ref_count.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            DLL_OBJECT_COUNT.fetch_sub(1, Ordering::AcqRel);
            drop(Box::from_raw(self as *mut Self));
            0
        } else {
            prev - 1
        }
    }
}

// --- IAudioProcessingObject vtable ---
unsafe extern "system" fn apo_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> i32 {
    (*(t as *mut SafiApoComObject)).query_inner(r, p)
}
unsafe extern "system" fn apo_add(t: *mut c_void) -> u32 {
    (*(t as *mut SafiApoComObject)).add_ref_inner()
}
unsafe extern "system" fn apo_rel(t: *mut c_void) -> u32 {
    (*(t as *mut SafiApoComObject)).release_inner()
}
unsafe extern "system" fn apo_reset(t: *mut c_void) -> i32 {
    let o = &mut *(t as *mut SafiApoComObject);
    o.chain.reset();
    o.in_buf.fill(0.0);
    o.out_buf.fill(0.0);
    o.pos = 0;
    S_OK
}
unsafe extern "system" fn apo_get_latency(_t: *mut c_void, p_time: *mut i64) -> i32 {
    if p_time.is_null() {
        return E_POINTER;
    }
    // Honest worst-case latency: 10 ms FIFO + 10 ms RNNoise (or 20 ms Ultra 2x) + 5 ms limiter = 35 ms.
    *p_time = 35_i64 * 10_000;
    S_OK
}
unsafe extern "system" fn apo_get_reg_props(_t: *mut c_void, pp: *mut *mut c_void) -> i32 {
    if pp.is_null() {
        return E_POINTER;
    }
    let size = std::mem::size_of::<ApoRegProperties>();
    let raw = CoTaskMemAlloc(size) as *mut ApoRegProperties;
    if raw.is_null() {
        *pp = ptr::null_mut();
        return 0x8007_000E_u32 as i32; // E_OUTOFMEMORY
    }
    ptr::write_bytes(raw, 0, 1);
    let props = &mut *raw;
    props.clsid = CLSID_SAFI_APO;
    // APO_FLAG_FRAMESPERSECOND_MUST_MATCH | BITSPERSAMPLE | SAMPLESPERFRAME | INPLACE
    props.flags = 0x01 | 0x02 | 0x04 | 0x08;
    write_utf16_fixed(
        &mut props.sz_friendly_name,
        "SAFI Pure Rust Audio Processor",
    );
    write_utf16_fixed(&mut props.sz_copyright_info, "SAFI Audio (MIT/Apache-2.0)");
    props.u32_major_version = 1;
    props.u32_minor_version = 0;
    props.u32_min_input_connections = 1;
    props.u32_max_input_connections = 1;
    props.u32_min_output_connections = 1;
    props.u32_max_output_connections = 1;
    props.u32_max_instances = 0xFFFF_FFFF;
    props.u32_num_apo_interfaces = 1;
    props.iid_apo_interface_list[0] = IID_IAPO;

    *pp = raw as *mut c_void;
    S_OK
}
unsafe extern "system" fn apo_init(t: *mut c_void, _size: u32, _data: *const u8) -> i32 {
    let o = &*(t as *mut SafiApoComObject);
    let settings = AppSettings::load();
    o.params.apply_config(&settings.dsp_config);
    S_OK
}
unsafe extern "system" fn apo_is_fmt(
    t: *mut c_void,
    _opp: *mut c_void,
    req: *mut c_void,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    *out = ptr::null_mut();
    if req.is_null() {
        return E_POINTER;
    }
    let mt_vtbl = &*(*(req as *const *const IAudioMediaTypeVtbl));
    let fmt_ptr = (mt_vtbl.get_audio_format)(req);
    if fmt_ptr.is_null() {
        return APOERR_FORMAT_NOT_SUPPORTED;
    }
    if let Some(ch) = supported_f32_48k_channels_ptr(fmt_ptr) {
        (*(t as *mut SafiApoComObject)).channels = ch;
        // COM ownership contract: caller MUST Release the returned IAudioMediaType*,
        // so returning `req` requires calling AddRef() to prevent use-after-free.
        (mt_vtbl.add_ref)(req);
        *out = req;
        S_OK
    } else {
        APOERR_FORMAT_NOT_SUPPORTED
    }
}
unsafe extern "system" fn apo_get_ch(t: *mut c_void, p_ch: *mut u32) -> i32 {
    if p_ch.is_null() {
        return E_POINTER;
    }
    *p_ch = (*(t as *mut SafiApoComObject)).channels;
    S_OK
}

static APO_VTBL: IAudioProcessingObjectVtbl = IAudioProcessingObjectVtbl {
    query_interface: apo_qi,
    add_ref: apo_add,
    release: apo_rel,
    reset: apo_reset,
    get_latency: apo_get_latency,
    get_registration_properties: apo_get_reg_props,
    initialize: apo_init,
    is_input_format_supported: apo_is_fmt,
    is_output_format_supported: apo_is_fmt,
    get_input_channel_count: apo_get_ch,
};

// --- IAudioProcessingObjectRT vtable ---
unsafe extern "system" fn rt_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> i32 {
    SafiApoComObject::from_rt(t).query_inner(r, p)
}
unsafe extern "system" fn rt_add(t: *mut c_void) -> u32 {
    SafiApoComObject::from_rt(t).add_ref_inner()
}
unsafe extern "system" fn rt_rel(t: *mut c_void) -> u32 {
    SafiApoComObject::from_rt(t).release_inner()
}
unsafe extern "system" fn rt_process(
    t: *mut c_void,
    in_count: u32,
    pp_in: *const *mut ApoConnectionProperty,
    out_count: u32,
    pp_out: *mut *mut ApoConnectionProperty,
) {
    if in_count == 0 || out_count == 0 || pp_in.is_null() || pp_out.is_null() {
        return;
    }
    let in_prop = *pp_in;
    let out_prop = *pp_out;
    if in_prop.is_null() || out_prop.is_null() {
        return;
    }
    let in_ref = &*in_prop;
    let out_ref = &mut *out_prop;
    let frames = in_ref.u32_valid_frame_count as usize;
    if out_ref.p_buffer.is_null() || frames == 0 {
        return;
    }

    let o = SafiApoComObject::from_rt(t);
    let ch = (o.channels as usize).clamp(1, 2);
    let in_ptr = in_ref.p_buffer;
    let out_ptr = out_ref.p_buffer;

    // Explicitly respect BUFFER_SILENT (= 2) and null input buffer pointers per Microsoft APO contract.
    // BUFFER_VALID (= 1) carries real audio and must NEVER be treated as silence!
    let is_silent = in_ref.u32_buffer_flags == BUFFER_SILENT || in_ptr.is_null();
    if is_silent {
        let total_samples = frames.saturating_mul(ch);
        let dst = std::slice::from_raw_parts_mut(out_ptr, total_samples);
        for frame in dst.chunks_mut(ch) {
            let out_sample = o.out_buf[o.pos];
            o.in_buf[o.pos] = 0.0;
            o.pos += 1;
            if o.pos == FRAME_SIZE_SAMPLES {
                o.out_buf.copy_from_slice(&o.in_buf);
                let _ = o.chain.process_frame(&mut o.out_buf, &o.params);
                o.pos = 0;
            }
            for s in frame.iter_mut() {
                *s = out_sample;
            }
        }
        out_ref.u32_valid_frame_count = in_ref.u32_valid_frame_count;
        out_ref.u32_buffer_flags = if dst.iter().all(|&s| s.abs() < 1e-6) {
            BUFFER_SILENT
        } else {
            BUFFER_VALID
        };
        return;
    }

    // Strict Rust aliasing safety: never create overlapping `&[f32]` and `&mut [f32]` slices
    // when Windows passes identical pointers under APO_FLAG_INPLACE.
    let in_addr = in_ptr as usize;
    let out_addr = out_ptr as usize;
    let total_samples = frames.saturating_mul(ch);
    let byte_len = total_samples.saturating_mul(std::mem::size_of::<f32>());

    if in_ptr == out_ptr {
        let buf = std::slice::from_raw_parts_mut(out_ptr, total_samples);
        for frame in buf.chunks_mut(ch) {
            let sample = if ch == 2 {
                0.5 * (frame[0] + frame[1])
            } else {
                frame[0]
            };
            let out_sample = o.out_buf[o.pos];
            o.in_buf[o.pos] = if sample.is_finite() { sample } else { 0.0 };
            o.pos += 1;
            if o.pos == FRAME_SIZE_SAMPLES {
                o.out_buf.copy_from_slice(&o.in_buf);
                let _ = o.chain.process_frame(&mut o.out_buf, &o.params);
                o.pos = 0;
            }
            for s in frame.iter_mut() {
                *s = out_sample;
            }
        }
    } else if in_addr.saturating_add(byte_len) <= out_addr
        || out_addr.saturating_add(byte_len) <= in_addr
    {
        let src = std::slice::from_raw_parts(in_ptr, total_samples);
        let dst = std::slice::from_raw_parts_mut(out_ptr, total_samples);
        for (out_frame, in_frame) in dst.chunks_mut(ch).zip(src.chunks(ch)) {
            let sample = if ch == 2 {
                0.5 * (in_frame[0] + in_frame[1])
            } else {
                in_frame[0]
            };
            let out_sample = o.out_buf[o.pos];
            o.in_buf[o.pos] = if sample.is_finite() { sample } else { 0.0 };
            o.pos += 1;
            if o.pos == FRAME_SIZE_SAMPLES {
                o.out_buf.copy_from_slice(&o.in_buf);
                let _ = o.chain.process_frame(&mut o.out_buf, &o.params);
                o.pos = 0;
            }
            for s in out_frame.iter_mut() {
                *s = out_sample;
            }
        }
    } else {
        // Microsoft's APO contract requires either identical in-place pointers or disjoint buffers.
        // Refuse partially overlapping ranges safely instead of risking overwriting unread input.
        REJECTED_OVERLAP_BUFFERS.fetch_add(1, Ordering::Relaxed);
        out_ref.u32_valid_frame_count = 0;
        out_ref.u32_buffer_flags = BUFFER_SILENT;
        return;
    }

    out_ref.u32_valid_frame_count = in_ref.u32_valid_frame_count;
    out_ref.u32_buffer_flags = in_ref.u32_buffer_flags;
}
unsafe extern "system" fn rt_calc_frames(_t: *mut c_void, count: u32) -> u32 {
    count
}

static APO_RT_VTBL: IAudioProcessingObjectRTVtbl = IAudioProcessingObjectRTVtbl {
    query_interface: rt_qi,
    add_ref: rt_add,
    release: rt_rel,
    apo_process: rt_process,
    calc_input_frames: rt_calc_frames,
    calc_output_frames: rt_calc_frames,
};

// --- IAudioProcessingObjectConfiguration vtable ---
unsafe extern "system" fn cfg_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> i32 {
    SafiApoComObject::from_cfg(t).query_inner(r, p)
}
unsafe extern "system" fn cfg_add(t: *mut c_void) -> u32 {
    SafiApoComObject::from_cfg(t).add_ref_inner()
}
unsafe extern "system" fn cfg_rel(t: *mut c_void) -> u32 {
    SafiApoComObject::from_cfg(t).release_inner()
}
unsafe extern "system" fn cfg_lock(
    t: *mut c_void,
    _in_c: u32,
    _in_p: *const *const c_void,
    _out_c: u32,
    _out_p: *const *const c_void,
) -> i32 {
    let o = SafiApoComObject::from_cfg(t);
    let settings = AppSettings::load();
    o.params.apply_config(&settings.dsp_config);
    S_OK
}
unsafe extern "system" fn cfg_unlock(_t: *mut c_void) -> i32 {
    S_OK
}

static APO_CFG_VTBL: IAudioProcessingObjectConfigVtbl = IAudioProcessingObjectConfigVtbl {
    query_interface: cfg_qi,
    add_ref: cfg_add,
    release: cfg_rel,
    lock_for_process: cfg_lock,
    unlock_for_process: cfg_unlock,
};

// --- IAudioSystemEffects vtable ---
unsafe extern "system" fn sysfx_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> i32 {
    SafiApoComObject::from_sysfx(t).query_inner(r, p)
}
unsafe extern "system" fn sysfx_add(t: *mut c_void) -> u32 {
    SafiApoComObject::from_sysfx(t).add_ref_inner()
}
unsafe extern "system" fn sysfx_rel(t: *mut c_void) -> u32 {
    SafiApoComObject::from_sysfx(t).release_inner()
}
unsafe extern "system" fn sysfx_init(t: *mut c_void, size: u32, data: *const u8) -> i32 {
    let base = SafiApoComObject::from_sysfx(t) as *mut SafiApoComObject as *mut c_void;
    apo_init(base, size, data)
}

static SYSFX_VTBL: IAudioSystemEffectsVtbl = IAudioSystemEffectsVtbl {
    query_interface: sysfx_qi,
    add_ref: sysfx_add,
    release: sysfx_rel,
    initialize: sysfx_init,
};

// --- IClassFactory ---
#[repr(C)]
pub struct SafiClassFactory {
    vtbl: *const IClassFactoryVtbl,
    ref_count: AtomicU32,
}

impl SafiClassFactory {
    pub fn new_boxed() -> *mut Self {
        DLL_OBJECT_COUNT.fetch_add(1, Ordering::AcqRel);
        Box::into_raw(Box::new(Self {
            vtbl: &CF_VTBL,
            ref_count: AtomicU32::new(1),
        }))
    }
}

unsafe extern "system" fn cf_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> i32 {
    if r.is_null() || p.is_null() {
        return E_POINTER;
    }
    *p = ptr::null_mut();
    if *r == IID_IUNKNOWN || *r == IID_ICLASS_FACTORY {
        *p = t;
        (*(t as *mut SafiClassFactory))
            .ref_count
            .fetch_add(1, Ordering::Relaxed);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "system" fn cf_add(t: *mut c_void) -> u32 {
    (*(t as *mut SafiClassFactory))
        .ref_count
        .fetch_add(1, Ordering::Relaxed)
        + 1
}
unsafe extern "system" fn cf_rel(t: *mut c_void) -> u32 {
    let f = &mut *(t as *mut SafiClassFactory);
    let prev = f.ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        DLL_OBJECT_COUNT.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(f as *mut SafiClassFactory));
        0
    } else {
        prev - 1
    }
}
unsafe extern "system" fn cf_create(
    _t: *mut c_void,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> i32 {
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let obj = SafiApoComObject::new_boxed();
    let hr = (*obj).query_inner(riid, ppv);
    (*obj).release_inner();
    hr
}
unsafe extern "system" fn cf_lock(_t: *mut c_void, f_lock: i32) -> i32 {
    if f_lock != 0 {
        DLL_OBJECT_COUNT.fetch_add(1, Ordering::AcqRel);
    } else {
        DLL_OBJECT_COUNT.fetch_sub(1, Ordering::AcqRel);
    }
    S_OK
}

static CF_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    query_interface: cf_qi,
    add_ref: cf_add,
    release: cf_rel,
    create_instance: cf_create,
    lock_server: cf_lock,
};

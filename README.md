# SAFI (صافي) — v0.17.0

> **Pure signal. Zero bloat.**

A **Pure Rust** real-time voice processing system and native Windows **Audio Processing Object (`safi_apo.dll`)** paired with a responsive dark-studio console built in **GPUI CE**.

- **Zero VB-Cable / Virtual Audio Drivers**
- **Zero Electron / Zero C++ Wrappers**
- **Proven Zero-Allocation RT Path** (`crates/safi-dsp/tests/rt_zero_alloc.rs` verifies `0` allocations during `SignalChain::process_frame` across steady state, Mute/Unmute, Bypass, Standard↔Ultra, and Denoiser OFF→ON)
- **Adaptive CPU Ladder** (automatically steps `Ultra 2x` → `Standard 1x` when EMA load `> 75%` for 5 frames, recovers when `< 45%` for 20 frames; can be disabled via `set_adaptive_cpu_enabled(false)` for fixed benchmarks)
- **64-phase × 32-tap Blackman-Windowed Sinc Polyphase FIR Resampling** (`hw_in_sr → 48 kHz DSP → hw_out_sr`, with `flush()` tail draining and `> 32 dB` 30 kHz stopband rejection at `96 → 48 kHz`)
- **Bounded Writer-Serialized Seqlock** (`AtomicParams`) & **Live Sync** with `audiodg.exe` (`≤ 250 ms`, managed watcher thread pinned via `DLL_OBJECT_COUNT`)

---

## Architecture (5-Crate Workspace)

| Crate | Purpose |
|---|---|
| `crates/safi-core` | Platform-agnostic `DspConfig::validate_and_normalize()`, writer-serialized bounded seqlock `AtomicParams`, `AtomicTelemetry` (32-bar waveform + 32-band FFT spectrum), atomic TOML settings with `schema_version`, path-traversal-safe presets |
| `crates/safi-dsp` | Zero-allocation Pure Rust DSP chain: **NaN Sanitizer → DC Blocker → Smoothed Input Gain → 2nd-order Butterworth HPF → `nnnoiseless` AI Denoise (`1x` / `2x ULTRA` + `prev_ultra` stage2 RT flush + active `VAD`) → Soft Downward Expander (`R:1`, 4 dB hysteresis) → SR-derived Noise Gate → True Split-Band De-esser (`5.2 kHz`) → 4-Band Voice EQ → Precomputed Compressor → Smoothed Output Gain → 5 ms Look-Ahead Sample-Peak Limiter (O(1) monotonic deque, bounded capacity)** + **2048-pt FFT Spectrum Analyzer** (Parseval band power integration) + zero-alloc `reset_rt()` + Adaptive CPU Ladder |
| `crates/safi-audio` | Real-time `cpal` (WASAPI `F32`/`I16`/`I32` on input, monitor output, and playback) engine with `LatencyMode`-driven ring buffers, explicit `DeviceNotFound` errors, RAII startup & playback guards, bidirectional **64-phase × 32-tap Blackman-Sinc Polyphase FIR `StreamingResampler`**, phase-preserving underflow handling, non-blocking **Dual DRY/WET Mic Test Recorder** (with `dropped_frames` surfaced in UI), and atomic WAV export |
| `crates/safi-apo` | Pure Rust Windows COM **APO (`safi_apo.dll`)** implementing `IAudioProcessingObject`, `IAudioProcessingObjectRT` (alias-safe in-place + disjoint + safe refusal of partial overlap with `REJECTED_OVERLAP_BUFFERS` counter + `BUFFER_SILENT`-aware double-buffered 480-sample FIFO), `IAudioProcessingObjectConfiguration`, **`IAudioSystemEffects` (incl. `Initialize`)**, strict `WAVEFORMATEX`/`WAVEFORMATEXTENSIBLE` validation (incl. `SubFormat`, `dwChannelMask`, `wValidBitsPerSample`, `nBlockAlign`, `nAvgBytesPerSec`), constant worst-case `GetLatency()` (`15 ms`), `APO_REG_PROPERTIES` (`CoTaskMemAlloc`), and managed live-sync watcher |
| `crates/safi-ui` | Responsive **GPUI CE 0.3.0** dark studio console with dynamic `2×3` / `3×2` reflow, live waveform & spectrum, `NR dB` badge, `MIC TEST (A/B)` with `dropped_frames` badge, custom presets, 3 accent themes, error banners, native **System Tray** icon, and **`--doctor`** diagnostic CLI |

---

## Optional DPDFNet AI Models (Apache-2.0)

SAFI supports selecting **RNNoise** (built-in Pure Rust), **DPDFNet-2** (`dpdfnet2_48khz_hr.onnx`, ~10.5 MB, lighter), and **DPDFNet-8** (`dpdfnet8_48khz_hr.onnx`, ~14.9 MB, highest quality) — models by Ceva (`ceva-ip/DPDFNet`) distributed via `Fovty/HushMic` releases (both natively `48 kHz` mono, `480`-sample hops).

```powershell
# Download and SHA-256 verify DPDFNet models into %APPDATA%\SAFI\models\
.\scripts\download_dpdfnet.ps1 -Model all

# Confirm detection
cargo run -p safi-ui -- --doctor
```

> **Note:** Default builds and `safi_apo.dll` stay 100% Pure Rust (`nnnoiseless`) with zero ONNX Runtime DLL dependency. Selecting a DPDFNet model without the optional `dpdfnet` inference runtime feature or `.onnx` file automatically falls back to RNNoise with zero audio interruption.

---

## Build, Test & Benchmarks

Requirements: **Rust (MSVC toolchain on Windows)**

```powershell
# Format & lint
cargo fmt --all -- --check
cargo clippy -p safi-core -p safi-dsp -p safi-audio -p safi-apo --all-targets -- -D warnings

# Run all unit & zero-allocation RT tests
cargo test -p safi-core -p safi-dsp -p safi-audio -p safi-apo

# Real-Time Factor (RTF) benchmark (adaptive CPU ladder OFF for fixed-mode measurement)
cargo run --release -p safi-dsp --example bench_rtf

# Build optimized Windows COM APO DLL (safi_apo.dll)
cargo build --release -p safi-apo

# Diagnostic inventory & health check
cargo run -p safi-ui -- --doctor

# Launch the SAFI Studio Console (GPUI CE)
cargo run -p safi-ui
```

---

## Known Engineering Limitations (Honest Status)

- **Unsigned local APO DLL:** Local builds of `safi_apo.dll` are unsigned. Windows 11 requires `DisableProtectedAudioDG = 1` (Microsoft's developer test flag) to load unsigned APO DLLs inside `audiodg.exe`. Do **not** treat unsigned local builds as a production-signed public distribution.
- **Sample-peak vs true-peak limiting:** `LookAheadLimiter` uses a 5 ms monotonic-deque sliding window at 48 kHz (sample-peak limiting without oversampled inter-sample peak detection; UI labels display `dBFS`).
- **Recorder locking:** `MicTestRecorder` still uses a `Mutex` with non-blocking `try_lock()` in the DSP worker; dropped frames are counted and displayed in the UI (`· N drop`), not yet replaced by a lock-free SPSC ring buffer.
- **Stereo downmix:** Multi-channel input currently uses channel averaging (`sum / ch`), which can attenuate anti-phase microphone arrays.
- **UI modularization & preset autoload editor:** `crates/safi-ui/src/main.rs` still houses most UI views in one file; `autoload_presets` is stored and applied on device switch but does not yet have a dedicated rules editor UI.
- **End-to-end hardware testing:** CI validates formatting, Clippy, unit tests, `rt_zero_alloc`, and compilation on Windows runners, not live `audiodg.exe` loading with physical USB microphones.

---

## System-Wide Windows APO (Development / Local Testing)

```powershell
# Optional: sign safi_apo.dll with a real Authenticode certificate (for production without DisableProtectedAudioDG)
.\scripts\sign_apo.ps1 -CertThumbprint "<CERT_THUMBPRINT>"
# Or verify an existing signature
.\scripts\sign_apo.ps1 -VerifyOnly

# Install (elevated PowerShell — copies DLL to %ProgramFiles%\SAFI\safi_apo.dll & saves backup)
.\crates\safi-apo\scripts\install_apo.ps1 -MicGuid "{YOUR-MIC-GUID}"

# Restore & Remove (elevated PowerShell)
.\crates\safi-apo\scripts\uninstall_apo.ps1
```

---

## License

Dual-licensed under **[MIT](LICENSE-MIT)** or **[Apache-2.0](LICENSE-APACHE)**.

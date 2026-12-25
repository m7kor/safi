# SAFI (صافي) — v0.7.0

> **Pure signal. Zero bloat.**

A **Pure Rust** real-time voice processing system and native Windows **Audio Processing Object (`safi_apo.dll`)** paired with a responsive dark-studio console built in **GPUI CE**.

- **Zero VB-Cable / Virtual Audio Drivers**
- **Zero Electron / Zero C++ Wrappers**
- **Bounded Writer-Serialized Seqlock** (`AtomicParams` with `Mutex` writer serialization + bounded lock-free real-time reader)
- **Live Sync** between the UI and `audiodg.exe` (`≤ 250 ms`, managed watcher thread pinned via `DLL_OBJECT_COUNT`)
- **Blackman-Windowed Sinc Polyphase FIR Resampling** (`hw_in_sr → 48 kHz DSP → hw_out_sr` for Live Monitor & Mic Test)

---

## Architecture (5-Crate Workspace)

| Crate | Purpose |
|---|---|
| `crates/safi-core` | Platform-agnostic `DspConfig::validate_and_normalize()`, writer-serialized bounded seqlock `AtomicParams`, `AtomicTelemetry` (32-bar waveform + 32-band FFT spectrum), atomic TOML settings with `schema_version`, path-traversal-safe presets |
| `crates/safi-dsp` | Zero-allocation Pure Rust DSP chain: **NaN Sanitizer → DC Blocker → Smoothed Input Gain → 2nd-order Butterworth HPF → `nnnoiseless` AI Denoise (`1x` / `2x ULTRA` + active `VAD`) → Soft Downward Expander (`R:1`, 4 dB hysteresis) → SR-derived Noise Gate → True Split-Band De-esser (`5.2 kHz`) → 4-Band Voice EQ → Precomputed Compressor → Smoothed Output Gain → 5 ms Look-Ahead Sample-Peak Limiter (O(1) monotonic deque)** + **2048-pt FFT Spectrum Analyzer** (Parseval band power integration) + module enable/bypass state reset |
| `crates/safi-audio` | Real-time `cpal` (WASAPI `F32`/`I16`/`I32` on input, monitor output, and playback) engine with `LatencyMode`-driven ring buffers, explicit `DeviceNotFound` errors, RAII startup rollback, bidirectional **64-phase × 16-tap Blackman-Sinc Polyphase FIR `StreamingResampler`**, drop/underrun counters, non-blocking **Dual DRY/WET Mic Test Recorder** (with `dropped_frames` counter), and atomic WAV export |
| `crates/safi-apo` | Pure Rust Windows COM **APO (`safi_apo.dll`)** implementing `IAudioProcessingObject`, `IAudioProcessingObjectRT` (alias-safe in-place + disjoint + `BUFFER_SILENT`-aware double-buffered 480-sample FIFO), `IAudioProcessingObjectConfiguration`, **`IAudioSystemEffects` (incl. `Initialize`)**, strict `WAVEFORMATEX`/`WAVEFORMATEXTENSIBLE` validation (incl. `SubFormat`, `dwChannelMask`, `wValidBitsPerSample`, `nBlockAlign`, `nAvgBytesPerSec`), `APO_REG_PROPERTIES` (`CoTaskMemAlloc`), and managed live-sync watcher |
| `crates/safi-ui` | Responsive **GPUI CE 0.3.0** dark studio console with dynamic `2×3` / `3×2` reflow, live waveform & spectrum, `NR dB` badge, `MIC TEST (A/B)`, custom presets, 3 accent themes, error banners, and a native **System Tray** icon |

---

## Build & Test

Requirements: **Rust (MSVC toolchain on Windows)**

```powershell
# Format & lint
cargo fmt --all -- --check
cargo clippy -p safi-core -p safi-dsp -p safi-audio -p safi-apo --all-targets -- -D warnings

# Run all unit tests
cargo test -p safi-core -p safi-dsp -p safi-audio -p safi-apo

# Build optimized Windows COM APO DLL (safi_apo.dll)
cargo build --release -p safi-apo

# Launch the SAFI Studio Console (GPUI CE)
cargo run -p safi-ui
```

---

## Known Engineering Limitations (Honest Status)

- **Unsigned local APO DLL:** Local builds of `safi_apo.dll` are unsigned. Windows 11 requires `DisableProtectedAudioDG = 1` (Microsoft's developer test flag) to load unsigned APO DLLs inside `audiodg.exe`. Do **not** treat unsigned local builds as a production-signed public distribution.
- **Sample-peak vs true-peak limiting:** `LookAheadLimiter` uses a 5 ms monotonic-deque sliding window at 48 kHz (sample-peak limiting without oversampled inter-sample peak detection).
- **UI modularization & preset autoload editor:** `crates/safi-ui/src/main.rs` still houses most UI views in one file; `autoload_presets` is stored and applied on device switch but does not yet have a dedicated rules editor UI.
- **End-to-end hardware testing:** CI validates compilation, Clippy, and unit tests on Windows runners, not live `audiodg.exe` loading with physical USB microphones.

---

## System-Wide Windows APO (Development / Local Testing)

```powershell
# Install (elevated PowerShell — auto-discovers DLL & saves backup to %APPDATA%\SAFI\apo_backup.json)
.\crates\safi-apo\scripts\install_apo.ps1 -MicGuid "{YOUR-MIC-GUID}"

# Restore & Remove (elevated PowerShell)
.\crates\safi-apo\scripts\uninstall_apo.ps1
```

---

## License

Dual-licensed under **[MIT](LICENSE-MIT)** or **[Apache-2.0](LICENSE-APACHE)**.

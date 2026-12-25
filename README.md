# SAFI (صافي) — v0.3.0

> **Pure signal. Zero bloat.**

A **Pure Rust** real-time voice processing system and native Windows **Audio Processing Object (`safi_apo.dll`)** paired with a responsive dark-studio console built in **GPUI CE**.

- **Zero VB-Cable / Virtual Audio Drivers**
- **Zero Electron / Zero C++ Wrappers**
- **Writer-Serialized Seqlock** (`AtomicParams` with `Mutex` writer serialization + lock-free real-time reader)
- **Live Sync** between the UI and `audiodg.exe` (`≤ 250 ms`, managed watcher thread pinned via `DLL_OBJECT_COUNT`)
- **Bidirectional Resampling** (`hw_in_sr → 48 kHz DSP → hw_out_sr` for Live Monitor & Mic Test)

---

## Architecture (5-Crate Workspace)

| Crate | Purpose |
|---|---|
| `crates/safi-core` | Platform-agnostic `DspConfig::validate_and_normalize()`, writer-serialized seqlock `AtomicParams`, `AtomicTelemetry` (32-bar waveform), atomic TOML settings with `schema_version`, path-traversal-safe presets |
| `crates/safi-dsp` | Zero-allocation Pure Rust DSP chain: **NaN Sanitizer → DC Blocker → Smoothed Input Gain → 2nd-order Butterworth HPF → `nnnoiseless` AI Denoise (`1x` / `2x ULTRA` + active `VAD`) → SR-derived Hysteresis Gate → 4-Band Voice EQ → Precomputed Compressor → Smoothed Output Gain → Final Brickwall Limiter** |
| `crates/safi-audio` | Real-time `cpal` (WASAPI `F32`/`I16`/`I32`) engine with `LatencyMode`-driven ring buffers, RAII startup rollback, bidirectional `StreamingResampler` (with downsampling RC anti-aliasing filter), drop/underrun counters, non-blocking **Dual DRY/WET Mic Test Recorder**, and atomic WAV export |
| `crates/safi-apo` | **1.58 MB** Pure Rust Windows COM **APO (`safi_apo.dll`)** implementing `IAudioProcessingObject`, `IAudioProcessingObjectRT` (`BUFFER_SILENT`-aware double-buffered 480-sample FIFO), `IAudioProcessingObjectConfiguration`, **`IAudioSystemEffects` (incl. `Initialize`)**, `IAudioMediaType` mono/f32/48 kHz validation, `APO_REG_PROPERTIES` (`CoTaskMemAlloc`), and managed live-sync watcher |
| `crates/safi-ui` | Responsive **GPUI CE 0.3.0** dark studio console with dynamic `2×3` / `3×2` reflow, live 32-bar waveform, `NR dB` badge, `MIC TEST (A/B)`, custom presets, 3 accent themes, error banners, and a native **System Tray** icon |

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

## System-Wide Windows APO (Development / Local Testing)

> **Important limitation:** Local builds of `safi_apo.dll` are unsigned. Windows 11 requires `DisableProtectedAudioDG = 1` (Microsoft's developer test flag) to load unsigned APO DLLs inside `audiodg.exe`. Do **not** treat unsigned local builds as a production-signed public distribution.

```powershell
# Install (elevated PowerShell — auto-discovers DLL & saves backup to %APPDATA%\SAFI\apo_backup.json)
.\crates\safi-apo\scripts\install_apo.ps1 -MicGuid "{YOUR-MIC-GUID}"

# Restore & Remove (elevated PowerShell)
.\crates\safi-apo\scripts\uninstall_apo.ps1
```

---

## License

Dual-licensed under **[MIT](LICENSE-MIT)** or **[Apache-2.0](LICENSE-APACHE)**.

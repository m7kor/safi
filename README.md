# SAFI (صافي)

> **Pure signal. Zero bloat.**

A **100% Pure Rust** real-time voice processing system and native Windows **Audio Processing Object (`safi_apo.dll`)** paired with a responsive dark-studio console built in **GPUI CE**.

- **Zero VB-Cable / Virtual Audio Drivers**
- **Zero Electron / Zero C++ Wrappers**
- **Lock-Free Real-Time Audio Path** (`AtomicParams`, `AtomicTelemetry`, SPSC `ringbuf`)
- **Live Sync** between the UI and `audiodg.exe` (`≤ 250 ms`, zero `Audiosrv` restarts)

---

## Architecture (5-Crate Workspace)

| Crate | Purpose |
|---|---|
| `crates/safi-core` | Platform-agnostic `DspConfig`, lock-free `AtomicParams`, `AtomicTelemetry` (incl. 32-bar waveform), TOML settings & presets |
| `crates/safi-dsp` | Zero-allocation Pure Rust DSP chain: **2nd-order Butterworth HPF → `nnnoiseless` AI Denoise (`1x` / `2x ULTRA`) → Hysteresis Gate → 4-Band Voice EQ → Soft-Knee Compressor & Limiter** |
| `crates/safi-audio` | Real-time `cpal` (WASAPI) capture/monitor engine, 640 ms SPSC `ringbuf`, **Dual DRY/WET Mic Test Recorder**, and pure-Rust 16-bit PCM WAV export |
| `crates/safi-apo` | **1.58 MB** Pure Rust Windows COM **Audio Processing Object (`safi_apo.dll`)** implementing `IAudioProcessingObject`, `IAudioProcessingObjectRT`, `IAudioProcessingObjectConfiguration`, `IClassFactory`, `APO_REG_PROPERTIES`, double-buffered 480-sample FIFO, and a 250 ms background TOML live-sync watcher |
| `crates/safi-ui` | Responsive **GPUI CE 0.3.0** dark studio console with live 32-bar waveform, `NR dB` indicator, `MIC TEST (A/B)`, custom presets, 3 accent themes, error banners, and a native **System Tray** icon |

---

## Build & Test

Requirements: **Rust (MSVC toolchain on Windows)**

```powershell
# Run all unit tests across the workspace
cargo test -p safi-core -p safi-dsp -p safi-audio -p safi-apo

# Build optimized Windows COM APO DLL (safi_apo.dll)
cargo build --release -p safi-apo

# Launch the SAFI Studio Console (GPUI CE)
cargo run -p safi-ui
```

---

## System-Wide Windows APO (Optional)

> Because `safi_apo.dll` is unsigned in local builds, Windows 11 requires `DisableProtectedAudioDG = 1` (official Windows developer flag) for `audiodg.exe` to load unsigned APO DLLs.

```powershell
# Attach (elevated PowerShell — saves backup to %APPDATA%\SAFI\apo_backup.json)
.\crates\safi-apo\scripts\install_apo.ps1

# Restore & Remove (elevated PowerShell)
.\crates\safi-apo\scripts\uninstall_apo.ps1
```

---

## License

Dual-licensed under **MIT** or **Apache-2.0**.

//! Real-time-safe live configuration synchronization between `safi.exe` and `safi_apo.dll`.
//!
//! Spawns a single lightweight background watcher thread that polls the modification
//! timestamp of `%APPDATA%\SAFI\settings.toml` every 250 ms and updates a shared
//! lock-free `AtomicParams` bank. The real-time audio thread (`rt_process`) NEVER
//! performs filesystem I/O, locking, or heap allocation.

use safi_core::{AppSettings, AtomicParams};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime};

const POLL_INTERVAL: Duration = Duration::from_millis(250);

static SHARED_PARAMS: OnceLock<Arc<AtomicParams>> = OnceLock::new();

/// Return the process-wide lock-free `AtomicParams` bank and ensure the background
/// TOML watcher thread is running.
pub fn shared_live_params() -> Arc<AtomicParams> {
    SHARED_PARAMS
        .get_or_init(|| {
            let initial = AppSettings::load();
            let params = Arc::new(AtomicParams::from_config(&initial.dsp_config));
            let watcher_params = Arc::clone(&params);

            let _ = thread::Builder::new()
                .name("safi-apo-sync".into())
                .spawn(move || {
                    let path = AppSettings::settings_path();
                    let mut last_mtime: Option<SystemTime> = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok();

                    loop {
                        thread::sleep(POLL_INTERVAL);
                        let current_mtime = std::fs::metadata(&path)
                            .and_then(|m| m.modified())
                            .ok();

                        if current_mtime.is_some() && current_mtime != last_mtime {
                            last_mtime = current_mtime;
                            let updated = AppSettings::load();
                            watcher_params.apply_config(&updated.dsp_config);
                        }
                    }
                });

            params
        })
        .clone()
}

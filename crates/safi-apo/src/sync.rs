//! Real-time-safe live configuration synchronization between `safi.exe` and `safi_apo.dll`.
//!
//! Spawns a single managed background watcher thread that polls the modification
//! timestamp of `%APPDATA%\SAFI\settings.toml` every 250 ms and updates a shared
//! lock-free `AtomicParams` bank. Increments `DLL_OBJECT_COUNT` while active so
//! `DllCanUnloadNow()` never allows premature unloading while the thread runs.

use crate::com::DLL_OBJECT_COUNT;
use safi_core::{AppSettings, AtomicParams};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime};

const POLL_INTERVAL: Duration = Duration::from_millis(250);

static SHARED_PARAMS: OnceLock<Arc<AtomicParams>> = OnceLock::new();
static SYNC_ACTIVE: AtomicBool = AtomicBool::new(false);
static SYNC_STOP: AtomicBool = AtomicBool::new(false);

/// Returns `true` only if the background live-sync watcher thread actually started.
pub fn sync_is_active() -> bool {
    SYNC_ACTIVE.load(Ordering::Acquire)
}

/// Request graceful shutdown of the background watcher thread (used on teardown/tests).
pub fn request_sync_stop() {
    SYNC_STOP.store(true, Ordering::Release);
}

/// Return the process-wide lock-free `AtomicParams` bank and ensure the background
/// TOML watcher thread is running.
pub fn shared_live_params() -> Arc<AtomicParams> {
    SHARED_PARAMS
        .get_or_init(|| {
            let initial = AppSettings::load();
            let params = Arc::new(AtomicParams::from_config(&initial.dsp_config));
            let watcher_params = Arc::clone(&params);

            SYNC_STOP.store(false, Ordering::Release);
            let spawn_res = thread::Builder::new()
                .name("safi-apo-sync".into())
                .spawn(move || {
                    DLL_OBJECT_COUNT.fetch_add(1, Ordering::AcqRel);
                    SYNC_ACTIVE.store(true, Ordering::Release);

                    let path = AppSettings::settings_path();
                    let mut last_mtime: Option<SystemTime> =
                        std::fs::metadata(&path).and_then(|m| m.modified()).ok();

                    while !SYNC_STOP.load(Ordering::Acquire) {
                        thread::sleep(POLL_INTERVAL);
                        if SYNC_STOP.load(Ordering::Acquire) {
                            break;
                        }
                        let current_mtime =
                            std::fs::metadata(&path).and_then(|m| m.modified()).ok();

                        if current_mtime.is_some() && current_mtime != last_mtime {
                            last_mtime = current_mtime;
                            let updated = AppSettings::load();
                            watcher_params.apply_config(&updated.dsp_config);
                        }
                    }

                    SYNC_ACTIVE.store(false, Ordering::Release);
                    DLL_OBJECT_COUNT.fetch_sub(1, Ordering::AcqRel);
                });

            if spawn_res.is_err() {
                SYNC_ACTIVE.store(false, Ordering::Release);
            }

            params
        })
        .clone()
}

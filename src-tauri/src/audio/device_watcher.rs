use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;

use crate::audio::recorder::AudioRecorder;
use crate::commands::settings::update_tray_menu;

const DEVICE_POLL_INTERVAL: Duration = Duration::from_secs(3);

struct StopSignal {
    stopped: Mutex<bool>,
    condvar: Condvar,
}

impl StopSignal {
    fn new() -> Self {
        Self {
            stopped: Mutex::new(false),
            condvar: Condvar::new(),
        }
    }

    fn is_stopped(&self) -> bool {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait up to `interval`, waking immediately if `signal()` is called.
    /// Returns `true` if the watcher should continue, `false` if stopped.
    fn wait_timeout(&self, interval: Duration) -> bool {
        let guard = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = self
            .condvar
            .wait_timeout_while(guard, interval, |stopped| !*stopped)
            .unwrap_or_else(|e| e.into_inner());
        !*guard
    }

    fn signal(&self) {
        let mut stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        *stopped = true;
        self.condvar.notify_all();
    }
}

/// Check if device watcher should start and start it if conditions are met.
/// Conditions: onboarding_completed = true AND microphone permission granted.
/// This is called from backend when either condition becomes true.
pub async fn try_start_device_watcher_if_ready(app: &AppHandle) {
    // Check onboarding status
    let onboarding_done = app
        .store("settings")
        .ok()
        .and_then(|store| store.get("onboarding_completed").and_then(|v| v.as_bool()))
        .unwrap_or(false);

    if !onboarding_done {
        log::debug!("Device watcher: onboarding not complete, skipping start");
        return;
    }

    // Check mic permission (using the same check as the permission command)
    #[cfg(target_os = "macos")]
    let has_mic_permission = {
        use tauri_plugin_macos_permissions::check_microphone_permission;
        check_microphone_permission().await
    };

    #[cfg(not(target_os = "macos"))]
    let has_mic_permission = true;

    if !has_mic_permission {
        log::debug!("Device watcher: mic permission not granted, skipping start");
        return;
    }

    // Both conditions met - start the device watcher
    log::info!("Device watcher: both conditions met, starting watcher");
    let device_watcher = app.state::<DeviceWatcher>();
    device_watcher.start();
}

/// The inputs a recording can open: the connected devices and the OS default,
/// which can change while the device list stays the same.
#[derive(PartialEq)]
struct Inputs {
    devices: Vec<String>,
    default: Option<String>,
}

impl Inputs {
    fn current() -> Option<Self> {
        Some(Self {
            devices: AudioRecorder::try_get_devices()?,
            default: AudioRecorder::default_input_device_name(),
        })
    }
}

/// Background watcher that monitors OS microphone devices and emits updates.
/// Created in a deferred state - does not poll devices until `start()` is called.
/// This prevents early mic permission prompts before user grants permission.
pub struct DeviceWatcher {
    stop: Arc<StopSignal>,
    started: Arc<AtomicBool>,
    handle: Mutex<Option<thread::JoinHandle<()>>>,
    app: AppHandle,
}

impl DeviceWatcher {
    /// Create a new DeviceWatcher in a deferred (not-started) state.
    /// Call `start()` after mic permission is granted to begin polling.
    pub fn new(app: AppHandle) -> Self {
        Self {
            stop: Arc::new(StopSignal::new()),
            started: Arc::new(AtomicBool::new(false)),
            handle: Mutex::new(None),
            app,
        }
    }

    /// Check if the watcher is currently running.
    #[allow(dead_code)]
    pub fn is_running(&self) -> bool {
        self.started.load(Ordering::Relaxed)
    }

    /// Start the watcher on a dedicated thread.
    /// Safe to call multiple times - will no-op if already running.
    /// Should only be called after mic permission is granted.
    pub fn start(&self) {
        if self.started.swap(true, Ordering::SeqCst) {
            log::debug!("DeviceWatcher already running, skipping start");
            return;
        }

        log::info!("Starting DeviceWatcher after mic permission granted");

        let stop_signal = self.stop.clone();
        let app = self.app.clone();

        let handle = thread::spawn(move || {
            // Every change rebuilds the tray, the first poll included, so the tray
            // agrees with the watcher however their startups interleave. A chosen device
            // that disconnects stays chosen: each recording falls back to the OS
            // default while it is away and uses it again when it returns.
            let mut last: Option<Inputs> = None;

            while !stop_signal.is_stopped() {
                if let Some(now) = Inputs::current() {
                    if last.as_ref() != Some(&now) {
                        log::info!("Audio inputs changed; count: {}", now.devices.len());

                        if let Err(err) = app.emit("audio-devices-updated", &now.devices) {
                            log::warn!("Failed to emit audio-devices-updated: {}", err);
                        }

                        let app = app.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Err(err) = update_tray_menu(app).await {
                                log::warn!(
                                    "Failed to update tray menu after device change: {}",
                                    err
                                );
                            }
                        });

                        last = Some(now);
                    }
                }

                if !stop_signal.wait_timeout(DEVICE_POLL_INTERVAL) {
                    break;
                }
            }
        });

        if let Ok(mut guard) = self.handle.lock() {
            *guard = Some(handle);
        }
    }
}

impl Drop for DeviceWatcher {
    fn drop(&mut self) {
        self.stop.signal();

        if let Ok(mut guard) = self.handle.lock() {
            if let Some(handle) = guard.take() {
                if let Err(err) = handle.join() {
                    log::debug!("DeviceWatcher thread join failed: {:?}", err);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::StopSignal;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn stop_signal_wakes_waiter_immediately() {
        let signal = Arc::new(StopSignal::new());
        let waiter = Arc::clone(&signal);
        let handle = std::thread::spawn(move || {
            assert!(!waiter.wait_timeout(Duration::from_secs(30)));
        });
        std::thread::sleep(Duration::from_millis(15));
        let started = Instant::now();
        signal.signal();
        handle.join().unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "stop wake stalled for {:?}",
            started.elapsed()
        );
    }
}

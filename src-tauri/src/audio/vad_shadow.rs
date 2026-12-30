//! Single outstanding job, no queue, no joins on any recording/transcription path.
#[cfg(target_os = "macos")]
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(test)]
use super::speech_evidence::SpeechEvidenceClass;

mod observation;
pub use observation::Observation;

static BUSY: AtomicBool = AtomicBool::new(false);
static WORKERS: Workers = Workers::new();
const DRAIN_TIMEOUT: Duration = Duration::from_millis(250);
// Match the recording stop budget; includes the earlier/later exit stages.
const EXIT_TIMEOUT: Duration = Duration::from_secs(8);
enum ExitSignal {
    Cancel,
    HandoffComplete,
}
type ExitDeadline = (Instant, std::sync::mpsc::Receiver<ExitSignal>);
static WATCHDOG: OnceLock<Option<std::sync::mpsc::Sender<ExitDeadline>>> = OnceLock::new();
static AFTER_RUN: OnceLock<std::sync::mpsc::Sender<ExitSignal>> = OnceLock::new();
static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);
/// What the deadline leaves for its own cleanup, inside the absolute deadline.
#[cfg(not(test))]
const FORCED_EXIT_BUDGET: Duration = Duration::from_secs(1);
#[cfg(test)]
const FORCED_EXIT_BUDGET: Duration = Duration::from_secs(3);

#[cfg(not(test))]
fn forced_exit_budget() -> Duration {
    FORCED_EXIT_BUDGET
}

#[cfg(test)]
fn forced_exit_budget() -> Duration {
    std::env::var("VOICETYPR_TEST_FORCED_EXIT_BUDGET_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .map_or(FORCED_EXIT_BUDGET, Duration::from_millis)
}

/// What an exit still owes the user however it ends: output the app muted is
/// restored, and a restart launches its replacement. Each runs at most once,
/// by the normal exit or by the deadline, whichever gets there first.
pub struct ExitCleanup {
    pub restore_media: Box<dyn Fn() + Send + Sync>,
    pub relaunch: Box<dyn Fn() -> std::io::Result<()> + Send + Sync>,
}
static EXIT_CLEANUP: OnceLock<ExitCleanup> = OnceLock::new();
static MEDIA_RESTORED: AtomicBool = AtomicBool::new(false);
static RELAUNCH_CLAIMED: AtomicBool = AtomicBool::new(false);
/// The armed deadline ends one way: a drain cancels it, or it forces the
/// exit. Once forcing has begun a late drain no longer cancels it.
static DEADLINE: AtomicU8 = AtomicU8::new(DEADLINE_ARMED);
const DEADLINE_ARMED: u8 = 0;
const DEADLINE_CANCELLED: u8 = 1;
const DEADLINE_FORCING: u8 = 2;
fn settle_deadline(to: u8) -> bool {
    DEADLINE
        .compare_exchange(DEADLINE_ARMED, to, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

/// Registered at the start of exit, before anything can stall it.
pub fn set_exit_cleanup(cleanup: ExitCleanup) {
    let _ = EXIT_CLEANUP.set(cleanup);
}

/// Restores output the app muted, once.
pub fn restore_media_once() {
    if !MEDIA_RESTORED.swap(true, Ordering::AcqRel) {
        if let Some(cleanup) = EXIT_CLEANUP.get() {
            (cleanup.restore_media)();
        }
    }
}

/// True for the one caller that may launch a restart's replacement.
fn claim_relaunch() -> bool {
    RESTART_REQUESTED.load(Ordering::Acquire) && !RELAUNCH_CLAIMED.swap(true, Ordering::AcqRel)
}

/// The deadline's own cleanup: what the normal exit has not done yet, each
/// on a helper thread so nothing it waits on can hold this thread past the
/// absolute deadline. The relaunch starts first and apart from restoring
/// output, so a stuck media join cannot cost the restart.
fn forced_exit_cleanup(deadline: Instant, signals: &std::sync::mpsc::Receiver<ExitSignal>) {
    let launched = claim_relaunch();
    let (done, finished) = std::sync::mpsc::channel::<()>();
    let mut helpers = 0;
    if launched {
        let done = done.clone();
        helpers += usize::from(
            std::thread::Builder::new()
                .name("exit-forced-relaunch".into())
                .spawn(move || {
                    if let Some(cleanup) = EXIT_CLEANUP.get() {
                        if (cleanup.relaunch)().is_err() {
                            log::error!("APP_RESTART_UNAVAILABLE");
                        }
                    }
                    let _ = done.send(());
                })
                .is_ok(),
        );
    }
    helpers += usize::from(
        std::thread::Builder::new()
            .name("exit-forced-media".into())
            .spawn(move || {
                restore_media_once();
                let _ = done.send(());
            })
            .is_ok(),
    );
    for _ in 0..helpers {
        if finished
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .is_err()
        {
            return;
        }
    }
    if !launched && RESTART_REQUESTED.load(Ordering::Acquire) {
        // The normal exit is launching the replacement: let it finish.
        let _ = signals.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    }
}

// `launch_replacement` and `renamed_bundle_binary` are adapted from Tauri's
// `tauri::process::restart` (crates/tauri/src/process.rs, tauri 2.11.5).
// Copyright 2019-2024 Tauri Programme within The Commons Conservancy;
// Copyright (c) 2017 - Present Tauri Apps Contributors.
// Licensed under MIT or Apache-2.0 (SPDX: MIT OR Apache-2.0).
/// Launches a restart's replacement the way Tauri's `process::restart` does,
/// without its exit, which would run the native teardown this path avoids.
pub fn launch_replacement(env: &tauri::Env) -> std::io::Result<()> {
    let path = tauri::process::current_binary(env)?;
    #[cfg(target_os = "macos")]
    let path = renamed_bundle_binary(&path).unwrap_or(path);
    std::process::Command::new(path)
        .args(env.args_os.iter().skip(1))
        .spawn()
        .map(|_| ())
}

/// An update can rename the app's binary: inside a bundle, launch the one
/// its Info.plist names, as Tauri does.
#[cfg(target_os = "macos")]
fn renamed_bundle_binary(current: &Path) -> Option<std::path::PathBuf> {
    let macos = current.parent()?;
    let contents = macos.parent()?;
    if macos.file_name()? != "MacOS" || contents.file_name()? != "Contents" {
        return None;
    }
    let info: plist::Dictionary = plist::from_file(contents.join("Info.plist")).ok()?;
    let name = info.get("CFBundleExecutable")?.as_string()?;
    Some(macos.join(name))
}

pub fn note_exit_request(code: Option<i32>) {
    if code == Some(tauri::RESTART_EXIT_CODE) {
        RESTART_REQUESTED.store(true, Ordering::Release);
    }
}

/// Normal quit returns from Tauri before waiting; do not enter Windows
/// ExitProcess while VAD is live (it kills the in-process watchdog first).
pub fn finish_event_loop(code: i32) -> ! {
    if let Some(watchdog) = AFTER_RUN.get() {
        complete_handoff(watchdog);
    }
    std::process::exit(code)
}

// Prepare before admitting native work, not during Exit: spawn failure must
// never terminate an Exit callback before Tauri can launch its replacement.
fn prepare_watchdog() -> bool {
    WATCHDOG
        .get_or_init(|| {
            let (start, pending) = std::sync::mpsc::channel::<ExitDeadline>();
            std::thread::Builder::new()
                .name("vad-exit-deadline".into())
                .spawn(move || {
                    if let Ok((deadline, canceled)) = pending.recv() {
                        let forced = deadline
                            .checked_sub(forced_exit_budget())
                            .unwrap_or(deadline);
                        match canceled
                            .recv_timeout(forced.saturating_duration_since(Instant::now()))
                        {
                            Ok(ExitSignal::Cancel) => return,
                            Ok(ExitSignal::HandoffComplete) => exit_without_native_teardown(),
                            Err(_) => {}
                        }
                        if !settle_deadline(DEADLINE_FORCING) {
                            // A drain cancelled it just now.
                            return;
                        }
                        // Dropping the guard is not cancellation. Retain the
                        // original absolute deadline while Tauri continues.
                        std::thread::sleep(forced.saturating_duration_since(Instant::now()));
                        forced_exit_cleanup(deadline, &canceled);
                        exit_without_native_teardown();
                    }
                })
                .ok()
                .map(|_| start)
        })
        .is_some()
}

struct WorkerState {
    stopping: bool,
    active: usize,
}
struct Workers {
    state: Mutex<WorkerState>,
    changed: Condvar,
}
struct WorkerLease<'a>(&'a Workers);
impl Workers {
    const fn new() -> Self {
        Self {
            state: Mutex::new(WorkerState {
                stopping: false,
                active: 0,
            }),
            changed: Condvar::new(),
        }
    }
    fn enter(&self) -> Option<WorkerLease<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.stopping {
            return None;
        }
        state.active += 1;
        Some(WorkerLease(self))
    }
    fn stopping(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stopping
    }
    fn close_admission(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stopping = true;
        self.changed.notify_all();
        state.active != 0
    }
    fn shutdown(&self, budget: Duration) -> bool {
        self.shutdown_with_clock(budget, Instant::now)
    }
    fn shutdown_with_clock(&self, budget: Duration, mut now: impl FnMut() -> Instant) -> bool {
        let deadline = now() + budget;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stopping = true;
        self.changed.notify_all();
        while state.active != 0 {
            let Some(remaining) = deadline.checked_duration_since(now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
        }
        true
    }
}
impl Drop for WorkerLease<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        self.0.changed.notify_all();
    }
}

/// Admission for long-lived native shadow work (the hands-free shadow listener
/// and the spans shadow, which holds one per decode).
/// The holder must drop it within the drain budget once [`native_stopping`]
/// turns true; quit then drains it with every other VAD job.
pub(crate) struct NativeLease(#[allow(dead_code)] WorkerLease<'static>);

pub(crate) fn admit_native() -> Option<NativeLease> {
    if !prepare_watchdog() {
        return None; // No native work without a ready exit watchdog.
    }
    WORKERS.enter().map(NativeLease)
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn for_native_drain_test(test: impl FnOnce(NativeLease, &dyn Fn() -> bool)) {
    let workers = Box::leak(Box::new(Workers::new()));
    let lease = NativeLease(workers.enter().unwrap());
    let drain = || workers.shutdown(Duration::ZERO);
    test(lease, &drain);
}

pub(crate) fn native_stopping() -> bool {
    WORKERS.stopping()
}

/// Arm before any exit teardown, so native VAD cannot stall an earlier stage
/// through a shared native lock. Drain is still performed in the required order.
pub fn begin_shutdown() -> QuitDrain {
    // This is admission closure, not resource teardown. With no admitted work
    // and no active persistent VAD worker there is no native VAD hazard, so
    // normal app teardown needs no watchdog.
    let had_workers = WORKERS.close_admission();
    observation::close_worker();
    let had_vad_worker = super::silero_vad::has_active_worker();
    if !had_workers && !had_vad_worker {
        return QuitDrain { watchdog: None };
    }
    QuitDrain {
        watchdog: arm_watchdog(Instant::now() + EXIT_TIMEOUT),
    }
}

fn arm_watchdog(deadline: Instant) -> Option<std::sync::mpsc::Sender<ExitSignal>> {
    let (cancel, finished) = std::sync::mpsc::channel();
    // Production leases are admitted only after this thread is ready. It
    // receives exactly one terminal deadline and cannot exit before receiving it.
    WATCHDOG.get()?.as_ref()?.send((deadline, finished)).ok()?;
    Some(cancel)
}

#[must_use]
pub struct QuitDrain {
    watchdog: Option<std::sync::mpsc::Sender<ExitSignal>>,
}
impl QuitDrain {
    pub fn drain(&mut self) {
        let started = Instant::now();
        observation::close_worker();
        let workers_drained = WORKERS.shutdown(DRAIN_TIMEOUT);
        let remaining = DRAIN_TIMEOUT.saturating_sub(started.elapsed());
        let vad_drained = super::silero_vad::shutdown_worker(remaining);
        if workers_drained && vad_drained && self.watchdog.is_some() {
            // Once forcing has begun, the deadline still ends the process
            // and the exit barrier below must stay.
            if settle_deadline(DEADLINE_CANCELLED) {
                if let Some(cancel) = self.watchdog.take() {
                    let _ = cancel.send(ExitSignal::Cancel);
                }
            }
        }
    }
    /// Return to Tauri for cleanup/restart; only the watchdog may terminate.
    pub fn finish(self) {
        drop(self);
    }
    #[cfg(windows)]
    pub fn finish_restart(&self, app: &tauri::AppHandle) {
        use tauri::Manager;
        // Same Windows launcher as Tauri process::restart, but do not call
        // its ExitProcess afterward: that would kill the watchdog thread.
        self.relaunch_before_exit(|| {
            let env = app.env();
            let path = tauri::process::current_binary(&env)?;
            std::process::Command::new(path)
                .args(env.args_os.iter().skip(1))
                .spawn()
                .map(|_| ())
        });
    }
    #[cfg(windows)]
    fn relaunch_before_exit(&self, launch: impl FnOnce() -> std::io::Result<()>) {
        if let Some(watchdog) = self
            .watchdog
            .as_ref()
            .filter(|_| RESTART_REQUESTED.load(Ordering::Acquire))
        {
            if !claim_relaunch() {
                // The deadline already launched the replacement.
                complete_handoff(watchdog);
            }
            launch_before_terminal_exit(watchdog, launch);
        }
    }
    /// Tauri launches a restart's replacement after the Exit callback, then
    /// its C exit reaches `hold_native_teardown`, which hands off to the
    /// deadline. Claim that launch now; if the deadline already launched
    /// one, Tauri must not launch a second, so wait for the deadline.
    #[cfg(not(windows))]
    pub fn finish_restart(&self, _app: &tauri::AppHandle) {
        self.hand_restart_to_tauri();
    }
    #[cfg(not(windows))]
    fn hand_restart_to_tauri(&self) {
        if self.watchdog.is_some() && RESTART_REQUESTED.load(Ordering::Acquire) && !claim_relaunch()
        {
            wait_for_watchdog();
        }
    }
}
impl Drop for QuitDrain {
    fn drop(&mut self) {
        if let Some(watchdog) = self.watchdog.take() {
            let _ = AFTER_RUN.set(watchdog);
            // Tauri spawns a restart replacement AFTER the Exit callback, then
            // invokes C exit. Park there, not here, ahead of native destructors.
            // SAFETY: static non-unwinding C callback, no borrowed state.
            #[cfg(unix)]
            if unsafe { libc::atexit(hold_native_teardown) } != 0 {
                // Resource exhaustion must not turn restart into an inline quit.
                // The already-running watchdog still enforces the exit deadline.
                log::warn!("VAD_EXIT_BARRIER_UNAVAILABLE");
            }
        }
    }
}

#[cfg(any(windows, test))]
fn launch_before_terminal_exit(
    watchdog: &std::sync::mpsc::Sender<ExitSignal>,
    launch: impl FnOnce() -> std::io::Result<()>,
) -> ! {
    if launch().is_err() {
        // Match Tauri's failed-relaunch behavior without exposing paths/arguments.
        log::error!("APP_RESTART_UNAVAILABLE");
        wait_for_watchdog();
    }
    complete_handoff(watchdog)
}

#[cfg(unix)]
extern "C" fn hold_native_teardown() {
    if let Some(watchdog) = AFTER_RUN.get() {
        complete_handoff(watchdog);
    }
    wait_for_watchdog()
}

fn complete_handoff(watchdog: &std::sync::mpsc::Sender<ExitSignal>) -> ! {
    let _ = watchdog.send(ExitSignal::HandoffComplete);
    wait_for_watchdog()
}

fn wait_for_watchdog() -> ! {
    loop {
        std::thread::sleep(EXIT_TIMEOUT);
    }
}

fn exit_without_native_teardown() -> ! {
    // SAFETY: terminal process exit only. No user buffer or foreign context is
    // freed underneath an in-flight native call; the OS reclaims the process.
    #[cfg(unix)]
    unsafe {
        libc::_exit(0)
    }
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        let _ = TerminateProcess(GetCurrentProcess(), 0);
        // Current-process termination should not fail. Do not run C++ destructors
        // even in that exceptional case.
        std::process::abort();
    }
}

#[cfg(test)]
mod consent_tests;
#[cfg(test)]
mod tests;

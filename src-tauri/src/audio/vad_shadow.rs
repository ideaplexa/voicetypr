//! Single outstanding job, no queue, no joins on any recording/transcription path.
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::silero_vad::{self, Summary};
use super::speech_evidence::SpeechEvidenceClass;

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
    // there is no native VAD hazard, so normal app teardown needs no watchdog.
    if !WORKERS.close_admission() {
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
        if WORKERS.shutdown(DRAIN_TIMEOUT) && self.watchdog.is_some() {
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

struct Slot(&'static AtomicBool);
impl Slot {
    fn acquire(busy: &'static AtomicBool) -> Option<Self> {
        busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(busy))
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub struct Observation {
    file: Option<File>,
    slot: Option<Slot>,
    status: &'static str,
    generation: u64,
    correlation: Option<(u64, String)>,
    gate_skipped: bool,
}

impl Observation {
    /// Open the original raw WAV before normalization/deletion. The OS handle,
    /// not a second audio copy or a path lease, survives unlink. No audio is saved.
    pub fn new(path: &Path, generation: u64, gate_skipped: bool) -> Self {
        let slot = Slot::acquire(&BUSY);
        let file = slot.as_ref().and_then(|_| File::open(path).ok());
        let status = if slot.is_none() {
            "busy"
        } else {
            "unavailable"
        };
        Self {
            file,
            slot,
            status,
            generation,
            gate_skipped,
            correlation: crate::observability::snapshot(generation)
                .and_then(|trace| Some((trace.consent_epoch()?, trace.id))),
        }
    }

    /// Called by the attempt finalizer, after outcome/delivery, never by CPAL.
    /// Return type is deliberately unit: the summary cannot influence dictation.
    pub fn finish(self, class: SpeechEvidenceClass, tail: super::tail_shadow::Context) {
        let tail = super::tail_shadow::inputs(self.generation, tail);
        if !prepare_watchdog() {
            return; // No native work without a ready exit watchdog.
        }
        let Some(worker) = WORKERS.enter() else {
            return;
        };
        let generation = self.generation;
        let correlation = self.correlation;
        let gate_skipped = self.gate_skipped;
        let report = std::sync::Arc::new(move |summary: Summary| {
            if WORKERS.stopping() {
                return;
            }
            let agreement = match summary.speech_detected() {
                Some(speech) if speech != gate_skipped => "agree",
                Some(_) => "disagree",
                None => "unknown",
            };
            let properties = vec![
                ("status", summary.status.into()),
                ("current_gate", class.as_str().into()),
                ("gate_skipped", u64::from(gate_skipped).into()),
                ("agreement", agreement.into()),
                ("runtime_ms", summary.runtime_ms.into()),
                ("frames", summary.frames.into()),
                ("analyzed_ms", summary.analyzed_ms.into()),
                ("speech_ms", summary.speech_ms.into()),
                (
                    "probability_mean_milli",
                    summary.probability_mean_milli.into(),
                ),
                (
                    "probability_max_milli",
                    summary.probability_max_milli.into(),
                ),
            ];
            log::info!(
                "VAD_SHADOW {}",
                serde_json::json!({
                    "summary": summary, "current_gate": class.as_str(),
                    "gate_skipped": gate_skipped, "agreement": agreement,
                })
            );
            let Some((epoch, trace_id)) = &correlation else {
                return;
            };
            crate::product_analytics::capture_with_trace(
                crate::product_analytics::ProductEvent::Observability {
                    name: "vad_shadow",
                    properties,
                },
                generation,
                Some(*epoch),
                Some(trace_id.clone()),
            );
        });
        let Some(file) = self.file else {
            report(Summary::skipped(self.status));
            if let Some(tail) = tail {
                super::tail_shadow::skip(tail, self.status);
            }
            return;
        };
        let slot = self.slot;
        let failed = report.clone();
        // Spawn failure drops the closure, closing the handle and releasing the slot.
        // No native error strings enter either telemetry or the log.
        if std::thread::Builder::new()
            .name("vad-shadow".into())
            .spawn(move || {
                let _worker = worker;
                let _slot = slot;
                if WORKERS.stopping() {
                    return;
                }
                let mut reader = BufReader::new(file);
                let summary = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    silero_vad::analyze(&mut reader, silero_vad::BUDGET)
                }))
                .unwrap_or_else(|_| Summary::skipped("unavailable"));
                report(summary);
                // Measured after the VAD summary, so its input and runtime are unchanged.
                if let Some(tail) = tail {
                    if !WORKERS.stopping() {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            super::tail_shadow::observe(tail, &mut reader, || WORKERS.stopping())
                        }));
                    }
                }
            })
            .is_err()
        {
            // The rejected spawn already dropped its lease. Re-enter so a
            // concurrent quit cannot tear analytics down during this report.
            if let Some(_worker) = WORKERS.enter() {
                failed(Summary::skipped("unavailable"));
            }
        }
    }
}

#[cfg(test)]
mod consent_tests;

#[cfg(test)]
mod tests {
    use super::*;

    // Only catches a hang. Nothing here is timed: a child process ends by its
    // own handoff, cancel or watchdog signal, never by racing this guard.
    const HANG_GUARD: Duration = Duration::from_secs(60);

    fn wait_for_child(mut child: std::process::Child, what: &str) -> std::process::ExitStatus {
        let deadline = Instant::now() + HANG_GUARD;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{what} hung for {HANG_GUARD:?}");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn quit_drains_inflight_native_work_and_refuses_late_finalizers() {
        let workers = Workers::new();
        let lease = workers.enter().unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                assert!(workers.shutdown(HANG_GUARD));
                done.send(()).unwrap();
            });
            let mut state = workers.state.lock().unwrap();
            while !state.stopping {
                state = workers.changed.wait(state).unwrap();
            }
            assert_eq!(state.active, 1);
            drop(state);
            assert!(workers.enter().is_none());
            assert!(finished.try_recv().is_err());
            drop(lease);
            finished.recv().unwrap();
            assert!(workers.enter().is_none());
        });
    }

    #[test]
    fn quit_deadline_does_not_wait_for_a_stuck_native_lease_or_allow_late_reports() {
        let workers = Workers::new();
        let lease = workers.enter().unwrap();
        // The lease is never released here, so returning at all proves the
        // budget, not the lease, ended the wait; it must not end before it.
        let start = Instant::now();
        let budget = Duration::from_millis(20);
        let mut ticks = [start, start + budget].into_iter();
        assert!(!workers.shutdown_with_clock(budget, || ticks.next().unwrap()));
        assert!(ticks.next().is_none());
        assert!(workers.stopping());
        assert!(workers.enter().is_none());
        assert_eq!(workers.state.lock().unwrap().active, 1);
        drop(lease);
        assert!(workers.shutdown(Duration::ZERO));
        assert!(workers.enter().is_none());
    }

    #[test]
    fn terminal_exit_skips_c_exit_handlers() {
        const CHILD: &str = "VOICETYPR_TEST_VAD_FAST_EXIT";
        if let Ok(mode) = std::env::var(CHILD) {
            extern "C" fn on_exit() {
                // Ordinary CRT exit would run this; a safe terminal exit must not.
                unsafe { libc::_exit(73) };
            }
            // SAFETY: static C callback, installed only in this isolated child.
            assert_eq!(unsafe { libc::atexit(on_exit) }, 0);
            if mode == "direct" {
                exit_without_native_teardown();
            }
            assert!(prepare_watchdog());
            if mode == "cancel" {
                // Queue the cancel before the watchdog can receive its deadline,
                // so the watchdog sees it first however late it is scheduled.
                let (cancel, finished) = std::sync::mpsc::channel();
                cancel.send(ExitSignal::Cancel).unwrap();
                let watchdog = WATCHDOG.get().unwrap().as_ref().unwrap();
                watchdog
                    .send((Instant::now() + Duration::from_millis(20), finished))
                    .unwrap();
                std::thread::sleep(Duration::from_millis(60));
                // SAFETY: normal C exit must run the same CRT's registered handler.
                unsafe { libc::exit(0) };
            }
            let _cancel = arm_watchdog(Instant::now() + Duration::from_millis(20)).unwrap();
            loop {
                std::thread::park(); // simulate a permanently blocked native call
            }
        }
        let home = tempfile::tempdir().unwrap();
        for (mode, expected) in [("direct", 0), ("watchdog", 0), ("cancel", 73)] {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "audio::vad_shadow::tests::terminal_exit_skips_c_exit_handlers",
                ])
                .env(CHILD, mode)
                .env("HOME", home.path())
                .env("USERPROFILE", home.path())
                .spawn()
                .unwrap();
            let status = wait_for_child(child, &format!("terminal exit ({mode})"));
            assert_eq!(status.code(), Some(expected), "{mode}");
        }
    }

    #[test]
    fn restart_and_quit_handoffs_precede_stuck_vad_termination() {
        const CHILD: &str = "VOICETYPR_TEST_VAD_EXIT_CONTINUATION";
        if let Ok(mode) = std::env::var(CHILD) {
            extern "C" fn native_destructor() {
                // A stuck native worker must not reach ordinary C teardown.
                unsafe { libc::_exit(73) };
            }
            assert_eq!(unsafe { libc::atexit(native_destructor) }, 0);
            assert!(prepare_watchdog());
            let lease = WORKERS.enter().unwrap();
            assert!(WORKERS.close_admission());
            // A deadline the test never reaches: a stuck child may end only
            // through its handoff, so a missed handoff hangs instead of passing.
            let mut quit = QuitDrain {
                watchdog: arm_watchdog(Instant::now() + 2 * HANG_GUARD),
            };
            if mode == "normal" {
                drop(lease);
            } else {
                std::mem::forget(lease); // Simulate a permanently stuck VAD.
            }
            // Harness mirrors Tauri: Exit callback, replacement continuation,
            // then C exit. Calling finish must not skip that continuation.
            let exit_callback = || {
                quit.drain();
                if mode == "windows-restart" {
                    launch_before_terminal_exit(quit.watchdog.as_ref().unwrap(), || {
                        std::fs::write("continued", &mode)
                    });
                }
                quit.finish();
            };
            exit_callback();
            std::fs::write("continued", &mode).unwrap();
            if mode == "quit" {
                finish_event_loop(0);
            }
            // Unix Tauri restart uses this production API; Windows stuck
            // restart is launched first above and never enters ExitProcess.
            std::process::exit(0);
        }
        for (mode, code) in [
            #[cfg(unix)]
            ("restart", 0),
            ("windows-restart", 0),
            ("quit", 0),
            ("normal", if cfg!(windows) { 0 } else { 73 }),
        ] {
            let home = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "audio::vad_shadow::tests::restart_and_quit_handoffs_precede_stuck_vad_termination"])
                .env(CHILD, mode)
                .env("HOME", home.path())
                .env("USERPROFILE", home.path())
                .current_dir(home.path())
                .spawn()
                .unwrap();
            let status = wait_for_child(child, &format!("exit continuation ({mode})"));
            assert_eq!(
                std::fs::read_to_string(home.path().join("continued")).unwrap(),
                mode
            );
            assert_eq!(status.code(), Some(code), "{mode}");
        }
    }

    #[test]
    fn a_stuck_exit_still_restores_media_and_relaunches_once() {
        const CHILD: &str = "VOICETYPR_TEST_VAD_FORCED_EXIT";
        fn step(what: &str) {
            use std::io::Write;
            let mut steps = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("steps")
                .unwrap();
            // One write per line: the forced relaunch and restore append side
            // by side, and a split write interleaves on Windows.
            steps.write_all(format!("{what}\n").as_bytes()).unwrap();
        }
        fn steps() -> String {
            std::fs::read_to_string("steps").unwrap_or_default()
        }
        if let Ok(mode) = std::env::var(CHILD) {
            extern "C" fn native_destructor() {
                // A stuck exit must not reach ordinary C teardown.
                unsafe { libc::_exit(73) };
            }
            assert_eq!(unsafe { libc::atexit(native_destructor) }, 0);
            let late_drain = mode == "late-drain-restart";
            set_exit_cleanup(ExitCleanup {
                restore_media: Box::new(move || {
                    step("media");
                    // Still restoring when the late drain lands.
                    while late_drain && !Path::new("drained").exists() {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }),
                relaunch: Box::new(|| {
                    step("relaunch");
                    Ok(())
                }),
            });
            if mode.ends_with("restart") {
                note_exit_request(Some(tauri::RESTART_EXIT_CODE));
            }
            assert!(prepare_watchdog());
            // A VAD lease held into the exit keeps the deadline armed.
            let lease = WORKERS.enter().unwrap();
            assert!(WORKERS.close_admission());
            let mut quit = QuitDrain {
                // Forcing starts 1 s in and must be over by 8 s.
                watchdog: arm_watchdog(Instant::now() + Duration::from_secs(8)),
            };
            step("cache");
            match mode.as_str() {
                "late-drain-restart" => {
                    // The lease ends after the deadline began forcing: the
                    // late drain must neither cancel it nor let Tauri launch
                    // a second replacement.
                    while !steps().contains("media") {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    drop(lease);
                    quit.drain();
                    // The deadline and its exit barrier survive the drain.
                    assert!(quit.watchdog.is_some());
                    step("drain");
                    std::fs::write("drained", "").unwrap();
                    restore_media_once();
                    #[cfg(windows)]
                    quit.relaunch_before_exit(|| {
                        step("relaunch");
                        Ok(())
                    });
                    #[cfg(not(windows))]
                    quit.hand_restart_to_tauri();
                    quit.finish();
                    step("relaunch"); // Tauri would launch here.
                    std::process::exit(0);
                }
                "normal-quit" | "normal-restart" => {
                    // Invariant 5's order, then the stall moves past it.
                    std::mem::forget(lease);
                    quit.drain();
                    step("drain");
                    restore_media_once();
                    if mode == "normal-restart" {
                        #[cfg(windows)]
                        quit.relaunch_before_exit(|| {
                            step("relaunch");
                            Ok(())
                        });
                        #[cfg(not(windows))]
                        quit.hand_restart_to_tauri();
                        // Tauri launches after the callback, then C exit
                        // reaches the barrier, which hands off to the deadline.
                        quit.finish();
                        step("relaunch");
                        std::process::exit(0);
                    }
                }
                _ => std::mem::forget(lease),
            }
            // The cache clear (or Tauri's cleanup) never returns.
            loop {
                std::thread::park();
            }
        }
        for (mode, expected) in [
            ("stuck-quit", "cache\nmedia\n"),
            ("stuck-restart", "cache\nrelaunch\nmedia\n"),
            ("normal-quit", "cache\ndrain\nmedia\n"),
            ("normal-restart", "cache\ndrain\nmedia\nrelaunch\n"),
            ("late-drain-restart", "cache\nrelaunch\nmedia\ndrain\n"),
        ] {
            let home = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "audio::vad_shadow::tests::a_stuck_exit_still_restores_media_and_relaunches_once",
                ])
                .env(CHILD, mode)
                .env("VOICETYPR_TEST_FORCED_EXIT_BUDGET_MS", "7000")
                .env("HOME", home.path())
                .env("USERPROFILE", home.path())
                .current_dir(home.path())
                .spawn()
                .unwrap();
            let status = wait_for_child(child, &format!("forced exit ({mode})"));
            assert_eq!(status.code(), Some(0), "{mode}");
            let mut got: Vec<String> = std::fs::read_to_string(home.path().join("steps"))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            let mut want: Vec<String> = expected.lines().map(str::to_owned).collect();
            if !mode.starts_with("normal") {
                // The forced relaunch and restore run side by side.
                got.sort();
                want.sort();
            }
            assert_eq!(got, want, "{mode}");
        }
    }

    #[test]
    fn recorder_callback_has_no_inference_adapter() {
        for (name, source) in [
            ("recorder", include_str!("recorder.rs")),
            ("recorder_control", include_str!("recorder_control.rs")),
            ("recorder_metrics", include_str!("recorder_metrics.rs")),
            ("recorder_stream", include_str!("recorder_stream.rs")),
            ("recorder_writer", include_str!("recorder_writer.rs")),
        ] {
            let lower = source.to_lowercase();
            for forbidden in [
                "tail_shadow",
                "silero_vad",
                "vad_shadow",
                "eager_final",
                "overlap",
            ] {
                assert!(!lower.contains(forbidden), "{name} references {forbidden}");
            }
        }
    }

    #[test]
    fn raw_file_handle_survives_deletion_without_retaining_a_path_lease() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.wav");
        std::fs::write(&path, b"raw capture").unwrap();
        let mut file = File::open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"raw capture");
        assert!(!path.exists());
    }

    #[test]
    fn slot_is_bounded_and_released_on_drop() {
        static TEST_BUSY: AtomicBool = AtomicBool::new(false);
        let slot = Slot::acquire(&TEST_BUSY).unwrap();
        assert!(Slot::acquire(&TEST_BUSY).is_none());
        drop(slot);
        assert!(Slot::acquire(&TEST_BUSY).is_some());
    }
}

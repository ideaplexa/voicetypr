use super::observation::Slot;
use super::*;
use std::fs::File;
use std::path::Path;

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
    let children: Vec<_> = [("direct", 0), ("watchdog", 0), ("cancel", 73)]
        .into_iter()
        .map(|(mode, expected)| {
            let home = tempfile::tempdir().unwrap();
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
            (mode, expected, home, child)
        })
        .collect();
    for (mode, expected, _home, child) in children {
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
    let children: Vec<_> = [
        #[cfg(unix)]
        ("restart", 0),
        ("windows-restart", 0),
        ("quit", 0),
        ("normal", if cfg!(windows) { 0 } else { 73 }),
    ]
    .into_iter()
    .map(|(mode, code)| {
        let home = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "audio::vad_shadow::tests::restart_and_quit_handoffs_precede_stuck_vad_termination",
            ])
            .env(CHILD, mode)
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .current_dir(home.path())
            .spawn()
            .unwrap();
        (mode, code, home, child)
    })
    .collect();
    for (mode, code, home, child) in children {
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
    let children: Vec<_> = [
        ("stuck-quit", "cache\nmedia\n"),
        ("stuck-restart", "cache\nrelaunch\nmedia\n"),
        ("normal-quit", "cache\ndrain\nmedia\n"),
        ("normal-restart", "cache\ndrain\nmedia\nrelaunch\n"),
        ("late-drain-restart", "cache\nrelaunch\nmedia\ndrain\n"),
    ]
    .into_iter()
    .map(|(mode, expected)| {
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
        (mode, expected, home, child)
    })
    .collect();
    for (mode, expected, home, child) in children {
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
        ("recorder", include_str!("../recorder.rs")),
        ("recorder_control", include_str!("../recorder_control.rs")),
        ("recorder_metrics", include_str!("../recorder_metrics.rs")),
        ("recorder_stream", include_str!("../recorder_stream.rs")),
        ("recorder_writer", include_str!("../recorder_writer.rs")),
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

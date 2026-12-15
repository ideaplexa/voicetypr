//! Legacy app hints cannot block the island or drift to a later foreground app.
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager};
static BUSY: AtomicBool = AtomicBool::new(false);
struct Lease;
impl Drop for Lease {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}
/// The app a starting take belongs to: read at the press, unless focus is
/// away at an older take's field (a return in progress, MOI-1486), when it is
/// read only once focus has been given back to the user.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum AtStart<T> {
    Read(T),
    AfterReturn,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn at_start<T>(read: impl FnOnce() -> T) -> AtStart<T> {
    crate::insertion::return_to_field::unless_returning(read)
        .map_or(AtStart::AfterReturn, AtStart::Read)
}

/// Off the start path. None if a return outlasts the wait: nothing is pinned.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn resolve<T>(start: AtStart<T>, read: impl FnOnce() -> T) -> Option<T> {
    match start {
        AtStart::Read(value) => Some(value),
        AtStart::AfterReturn => crate::insertion::return_to_field::after_returns(read),
    }
}

pub(super) fn spawn(app: &AppHandle, generation: u64) {
    // This local NSWorkspace property is not AX IPC. The expensive hint lookup
    // runs below, after the island has already been scheduled.
    #[cfg(target_os = "macos")]
    let pid = match at_start(frontmost_pid) {
        AtStart::Read(None) => return,
        pid => pid,
    };
    #[cfg(target_os = "windows")]
    let pinned_hwnd = match at_start(foreground_hwnd) {
        AtStart::Read(None) => return,
        hwnd => hwnd,
    };

    if BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let lease = Lease;
    let settler = crate::recording::queue::begin_hint_lookup(generation);
    let input_at_press = app
        .state::<crate::state::AppState>()
        .trigger_engine
        .secure_input_state();
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = lease;
        let _settler = settler;
        if crate::commands::audio::recording_generation_is_stale(generation) {
            return;
        }
        // Off the capture path, but before the slower app lookup.
        let enter_rules = crate::insertion::send::rules_now(&app);
        let note_at_start = crate::insertion::agent_note::at_start(&app);
        #[cfg(target_os = "macos")]
        let hint = resolve(pid, frontmost_pid)
            .flatten()
            .and_then(hint_for_process);
        #[cfg(target_os = "windows")]
        let hint = resolve(pinned_hwnd, foreground_hwnd)
            .flatten()
            .and_then(|hwnd| {
                if foreground_hwnd() != Some(hwnd) {
                    return None;
                }
                let captured = crate::writing::capture_active_app_context()?;
                (foreground_hwnd() == Some(hwnd)).then_some(captured)
            });
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let hint = crate::insertion::return_to_field::after_returns(
            crate::writing::capture_active_app_context,
        )
        .flatten();
        // Any wait for a return is over before the publication lock is taken;
        // Secure Input is checked again under it.
        let Some(hint) = hint else {
            return;
        };
        let state = app.state::<crate::state::AppState>();
        publish(
            &state,
            generation,
            hint,
            || {
                secure_input_since(
                    input_at_press,
                    state.trigger_engine.secure_input_state(),
                    keytrigger::backend::secure_input_enabled(),
                )
            },
            |hint| {
                crate::insertion::send::pin_take(generation, enter_rules);
                crate::insertion::agent_note::pin_take(generation, hint, note_at_start);
            },
        );
    });
}

/// Secure Input is on now, or came on (and maybe off again) since the press:
/// this take's recording was open then, so it keeps no start app, even if
/// its pin was still waiting on a return when Secure Input came and went.
fn secure_input_since(
    at_press: keytrigger::SecureInputState,
    now: keytrigger::SecureInputState,
    on_now: bool,
) -> bool {
    on_now || now != at_press
}

/// Pin the take's start app, unless Secure Input came on after the lookup.
/// The check and the pin share the publication lock with Secure Input's clear
/// (`recording::secure_input::changed`), so a clear never lands between them.
fn publish(
    state: &crate::state::AppState,
    generation: u64,
    hint: crate::writing::ContextHint,
    secure_input_on: impl FnOnce() -> bool,
    pin: impl FnOnce(&crate::writing::ContextHint),
) -> bool {
    state
        .pending_start
        .with_active(state, generation, || {
            if secure_input_on() {
                return false;
            }
            pin(&hint);
            state.set_recording_app_context_for(
                crate::recording::take::TakeId::new(generation),
                hint,
            );
            true
        })
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn foreground_hwnd() -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: GetForegroundWindow only reads the current foreground handle.
    let hwnd = unsafe { GetForegroundWindow().0 as isize };
    (hwnd != 0).then_some(hwnd)
}

#[cfg(target_os = "macos")]
fn frontmost_pid() -> Option<i32> {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    objc2::rc::autoreleasepool(|_| {
        let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
        // SAFETY: public NSWorkspace/NSRunningApplication selectors and their
        // declared Objective-C types. This does not request AX/window contents.
        let app: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*workspace, frontmostApplication] };
        let app = app?;
        let pid: i32 = unsafe { msg_send![&*app, processIdentifier] };
        (pid > 0).then_some(pid)
    })
}

#[cfg(target_os = "macos")]
fn hint_for_process(pid: i32) -> Option<crate::writing::ContextHint> {
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::NSString;
    if keytrigger::backend::secure_input_enabled() {
        return None;
    }
    objc2::rc::autoreleasepool(|_| {
        // SAFETY: public NSRunningApplication class method resolves the pinned
        // process even if it is no longer frontmost. Never fetch a window title.
        let app: Option<Retained<AnyObject>> = unsafe {
            msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid]
        };
        let app = app?;
        let name: Option<Retained<NSString>> = unsafe { msg_send![&*app, localizedName] };
        let url: Option<Retained<AnyObject>> = unsafe { msg_send![&*app, bundleURL] };
        let path: Option<Retained<NSString>> =
            url.and_then(|url| unsafe { msg_send![&*url, path] });
        if keytrigger::backend::secure_input_enabled() {
            return None;
        }
        Some(crate::writing::ContextHint {
            app_name: name.map(|s| s.to_string()),
            process_path: path.map(|s| s.to_string()),
            ..Default::default()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{at_start, publish, resolve, secure_input_since, AtStart};
    use crate::state::AppState;
    use crate::writing::ContextHint;
    use crate::RecordingState;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    fn starting_take() -> (AppState, u64) {
        let state = AppState::new();
        let generation = crate::recording::queue::test_take().generation();
        let _ = state.capture_interrupts.begin(generation);
        state
            .transition_recording_state(RecordingState::Starting)
            .unwrap();
        (state, generation)
    }

    fn slack() -> ContextHint {
        ContextHint {
            app_name: Some("Slack".into()),
            ..ContextHint::default()
        }
    }

    #[test]
    fn secure_input_on_after_the_lookup_leaves_the_take_without_a_start_app() {
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (state, generation) = starting_take();
        let pinned = std::cell::Cell::new(false);
        assert!(!publish(
            &state,
            generation,
            slack(),
            || true,
            |_| pinned.set(true)
        ));
        assert!(!pinned.get());
        assert_eq!(crate::recording::queue::hint(generation), None);

        let (state, generation) = starting_take();
        assert!(publish(
            &state,
            generation,
            slack(),
            || false,
            |_| pinned.set(true)
        ));
        assert!(pinned.get());
        assert_eq!(crate::recording::queue::hint(generation), Some(slack()));
    }

    #[test]
    fn secure_input_s_clear_never_lands_between_the_check_and_the_pin() {
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (state, generation) = starting_take();
        let take = crate::recording::take::TakeId::new(generation);
        let (started_tx, started) = std::sync::mpsc::channel();
        let (done_tx, done) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let published = publish(
                &state,
                generation,
                slack(),
                || {
                    // Secure Input's callback runs right after the check. It
                    // must wait for the pin rather than finish first.
                    scope.spawn(|| {
                        started_tx.send(()).unwrap();
                        crate::recording::secure_input::withdraw_start_app(&state, take);
                        done_tx.send(()).unwrap();
                    });
                    started.recv().unwrap();
                    assert!(done
                        .recv_timeout(std::time::Duration::from_millis(100))
                        .is_err());
                    false
                },
                |_| {},
            );
            assert!(published);
        });
        done.recv().unwrap();
        assert_eq!(crate::recording::queue::hint(generation), None);
        assert!(!crate::insertion::send::has_start_app(generation));
    }

    /// MOI-1486: a start pressed while focus is away at an older take's field
    /// takes the app the user is given back to, never the older take's app.
    #[test]
    fn a_start_during_a_return_never_takes_the_older_takes_app() {
        const USERS_APP: i32 = 1;
        const OLDER_TAKES_APP: i32 = 2;
        // A return held open must not be seen by tests reading the app in front.
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let front = Arc::new(AtomicI32::new(OLDER_TAKES_APP));
        let returning = crate::insertion::return_to_field::return_in_progress();
        let read = {
            let front = front.clone();
            move || front.load(Ordering::SeqCst)
        };
        let start = at_start(read.clone());
        assert!(
            matches!(start, AtStart::AfterReturn),
            "read at the press while the older take's app is in front"
        );
        let pinned = std::thread::spawn(move || resolve(start, read));
        std::thread::sleep(Duration::from_millis(100));
        front.store(USERS_APP, Ordering::SeqCst);
        drop(returning);
        assert_eq!(pinned.join().unwrap(), Some(USERS_APP));
    }
    /// MOI-1487 at limit 5: Secure Input that comes on clears the start app
    /// (and so Enter) of the take whose recording is open, and only that one.
    /// Takes whose recording ended read their app at their own start and keep
    /// it; their paste is refused while Secure Input is on anyway.
    #[test]
    fn secure_input_clears_only_the_take_on_the_mic_at_limit_five() {
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let enter_in_slack = || {
            vec![crate::writing::AppFormattingRule {
                app_name: "Slack".into(),
                preset: crate::ai::prompts::EnhancementPreset::Message,
                enabled: true,
                press_enter: true,
            }]
        };
        let older: Vec<u64> = (0..3)
            .map(|_| {
                let generation = crate::recording::queue::test_take().generation();
                crate::recording::queue::set_hint(generation, slack());
                crate::insertion::send::pin_take(generation, enter_in_slack());
                generation
            })
            .collect();

        // The fourth take's recording is open and pinned: Secure Input clears it.
        let (state, on_the_mic) = starting_take();
        assert!(publish(
            &state,
            on_the_mic,
            slack(),
            || false,
            |_| { crate::insertion::send::pin_take(on_the_mic, enter_in_slack()) }
        ));
        crate::recording::secure_input::withdraw_start_app(
            &state,
            crate::recording::take::TakeId::new(on_the_mic),
        );

        // The fifth take's pin was still waiting on a return while Secure Input
        // came on and went off again: it never pins.
        let (state, waited) = starting_take();
        let off = keytrigger::SecureInputState {
            enabled: false,
            epoch: 4,
        };
        let off_again = keytrigger::SecureInputState {
            enabled: false,
            epoch: 6,
        };
        assert!(secure_input_since(off, off_again, false));
        assert!(!secure_input_since(off, off, false));
        assert!(!publish(
            &state,
            waited,
            slack(),
            || secure_input_since(off, off_again, false),
            |_| crate::insertion::send::pin_take(waited, enter_in_slack())
        ));

        for generation in [on_the_mic, waited] {
            assert_eq!(crate::recording::queue::hint(generation), None);
            assert!(!crate::insertion::send::has_start_app(generation));
            assert_eq!(
                crate::insertion::send::for_take(generation),
                crate::insertion::send::SendRequest::Never
            );
        }
        for generation in older {
            assert_eq!(crate::recording::queue::hint(generation), Some(slack()));
            assert!(crate::insertion::send::has_start_app(generation));
            assert_eq!(
                crate::insertion::send::for_take(generation),
                crate::insertion::send::SendRequest::Enter {
                    app_name: "Slack".into()
                }
            );
        }
    }
}

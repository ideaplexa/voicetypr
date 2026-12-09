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

    if BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let lease = Lease;
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = lease;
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
        #[cfg(not(target_os = "macos"))]
        let hint = crate::insertion::return_to_field::after_returns(
            crate::writing::capture_active_app_context,
        )
        .flatten();
        let state = app.state::<crate::state::AppState>();
        state.pending_start.with_active(&state, generation, || {
            if let Some(hint) = hint {
                crate::insertion::send::pin_take(generation, enter_rules);
                crate::insertion::agent_note::pin_take(generation, &hint, note_at_start);
                state.set_recording_app_context_for(
                    crate::recording::take::TakeId::new(generation),
                    hint,
                );
            }
        });
    });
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
    use super::*;
    use std::sync::atomic::AtomicI32;
    use std::sync::Arc;
    use std::time::Duration;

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
}

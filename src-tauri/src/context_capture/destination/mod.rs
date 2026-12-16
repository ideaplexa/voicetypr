//! Optional enrichment of an already pinned terminal. No native work runs
//! under the publication lock. An overdue OS call retains the sole lease.
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use crate::recording::{queue, take::TakeId};
use crate::writing::PolishDestination;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

static PROBE_BUSY: AtomicBool = AtomicBool::new(false);
struct Lease;
impl Drop for Lease {
    fn drop(&mut self) {
        PROBE_BUSY.store(false, Ordering::Release);
    }
}

pub(super) fn spawn(
    app: AppHandle,
    generation: u64,
    input_at_press: keytrigger::SecureInputState,
    pid: u64,
    title: Option<String>,
) {
    if input_at_press.enabled
        || crate::recording::headless::is(generation)
        || PROBE_BUSY.swap(true, Ordering::AcqRel)
    {
        return;
    }
    let lease = Lease;
    let deadline = Instant::now() + Duration::from_millis(40);
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = lease;
        let state = app.state::<crate::state::AppState>();
        let allowed = || {
            Instant::now() < deadline
                && !super::hint::secure_input_since(
                    input_at_press,
                    state.trigger_engine.secure_input_state(),
                    keytrigger::backend::secure_input_enabled(),
                )
        };
        let Some(cancelled) = super::session::cancellation(generation) else {
            return;
        };
        if cancelled.load(Ordering::Acquire) || !allowed() {
            return;
        }
        #[cfg(target_os = "macos")]
        let result = {
            drop(title);
            macos::probe(pid, deadline, &cancelled)
        };
        #[cfg(target_os = "windows")]
        let result = windows::probe(pid, title, deadline);
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let result = {
            let _ = (pid, title);
            None::<PolishDestination>
        };
        if let Some(destination) = result {
            state.pending_start.with_active(&state, generation, || {
                if allowed() {
                    publish_destination(TakeId::new(generation), destination, deadline, &cancelled);
                }
            });
        }
    });
}

fn publish_destination(
    take: TakeId,
    destination: PolishDestination,
    deadline: Instant,
    cancelled: &AtomicBool,
) {
    // stop() flips this flag under the same queue lock. Never recreate a
    // withdrawn hint or replace any other part of the take's start context.
    queue::with_record(take.generation(), |record| {
        if !cancelled.load(Ordering::Acquire) && Instant::now() < deadline {
            record.set_polish_destination(destination);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_capture::{reset, session, stop};
    use crate::writing::ContextHint;

    #[test]
    fn publication_cannot_revive_a_withdrawn_hint_or_cross_stop_or_deadline() {
        let _lock = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let take = queue::test_take();
        let id = take.generation();
        reset(id);
        let cancelled = session::cancellation(id).unwrap();
        let publish = |deadline| {
            publish_destination(take, PolishDestination::AgentPrompt, deadline, &cancelled)
        };
        let later = Instant::now() + Duration::from_secs(2);
        let terminal = ContextHint {
            app_name: Some("Terminal".into()),
            ..Default::default()
        };
        queue::set_hint(id, terminal.clone());
        publish(Instant::now());
        assert_eq!(queue::hint(id), Some(terminal.clone()));
        publish(later);
        assert_eq!(
            queue::take_hint(id).unwrap().polish_destination,
            Some(PolishDestination::AgentPrompt)
        );
        publish(later);
        assert!(queue::hint(id).is_none());
        queue::set_hint(id, terminal.clone());
        stop(id);
        publish(later);
        assert_eq!(queue::hint(id), Some(terminal));
    }
}

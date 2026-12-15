use crate::commands::recording_runtime::RecordingRuntime;
use crate::recording::{queue::EscapeTarget, take::TakeId};
use crate::{AppState, RecordingState};
use keytrigger::KeyPhase;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// Which route reported an Esc press. On Windows the low-level hook gets
/// nothing while our own window has focus, so the main window reports Esc too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeSource {
    Hook,
    InApp,
}

pub struct EscapePress {
    at: Instant,
    source: EscapeSource,
    unmatched: std::collections::VecDeque<Instant>,
}

/// Both routes seeing one physical press report it within a few ms of each
/// other; a real second press from the other route cannot come this fast.
const DUPLICATE_ESCAPE_WINDOW: Duration = Duration::from_millis(150);

/// One physical press counts once: the first report from the other route
/// inside the window is the same press. Presses from one route always count.
fn claim_escape_at(last: &mut Option<EscapePress>, source: EscapeSource, now: Instant) -> bool {
    let last = last.get_or_insert_with(|| EscapePress {
        at: now,
        source,
        unmatched: Default::default(),
    });
    last.unmatched
        .retain(|at| now.duration_since(*at) < DUPLICATE_ESCAPE_WINDOW);
    if last.source != source && last.unmatched.pop_front().is_some() {
        return false;
    }
    last.at = now;
    last.source = source;
    last.unmatched.push_back(now);
    true
}

/// Handle ESC key press during recording
///
/// Implements a double-tap system:
/// 1. First ESC: Show inline hint "Press ESC again to cancel" for 2 seconds
/// 2. Second ESC within 2 seconds: Cancel recording
/// 3. Timeout after 2 seconds: Reset to single-tap mode
pub async fn handle_escape_key_press<R: RecordingRuntime>(
    app_state: &AppState,
    app_handle: &AppHandle<R>,
    event_state: KeyPhase,
    source: EscapeSource,
) {
    dispatch_escape(app_state, app_handle, event_state, source);
}

pub(crate) fn dispatch_escape<R: RecordingRuntime>(
    app_state: &AppState,
    app_handle: &AppHandle<R>,
    event_state: KeyPhase,
    source: EscapeSource,
) {
    // Only react to ESC key press events (ignore key release)
    if event_state != KeyPhase::Pressed {
        log::debug!(
            "Ignoring ESC event since it is not a key press: {:?}",
            event_state
        );
        return;
    }

    let current = crate::commands::audio::current_take();
    let mut last = app_state
        .last_escape_press
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let within_window = last
        .as_ref()
        .is_some_and(|press| now.duration_since(press.at) < Duration::from_secs(2));
    if !claim_escape_at(&mut last, source, now) {
        log::debug!("ESC press already handled by the other route");
        return;
    }

    let armed = app_state.esc_armed_take.load(Ordering::SeqCst);
    let was_armed = within_window && app_state.esc_pressed_once.load(Ordering::SeqCst);
    let phase = app_state.get_current_state();
    let take = match crate::recording::queue::escape_target(app_state) {
        EscapeTarget::Queued(generation) => TakeId::new(generation),
        EscapeTarget::Current => current,
        EscapeTarget::Nothing => return,
    };
    let confirmed = was_armed && armed == take.generation();
    if crate::commands::audio::recording_generation_is_stale(current.generation()) {
        drop(last);
        if confirmed && take.generation() <= current.generation() {
            crate::recording::queue::cancel(app_handle, take.generation());
        }
        return;
    }
    app_state
        .esc_armed_take
        .store(take.generation(), Ordering::SeqCst);
    app_state
        .esc_pressed_once
        .store(!confirmed, Ordering::SeqCst);
    if let Ok(mut timeout) = app_state.esc_timeout_handle.lock() {
        if let Some(old) = timeout.take() {
            old.abort();
        }
        if !confirmed {
            let app = app_handle.clone();
            *timeout = Some(tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if let Some(state) = app.try_state::<AppState>() {
                    if state.esc_armed_take.load(Ordering::SeqCst) == take.generation() {
                        state.esc_pressed_once.store(false, Ordering::SeqCst);
                    }
                }
            }));
        }
    }
    drop(last);
    if confirmed {
        if crate::commands::audio::recording_generation_is_stale(take.generation()) {
            crate::recording::queue::cancel(app_handle, take.generation());
            return;
        }
        if !crate::recording::queue::latch_cancel(app_state, take.generation()) {
            return;
        }
        let app = app_handle.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = take.cancel(app).await {
                log::error!("Failed to cancel recording: {}", e);
            }
        });
        return;
    }

    // Show inline hint for ESC warning (2 seconds)
    crate::observability::emit(
        "island_state",
        vec![("state", "escape_hint".into())],
        Some(current.generation()),
    );
    let phase = escape_phase(phase);
    let _ = app_handle.emit_to(
        "pill",
        "escape-hint",
        serde_json::json!({
            "generation": current.generation(), "phase": phase
        }),
    );
}

fn escape_phase(state: RecordingState) -> &'static str {
    if state == RecordingState::Transcribing {
        "transcribing"
    } else {
        "recording"
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_confirmation_cancels_only_the_armed_take() {
        const CHILD: &str = "VOICETYPR_ESCAPE_DISPATCH_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "recording::escape_handler::tests::delayed_confirmation_cancels_only_the_armed_take",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        use crate::audio::recorder::AudioRecorder;
        use crate::commands::audio::RecorderState;
        use crate::recording::{queue, secure_input::StartPermit, start_source::StartSource};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tauri::async_runtime::set(runtime.handle().clone());
        let root = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = root.path().to_str().unwrap().into();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .manage(AppState::new().with_take_limit(2))
            .manage(RecorderState(std::sync::Mutex::new(AudioRecorder::new())))
            .build(context)
            .unwrap();
        let state = app.state::<AppState>();
        let handle = app.handle();
        let start = || {
            state
                .pending_start
                .claim(&state, StartSource::Hotkey, StartPermit::capture(handle))
                .unwrap()
                .publish(handle)
                .unwrap()
                .unwrap()
                .0
        };
        runtime.block_on(async {
            let first = start();
            let token = state.cancellation_for(first);
            for source in [EscapeSource::Hook, EscapeSource::InApp] {
                handle_escape_key_press(&state, handle, KeyPhase::Pressed, source).await;
            }
            assert!(state.esc_pressed_once.load(Ordering::SeqCst));
            handle_escape_key_press(&state, handle, KeyPhase::Pressed, EscapeSource::Hook).await;
            assert!(!state.esc_pressed_once.load(Ordering::SeqCst));
            assert!(token.is_cancelled());
            state
                .transition_recording_state(RecordingState::Recording)
                .unwrap();
            state
                .transition_recording_state(RecordingState::Stopping)
                .unwrap();
            let _ticket = queue::stopped(handle, first).unwrap();
            state
                .transition_recording_state(RecordingState::Transcribing)
                .unwrap();
            let next = start();
            tokio::time::timeout(Duration::from_secs(2), async {
                while queue::is_alive(first) {
                    assert!(!state.is_take_cancelled(next));
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(state.capture_interrupts.is_active(next));
            assert_eq!(state.get_current_state(), RecordingState::Starting);

            state
                .transition_recording_state(RecordingState::Recording)
                .unwrap();
            state
                .transition_recording_state(RecordingState::Stopping)
                .unwrap();
            let _queued = queue::stopped(handle, next).unwrap();
            state
                .transition_recording_state(RecordingState::Transcribing)
                .unwrap();
            start();
            crate::commands::audio::cancel_recording(handle.clone())
                .await
                .unwrap();
            queue::set_phase(handle, next, queue::Phase::Delivering);
            for _ in 0..2 {
                handle_escape_key_press(&state, handle, KeyPhase::Pressed, EscapeSource::Hook)
                    .await;
            }
            assert!(state.is_take_cancelled(next));
            assert!(!queue::commit_written(next));
        });
    }

    #[test]
    fn both_late_route_copies_of_a_double_press_are_duplicates() {
        let mut last = None;
        let now = Instant::now();
        for _ in 0..2 {
            assert!(claim_escape_at(&mut last, EscapeSource::Hook, now));
        }
        for _ in 0..2 {
            assert!(!claim_escape_at(&mut last, EscapeSource::InApp, now));
        }
        assert!(claim_escape_at(&mut last, EscapeSource::InApp, now));
    }

    #[test]
    fn one_press_seen_by_both_routes_counts_once() {
        let mut last = None;
        let t0 = Instant::now();
        assert!(claim_escape_at(&mut last, EscapeSource::InApp, t0));
        assert!(!claim_escape_at(
            &mut last,
            EscapeSource::Hook,
            t0 + Duration::from_millis(20)
        ));
        assert!(claim_escape_at(
            &mut last,
            EscapeSource::Hook,
            t0 + Duration::from_millis(400)
        ));
    }

    #[test]
    fn a_second_press_right_after_a_paired_one_still_counts() {
        for (a, b) in [
            (EscapeSource::Hook, EscapeSource::InApp),
            (EscapeSource::InApp, EscapeSource::Hook),
        ] {
            let mut last = None;
            let t0 = Instant::now();
            assert!(claim_escape_at(&mut last, a, t0));
            assert!(!claim_escape_at(
                &mut last,
                b,
                t0 + Duration::from_millis(20)
            ));
            assert!(claim_escape_at(
                &mut last,
                b,
                t0 + Duration::from_millis(80)
            ));
        }
    }

    #[test]
    fn a_fast_double_press_from_one_route_counts_twice() {
        let mut last = None;
        let t0 = Instant::now();
        assert!(claim_escape_at(&mut last, EscapeSource::InApp, t0));
        assert!(claim_escape_at(
            &mut last,
            EscapeSource::InApp,
            t0 + Duration::from_millis(60)
        ));
        assert!(claim_escape_at(
            &mut last,
            EscapeSource::Hook,
            t0 + Duration::from_millis(500)
        ));
        assert!(claim_escape_at(
            &mut last,
            EscapeSource::Hook,
            t0 + Duration::from_millis(560)
        ));
    }

    #[test]
    fn first_escape_names_the_transcribing_phase_including_polish() {
        assert_eq!(escape_phase(RecordingState::Transcribing), "transcribing");
        assert_eq!(escape_phase(RecordingState::Recording), "recording");
    }
}

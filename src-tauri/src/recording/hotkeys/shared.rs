use crate::commands::audio::{queue_stop_during_start, RecorderState};
use crate::recording::pending_start::{ResolvedStop, StopTarget};
use crate::{get_recording_state, update_recording_state, AppState, RecordingState};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::Manager;

/// A start pressed while earlier takes finish: admitted into the dictation
/// queue (after the mic frees when it is still stopping), or refused with the
/// reason. Returns whether the start must wait for the mic.
pub(super) fn start_while_finishing(
    app: &tauri::AppHandle,
    app_state: &AppState,
    generation: u64,
) -> Option<bool> {
    use crate::outcome::{Ignored, Outcome, Scope};
    use crate::recording::queue::Press;
    // The user's own press: never captured by a headless take that is current.
    let scope = if crate::recording::headless::is(generation) {
        Scope::Session
    } else {
        Scope::take(generation)
    };
    match crate::recording::queue::press_while_finishing(app_state) {
        Press::Start => Some(false),
        Press::StartWhenMicFree => Some(true),
        Press::Full(unfinished) => {
            let refused = crate::recording::queue::refusal(app_state.take_limit, unfinished);
            crate::outcome::present(app, scope, Outcome::Ignored(refused));
            None
        }
        Press::StillFinishing => {
            crate::outcome::present(app, scope, Outcome::Ignored(Ignored::StillFinishing));
            None
        }
    }
}

/// A press while the mic stops is deferred until its stream drops, never lost.
pub(super) async fn mic_freed(app: &tauri::AppHandle) -> bool {
    if crate::recording::queue::wait_until_mic_free(app).await {
        return true;
    }
    crate::outcome::present_now(
        app,
        crate::outcome::Outcome::Ignored(crate::outcome::Ignored::StillFinishing),
    );
    false
}

/// A start that failed before it began a take leaves an older take's
/// transcribing state alone. The start already told the user why.
pub(super) fn start_failed(app: &tauri::AppHandle, error: crate::outcome::Told) {
    if get_recording_state(app) != RecordingState::Transcribing {
        update_recording_state(app, RecordingState::Error, Some(error.into()));
    }
}

fn is_send(source: Option<crate::recording::start_source::StartSource>) -> bool {
    source == Some(crate::recording::start_source::StartSource::SendHotkey)
}

/// The send shortcut queued the stop of this starting take: start completion
/// stops exactly this generation, so it becomes a send take.
pub(super) fn note_queued_stop(
    source: Option<crate::recording::start_source::StartSource>,
    generation: u64,
) {
    if is_send(source) {
        crate::insertion::send::mark_send_take(generation);
    }
}

const TOGGLE_WINDOW: std::time::Duration = std::time::Duration::from_millis(300);

/// Why a repeat inside the toggle window with nothing to stop changed nothing:
/// the last take is still finishing, or the press was simply too fast.
pub(crate) fn window_repeat_ignored(state: RecordingState) -> crate::outcome::Ignored {
    if still_finishing(state) {
        crate::outcome::Ignored::StillFinishing
    } else {
        crate::outcome::Ignored::Throttled
    }
}

/// The last take is stopped but not done: a press now can neither stop nor start.
pub(super) fn still_finishing(state: RecordingState) -> bool {
    matches!(
        state,
        RecordingState::Stopping | RecordingState::Transcribing
    )
}

/// A stop pressed inside the toggle window is honoured when the window ends,
/// against the take it was pressed for and never a newer one.
pub(crate) fn defer_window_stop(
    app: &tauri::AppHandle,
    app_state: &AppState,
    source: Option<crate::recording::start_source::StartSource>,
) -> bool {
    let Some(target) = app_state.pending_start.stop_target(app_state) else {
        return false;
    };
    let window_left = app_state
        .last_toggle_press
        .lock()
        .ok()
        .and_then(|last| *last)
        .map_or(std::time::Duration::ZERO, |(at, _)| {
            TOGGLE_WINDOW.saturating_sub(at.elapsed())
        });
    log::info!("Toggle: stop pressed inside the toggle window; stopping when it ends");
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(window_left).await;
        stop_window_take(&app, &target, source);
    });
    true
}

fn stop_window_take(
    app: &tauri::AppHandle,
    target: &StopTarget,
    source: Option<crate::recording::start_source::StartSource>,
) {
    let app_state = app.state::<AppState>();
    let target = match app_state.pending_start.resolve_stop(target) {
        ResolvedStop::Take(generation) => generation,
        ResolvedStop::Cancelled => {
            log::info!("Toggle: Cancelled a start that was still validating");
            return;
        }
        ResolvedStop::Gone => return,
    };
    let (generation, state) = app_state.pending_start.current_take(&app_state);
    if generation != target {
        return;
    }
    if !request_hotkey_stop(&app_state, state, generation) {
        if state == RecordingState::Starting {
            note_queued_stop(source, generation);
        }
        return;
    }
    spawn_hotkey_stop(app, generation, source);
}

pub(super) fn still_recording(app_state: &AppState, generation: u64) -> bool {
    app_state.pending_start.current_take(app_state) == (generation, RecordingState::Recording)
}

pub(super) fn spawn_hotkey_stop(
    app: &tauri::AppHandle,
    generation: u64,
    source: Option<crate::recording::start_source::StartSource>,
) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if !still_recording(&app.state::<AppState>(), generation) {
            return;
        }
        let recorder_state = app.state::<RecorderState>();
        let stopped = if is_send(source) {
            crate::commands::audio::stop_recording_to_send(
                app.clone(),
                recorder_state,
                Some(generation),
            )
            .await
        } else {
            crate::commands::audio::stop_recording_with_mode(
                app.clone(),
                recorder_state,
                crate::audio::recorder::STOP_POST_ROLL,
                Some(generation),
            )
            .await
        };
        if let Err(e) = stopped {
            log::error!("Hotkey: Error stopping recording: {}", e);
        }
    });
}

/// Which route heard a press: the native hook, or the main window's in-app fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PressRoute {
    Hook,
    InWindow,
}

/// The press that last claimed the toggle window, and the route that heard it.
pub(crate) type LastTogglePress = Option<(std::time::Instant, PressRoute)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PressClaim {
    /// This press toggles.
    Won,
    /// The same route pressed again inside the window: a real second press, throttled.
    Repeat,
    /// The other route already took this press: the same press, dropped silently.
    OtherRoute,
}

/// One press, one toggle: the native hotkey and the main window's in-app
/// fallback claim the same window, so a press both of them see toggles once.
pub(crate) fn claim_toggle_window(app_state: &AppState, route: PressRoute) -> PressClaim {
    match app_state.last_toggle_press.lock() {
        Ok(mut last_press) => claim_toggle_at(&mut last_press, std::time::Instant::now(), route),
        Err(e) => {
            log::error!("Failed to lock last_toggle_press: {}", e);
            PressClaim::Won
        }
    }
}

pub(super) fn claim_toggle_at(
    last_press: &mut LastTogglePress,
    now: std::time::Instant,
    route: PressRoute,
) -> PressClaim {
    if let Some((last, last_route)) = *last_press {
        if now.duration_since(last) < TOGGLE_WINDOW {
            return if last_route == route {
                PressClaim::Repeat
            } else {
                PressClaim::OtherRoute
            };
        }
    }
    *last_press = Some((now, route));
    PressClaim::Won
}

pub(super) fn claim_toggle_press(toggle_key_held: &AtomicBool) -> bool {
    !toggle_key_held.swap(true, Ordering::SeqCst)
}

pub(super) fn request_hotkey_stop(
    app_state: &AppState,
    state: RecordingState,
    generation: u64,
) -> bool {
    app_state.note_stop_intent(generation, state);
    if state == RecordingState::Starting {
        crate::context_capture::stop(generation);
    }
    hotkey_stop_needs_dispatch(state, &app_state.pending_stop_requested, generation, || {
        app_state.get_current_state()
    })
}

pub(super) fn hotkey_stop_needs_dispatch(
    state: RecordingState,
    requested: &std::sync::Mutex<Option<(u64, std::time::Instant)>>,
    generation: u64,
    read_state: impl FnOnce() -> RecordingState,
) -> bool {
    matches!(state, RecordingState::Starting | RecordingState::Recording)
        && !queue_stop_during_start(
            state,
            requested,
            generation,
            std::time::Instant::now(),
            read_state,
        )
}

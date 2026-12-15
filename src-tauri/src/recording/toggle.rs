//! The one toggle route for tray, Pointer and in-app hotkey toggles. Explicit
//! `start_recording` stays idempotent; only a toggle may cancel a pending start.
use super::start_source::StartSource;
use crate::commands::recording_runtime::RecordingRuntime;
use crate::{AppState, RecordingState};
use tauri::{AppHandle, Manager};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToggleRoute {
    CancelledPendingStart,
    Start,
    Stop,
    Finishing,
    NoChange,
}

fn start_result(started: bool) -> ToggleRoute {
    if started {
        ToggleRoute::Start
    } else {
        ToggleRoute::NoChange
    }
}

/// Cancel a pending start before reading the state. A start still validating
/// (for example waiting for the license) is Idle, and a second start would only
/// be rejected by the pending claim, leaving the first one to open the mic.
pub(crate) fn route(state: &AppState) -> ToggleRoute {
    route_with_take(state).0
}

fn route_with_take(state: &AppState) -> (ToggleRoute, u64) {
    // Commit and cancellation are serialized; a request that already
    // published Starting is no longer pending and takes the ordinary stop.
    let cancelled = state.pending_start.deferred().cancel() || state.pending_start.cancel();
    let (generation, phase) = state.pending_start.current_take(state);
    let route = match phase {
        _ if cancelled => ToggleRoute::CancelledPendingStart,
        RecordingState::Idle | RecordingState::Error => ToggleRoute::Start,
        RecordingState::Starting | RecordingState::Recording => ToggleRoute::Stop,
        // A take that is finishing leaves room for the next one while the
        // dictation queue has some.
        RecordingState::Stopping | RecordingState::Transcribing => {
            match super::queue::press_while_finishing(state) {
                super::queue::Press::Start | super::queue::Press::StartWhenMicFree => {
                    ToggleRoute::Start
                }
                super::queue::Press::Full(_) | super::queue::Press::StillFinishing => {
                    ToggleRoute::Finishing
                }
            }
        }
    };
    (route, generation)
}

fn stop_phase(state: &AppState, generation: u64) -> Option<RecordingState> {
    let (current, phase) = state.pending_start.current_take(state);
    (current == generation && matches!(phase, RecordingState::Starting | RecordingState::Recording))
        .then_some(phase)
}

pub(crate) async fn toggle_recording<R: RecordingRuntime>(
    app: AppHandle<R>,
    source: StartSource,
) -> Result<ToggleRoute, String> {
    let destination = crate::commands::audio::route::TakeRoute::capture(&app);
    toggle_with_route(app, source, destination).await
}

pub(crate) async fn toggle_with_route<R: RecordingRuntime>(
    app: AppHandle<R>,
    source: StartSource,
    destination: crate::commands::audio::route::TakeRoute,
) -> Result<ToggleRoute, String> {
    let (route, generation) = route_with_take(&app.state::<AppState>());
    match route {
        ToggleRoute::Start => {
            // The mic is still stopping: the start waits, and the next press takes it back.
            let mut handover = None;
            if app.state::<AppState>().get_current_state() == RecordingState::Stopping {
                let id = super::deferred_start::defer(&app);
                let freed = super::queue::wait_until_mic_free(&app);
                match super::deferred_start::wait_for_mic(&app, id, freed).await {
                    None => return Ok(ToggleRoute::CancelledPendingStart),
                    Some((_, false)) => {
                        crate::outcome::present_now(
                            &app,
                            crate::outcome::Outcome::Ignored(
                                crate::outcome::Ignored::StillFinishing,
                            ),
                        );
                        return Ok(ToggleRoute::Finishing);
                    }
                    Some((waited, true)) => handover = Some(waited),
                }
            }
            let start = crate::commands::audio::start_recording_with_permit(
                app.clone(),
                app.state::<crate::commands::audio::RecorderState>(),
                Some(source),
                (super::secure_input::StartPermit::capture(&app), destination),
            );
            let started = super::deferred_start::start(handover.as_ref(), start).await?;
            return Ok(start_result(started));
        }
        ToggleRoute::Stop => {
            let app = R::native(&app).ok_or("Native capture unavailable")?;
            let recorder = app.state::<crate::commands::audio::RecorderState>();
            let Some(phase) = stop_phase(&app.state::<AppState>(), generation) else {
                return Ok(ToggleRoute::NoChange);
            };
            crate::commands::audio::stop_take(
                app.clone(),
                recorder,
                crate::audio::recorder::STOP_POST_ROLL,
                std::time::Instant::now(),
                None,
                phase,
                generation,
                false,
            )
            .await?;
        }
        ToggleRoute::Finishing => {
            let state = app.state::<AppState>();
            let ignored = match super::queue::press_while_finishing(&state) {
                super::queue::Press::Full(unfinished) => {
                    super::queue::refusal(state.take_limit, unfinished)
                }
                _ => crate::outcome::Ignored::StillFinishing,
            };
            crate::outcome::present_now(&app, crate::outcome::Outcome::Ignored(ignored));
        }
        ToggleRoute::CancelledPendingStart | ToggleRoute::NoChange => {}
    }
    Ok(route)
}

#[cfg(test)]
mod tests;

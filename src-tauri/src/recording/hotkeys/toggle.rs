use super::shared::{
    claim_toggle_press, claim_toggle_window, defer_window_stop, mic_freed, note_queued_stop,
    request_hotkey_stop, spawn_hotkey_stop, start_failed, start_while_finishing,
    window_repeat_ignored, PressClaim, PressRoute,
};
use crate::commands::audio::{start_recording_with_permit, RecorderState};
use crate::{AppState, RecordingState};
use keytrigger::KeyPhase;
use std::sync::atomic::Ordering;
use tauri::Manager;

/// Handle toggle mode recording (click to start/stop)
pub(super) fn handle_toggle_mode(
    app: &tauri::AppHandle,
    app_state: &AppState,
    event_state: KeyPhase,
) {
    handle_toggle_mode_from(app, app_state, event_state, None);
}

/// Toggle mode for a press from `source`; `None` is the recording hotkey.
pub(super) fn handle_toggle_mode_from(
    app: &tauri::AppHandle,
    app_state: &AppState,
    event_state: KeyPhase,
    source: Option<crate::recording::start_source::StartSource>,
) {
    match event_state {
        KeyPhase::Released | KeyPhase::Cancelled => {
            app_state.toggle_key_held.store(false, Ordering::SeqCst);
            return;
        }
        KeyPhase::Pressed => {}
    }

    if !claim_toggle_press(&app_state.toggle_key_held) {
        log::info!("Toggle: Ignoring duplicate key press while hotkey is held");
        return;
    }
    handle_toggle_press(app, app_state, source);
}

pub(super) fn handle_toggle_press(
    app: &tauri::AppHandle,
    app_state: &AppState,
    source: Option<crate::recording::start_source::StartSource>,
) {
    // Claim the press before the First try sees it, so a press the in-window
    // route already took never reaches the try a second time.
    let claim = claim_toggle_window(app_state, PressRoute::Hook);
    if super::onboarding_try::step_in_front(app) {
        if claim == PressClaim::Won {
            super::onboarding_try::claim_hotkey(app, KeyPhase::Pressed);
        }
        return;
    }

    if takes_back_waiting_start(app_state, claim) {
        log::info!("Toggle: Cancelled a start that was waiting for the mic");
        return;
    }
    if claim == PressClaim::OtherRoute {
        log::debug!("Toggle: press already handled in the window");
        return;
    }
    if claim == PressClaim::Repeat {
        if defer_window_stop(app, app_state, source) {
            return;
        }
        log::info!("Toggle: Ignoring a repeat press inside the toggle window");
        crate::outcome::present_now(
            app,
            crate::outcome::Outcome::Ignored(window_repeat_ignored(app_state.get_current_state())),
        );
        return;
    }

    if app_state.pending_start.cancel() {
        log::info!("Toggle: Cancelled a start that was still validating");
        return;
    }
    // Commit and cancellation are serialized; a just-committed request is now
    // Starting and must receive the normal queued stop, not another start.
    let (generation, current_state) = app_state.pending_start.current_take(app_state);
    match current_state {
        RecordingState::Idle | RecordingState::Error => spawn_toggle_start(app, source, false),
        RecordingState::Starting | RecordingState::Recording
            if request_hotkey_stop(app_state, current_state, generation) =>
        {
            log::info!("Toggle: Stopping recording via hotkey");
            spawn_hotkey_stop(app, generation, source);
        }
        RecordingState::Starting => {
            log::info!("Toggle: stop requested while starting; will stop after start completes");
            note_queued_stop(source, generation);
        }
        RecordingState::Stopping | RecordingState::Transcribing => {
            if let Some(after_mic) = start_while_finishing(app, app_state, generation) {
                spawn_toggle_start(app, source, after_mic);
            }
        }
        _ => log::debug!("Toggle: Ignoring hotkey in state {:?}", current_state),
    }
}

pub(super) fn spawn_toggle_start(
    app: &tauri::AppHandle,
    source: Option<crate::recording::start_source::StartSource>,
    after_mic: bool,
) {
    crate::perf::hotkey_pressed();
    log::info!("Toggle: Starting recording via hotkey");
    let app_handle = app.clone();
    let permit = super::secure_input::StartPermit::capture(app);
    let route = crate::commands::audio::route::TakeRoute::capture(app);
    let deferred = match source {
        Some(super::start_source::StartSource::HybridHotkey(id)) => id,
        _ => super::deferred_start::defer(app),
    };
    tauri::async_runtime::spawn(async move {
        let forget = || {
            if let Some(super::start_source::StartSource::HybridHotkey(id)) = source {
                super::hybrid::forget(&app_handle.state::<AppState>(), id);
            }
        };
        let freed = async { !after_mic || mic_freed(&app_handle).await };
        let Some((handover, true)) =
            super::deferred_start::wait_for_mic(&app_handle, deferred, freed).await
        else {
            forget();
            return;
        };
        if !permit.is_current(&app_handle) {
            forget();
            return;
        }
        let recorder_state = app_handle.state::<RecorderState>();
        let start = start_recording_with_permit(
            app_handle.clone(),
            recorder_state,
            source,
            (permit, route),
        );
        match super::deferred_start::start(Some(&handover), start).await {
            Ok(true) => log::info!("Toggle: Recording started successfully"),
            Ok(false) => forget(),
            Err(e) => {
                forget();
                log::error!("Toggle: Error starting recording: {}", e);
                start_failed(&app_handle, e);
            }
        }
    });
}

/// Any real press, a repeat inside the toggle window included, first takes
/// back a start still waiting for the mic; the other route's copy never does.
pub(super) fn takes_back_waiting_start(app_state: &AppState, claim: PressClaim) -> bool {
    claim != PressClaim::OtherRoute && app_state.pending_start.deferred().cancel()
}

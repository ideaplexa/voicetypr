use super::shared::{
    claim_toggle_window, mic_freed, request_hotkey_stop, spawn_hotkey_stop, start_failed,
    start_while_finishing, still_finishing, PressClaim, PressRoute,
};
use super::toggle::handle_toggle_press;
use crate::commands::audio::{start_recording_with_permit, RecorderState};
use crate::commands::shortcuts::{
    hold_shortcut_transition, CustomHoldTransition, ShortcutAction, ShortcutTrigger,
};
use crate::{get_recording_state, AppState, RecordingState};
use keytrigger::KeyPhase;
use std::sync::atomic::Ordering;
use tauri::Manager;

/// The hold transition of `source_id`'s key event, with the hold epoch it was
/// admitted at. A press is admitted only while its binding is still installed,
/// checked under the hold lock: a binding retired since the event was looked up
/// can't take a hold nothing will release.
pub(super) fn hold_transition(
    app_state: &AppState,
    source_id: &str,
    event_state: KeyPhase,
) -> (CustomHoldTransition, u64) {
    let mut holds = app_state
        .active_custom_hold_bindings
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if event_state == KeyPhase::Pressed && !hold_binding_installed(app_state, source_id) {
        log::info!("PTT: press ignored, its binding was retired");
        return (CustomHoldTransition::Noop, 0);
    }
    (
        hold_shortcut_transition(&mut holds, source_id, event_state),
        app_state.hold_epoch.load(Ordering::SeqCst),
    )
}

fn hold_binding_installed(app_state: &AppState, id: &str) -> bool {
    app_state
        .engine_bindings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|binding| {
            binding.engine_id == id
                && binding.action == ShortcutAction::HoldToRecord
                && binding.trigger == ShortcutTrigger::Hold
        })
}

pub(super) fn handle_hold_to_record_source(
    app: &tauri::AppHandle,
    app_state: &AppState,
    source_id: &str,
    event_state: KeyPhase,
) {
    let (transition, epoch) = hold_transition(app_state, source_id, event_state);

    match transition {
        CustomHoldTransition::Start => {
            let current_state = get_recording_state(app);
            handle_ptt_mode(
                app,
                app_state,
                current_state,
                KeyPhase::Pressed,
                Some(epoch),
            );
        }
        CustomHoldTransition::Stop => {
            let current_state = get_recording_state(app);
            handle_ptt_mode(app, app_state, current_state, KeyPhase::Released, None);
        }
        CustomHoldTransition::Noop => {}
    }
}

/// A hold ended without the user's key-up: its binding changed or went away,
/// or key-ups were lost (the key source died, the tap was re-enabled, the
/// engine stopped). That is not a user stop (invariant 2).
///
/// `retire` changes the held bindings under the hold lock and says whether
/// that ended the hold. If so, the hold's latch and the take it started are
/// captured under that same lock, so a hold that joins afterwards is never
/// touched. Then a start still validating is abandoned, and the captured take,
/// and only that take, is interrupted: a start in flight aborts at its own
/// guard and the capture keeps no post-roll. Returns that take if it is
/// recording, for the caller to stop off any lock with
/// [`stop_take_without_post_roll`].
pub(crate) fn end_hold_without_key_up(
    app_state: &AppState,
    retire: impl FnOnce(&mut std::collections::HashSet<String>) -> bool,
) -> Option<u64> {
    let ended = {
        let mut holds = app_state
            .active_custom_hold_bindings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !retire(&mut holds) {
            return None;
        }
        end_hold_locked(app_state)
    };
    finish_ended_hold(app_state, ended)
}

/// A hold ended without its key-up, as captured under the hold lock.
#[derive(Debug, PartialEq)]
pub(super) struct EndedHold {
    pub(super) held: bool,
    pub(super) take: Option<u64>,
}

/// Called with the hold lock held: ends the current hold session.
pub(super) fn end_hold_locked(app_state: &AppState) -> EndedHold {
    app_state.hold_epoch.fetch_add(1, Ordering::SeqCst);
    let held = app_state.ptt_key_held.swap(false, Ordering::SeqCst);
    let take = if held {
        app_state
            .hold_take
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    } else {
        None
    };
    EndedHold { held, take }
}

pub(super) fn finish_ended_hold(app_state: &AppState, ended: EndedHold) -> Option<u64> {
    if !ended.held || app_state.pending_start.cancel_released_hold(app_state) {
        return None;
    }
    let owned = ended.take?;
    if !app_state.capture_interrupts.interrupt(owned) {
        return None;
    }
    (app_state.get_current_state() == RecordingState::Recording).then_some(owned)
}

/// [`end_hold_without_key_up`] for one hold binding that is no longer
/// installed as it was; other bindings still held keep the take.
pub(crate) fn release_hold_binding_without_key_up(app_state: &AppState, id: &str) -> Option<u64> {
    end_hold_without_key_up(app_state, |holds| holds.remove(id) && holds.is_empty())
}

/// [`end_hold_without_key_up`] for every held key at once.
pub(crate) fn release_all_holds_without_key_up(app_state: &AppState) -> Option<u64> {
    app_state.toggle_key_held.store(false, Ordering::SeqCst);
    app_state
        .active_custom_pressed_bindings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    end_hold_without_key_up(app_state, |holds| {
        holds.clear();
        true
    })
}

/// The engine is about to release every active trigger because key-ups may
/// have been lost: end what was held first, so those releases find nothing
/// held. With the First try in front and no hold of the recorder's, the try
/// takes its release from them, as before.
pub(crate) fn key_ups_lost(app: &tauri::AppHandle) {
    let app_state = app.state::<AppState>();
    if let Some(take) = super::retire_hybrid(&app_state, None) {
        stop_take_without_post_roll(app, take);
    }
    if first_try_owns_hold(&app_state, super::onboarding_try::step_in_front(app)) {
        return;
    }
    if let Some(take) = release_all_holds_without_key_up(&app_state) {
        stop_take_without_post_roll(app, take);
    }
}

/// A hold is the First try's only while the try is in front and the recorder
/// holds nothing: a hold the recorder took still ends as the recorder's.
pub(crate) fn first_try_owns_hold(app_state: &AppState, try_in_front: bool) -> bool {
    try_in_front && !app_state.ptt_key_held.load(Ordering::SeqCst)
}

/// Marks the hold of a press admitted at `epoch` as held. Refused, and left
/// unheld, when holds ended without their key-up since the admission: the
/// press's binding was retired before it could start anything.
pub(super) fn hold_press_admitted(app_state: &AppState, epoch: Option<u64>) -> bool {
    app_state.ptt_key_held.store(true, Ordering::SeqCst);
    if epoch.is_some_and(|epoch| app_state.hold_epoch.load(Ordering::SeqCst) != epoch) {
        app_state.ptt_key_held.store(false, Ordering::SeqCst);
        return false;
    }
    true
}

/// Stop take `generation` with no post-roll. Yields if a newer take is current.
pub(crate) fn stop_take_without_post_roll(app: &tauri::AppHandle, generation: u64) {
    let state = app.state::<AppState>();
    if state.get_current_state() == RecordingState::Recording {
        state.note_stop_intent(generation, RecordingState::Recording);
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let recorder_state = app.state::<RecorderState>();
        if crate::commands::audio::stop_recording_with_mode(
            app.clone(),
            recorder_state,
            std::time::Duration::ZERO,
            Some(generation),
        )
        .await
        .is_err()
        {
            log::warn!("Hold ended without its key-up: could not stop its take");
        }
    });
}

/// Where a push-to-talk key event goes while setup's First try may be in front.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PttRoute {
    FirstTry,
    Dropped,
    Recorder,
}

/// A release follows its press: a hold the recorder took is stopped by the
/// recorder even when the First try came in front during the hold. Otherwise,
/// while the First try is in front, it takes the press that wins the toggle
/// window and every release.
pub(super) fn ptt_route(
    app_state: &AppState,
    try_in_front: bool,
    event_state: KeyPhase,
) -> PttRoute {
    match event_state {
        _ if !try_in_front => PttRoute::Recorder,
        KeyPhase::Released if app_state.ptt_key_held.load(Ordering::SeqCst) => PttRoute::Recorder,
        KeyPhase::Released | KeyPhase::Cancelled => PttRoute::FirstTry,
        KeyPhase::Pressed => {
            if claim_toggle_window(app_state, PressRoute::Hook) == PressClaim::Won {
                PttRoute::FirstTry
            } else {
                PttRoute::Dropped
            }
        }
    }
}

pub(super) fn released_hold_take(app_state: &AppState) -> Option<(u64, RecordingState)> {
    let owned = {
        let _holds = app_state
            .active_custom_hold_bindings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !app_state.ptt_key_held.swap(false, Ordering::SeqCst) {
            return None;
        }
        let take = app_state
            .hold_take
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if take.is_none() {
            app_state.hold_epoch.fetch_add(1, Ordering::SeqCst);
        }
        take
    };
    if app_state.pending_start.cancel_released_hold(app_state) {
        return None;
    }
    let owned = owned?;
    let current = app_state.pending_start.current_take(app_state);
    (current.0 == owned).then_some(current)
}

/// Handle push-to-talk mode recording (hold to record, release to stop)
fn handle_ptt_mode(
    app: &tauri::AppHandle,
    app_state: &AppState,
    current_state: RecordingState,
    event_state: KeyPhase,
    admitted_at: Option<u64>,
) {
    match ptt_route(
        app_state,
        super::onboarding_try::step_in_front(app),
        event_state,
    ) {
        PttRoute::FirstTry => {
            super::onboarding_try::claim_hotkey(app, event_state);
            return;
        }
        PttRoute::Dropped => return,
        PttRoute::Recorder => {}
    }
    if event_state == KeyPhase::Pressed
        && app_state.pointer_recording.load(Ordering::SeqCst)
        && matches!(
            current_state,
            RecordingState::Starting | RecordingState::Recording
        )
    {
        if !app_state.toggle_key_held.load(Ordering::SeqCst) {
            handle_toggle_press(app, app_state, None);
        }
        return;
    }
    match event_state {
        KeyPhase::Pressed => {
            log::info!("PTT: Key pressed");
            if matches!(
                current_state,
                RecordingState::Starting | RecordingState::Recording
            ) {
                return;
            }
            if !hold_press_admitted(app_state, admitted_at) {
                log::info!("PTT: press ignored, its binding was retired");
                return;
            }

            let after_mic = match current_state {
                RecordingState::Idle | RecordingState::Error => Some(false),
                RecordingState::Stopping | RecordingState::Transcribing => {
                    let (generation, _) = app_state.pending_start.current_take(app_state);
                    start_while_finishing(app, app_state, generation)
                }
                _ => None,
            };
            if let Some(after_mic) = after_mic {
                crate::perf::hotkey_pressed();
                log::info!("PTT: Starting recording");
                let app_handle = app.clone();
                let permit = super::secure_input::StartPermit::capture(app).for_hold(admitted_at);
                let route = crate::commands::audio::route::TakeRoute::capture(app);
                tauri::async_runtime::spawn(async move {
                    if after_mic && !mic_freed(&app_handle).await {
                        return;
                    }
                    if !permit.is_current(&app_handle) {
                        return;
                    }
                    let recorder_state = app_handle.state::<RecorderState>();
                    match start_recording_with_permit(
                        app_handle.clone(),
                        recorder_state,
                        Some(crate::recording::start_source::StartSource::HoldHotkey),
                        (permit, route),
                    )
                    .await
                    {
                        Ok(true) => log::info!("PTT: Recording started successfully"),
                        Ok(false) => log::info!("PTT: Recording not started by this press"),
                        // The start already told the user why.
                        Err(e) => {
                            log::error!("PTT: Error starting recording: {}", e);
                            start_failed(&app_handle, e);
                        }
                    }
                });
            } else if still_finishing(current_state) {
                // The refusal was presented above and nothing started, so this
                // hold's key-up has nothing to stop.
                log::info!("PTT: press ignored, the last take is still finishing");
                app_state.ptt_key_held.store(false, Ordering::SeqCst);
            }
        }
        KeyPhase::Released | KeyPhase::Cancelled => {
            log::info!("PTT: Key released");

            let Some((generation, current_state)) = released_hold_take(app_state) else {
                return;
            };
            match current_state {
                RecordingState::Starting | RecordingState::Recording
                    if request_hotkey_stop(app_state, current_state, generation) =>
                {
                    log::info!("PTT: Stopping recording");
                    spawn_hotkey_stop(app, generation, None);
                }
                RecordingState::Starting => {
                    log::info!("PTT: Key released while Starting; stop queued after start");
                }
                _ => {
                    log::debug!("PTT: Key released in state {:?}; no action", current_state);
                }
            }
        }
    }
}

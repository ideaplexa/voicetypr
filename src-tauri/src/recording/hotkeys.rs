use super::pending_start::{ResolvedStop, StopTarget};
use crate::commands::audio::{queue_stop_during_start, start_recording_with_permit, RecorderState};
use crate::commands::shortcuts::{
    self, hold_shortcut_transition, pressed_shortcut_should_run, CustomHoldTransition,
    ShortcutAction, ShortcutTrigger,
};
use crate::{get_recording_state, update_recording_state, AppState, RecordingState};
use keytrigger::KeyPhase;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::Manager;

/// Handle toggle mode recording (click to start/stop)
fn handle_toggle_mode(app: &tauri::AppHandle, app_state: &AppState, event_state: KeyPhase) {
    handle_toggle_mode_from(app, app_state, event_state, None);
}

/// Toggle mode for a press from `source`; `None` is the recording hotkey.
fn handle_toggle_mode_from(
    app: &tauri::AppHandle,
    app_state: &AppState,
    event_state: KeyPhase,
    source: Option<crate::recording::start_source::StartSource>,
) {
    match event_state {
        KeyPhase::Released => {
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

fn handle_toggle_press(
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

/// A start pressed while earlier takes finish: admitted into the dictation
/// queue (after the mic frees when it is still stopping), or refused with the
/// reason. Returns whether the start must wait for the mic.
fn start_while_finishing(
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

fn spawn_toggle_start(
    app: &tauri::AppHandle,
    source: Option<crate::recording::start_source::StartSource>,
    after_mic: bool,
) {
    crate::perf::hotkey_pressed();
    log::info!("Toggle: Starting recording via hotkey");
    let app_handle = app.clone();
    let permit = super::secure_input::StartPermit::capture(app);
    let route = crate::commands::audio::route::TakeRoute::capture(app);
    let deferred = super::deferred_start::defer(app);
    tauri::async_runtime::spawn(async move {
        let freed = async { !after_mic || mic_freed(&app_handle).await };
        let Some((handover, true)) =
            super::deferred_start::wait_for_mic(&app_handle, deferred, freed).await
        else {
            return;
        };
        if !permit.is_current(&app_handle) {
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
            Ok(_) => log::info!("Toggle: Recording started successfully"),
            Err(e) => {
                log::error!("Toggle: Error starting recording: {}", e);
                start_failed(&app_handle, e);
            }
        }
    });
}

/// Any real press, a repeat inside the toggle window included, first takes
/// back a start still waiting for the mic; the other route's copy never does.
fn takes_back_waiting_start(app_state: &AppState, claim: PressClaim) -> bool {
    claim != PressClaim::OtherRoute && app_state.pending_start.deferred().cancel()
}

/// A press while the mic stops is deferred until its stream drops, never lost.
async fn mic_freed(app: &tauri::AppHandle) -> bool {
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
fn start_failed(app: &tauri::AppHandle, error: crate::outcome::Told) {
    if get_recording_state(app) != RecordingState::Transcribing {
        update_recording_state(app, RecordingState::Error, Some(error.into()));
    }
}

fn is_send(source: Option<crate::recording::start_source::StartSource>) -> bool {
    source == Some(crate::recording::start_source::StartSource::SendHotkey)
}

/// The send shortcut queued the stop of this starting take: start completion
/// stops exactly this generation, so it becomes a send take.
fn note_queued_stop(source: Option<crate::recording::start_source::StartSource>, generation: u64) {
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
fn still_finishing(state: RecordingState) -> bool {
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

fn still_recording(app_state: &AppState, generation: u64) -> bool {
    app_state.pending_start.current_take(app_state) == (generation, RecordingState::Recording)
}

fn spawn_hotkey_stop(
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

fn claim_toggle_at(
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

fn claim_toggle_press(toggle_key_held: &AtomicBool) -> bool {
    !toggle_key_held.swap(true, Ordering::SeqCst)
}

fn request_hotkey_stop(app_state: &AppState, state: RecordingState, generation: u64) -> bool {
    app_state.note_stop_intent(generation, state);
    if state == RecordingState::Starting {
        crate::context_capture::stop(generation);
    }
    hotkey_stop_needs_dispatch(state, &app_state.pending_stop_requested, generation, || {
        app_state.get_current_state()
    })
}

fn hotkey_stop_needs_dispatch(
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

/// The hold transition of `source_id`'s key event, with the hold epoch it was
/// admitted at. A press is admitted only while its binding is still installed,
/// checked under the hold lock: a binding retired since the event was looked up
/// can't take a hold nothing will release.
fn hold_transition(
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

fn handle_hold_to_record_source(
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
struct EndedHold {
    held: bool,
    take: Option<u64>,
}

/// Called with the hold lock held: ends the current hold session.
fn end_hold_locked(app_state: &AppState) -> EndedHold {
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

fn finish_ended_hold(app_state: &AppState, ended: EndedHold) -> Option<u64> {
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
fn hold_press_admitted(app_state: &AppState, epoch: Option<u64>) -> bool {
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
enum PttRoute {
    FirstTry,
    Dropped,
    Recorder,
}

/// A release follows its press: a hold the recorder took is stopped by the
/// recorder even when the First try came in front during the hold. Otherwise,
/// while the First try is in front, it takes the press that wins the toggle
/// window and every release.
fn ptt_route(app_state: &AppState, try_in_front: bool, event_state: KeyPhase) -> PttRoute {
    match event_state {
        _ if !try_in_front => PttRoute::Recorder,
        KeyPhase::Released if app_state.ptt_key_held.load(Ordering::SeqCst) => PttRoute::Recorder,
        KeyPhase::Released => PttRoute::FirstTry,
        KeyPhase::Pressed => {
            if claim_toggle_window(app_state, PressRoute::Hook) == PressClaim::Won {
                PttRoute::FirstTry
            } else {
                PttRoute::Dropped
            }
        }
    }
}

fn released_hold_take(app_state: &AppState) -> Option<(u64, RecordingState)> {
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
        KeyPhase::Released => {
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

/// A non-dictation shortcut that did nothing says why; it belongs to no take.
fn action_failed(app: &tauri::AppHandle, failed: crate::outcome::ActionFailed) {
    crate::outcome::present(
        app,
        crate::outcome::Scope::Session,
        crate::outcome::Outcome::ActionFailed(failed),
    );
}

fn should_dispatch_custom_pressed_binding(
    active_bindings: &mut std::collections::HashSet<String>,
    binding_id: &str,
    action: ShortcutAction,
    event_state: KeyPhase,
) -> bool {
    let should_run = pressed_shortcut_should_run(active_bindings, binding_id, event_state);
    should_run
        || (matches!(
            action,
            ShortcutAction::ToggleRecording | ShortcutAction::DictateAndSend
        ) && event_state == KeyPhase::Released)
}

fn invalidate_unpublished_hold(app_state: &AppState) {
    let _holds = app_state
        .active_custom_hold_bindings
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if app_state
        .hold_take
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_none()
        && app_state.ptt_key_held.swap(false, Ordering::SeqCst)
    {
        app_state.hold_epoch.fetch_add(1, Ordering::SeqCst);
    }
}

fn shortcut_cancel_target(app_state: &AppState) -> Option<crate::recording::take::TakeId> {
    use crate::recording::take::TakeId;
    let pending = &app_state.pending_start;
    let (generation, phase) = pending.current_take(app_state);
    if matches!(phase, RecordingState::Starting | RecordingState::Recording) {
        return Some(TakeId::new(generation));
    }
    let deferred = pending.deferred().cancel();
    if still_finishing(phase) {
        return (!deferred).then_some(TakeId::new(generation));
    }
    invalidate_unpublished_hold(app_state);
    match pending.resolve_stop(&pending.stop_target(app_state)?) {
        ResolvedStop::Take(generation) => Some(TakeId::new(generation)),
        ResolvedStop::Cancelled | ResolvedStop::Gone => None,
    }
}

/// Dispatch a shortcut action by (id, action, trigger) through the native engine.
pub(crate) fn dispatch_action(
    app: &tauri::AppHandle,
    app_state: &AppState,
    id: &str,
    action: ShortcutAction,
    trigger: ShortcutTrigger,
    event_state: KeyPhase,
) {
    if trigger == ShortcutTrigger::Pressed {
        let should_dispatch = match app_state.active_custom_pressed_bindings.lock() {
            Ok(mut active_bindings) => should_dispatch_custom_pressed_binding(
                &mut active_bindings,
                id,
                action,
                event_state,
            ),
            Err(error) => {
                log::error!("Failed to lock active custom pressed bindings: {}", error);
                false
            }
        };

        if !should_dispatch {
            log::debug!("Shortcut {id}: press ignored, still marked as pressed");
            return;
        }
    } else if action != ShortcutAction::HoldToRecord {
        return;
    }

    match action {
        ShortcutAction::ToggleRecording => {
            handle_toggle_mode(app, app_state, event_state);
        }
        ShortcutAction::CommandMode => {
            use super::start_source::StartSource;
            let (generation, phase) = app_state.pending_start.current_take(app_state);
            if phase == RecordingState::Recording && super::queue::is_command(generation) {
                spawn_hotkey_stop(app, generation, Some(StartSource::CommandHotkey));
            } else if matches!(phase, RecordingState::Idle | RecordingState::Error)
                && app_state.pending_start.idle_for_update()
                && !super::queue::has_unfinished(app_state)
                && !app_state.pending_start.deferred().waiting()
            {
                let permit = super::secure_input::StartPermit::capture(app);
                let route = crate::commands::audio::route::TakeRoute::capture(app);
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let recorder = app.state::<RecorderState>();
                    if let Err(e) = start_recording_with_permit(
                        app.clone(),
                        recorder,
                        Some(StartSource::CommandHotkey),
                        (permit, route),
                    )
                    .await
                    {
                        start_failed(&app, e);
                    }
                });
            } else {
                crate::command_mode::note(app, crate::command_mode::Reason::Busy);
            }
        }
        ShortcutAction::DictateAndSend => {
            handle_toggle_mode_from(
                app,
                app_state,
                event_state,
                Some(crate::recording::start_source::StartSource::SendHotkey),
            );
        }
        ShortcutAction::HoldToRecord => {
            if trigger != ShortcutTrigger::Hold {
                return;
            }
            handle_hold_to_record_source(app, app_state, id, event_state);
        }
        ShortcutAction::CancelRecording => {
            if event_state == KeyPhase::Pressed {
                let Some(take) = shortcut_cancel_target(app_state) else {
                    return;
                };
                if !crate::recording::queue::latch_cancel(app_state, take.generation()) {
                    return;
                }
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(error) = take.cancel(app_handle.clone()).await {
                        log::error!("Shortcut cancel_recording failed: {}", error);
                        action_failed(&app_handle, crate::outcome::ActionFailed::Cancel);
                    }
                });
            }
        }
        ShortcutAction::CopyLastTranscription => {
            if event_state == KeyPhase::Pressed {
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    let outcome = match shortcuts::latest_copyable_transcription_text(&app_handle)
                        .await
                    {
                        Ok(Some(text)) => crate::commands::text::copy_text_to_clipboard(text)
                            .await
                            .map_err(|error| {
                                log::error!("Shortcut copy_last_transcription failed: {}", error);
                                crate::outcome::ActionFailed::CopyLast
                            }),
                        Ok(None) => Err(crate::outcome::ActionFailed::NothingInHistory),
                        Err(error) => {
                            log::error!("Shortcut copy_last_transcription failed: {}", error);
                            Err(crate::outcome::ActionFailed::CopyLast)
                        }
                    };
                    if let Err(failed) = outcome {
                        action_failed(&app_handle, failed);
                    }
                });
            }
        }
        ShortcutAction::PasteLastTranscription => {
            if event_state == KeyPhase::Pressed {
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    let text =
                        match shortcuts::latest_copyable_transcription_text(&app_handle).await {
                            Ok(Some(text)) => text,
                            Ok(None) => {
                                return action_failed(
                                    &app_handle,
                                    crate::outcome::ActionFailed::NothingInHistory,
                                )
                            }
                            Err(error) => {
                                log::error!("Shortcut paste_last_transcription failed: {}", error);
                                return action_failed(
                                    &app_handle,
                                    crate::outcome::ActionFailed::PasteLast,
                                );
                            }
                        };
                    use crate::commands::text::Inserted;
                    match crate::commands::text::paste_outside_take(app_handle.clone(), text).await
                    {
                        Ok(Inserted::Posted) => {}
                        Ok(Inserted::Copied) => action_failed(
                            &app_handle,
                            crate::outcome::ActionFailed::PasteLastCopied,
                        ),
                        Ok(Inserted::NoPermission) => {
                            // The blocker card carries the take watermark the pill checks.
                            crate::outcome::present_now(
                                &app_handle,
                                crate::outcome::Outcome::Refused(
                                    crate::outcome::Refusal::AccessibilityOff,
                                ),
                            );
                        }
                        Ok(Inserted::Held(_)) | Err(_) => {
                            action_failed(&app_handle, crate::outcome::ActionFailed::PasteLast)
                        }
                    }
                });
            }
        }
        ShortcutAction::UndoPolish => {
            if event_state == KeyPhase::Pressed {
                tauri::async_runtime::spawn(crate::insertion::swap_back::run(app.clone()));
            }
        }
        ShortcutAction::ToggleAiFormatting => {
            if event_state == KeyPhase::Pressed {
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = shortcuts::toggle_ai_formatting(app_handle.clone()).await {
                        log::error!("Shortcut toggle_ai_formatting failed: {e}");
                        action_failed(&app_handle, crate::outcome::ActionFailed::PolishToggle);
                    }
                });
            }
        }
        ShortcutAction::OpenDashboard => {
            if event_state == KeyPhase::Pressed {
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(error) =
                        crate::commands::window::focus_main_window(app_handle.clone()).await
                    {
                        log::error!("Shortcut open_dashboard failed: {}", error);
                        action_failed(&app_handle, crate::outcome::ActionFailed::OpenDashboard);
                    }
                });
            }
        }
        ShortcutAction::Unknown => {}
    }
}

#[cfg(test)]
#[path = "hotkeys/hold_release_tests.rs"]
mod hold_release_tests;

#[cfg(test)]
mod tests {
    mod send_on_stop {
        use super::super::note_queued_stop;
        use crate::insertion::send::{
            for_take, mark_send_take, pin_take, SendRequest, SendSkipped,
        };
        use crate::recording::start_source::StartSource::{Hotkey, SendHotkey};
        use crate::writing::ContextHint;

        fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
            crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        }

        /// A take that started in `app`.
        fn take(app: &str, started_by_send: bool) -> u64 {
            let generation = crate::recording::queue::test_take().generation();
            let hint = ContextHint {
                app_name: Some(app.into()),
                ..ContextHint::default()
            };
            crate::recording::queue::set_hint(generation, hint);
            pin_take(generation, vec![]);
            if started_by_send {
                mark_send_take(generation);
            }
            generation
        }

        fn enter(app: &str) -> SendRequest {
            SendRequest::Enter {
                app_name: app.into(),
            }
        }

        #[test]
        fn started_and_stopped_with_the_normal_shortcut_never_sends() {
            let _lifecycle = lifecycle();
            let slack = take("Slack", false);
            note_queued_stop(Some(Hotkey), slack);
            assert_eq!(for_take(slack), SendRequest::Never);
        }

        #[test]
        fn started_normally_and_stopped_with_send_sends() {
            let _lifecycle = lifecycle();
            let slack = take("Slack", false);
            note_queued_stop(Some(SendHotkey), slack);
            assert_eq!(for_take(slack), enter("Slack"));
        }

        #[test]
        fn started_with_send_and_stopped_normally_still_sends() {
            let _lifecycle = lifecycle();
            let slack = take("Slack", true);
            note_queued_stop(Some(Hotkey), slack);
            assert_eq!(for_take(slack), enter("Slack"));
        }

        #[test]
        fn started_and_stopped_with_send_sends_once() {
            let _lifecycle = lifecycle();
            let slack = take("Slack", true);
            note_queued_stop(Some(SendHotkey), slack);
            assert_eq!(for_take(slack), enter("Slack"));
            assert_eq!(for_take(slack), SendRequest::Never);
        }

        #[test]
        fn a_send_stop_keeps_the_terminal_and_unknown_app_refusals() {
            let _lifecycle = lifecycle();
            let terminal = take("Terminal", false);
            note_queued_stop(Some(SendHotkey), terminal);
            assert_eq!(
                for_take(terminal),
                SendRequest::Refused(SendSkipped::Terminal)
            );
            let unknown = crate::recording::queue::test_take().generation();
            note_queued_stop(Some(SendHotkey), unknown);
            assert_eq!(
                for_take(unknown),
                SendRequest::Refused(SendSkipped::UnknownApp)
            );
        }

        #[test]
        fn a_send_stop_marks_only_the_take_it_stops() {
            let _lifecycle = lifecycle();
            let first = take("Slack", false);
            let second = take("Slack", false);
            note_queued_stop(Some(SendHotkey), second);
            assert_eq!(for_take(first), SendRequest::Never);
            assert_eq!(for_take(second), enter("Slack"));
        }
    }

    #[test]
    fn a_press_seen_by_both_routes_toggles_once() {
        use super::{PressClaim, PressRoute};
        let start = std::time::Instant::now();
        let mut last = None;
        assert_eq!(
            super::claim_toggle_at(&mut last, start, PressRoute::Hook),
            PressClaim::Won
        );
        assert_ne!(
            super::claim_toggle_at(
                &mut last,
                start + std::time::Duration::from_millis(40),
                PressRoute::InWindow
            ),
            PressClaim::Won
        );
        assert_eq!(
            super::claim_toggle_at(
                &mut last,
                start + std::time::Duration::from_millis(340),
                PressRoute::Hook
            ),
            PressClaim::Won
        );
    }

    #[test]
    fn the_other_routes_copy_of_a_press_is_silent_and_a_real_second_press_is_throttled() {
        use super::{PressClaim, PressRoute};
        let start = std::time::Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        for (first, second) in [
            (PressRoute::InWindow, PressRoute::Hook),
            (PressRoute::Hook, PressRoute::InWindow),
        ] {
            let mut last = None;
            assert_eq!(
                super::claim_toggle_at(&mut last, at(0), first),
                PressClaim::Won
            );
            assert_eq!(
                super::claim_toggle_at(&mut last, at(30), second),
                PressClaim::OtherRoute
            );
            assert_eq!(
                super::claim_toggle_at(&mut last, at(120), first),
                PressClaim::Repeat
            );
        }
    }

    #[test]
    fn a_repeat_inside_the_window_takes_back_a_start_waiting_for_the_mic() {
        use super::{PressClaim, PressRoute};
        let state = crate::AppState::new();
        let start = std::time::Instant::now();
        let mut last = None;
        assert_eq!(
            super::claim_toggle_at(&mut last, start, PressRoute::Hook),
            PressClaim::Won
        );
        let waiting = state.pending_start.deferred().defer();
        let repeat = super::claim_toggle_at(
            &mut last,
            start + std::time::Duration::from_millis(120),
            PressRoute::Hook,
        );
        assert_eq!(repeat, PressClaim::Repeat);
        assert!(super::takes_back_waiting_start(&state, repeat));
        assert!(
            !state.pending_start.deferred().claim(waiting),
            "the mic never opens for the start the repeat took back"
        );

        let waiting = state.pending_start.deferred().defer();
        assert!(!super::takes_back_waiting_start(
            &state,
            PressClaim::OtherRoute
        ));
        assert!(state.pending_start.deferred().claim(waiting));
    }

    #[test]
    fn a_repeat_while_the_last_take_finishes_says_so() {
        use crate::outcome::Ignored;
        for state in [RecordingState::Stopping, RecordingState::Transcribing] {
            assert_eq!(super::window_repeat_ignored(state), Ignored::StillFinishing);
        }
        for state in [RecordingState::Idle, RecordingState::Error] {
            assert_eq!(super::window_repeat_ignored(state), Ignored::Throttled);
        }
    }

    #[test]
    fn only_a_stopped_take_that_is_not_done_counts_as_still_finishing() {
        for state in [RecordingState::Stopping, RecordingState::Transcribing] {
            assert!(super::still_finishing(state));
        }
        for state in [
            RecordingState::Idle,
            RecordingState::Error,
            RecordingState::Starting,
            RecordingState::Recording,
        ] {
            assert!(!super::still_finishing(state));
        }
    }

    #[test]
    fn delayed_stop_yields_while_a_replacement_validates_and_after_it_begins() {
        use crate::recording::{secure_input::StartPermit, start_source::StartSource};
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let state = crate::AppState::new();
        let a = crate::commands::audio::begin_recording_generation();
        let validating = state
            .pending_start
            .claim(
                &state,
                StartSource::Pointer,
                StartPermit::capture_state(&state),
            )
            .unwrap();
        assert!(!super::still_recording(&state, a));
        assert!(state.pending_start.cancel());
        drop(validating);
        let b = crate::commands::audio::begin_recording_generation();
        state
            .transition_recording_state(RecordingState::Starting)
            .unwrap();
        state
            .transition_recording_state(RecordingState::Recording)
            .unwrap();
        assert!(!super::still_recording(&state, a));
        assert!(super::still_recording(&state, b));
    }

    #[test]
    fn optional_warm_sees_the_stop_after_consume_or_reclaim_before_dispatch() {
        let state = crate::AppState::new();
        assert!(!state.stop_intended(0));
        assert!(!super::request_hotkey_stop(&state, RecordingState::Idle, 6));
        assert!(!state.stop_intended(6));
        state
            .transition_recording_state(RecordingState::Starting)
            .unwrap();
        assert!(!super::request_hotkey_stop(
            &state,
            RecordingState::Starting,
            7
        ));
        let first = state.pending_stop_requested.lock().unwrap().unwrap();
        assert!(!super::request_hotkey_stop(
            &state,
            RecordingState::Starting,
            7
        ));
        assert_eq!(
            state.pending_stop_requested.lock().unwrap().take(),
            Some(first)
        );
        assert!(state.stop_intended(7));
        assert!(!state.stop_intended(8));

        state
            .transition_recording_state(RecordingState::Recording)
            .unwrap();
        assert!(super::request_hotkey_stop(
            &state,
            RecordingState::Starting,
            8
        ));
        assert!(state.pending_stop_requested.lock().unwrap().is_none());
        assert!(state.stop_intended(8));
        assert!(super::request_hotkey_stop(
            &state,
            RecordingState::Recording,
            9
        ));
        state.note_stop_intent(7, RecordingState::Recording);
        assert!(state.stop_intended(9));
        assert!(!state.stop_intended(10));
    }

    #[test]
    fn a_window_stop_while_starting_is_queued_for_its_own_take_only() {
        let requested = std::sync::Mutex::new(None);
        assert!(!hotkey_stop_needs_dispatch(
            RecordingState::Starting,
            &requested,
            7,
            || RecordingState::Starting,
        ));
        assert_eq!(requested.lock().unwrap().map(|(owner, _)| owner), Some(7));
        // Once start has published Recording, the stop dispatches now instead.
        let requested = std::sync::Mutex::new(None);
        assert!(hotkey_stop_needs_dispatch(
            RecordingState::Recording,
            &requested,
            7,
            || RecordingState::Recording,
        ));
        assert!(requested.lock().unwrap().is_none());
    }

    use super::{
        claim_toggle_press, hotkey_stop_needs_dispatch, should_dispatch_custom_pressed_binding,
    };
    use crate::commands::shortcuts::ShortcutAction;
    use crate::RecordingState;
    use keytrigger::KeyPhase;
    use std::{
        collections::HashSet,
        sync::atomic::{AtomicBool, Ordering},
    };

    #[test]
    fn claim_toggle_press_blocks_repeats_until_release() {
        let held = AtomicBool::new(false);

        assert!(claim_toggle_press(&held));
        assert!(!claim_toggle_press(&held));

        held.store(false, Ordering::SeqCst);
        assert!(claim_toggle_press(&held));
    }

    #[test]
    fn hotkey_release_reclaims_stop_after_start_consumed_empty_flag() {
        let requested = std::sync::Mutex::new(None);
        // Start published Recording and consumed the empty flag after the
        // hotkey captured Starting, but before it queued the release.
        assert!(requested.lock().unwrap().take().is_none());
        assert!(hotkey_stop_needs_dispatch(
            RecordingState::Starting,
            &requested,
            7,
            || {
                assert!(requested.lock().unwrap().is_some());
                RecordingState::Recording
            },
        ));
        assert!(requested.lock().unwrap().is_none());
    }

    #[test]
    fn hotkey_release_leaves_queued_stop_for_start_to_consume() {
        let requested = std::sync::Mutex::new(None);
        assert!(!hotkey_stop_needs_dispatch(
            RecordingState::Starting,
            &requested,
            7,
            || RecordingState::Starting,
        ));
        assert!(requested
            .lock()
            .unwrap()
            .is_some_and(|(owner, _)| owner == 7));
    }

    #[test]
    fn hotkey_release_does_not_dispatch_when_start_consumes_queued_stop() {
        let requested = std::sync::Mutex::new(None);
        assert!(!hotkey_stop_needs_dispatch(
            RecordingState::Starting,
            &requested,
            7,
            || {
                assert!(requested.lock().unwrap().take().is_some());
                RecordingState::Recording
            },
        ));
        assert!(requested.lock().unwrap().is_none());
    }

    #[test]
    fn custom_toggle_release_clears_held_state_for_next_press() {
        let mut active_bindings = HashSet::new();
        let held = AtomicBool::new(false);
        let binding_id = "custom-toggle";

        assert!(should_dispatch_custom_pressed_binding(
            &mut active_bindings,
            binding_id,
            ShortcutAction::ToggleRecording,
            KeyPhase::Pressed,
        ));
        assert!(claim_toggle_press(&held));

        assert!(!should_dispatch_custom_pressed_binding(
            &mut active_bindings,
            binding_id,
            ShortcutAction::ToggleRecording,
            KeyPhase::Pressed,
        ));

        assert!(should_dispatch_custom_pressed_binding(
            &mut active_bindings,
            binding_id,
            ShortcutAction::ToggleRecording,
            KeyPhase::Released,
        ));
        held.store(false, Ordering::SeqCst);

        assert!(should_dispatch_custom_pressed_binding(
            &mut active_bindings,
            binding_id,
            ShortcutAction::ToggleRecording,
            KeyPhase::Pressed,
        ));
        assert!(claim_toggle_press(&held));
    }

    #[test]
    fn dictate_and_send_release_clears_its_held_state_like_the_toggle() {
        let mut active_bindings = HashSet::new();
        let binding_id = "send";
        assert!(should_dispatch_custom_pressed_binding(
            &mut active_bindings,
            binding_id,
            ShortcutAction::DictateAndSend,
            KeyPhase::Pressed,
        ));
        assert!(should_dispatch_custom_pressed_binding(
            &mut active_bindings,
            binding_id,
            ShortcutAction::DictateAndSend,
            KeyPhase::Released,
        ));
    }
}

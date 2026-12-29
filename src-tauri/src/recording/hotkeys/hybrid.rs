//! A press owns its deferred-start id through validation and publication.
//! A tap drops only its timer. The take itself is the hands-free latch.
use super::{shared::*, start_source::StartSource, toggle::spawn_toggle_start};
use crate::{commands::shortcuts::ShortcutAction, AppState, RecordingState};
use keytrigger::KeyPhase;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

const HOLD: Duration = Duration::from_millis(350);

pub(crate) struct HybridPress {
    binding: String,
    id: u64,
    down: Option<Instant>,
    route: PressRoute,
}

fn end(
    state: &AppState,
    binding: Option<&str>,
    release: Option<(Instant, PressRoute)>,
) -> Option<(u64, RecordingState)> {
    let id = {
        let mut slot = state.hybrid.lock().unwrap_or_else(|e| e.into_inner());
        let press = slot.as_mut()?;
        if binding.is_some_and(|b| b != press.binding) {
            return None;
        }
        if let Some((now, route)) = release {
            if press.route != route {
                return None;
            }
            if now.duration_since(press.down.take()?) < HOLD {
                // Quick tap latched hands-free recording; no key is held anymore,
                // so later key-up loss or Secure Input must not interrupt it.
                *slot = None;
                return None;
            }
        }
        slot.take()?.id
    };
    state.pending_start.end_hybrid(state, id)
}

pub(crate) fn retire_hybrid(state: &AppState, binding: Option<&str>) -> Option<u64> {
    let (generation, phase) = end(state, binding, None)?;
    (state.capture_interrupts.interrupt(generation) && phase == RecordingState::Recording)
        .then_some(generation)
}

pub(crate) fn in_window_hybrid(app: &AppHandle, phase: KeyPhase) -> bool {
    let state = app.state::<AppState>();
    let binding = state
        .engine_bindings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|b| {
            b.action == ShortcutAction::HybridRecording
                && !matches!(b.key, keytrigger::Trigger::IsolatedHold { .. })
        })
        .map(|b| b.engine_id.clone());
    let Some(id) = binding else {
        return false;
    };
    handle(app, &state, &id, phase, PressRoute::InWindow);
    true
}

fn stop(app: &AppHandle, state: &AppState, generation: u64, phase: RecordingState) {
    if request_hotkey_stop(state, phase, generation) {
        spawn_hotkey_stop(app, generation, None);
    }
}

pub(super) fn handle(
    app: &AppHandle,
    state: &AppState,
    binding: &str,
    phase: KeyPhase,
    route: PressRoute,
) {
    let now = Instant::now();
    if phase == KeyPhase::Pressed && claim_toggle_window(state, route) == PressClaim::OtherRoute {
        return;
    }
    let has_active_press = state
        .hybrid
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    if super::onboarding_try::step_in_front(app)
        && (phase == KeyPhase::Pressed || !has_active_press)
    {
        super::onboarding_try::claim_hotkey(app, phase);
        return;
    }
    match phase {
        KeyPhase::Cancelled => {
            // A bare modifier became a chord. Discard its provisional audio.
            if let Some((generation, _)) = end(state, Some(binding), None) {
                if super::queue::latch_cancel(state, generation) {
                    let app = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = crate::recording::take::TakeId::new(generation)
                            .cancel(app)
                            .await;
                    });
                }
            }
        }
        KeyPhase::Released => {
            if let Some((generation, phase)) = end(state, Some(binding), Some((now, route))) {
                stop(app, state, generation, phase);
            }
        }
        KeyPhase::Pressed => match press(state, binding, route, now) {
            Decision::Stop(generation, current) => stop(app, state, generation, current),
            Decision::Start(id, generation, current) => {
                let after_mic = if still_finishing(current) {
                    let Some(wait) = start_while_finishing(app, state, generation) else {
                        state.pending_start.deferred().cancel_id(id);
                        forget(state, id);
                        return;
                    };
                    wait
                } else {
                    false
                };
                spawn_toggle_start(app, Some(StartSource::HybridHotkey(id)), after_mic);
            }
            Decision::Ignore => {}
        },
    }
}

#[derive(Debug, PartialEq)]
enum Decision {
    Ignore,
    Stop(u64, RecordingState),
    Start(u64, u64, RecordingState),
}

fn installed(state: &AppState, binding: &str) -> bool {
    state
        .engine_bindings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|b| b.engine_id == binding && b.action == ShortcutAction::HybridRecording)
}

fn press(state: &AppState, binding: &str, route: PressRoute, now: Instant) -> Decision {
    if !installed(state, binding) {
        return Decision::Ignore;
    }
    // Never hold the gesture lock across publication. A second press withdraws
    // an unpublished request or stops the generation that won publication.
    state
        .hybrid
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if state.pending_start.deferred().cancel() || state.pending_start.cancel() {
        return Decision::Ignore;
    }
    let (generation, current) = state.pending_start.current_take(state);
    if matches!(
        current,
        RecordingState::Starting | RecordingState::Recording
    ) {
        return Decision::Stop(generation, current);
    }
    let mut slot = state.hybrid.lock().unwrap_or_else(|e| e.into_inner());
    if !installed(state, binding) {
        return Decision::Ignore;
    }
    let id = state.pending_start.deferred().defer();
    *slot = Some(HybridPress {
        binding: binding.into(),
        id,
        down: Some(now),
        route,
    });
    Decision::Start(id, generation, current)
}

pub(crate) fn settle_hybrid(state: &AppState, generation: u64, phase: RecordingState) {
    if !matches!(phase, RecordingState::Starting | RecordingState::Recording) {
        if let Some(id) = super::queue::hybrid_id(generation) {
            forget(state, id);
        }
    }
}

pub(super) fn forget(state: &AppState, id: u64) {
    let mut slot = state.hybrid.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|press| press.id == id) {
        *slot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::shortcuts::ShortcutTrigger;
    use crate::recording::{
        deferred_start::as_deferred, secure_input::StartPermit, start_source::ptt_key_released,
    };

    fn state() -> AppState {
        let state = AppState::new();
        *state.recording_mode.lock().unwrap() = crate::RecordingMode::Hybrid;
        state
            .engine_bindings
            .lock()
            .unwrap()
            .push(crate::trigger::EngineBinding {
                id: "primary".into(),
                engine_id: "primary#1".into(),
                action: ShortcutAction::HybridRecording,
                trigger: ShortcutTrigger::Hold,
                key: crate::trigger::mapping::parse_combo("Control+Space").unwrap(),
            });
        state
    }

    fn down(state: &AppState, now: Instant) -> u64 {
        let Decision::Start(id, _, _) = press(state, "primary#1", PressRoute::Hook, now) else {
            panic!("expected immediate start")
        };
        id
    }

    #[test]
    fn hybrid_deferred_tap_survives_but_hold_and_retirement_revoke_handover() {
        let state = state();
        let now = Instant::now();
        // A quick tap latches hands-free: key-up loss / Secure Input must NOT cancel it.
        let id = down(&state, now);
        assert_eq!(
            end(
                &state,
                None,
                Some((now + Duration::from_millis(349), PressRoute::Hook))
            ),
            None
        );
        assert!(state.hybrid.lock().unwrap().is_none());
        assert!(state.pending_start.deferred().claim(id));
        let source = StartSource::HybridHotkey(id);
        let validating = as_deferred(id, || {
            state
                .pending_start
                .claim(&state, source, StartPermit::capture_state(&state))
        })
        .unwrap();
        assert!(!state.pending_start.cancel_released_hold(&state));
        assert_eq!(retire_hybrid(&state, Some("primary#1")), None);
        assert!(!state.pending_start.idle_for_update());
        drop(validating);
        // While a key is still held, binding retirement revokes the in-flight handover.
        let id = down(&state, now);
        assert!(state.pending_start.deferred().claim(id));
        let source = StartSource::HybridHotkey(id);
        let validating = as_deferred(id, || {
            state
                .pending_start
                .claim(&state, source, StartPermit::capture_state(&state))
        })
        .unwrap();
        assert_eq!(retire_hybrid(&state, Some("primary#1")), None);
        assert!(state.pending_start.idle_for_update());
        drop(validating);
        // Holding at/past the threshold revokes a still-deferred start on release.
        let id = down(&state, now);
        assert_eq!(
            end(&state, None, Some((now + HOLD, PressRoute::Hook))),
            None
        );
        assert!(!state.pending_start.deferred().claim(id));
    }

    #[test]
    fn hybrid_starting_recording_stop_and_reset() {
        // Recording generations are process-global. Keep publication isolated
        // from parallel tests advancing the same counter.
        const CHILD: &str = "VOICETYPR_HYBRID_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "recording::hotkeys::hybrid::tests::hybrid_starting_recording_stop_and_reset",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("running 1 test"),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = root.path().to_str().unwrap().into();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .manage(state())
            .build(context)
            .unwrap();
        let state = app.state::<AppState>();
        let now = Instant::now();
        let publish = || {
            let id = down(&state, now);
            let source = StartSource::HybridHotkey(id);
            assert!(state.pending_start.deferred().claim(id));
            let request = as_deferred(id, || {
                state
                    .pending_start
                    .claim(&state, source, StartPermit::capture_state(&state))
            })
            .unwrap();
            let generation = request.publish(app.handle()).unwrap().unwrap().0;
            (source, generation)
        };
        let release = |ms| {
            end(
                &state,
                Some("primary#1"),
                Some((now + Duration::from_millis(ms), PressRoute::Hook)),
            )
        };
        for phase in [RecordingState::Starting, RecordingState::Recording] {
            let (source, generation) = publish();
            if phase == RecordingState::Recording {
                state.transition_recording_state(phase).unwrap();
            }
            assert_eq!(release(349), None);
            assert_eq!(retire_hybrid(&state, None), None);
            assert!(!ptt_key_released(&state, source));
            assert!(state.pending_stop_requested.lock().unwrap().is_none());
            assert_eq!(
                press(&state, "primary#1", PressRoute::Hook, now + HOLD),
                Decision::Stop(generation, phase)
            );
            assert_eq!(release(800), None);
            crate::update_recording_state(app.handle(), RecordingState::Error, None);
        }
        let (_, generation) = publish();
        state
            .transition_recording_state(RecordingState::Recording)
            .unwrap();
        assert_eq!(release(350), Some((generation, RecordingState::Recording)));
        assert_eq!(release(500), None);
        crate::update_recording_state(app.handle(), RecordingState::Error, None);
        let (_, generation) = publish();
        assert_eq!(release(30), None);
        state.cancel_capture(generation);
        crate::update_recording_state(app.handle(), RecordingState::Idle, Some("cancel".into()));
        assert!(state.hybrid.lock().unwrap().is_none());
        let (_, generation) = publish();
        assert_eq!(release(400), Some((generation, RecordingState::Starting)));
        assert!(!request_hotkey_stop(
            &state,
            RecordingState::Starting,
            generation
        ));
        assert_eq!(
            state.pending_stop_requested.lock().unwrap().unwrap().0,
            generation
        );
    }
}

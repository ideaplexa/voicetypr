use super::hold::handle_hold_to_record_source;
use super::shared::{spawn_hotkey_stop, start_failed, still_finishing};
use super::toggle::{handle_toggle_mode, handle_toggle_mode_from};
use crate::commands::audio::{start_recording_with_permit, RecorderState};
use crate::commands::shortcuts::{
    self, pressed_shortcut_should_run, ShortcutAction, ShortcutTrigger,
};
use crate::recording::pending_start::ResolvedStop;
use crate::{AppState, RecordingState};
use keytrigger::KeyPhase;
use std::sync::atomic::Ordering;
use tauri::Manager;

/// A non-dictation shortcut that did nothing says why; it belongs to no take.
fn action_failed(app: &tauri::AppHandle, failed: crate::outcome::ActionFailed) {
    crate::outcome::present(
        app,
        crate::outcome::Scope::Session,
        crate::outcome::Outcome::ActionFailed(failed),
    );
}

pub(super) fn should_dispatch_custom_pressed_binding(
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

pub(super) fn shortcut_cancel_target(
    app_state: &AppState,
) -> Option<crate::recording::take::TakeId> {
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
    if action == ShortcutAction::HybridRecording {
        super::hybrid::handle(app, app_state, id, event_state, super::PressRoute::Hook);
        return;
    }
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
        ShortcutAction::HybridRecording | ShortcutAction::Unknown => {}
    }
}

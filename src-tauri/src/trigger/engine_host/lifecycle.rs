use tauri::{AppHandle, Manager};

use crate::state::app_state::AppState;

use super::health::{TriggerFailure, TriggerHealth};

/// Attempt to start the native trigger engine and record the outcome in
/// [`super::health`]. On macOS without Accessibility the tap fails to create;
/// a retry follows when `accessibility-granted` fires. Idempotent.
pub fn start_engine(app: &AppHandle) -> TriggerHealth {
    let app_state = app.state::<AppState>();
    if app_state.trigger_engine.is_running() {
        return TriggerHealth::Running;
    }
    let (on_event, callbacks) = engine_callbacks(app);
    let outcome = app_state
        .trigger_engine
        .start_supervised(on_event, callbacks);
    record_start(app, outcome);
    super::health::get_trigger_health()
}

/// Restart after the source of engine `exited_epoch` exited on its own. The
/// engine refuses it if anything started or stopped the engine since, or the
/// app is exiting; only an admitted restart is charged to the budget.
pub(crate) fn restart_engine(app: &AppHandle, exited_epoch: u64, exit: keytrigger::SourceExit) {
    let app_state = app.state::<AppState>();
    let (on_event, callbacks) = engine_callbacks(app);
    let admit = || match exit {
        keytrigger::SourceExit::Reinstall => true,
        keytrigger::SourceExit::Unexpected => super::health::admit_restart(),
    };
    match app_state
        .trigger_engine
        .restart_after_exit(exited_epoch, admit, on_event, callbacks)
    {
        // Still exited from that start: the budget refused it.
        keytrigger::RestartOutcome::NotAdmitted
            if app_state.trigger_engine.health() == keytrigger::EngineHealth::Exited =>
        {
            log::warn!(
                "keytrigger: event source exited again soon after a restart; not restarting"
            );
            super::health::publish(
                app,
                exited_epoch,
                TriggerHealth::Failed(TriggerFailure::SourceExited),
            );
        }
        keytrigger::RestartOutcome::NotAdmitted => {
            log::info!("keytrigger: restart not needed any more");
        }
        keytrigger::RestartOutcome::Admitted(outcome) => record_start(app, outcome),
    }
}

fn engine_callbacks(
    app: &AppHandle,
) -> (
    impl Fn(keytrigger::TriggerEvent) + Send + 'static,
    keytrigger::EngineCallbacks,
) {
    let handle = app.clone();
    let status_handle = app.clone();
    let exit_handle = app.clone();
    let lost_handle = app.clone();
    let missed_handle = app.clone();
    (
        move |ev| super::dispatch::on_engine_event(&handle, ev),
        keytrigger::EngineCallbacks {
            on_secure_input: Box::new(move |state| {
                #[cfg(target_os = "macos")]
                crate::recording::secure_input::changed(&status_handle, state);
                #[cfg(not(target_os = "macos"))]
                let _ = (&status_handle, state);
            }),
            on_source_exited: Box::new(move |epoch, exit| {
                super::health::source_exited(&exit_handle, epoch, exit)
            }),
            on_key_up_lost: Box::new(move |id| {
                let state = missed_handle.state::<AppState>();
                if !crate::recording::hotkeys::first_try_owns_hold(
                    &state,
                    crate::recording::onboarding_try::step_in_front(&missed_handle),
                ) {
                    if let Some(take) = crate::recording::hotkeys::retire_hybrid(&state, Some(id))
                        .or_else(|| {
                            crate::recording::hotkeys::release_hold_binding_without_key_up(
                                &state, id,
                            )
                        })
                    {
                        crate::recording::hotkeys::stop_take_without_post_roll(
                            &missed_handle,
                            take,
                        );
                    }
                }
            }),
            on_key_ups_lost: Box::new(move || {
                crate::recording::hotkeys::key_ups_lost(&lost_handle)
            }),
        },
    )
}

fn record_start(app: &AppHandle, outcome: keytrigger::StartOutcome) {
    let health = match outcome.result {
        Ok(()) => {
            log::info!("keytrigger: native trigger engine started");
            TriggerHealth::Running
        }
        // Two authorized checks can race before either observes `is_running`.
        // TriggerEngine serializes startup, so this means it is running.
        Err(keytrigger::EngineError::AlreadyRunning) => TriggerHealth::Running,
        Err(error) => {
            log::warn!("keytrigger: trigger engine not started ({})", error);
            TriggerHealth::Failed(TriggerFailure::StartFailed)
        }
    };
    super::health::publish(app, outcome.epoch, health);
}

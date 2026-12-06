//! Whether the native trigger engine is listening, for the UI to show.
//!
//! `start_engine` records each start's outcome; an unexpected exit of the
//! event source (the Windows hook's pump ending) is restarted once after a
//! short delay. Read with `get_trigger_health`; changes are pushed as
//! `trigger-health-changed`. Reasons only: raw backend errors stay in the log.
//!
//! Every update carries the engine epoch it describes (each engine start and
//! stop begins a new one), so a late report about an older start never
//! overwrites a newer state. Whether a restart runs is decided by the engine
//! under the same lock as start and stop.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

pub const TRIGGER_HEALTH_CHANGED: &str = "trigger-health-changed";

const RESTART_DELAY: Duration = Duration::from_secs(1);
/// An exit within this long of the last admitted restart means restarting is
/// not helping: report the failure instead of looping.
const RESTART_WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerFailure {
    /// The OS refused the hook or tap (on macOS: Accessibility not granted).
    StartFailed,
    /// The hook stopped on its own and the restart did not hold.
    SourceExited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
pub enum TriggerHealth {
    /// Not started yet.
    Stopped,
    Running,
    /// The hook stopped on its own; a restart is scheduled.
    Restarting,
    Failed(TriggerFailure),
}

struct Supervisor {
    epoch: u64,
    health: TriggerHealth,
    last_restart: Option<Instant>,
}

static SUPERVISOR: Mutex<Supervisor> = Mutex::new(Supervisor {
    epoch: 0,
    health: TriggerHealth::Stopped,
    last_restart: None,
});

fn supervisor() -> std::sync::MutexGuard<'static, Supervisor> {
    SUPERVISOR.lock().unwrap_or_else(|e| e.into_inner())
}

fn restart_allowed(last_restart: Option<Instant>, now: Instant) -> bool {
    last_restart.is_none_or(|at| now.duration_since(at) >= RESTART_WINDOW)
}

/// Whether an update about `epoch` may replace the current state. Within one
/// epoch the source can only die after it ran, so `Running` never replaces
/// what its exit reported.
fn accepts(current_epoch: u64, current: TriggerHealth, epoch: u64, next: TriggerHealth) -> bool {
    if epoch != current_epoch {
        return epoch > current_epoch;
    }
    !(next == TriggerHealth::Running
        && matches!(
            current,
            TriggerHealth::Restarting | TriggerHealth::Failed(TriggerFailure::SourceExited)
        ))
}

/// Record `health` for engine `epoch` and push it to the UI when it changed.
/// Emitted under the lock so listeners see updates in order.
pub(crate) fn publish(app: &AppHandle, epoch: u64, health: TriggerHealth) {
    let mut supervisor = supervisor();
    if !accepts(supervisor.epoch, supervisor.health, epoch, health) {
        return;
    }
    supervisor.epoch = epoch;
    if supervisor.health == health {
        return;
    }
    supervisor.health = health;
    log::info!("keytrigger: health {:?}", health);
    let _ = app.emit(TRIGGER_HEALTH_CHANGED, health);
}

#[tauri::command]
pub fn get_trigger_health() -> TriggerHealth {
    supervisor().health
}

/// The restart budget, asked by the engine under its lifecycle lock right
/// before an admitted restart starts: charges it and says yes, or says no if a
/// restart already ran within the last minute.
pub(crate) fn admit_restart() -> bool {
    let mut supervisor = supervisor();
    let now = Instant::now();
    if !restart_allowed(supervisor.last_restart, now) {
        return false;
    }
    supervisor.last_restart = Some(now);
    true
}

/// The event source of engine `epoch` exited without a stop request. Runs on
/// the engine's dispatcher thread, so the restart (which joins that thread)
/// runs on its own thread after a short delay.
pub(crate) fn source_exited(app: &AppHandle, epoch: u64) {
    // The dead source never reports its key-ups: a hold ends here, its take
    // stops with no post-roll, before the engine's reset releases its triggers.
    // The onboarding try takes its release from that reset, as before.
    if !crate::recording::onboarding_try::step_in_front(app) {
        let app_state = app.state::<crate::AppState>();
        let generation = crate::commands::audio::current_recording_generation();
        if let Some(take) =
            crate::recording::hotkeys::release_all_holds_without_key_up(&app_state, generation)
        {
            crate::recording::hotkeys::stop_take_without_post_roll(app, take);
        }
    }
    if !restart_allowed(supervisor().last_restart, Instant::now()) {
        log::warn!("keytrigger: event source exited again soon after a restart; not restarting");
        publish(
            app,
            epoch,
            TriggerHealth::Failed(TriggerFailure::SourceExited),
        );
        return;
    }
    publish(app, epoch, TriggerHealth::Restarting);
    let app_for_restart = app.clone();
    let spawned = std::thread::Builder::new()
        .name("keytrigger-restart".into())
        .spawn(move || {
            std::thread::sleep(RESTART_DELAY);
            super::engine_host::restart_engine(&app_for_restart, epoch);
        });
    if spawned.is_err() {
        publish(
            app,
            epoch,
            TriggerHealth::Failed(TriggerFailure::SourceExited),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXITED: TriggerHealth = TriggerHealth::Failed(TriggerFailure::SourceExited);

    #[test]
    fn one_restart_per_minute_then_give_up() {
        let now = Instant::now();
        assert!(restart_allowed(None, now));
        assert!(!restart_allowed(Some(now), now + Duration::from_secs(5)));
        assert!(restart_allowed(Some(now), now + RESTART_WINDOW));
    }

    #[test]
    fn a_late_running_never_hides_that_the_same_start_died() {
        assert!(!accepts(
            3,
            TriggerHealth::Restarting,
            3,
            TriggerHealth::Running
        ));
        assert!(!accepts(3, EXITED, 3, TriggerHealth::Running));
        assert!(accepts(
            3,
            TriggerHealth::Stopped,
            3,
            TriggerHealth::Running
        ));
    }

    #[test]
    fn reports_about_an_older_start_are_ignored() {
        assert!(!accepts(
            5,
            TriggerHealth::Running,
            4,
            TriggerHealth::Restarting
        ));
        assert!(accepts(
            4,
            TriggerHealth::Restarting,
            5,
            TriggerHealth::Running
        ));
    }

    #[test]
    fn health_serializes_as_state_and_reason() {
        assert_eq!(
            serde_json::to_value(TriggerHealth::Running).unwrap(),
            serde_json::json!({ "state": "running" })
        );
        assert_eq!(
            serde_json::to_value(TriggerHealth::Failed(TriggerFailure::StartFailed)).unwrap(),
            serde_json::json!({ "state": "failed", "reason": "start_failed" })
        );
    }
}

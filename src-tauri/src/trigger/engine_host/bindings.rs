use crate::commands::recording_runtime::RecordingRuntime;
use keytrigger::KeyPhase;
use tauri::{AppHandle, Manager};

use crate::commands::shortcuts::{ShortcutAction, ShortcutBinding, ShortcutTrigger};
use crate::state::app_state::AppState;
use crate::{RecordingMode, RecordingState};

use crate::trigger::mapping::{installed_trigger, island_escape_trigger};
use crate::trigger::{mapping, EngineBinding};

use super::planning::plan_engine_bindings;

static REBUILD_BINDINGS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Recompute the engine's binding set from the full binding list and apply it.
///
/// Ordering matters for the core recording path. Before swapping the lookup
/// map we synthesize a `Released` for every OLD binding that is gone, OR that
/// persists with a changed action/trigger (e.g. `primary` flipping between
/// HoldToRecord/PushToTalk and ToggleRecording when recording mode changes) —
/// otherwise a mid-hold binding is never released and recording stays stuck.
/// `dispatch_action(Released)` is idempotent, so releasing unconditionally is safe.
pub fn apply_engine_bindings<R: RecordingRuntime>(
    app: &AppHandle<R>,
    bindings: &[ShortcutBinding],
) {
    let app_state = app.state::<AppState>();
    let old_bindings: Vec<EngineBinding> = app_state
        .engine_bindings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    let mut new_bindings: Vec<EngineBinding> = Vec::new();
    let mut triggers = Vec::new();
    for binding in bindings
        .iter()
        .filter(|b| b.enabled && mapping::is_engine_kind(b))
    {
        match installed_trigger(binding) {
            Some(trigger) => {
                let engine_id = engine_id(&old_bindings, binding, trigger);
                triggers.push((engine_id.clone(), trigger));
                new_bindings.push(EngineBinding {
                    id: binding.id.clone(),
                    engine_id,
                    action: binding.action,
                    trigger: binding.trigger,
                    key: trigger,
                });
            }
            None => {
                // A binding that survived validation/rebuild but still resolves
                // to no trigger is a silent failure waiting to happen — its id
                // would vanish from the engine with no signal. Surface it.
                log::warn!(
                    "keytrigger: dropping binding '{}' ({:?}) — no resolvable trigger; not installed",
                    binding.id,
                    binding.trigger_kind,
                );
            }
        }
    }

    // Old bindings needing a synthetic Released: ids that are gone, OR ids
    // that persist with a changed action/trigger/key (e.g. `primary` flipping
    // recording mode). Released with the OLD binding so it routes through the
    // correct old handler; `dispatch_action(Released)` is idempotent.
    let needs_release = bindings_needing_release(&old_bindings, &new_bindings);
    #[cfg(target_os = "macos")]
    let recording_ids: Vec<String> = new_bindings
        .iter()
        .filter(|b| {
            matches!(
                b.action,
                ShortcutAction::ToggleRecording
                    | ShortcutAction::HybridRecording
                    | ShortcutAction::HoldToRecord
                    | ShortcutAction::DictateAndSend
                    | ShortcutAction::CommandMode
            )
        })
        .map(|b| b.engine_id.clone())
        .collect();
    // Swap first: a press dispatched from the old map is admitted only while
    // its binding is still installed, so once a hold is retired below no
    // press can take it again.
    match app_state.engine_bindings.lock() {
        Ok(mut guard) => *guard = new_bindings,
        Err(error) => log::error!("keytrigger: engine_bindings lock poisoned: {}", error),
    }

    // A hold whose binding changes mid-take ends without its key-up: that
    // take stops with no post-roll. Other bindings, and a hold the onboarding
    // try owns, release as before.
    let onboarding_try = crate::recording::hotkeys::first_try_owns_hold(
        app_state.inner(),
        R::native(app).is_some_and(crate::recording::onboarding_try::step_in_front),
    );
    let mut stop = None;
    for binding in &needs_release {
        if binding.action == ShortcutAction::HybridRecording {
            stop = stop.or(crate::recording::hotkeys::retire_hybrid(
                &app_state,
                Some(&binding.engine_id),
            ));
        } else if binding.action == ShortcutAction::HoldToRecord
            && binding.trigger == ShortcutTrigger::Hold
            && !onboarding_try
        {
            stop = stop.or(
                crate::recording::hotkeys::release_hold_binding_without_key_up(
                    app_state.inner(),
                    &binding.engine_id,
                ),
            );
        } else if let Some(app) = R::native(app) {
            crate::recording::hotkeys::dispatch_action(
                app,
                app_state.inner(),
                &binding.engine_id,
                binding.action,
                binding.trigger,
                KeyPhase::Released,
            );
        }
    }
    if let (Some(generation), Some(app)) = (stop, R::native(app)) {
        crate::recording::hotkeys::stop_take_without_post_roll(app, generation);
    }

    // Chord is an existing pass-through trigger, unlike SingleKey/ComboExact.
    // Observe Escape for the non-key island without swallowing it in the target app.
    triggers.push(("island-escape-observer".into(), island_escape_trigger()));
    #[cfg(target_os = "macos")]
    {
        let recording: Vec<_> = triggers
            .iter()
            .filter(|(id, _)| recording_ids.contains(id))
            .cloned()
            .collect();
        if let Some(app) = R::native(app) {
            super::secure_input::bindings(app, &recording);
        }
    }
    app_state.trigger_engine.set_bindings(triggers);
}

/// The id the engine emits for `binding`. A hold binding keeps its engine id
/// while it is unchanged and gets a new one when it changes, so a press the
/// old matcher emitted can never be taken for the new binding's.
pub(super) fn engine_id(
    old: &[EngineBinding],
    binding: &ShortcutBinding,
    key: keytrigger::Trigger,
) -> String {
    static HOLD_REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if !matches!(
        binding.action,
        ShortcutAction::HoldToRecord | ShortcutAction::HybridRecording
    ) || binding.trigger != ShortcutTrigger::Hold
    {
        return binding.id.clone();
    }
    old.iter()
        .find(|b| {
            b.id == binding.id
                && b.action == binding.action
                && b.trigger == binding.trigger
                && b.key == key
        })
        .map(|b| b.engine_id.clone())
        .unwrap_or_else(|| {
            let revision = HOLD_REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            format!("{}#{revision}", binding.id)
        })
}

/// Old bindings that need a synthetic `Released` dispatched before the app-map
/// swap: ids that disappear entirely, OR ids that persist with a changed
/// action/trigger (e.g. `primary` flipping between HoldToRecord/Hold and
/// ToggleRecording/Pressed when recording mode changes). Returns the OLD
/// `EngineBinding`s so the release routes through the correct old hold/PTT
/// handler. Pure (no app state) so it can be unit-tested directly.
pub(super) fn bindings_needing_release(
    old: &[EngineBinding],
    new: &[EngineBinding],
) -> Vec<EngineBinding> {
    old.iter()
        .filter(|old_b| match new.iter().find(|n| n.id == old_b.id) {
            None => true,
            Some(new_b) => {
                new_b.action != old_b.action
                    || new_b.trigger != old_b.trigger
                    || new_b.key != old_b.key
            }
        })
        .cloned()
        .collect()
}

/// Rebuild the complete native-engine binding list from persisted settings and runtime state.
///
/// Decision logic lives in [`plan_engine_bindings`] (pure, unit-tested). This
/// wrapper loads one locked snapshot of the recording keys, runs the plan,
/// performs the durable stale-primary repair it requests on that exact row
/// (under the recording-keys writer lock), and applies the result.
pub fn rebuild_engine_bindings<R: RecordingRuntime>(app: &AppHandle<R>) {
    rebuild_bindings(app, None);
}

pub(crate) fn rebuild_engine_bindings_for_generation<R: RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
) {
    rebuild_bindings(app, Some(generation));
}

fn rebuild_bindings<R: RecordingRuntime>(app: &AppHandle<R>, generation: Option<u64>) {
    // Serialize snapshot + apply, not just individual engine-map writes.
    // A replacement's rebuild follows an already-running old rebuild; an old
    // start arriving later cannot overwrite the replacement's Escape binding.
    // Do not take the start ownership lock here: synthetic releases re-enter it.
    let _rebuild = REBUILD_BINDINGS.lock().unwrap_or_else(|e| e.into_inner());
    if generation.is_some_and(crate::commands::audio::recording_generation_is_stale) {
        return;
    }
    // One locked snapshot of every recording key, so a concurrent save can't be
    // seen half-written.
    let keys = match crate::trigger::policy::read_recording_keys(app) {
        Ok(keys) => keys,
        Err(_) => {
            log::error!("keytrigger: failed to load shortcut settings: unreadable recording keys");
            return;
        }
    };
    // The recording guard follows the store from the same snapshot the
    // bindings are planned from, so the last rebuild, which reads the last
    // save, decides it; never a save's own late copy.
    crate::commands::shortcuts::sync_runtime_recording_mode(
        &app.state::<AppState>(),
        &keys.recording_mode,
    );
    let recording_mode = RecordingMode::from_setting(&keys.recording_mode);
    // Takes still finishing keep Esc after the newest one was cancelled.
    let escape_cancel_active = escape_cancel_eligible(crate::get_recording_state(app))
        || crate::recording::queue::older_unfinished(&app.state::<AppState>());
    let report = crate::trigger::validity::StoredShortcutReport::of(
        &keys,
        crate::commands::shortcuts::stored_unreadable_rows(app),
    );
    crate::trigger::shortcut_status::publish(
        app,
        crate::trigger::shortcut_status::ShortcutStatus::of(&report, &keys),
    );
    crate::trigger::validity::record(&report);

    let (bindings, stale_index) = plan_engine_bindings(
        &keys.bindings,
        &keys.hotkey,
        recording_mode,
        keys.use_different_ptt_key,
        keys.ptt_hotkey.as_deref(),
        escape_cancel_active,
    );

    // Durable repair (Issue A): when the combo hotkey is authoritative,
    // persist-disable only the onboarding-owned stale primary row the plan
    // selected. Later rebuilds leave additional recording bindings untouched.
    if let Some((index, planned)) =
        stale_index.and_then(|index| keys.bindings.get(index).map(|planned| (index, planned)))
    {
        match crate::trigger::policy::disable_stale_onboarding_binding(app, index, planned) {
            Ok(true) => log::info!(
                "keytrigger: disabled stale bare-modifier primary '{}' — combo hotkey is authoritative",
                planned.id
            ),
            Ok(false) => {}
            Err(_) => log::warn!(
                "keytrigger: failed to persist bare-modifier primary repair for '{}': save failed",
                planned.id
            ),
        }
    }

    apply_engine_bindings(app, &bindings);
}

pub(super) fn escape_cancel_eligible(state: RecordingState) -> bool {
    matches!(
        state,
        RecordingState::Starting
            | RecordingState::Recording
            | RecordingState::Stopping
            | RecordingState::Transcribing
    )
}

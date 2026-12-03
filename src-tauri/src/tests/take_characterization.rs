//! Characterization of today's take ownership (VOIC-28 section 1).
//!
//! Each case pins the owned-take behaviour from PR 1.4; the stop-guard case
//! still pins the behaviour before the guard became take-owned.
//! The recording generation is process-global, so every case runs in a
//! private child process.
use crate::commands::audio::{current_recording_generation, RecorderState};
use crate::recording::{secure_input::StartPermit, start_source::StartSource};
use crate::recording::take::TakeId;
use crate::state::app_state::update_recording_state_for;
use crate::{AppState, RecordingState};
use std::sync::{Arc, Mutex};
use tauri::{test::MockRuntime, AppHandle, Listener, Manager};

fn isolated(name: &str, body: fn()) {
    const CHILD: &str = "VOICETYPR_TAKE_CHARACTERIZATION_CHILD";
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "--exact",
            &format!("tests::take_characterization::{name}"),
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("running 1 test"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn mock_app() -> tauri::App<MockRuntime> {
    tauri::test::mock_builder()
        .manage(AppState::new())
        .manage(RecorderState(Mutex::new(
            crate::audio::recorder::AudioRecorder::new(),
        )))
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap()
}

fn drive_to(state: &AppState, target: RecordingState) {
    for phase in [
        RecordingState::Recording,
        RecordingState::Stopping,
        RecordingState::Transcribing,
    ] {
        state.transition_recording_state(phase).unwrap();
        if phase == target {
            return;
        }
    }
    panic!("{target:?} is not on the take path");
}

fn record_payloads(app: &AppHandle<MockRuntime>) -> Arc<Mutex<Vec<serde_json::Value>>> {
    let payloads = Arc::new(Mutex::new(Vec::new()));
    let seen = payloads.clone();
    app.listen("recording-state-changed", move |event| {
        seen.lock()
            .unwrap()
            .push(serde_json::from_str(event.payload()).unwrap());
    });
    payloads
}

fn publish(app: &AppHandle<MockRuntime>) -> Result<Option<u64>, String> {
    let state = app.state::<AppState>();
    let request = state
        .pending_start
        .claim(
            &state,
            StartSource::Hotkey,
            StartPermit::capture_state(&state),
        )
        .expect("a hotkey start is claimable outside Starting/Recording");
    request
        .publish(app)
        .map(|published| published.map(|(generation, _)| generation))
}

fn start_publish_from_a_busy_take_is_a_quiet_no_start_body() {
    for (busy, label) in [
        (RecordingState::Stopping, "stopping"),
        (RecordingState::Transcribing, "transcribing"),
    ] {
        let app = mock_app();
        let payloads = record_payloads(app.handle());
        let owner = publish(app.handle()).unwrap().unwrap();
        let state = app.state::<AppState>();
        drive_to(&state, busy);
        assert_eq!(current_recording_generation(), owner);
        payloads.lock().unwrap().clear();

        let result = publish(app.handle());

        assert_eq!(result, Ok(None), "publish from {label}");
        assert_eq!(state.get_current_state(), busy);
        assert!(payloads.lock().unwrap().is_empty());
        assert_eq!(
            current_recording_generation(),
            owner,
            "the in-flight {label} take stays current"
        );
        assert!(state.capture_interrupts.is_active(owner));
    }
}

#[test]
fn start_publish_from_a_busy_take_is_a_quiet_no_start() {
    isolated(
        "start_publish_from_a_busy_take_is_a_quiet_no_start",
        start_publish_from_a_busy_take_is_a_quiet_no_start_body,
    );
}

fn a_stale_takes_late_error_is_refused_body() {
    let app = mock_app();
    let payloads = record_payloads(app.handle());
    let owner = TakeId::new(publish(app.handle()).unwrap().unwrap());
    let state = app.state::<AppState>();
    let replacement = TakeId::new(crate::commands::audio::begin_recording_generation());
    assert_ne!(owner, replacement);
    payloads.lock().unwrap().clear();

    for from in [
        RecordingState::Idle,
        RecordingState::Starting,
        RecordingState::Recording,
        RecordingState::Stopping,
        RecordingState::Transcribing,
        RecordingState::Error,
    ] {
        state.recording_state.force_set(from).unwrap();

        update_recording_state_for(
            app.handle(),
            Some(owner),
            RecordingState::Error,
            Some("late".into()),
        );

        assert_eq!(state.get_current_state(), from, "from {from:?}");
        assert!(payloads.lock().unwrap().is_empty(), "from {from:?}");
    }

    update_recording_state_for(
        app.handle(),
        Some(replacement),
        RecordingState::Error,
        Some("own".into()),
    );
    assert_eq!(state.get_current_state(), RecordingState::Error);
    let payload = payloads.lock().unwrap().pop().unwrap();
    assert_eq!(payload["error"], "own");
    assert_eq!(payload["generation"], replacement.generation());
}

#[test]
fn a_stale_takes_late_error_is_refused() {
    isolated(
        "a_stale_takes_late_error_is_refused",
        a_stale_takes_late_error_is_refused_body,
    );
}

fn licence_reset_leaves_a_live_take_recording_body() {
    let app = mock_app();
    let generation = publish(app.handle()).unwrap().unwrap();
    let state = app.state::<AppState>();
    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();
    let path = std::path::PathBuf::from("take.wav");
    assert!(state
        .current_recording_path
        .replace(generation, path.clone()));

    // What activation, restore and deactivation do in commands/license.rs.
    assert!(!state.recording_state.reset_if_settled().unwrap());

    assert_eq!(state.get_current_state(), RecordingState::Recording);
    assert_eq!(current_recording_generation(), generation);
    assert!(state.capture_interrupts.is_active(generation));
    assert_eq!(state.current_recording_path.get(generation), Some(path));
    assert!(!state.is_cancellation_requested());
}

#[test]
fn licence_reset_leaves_a_live_take_recording() {
    isolated(
        "licence_reset_leaves_a_live_take_recording",
        licence_reset_leaves_a_live_take_recording_body,
    );
}

fn only_the_owning_take_forces_idle_with_an_error_body() {
    let app = mock_app();
    let payloads = record_payloads(app.handle());
    let stale = TakeId::new(publish(app.handle()).unwrap().unwrap());
    let state = app.state::<AppState>();
    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();
    let owner = TakeId::new(crate::commands::audio::begin_recording_generation());
    payloads.lock().unwrap().clear();

    update_recording_state_for(
        app.handle(),
        Some(stale),
        RecordingState::Idle,
        Some("failed".into()),
    );
    assert_eq!(state.get_current_state(), RecordingState::Recording);
    assert!(payloads.lock().unwrap().is_empty());

    update_recording_state_for(app.handle(), Some(owner), RecordingState::Idle, None);
    assert_eq!(
        state.get_current_state(),
        RecordingState::Recording,
        "without an error the owner's Recording -> Idle is refused"
    );
    assert_eq!(payloads.lock().unwrap().pop().unwrap()["state"], "recording");

    update_recording_state_for(
        app.handle(),
        Some(owner),
        RecordingState::Idle,
        Some("failed".into()),
    );
    assert_eq!(state.get_current_state(), RecordingState::Idle);
    let payload = payloads.lock().unwrap().pop().unwrap();
    assert_eq!(payload["error"], "failed");
    assert_eq!(payload["generation"], owner.generation());
}

#[test]
fn only_the_owning_take_forces_idle_with_an_error() {
    isolated(
        "only_the_owning_take_forces_idle_with_an_error",
        only_the_owning_take_forces_idle_with_an_error_body,
    );
}

fn characterizes_an_older_takes_stop_guard_blocking_a_new_takes_stop_body() {
    use crate::commands::audio::{begin_recording_generation, StopInFlightGuard};
    let state = AppState::new();
    begin_recording_generation();
    // The older take's stop still holds the guard (for example while its
    // kept::handoff runs) after Cancel ended it, and a new take begins.
    let older_stop = StopInFlightGuard::try_acquire(state.stop_in_flight.clone()).unwrap();
    begin_recording_generation();

    assert!(
        StopInFlightGuard::try_acquire(state.stop_in_flight.clone()).is_none(),
        "BUG pinned: the new take's stop is treated as a duplicate"
    );
    drop(older_stop);
    assert!(StopInFlightGuard::try_acquire(state.stop_in_flight.clone()).is_some());
}

#[test]
fn characterizes_an_older_takes_stop_guard_blocking_a_new_takes_stop() {
    isolated(
        "characterizes_an_older_takes_stop_guard_blocking_a_new_takes_stop",
        characterizes_an_older_takes_stop_guard_blocking_a_new_takes_stop_body,
    );
}

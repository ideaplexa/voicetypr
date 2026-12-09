//! Characterization of today's take ownership (VOIC-28 section 1).
//!
//! Each case pins the owned-take behaviour from PR 1.4.
//! The recording generation is process-global, so every case runs in a
//! private child process.
use crate::commands::audio::{current_recording_generation, RecorderState};
use crate::recording::take::TakeId;
use crate::recording::{secure_input::StartPermit, start_source::StartSource};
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
        .map_err(String::from)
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
    assert_eq!(
        payloads.lock().unwrap().pop().unwrap()["state"],
        "recording"
    );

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

fn a_new_takes_stop_is_not_blocked_by_an_older_takes_handoff_body() {
    use crate::commands::audio::{begin_recording_generation, StopInFlightGuard};
    let state = AppState::new();
    let older = begin_recording_generation();
    // The older take's stop still holds the guard (its kept::handoff runs on)
    // after Cancel ended it, and a new take begins.
    let older_stop = StopInFlightGuard::try_acquire(state.stop_in_flight.clone(), older).unwrap();
    let newer = begin_recording_generation();

    let newer_stop = StopInFlightGuard::try_acquire(state.stop_in_flight.clone(), newer)
        .expect("the new take's stop runs");
    assert!(
        StopInFlightGuard::try_acquire(state.stop_in_flight.clone(), newer).is_none(),
        "a second stop of the new take is still a duplicate"
    );
    assert!(
        StopInFlightGuard::try_acquire(state.stop_in_flight.clone(), older).is_none(),
        "the older take cannot take the guard back"
    );

    drop(older_stop);
    assert!(
        StopInFlightGuard::is_held(&state.stop_in_flight),
        "the older handoff finishing does not release the new take's stop"
    );
    drop(newer_stop);
    assert!(!StopInFlightGuard::is_held(&state.stop_in_flight));
}

#[test]
fn a_new_takes_stop_is_not_blocked_by_an_older_takes_handoff() {
    isolated(
        "a_new_takes_stop_is_not_blocked_by_an_older_takes_handoff",
        a_new_takes_stop_is_not_blocked_by_an_older_takes_handoff_body,
    );
}

fn a_stop_snapshots_its_take_in_the_publication_lock_body() {
    use crate::commands::audio::begin_recording_generation;
    use std::sync::mpsc;
    use std::time::Duration;
    let state = Arc::new(AppState::new());
    let older = begin_recording_generation();
    let (entered, publishing) = mpsc::channel();
    // Cancel and a new start publish together under the publication lock.
    let start = {
        let state = state.clone();
        std::thread::spawn(move || {
            state
                .pending_start
                .admit_retry(&state, || {
                    entered.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(100));
                    Ok(begin_recording_generation())
                })
                .unwrap()
        })
    };
    publishing.recv().unwrap();

    let (snapshot, _) = state.pending_start.current_take(&state);
    let newer = start.join().unwrap();

    assert_ne!(older, newer);
    assert_eq!(
        snapshot, newer,
        "a stop never snapshots a take a publication is replacing"
    );
}

#[test]
fn a_stop_snapshots_its_take_in_the_publication_lock() {
    isolated(
        "a_stop_snapshots_its_take_in_the_publication_lock",
        a_stop_snapshots_its_take_in_the_publication_lock_body,
    );
}

fn a_current_take_that_cannot_claim_is_never_stranded_in_stopping_body() {
    use crate::commands::audio::claim_transcription;
    let app = mock_app();
    let state = app.state::<AppState>();
    let owner = publish(app.handle()).unwrap().unwrap();
    drive_to(&state, RecordingState::Stopping);
    // A stray writer (e.g. an older take's watchdog) set the shared flag.
    state.request_cancellation();
    let audio = std::path::Path::new("take.wav");

    assert!(!claim_transcription(app.handle(), owner, audio));
    assert_eq!(state.get_current_state(), RecordingState::Idle);

    // A stale take's failed claim leaves the current take alone.
    let current = publish(app.handle()).unwrap().unwrap();
    drive_to(&state, RecordingState::Stopping);
    state.request_cancellation();
    assert!(!claim_transcription(app.handle(), owner, audio));
    assert_eq!(current_recording_generation(), current);
    assert_eq!(state.get_current_state(), RecordingState::Stopping);
}

#[test]
fn a_current_take_that_cannot_claim_is_never_stranded_in_stopping() {
    isolated(
        "a_current_take_that_cannot_claim_is_never_stranded_in_stopping",
        a_current_take_that_cannot_claim_is_never_stranded_in_stopping_body,
    );
}

fn a_stale_watchdog_cannot_cancel_the_next_take_body() {
    let app = mock_app();
    let state = app.state::<AppState>();
    let older = publish(app.handle()).unwrap().unwrap();
    // A's engines and watchdog hold A's token.
    let older_watchdog = state.cancellation_for(older);
    drive_to(&state, RecordingState::Stopping);
    state.pending_start.begin_cancel(&state);
    update_recording_state_for(
        app.handle(),
        Some(TakeId::new(older)),
        RecordingState::Idle,
        None,
    );
    let newer = publish(app.handle()).unwrap().unwrap();
    let newer_engine = state.cancellation_for(newer);

    // A's deadline passes only now, on another thread.
    std::thread::spawn(move || older_watchdog.cancel())
        .join()
        .unwrap();

    assert!(!newer_engine.is_cancelled());
    assert!(!state.is_take_cancelled(newer));
    assert!(!state.is_cancellation_requested());
    assert!(state.is_take_cancelled(older));
    assert!(
        state.cancellation_for(older).is_cancelled(),
        "a stale take never receives a live token"
    );
}

#[test]
fn a_stale_watchdog_cannot_cancel_the_next_take() {
    isolated(
        "a_stale_watchdog_cannot_cancel_the_next_take",
        a_stale_watchdog_cannot_cancel_the_next_take_body,
    );
}

fn an_engine_timeout_keeps_the_take_and_a_discard_does_not_body() {
    use crate::commands::audio::{delivery_aborted, should_save_recording_audio};
    let app = mock_app();
    let state = app.state::<AppState>();
    let timed_out = publish(app.handle()).unwrap().unwrap();
    let engine = state.cancellation_for(timed_out);

    // The watchdog's deadline passes: the engine is told to stop...
    engine.time_out();
    assert!(engine.is_cancelled());
    // ...but the take is not discarded: its audio is saved and it is delivered
    // to the failure path (History row and kept audio), not dropped.
    assert!(!state.is_take_cancelled(timed_out));
    assert!(!delivery_aborted(
        state.is_take_cancelled(timed_out),
        timed_out
    ));
    assert!(should_save_recording_audio(
        state.is_take_cancelled(timed_out),
        None
    ));

    // A user discard after the timeout still discards the take.
    state.pending_start.begin_cancel(&state);
    assert!(state.is_take_cancelled(timed_out));
    assert!(!should_save_recording_audio(
        state.is_take_cancelled(timed_out),
        None
    ));
}

#[test]
fn an_engine_timeout_keeps_the_take_and_a_discard_does_not() {
    isolated(
        "an_engine_timeout_keeps_the_take_and_a_discard_does_not",
        an_engine_timeout_keeps_the_take_and_a_discard_does_not_body,
    );
}

fn esc_press(state: &AppState, app: &AppHandle<MockRuntime>) {
    use crate::recording::escape_handler::{handle_escape_key_press, EscapeSource};
    tauri::async_runtime::block_on(handle_escape_key_press(
        state,
        app,
        keytrigger::KeyPhase::Pressed,
        EscapeSource::Hook,
    ));
}

fn kept_for_now(state: &AppState, take: u64) -> bool {
    std::thread::sleep(std::time::Duration::from_millis(300));
    !state.is_take_cancelled(take)
}

fn discarded_soon(state: &AppState, take: u64) -> bool {
    for _ in 0..30 {
        if state.is_take_cancelled(take) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

/// MOI-1498: the stop must not forget an Esc pressed while it ran.
fn an_escape_while_stopping_is_finished_by_a_press_in_transcribing_body() {
    let app = mock_app();
    let state = app.state::<AppState>();
    let take = publish(app.handle()).unwrap().unwrap();
    drive_to(&state, RecordingState::Stopping);
    esc_press(&state, app.handle());
    assert!(kept_for_now(&state, take), "one press only arms");

    assert!(crate::commands::audio::stopped_take_is_current(
        &state, take
    ));
    state
        .transition_recording_state(RecordingState::Transcribing)
        .unwrap();
    esc_press(&state, app.handle());
    assert!(
        discarded_soon(&state, take),
        "the press in Transcribing was taken as a new first press"
    );
}

#[test]
fn an_escape_while_stopping_is_finished_by_a_press_in_transcribing() {
    isolated(
        "an_escape_while_stopping_is_finished_by_a_press_in_transcribing",
        an_escape_while_stopping_is_finished_by_a_press_in_transcribing_body,
    );
}

/// An Esc armed on one take never discards the next one.
fn an_escape_armed_on_one_take_only_arms_the_next_body() {
    let app = mock_app();
    let state = app.state::<AppState>();
    let older = publish(app.handle()).unwrap().unwrap();
    drive_to(&state, RecordingState::Stopping);
    esc_press(&state, app.handle());
    state
        .transition_recording_state(RecordingState::Idle)
        .unwrap();

    let newer = publish(app.handle()).unwrap().unwrap();
    assert_ne!(older, newer);
    esc_press(&state, app.handle());
    assert!(kept_for_now(&state, newer));
    assert_eq!(state.get_current_state(), RecordingState::Starting);

    esc_press(&state, app.handle());
    assert!(discarded_soon(&state, newer));
}

#[test]
fn an_escape_armed_on_one_take_only_arms_the_next() {
    isolated(
        "an_escape_armed_on_one_take_only_arms_the_next",
        an_escape_armed_on_one_take_only_arms_the_next_body,
    );
}

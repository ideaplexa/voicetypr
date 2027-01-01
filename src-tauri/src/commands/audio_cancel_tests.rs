use crate::audio::recorder::AudioRecorder;
use crate::commands::audio::{cancel_recording, persist_if_current, RecorderState};
use crate::recording::{
    escape_handler::{dispatch_escape, EscapeSource},
    queue,
    secure_input::StartPermit,
    start_source::StartSource,
    take::TakeId,
};
use crate::{AppState, RecordingState};
use keytrigger::KeyPhase;
use tauri::Manager;

/// Runs the calling test alone in a child process, because the take generation
/// is process-wide and a parallel test's start would supersede this one's.
/// True in the child, which runs the body.
fn in_child() -> bool {
    const CHILD: &str = "VOICETYPR_CANCEL_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

#[test]
fn cancel_respects_the_paste_boundary() {
    if !in_child() {
        return;
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tauri::async_runtime::set(runtime.handle().clone());
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(AppState::new().with_take_limit(2))
        .manage(RecorderState(std::sync::Mutex::new(AudioRecorder::new())))
        .build(context)
        .unwrap();
    let handle = app.handle();
    let state = handle.state::<AppState>();
    let claim = || {
        state
            .pending_start
            .claim(&state, StartSource::Hotkey, StartPermit::capture(handle))
            .unwrap()
    };
    let delivering = |generation| {
        for phase in [RecordingState::Recording, RecordingState::Stopping] {
            state.transition_recording_state(phase).unwrap();
        }
        let ticket = queue::stopped(handle, generation).unwrap();
        state
            .transition_recording_state(RecordingState::Transcribing)
            .unwrap();
        queue::set_phase(handle, generation, queue::Phase::Delivering);
        ticket
    };
    let escape = || {
        for _ in 0..2 {
            dispatch_escape(&state, handle, KeyPhase::Pressed, EscapeSource::Hook);
        }
    };
    runtime.block_on(async {
        let a = claim().publish(handle).unwrap().unwrap().0;
        let ticket = delivering(a);
        let token = state.cancellation_for(a);
        let (resume, wait) = tokio::sync::oneshot::channel();
        let (saved, history) = tokio::sync::oneshot::channel();
        let worker = handle.clone();
        let task = tokio::spawn(async move {
            let _ticket = ticket;
            wait.await.unwrap();
            saved
                .send(persist_if_current(&worker.state::<AppState>(), a, || ()))
                .unwrap();
        });
        queue::track_task(a, task).unwrap();
        assert_eq!(queue::commit_delivery(a), queue::Commit::Paste);
        cancel_recording(handle.clone()).await.unwrap();
        TakeId::new(a).cancel(handle.clone()).await.unwrap();
        let pending = claim();
        escape();
        tokio::task::yield_now().await;
        assert!(!token.is_cancelled());
        assert_eq!(state.get_current_state(), RecordingState::Transcribing);
        assert!(queue::task_in_flight(a));

        let b = pending.publish(handle).unwrap().unwrap().0;
        TakeId::new(a).cancel(handle.clone()).await.unwrap();
        assert!(!state.is_take_cancelled(b));
        resume.send(()).unwrap();
        assert_eq!(history.await.unwrap(), Some(()));

        let ticket = delivering(b);
        let commit = persist_if_current(&state, b, || {
            escape();
            queue::commit_delivery(b)
        });
        assert_eq!(commit, Some(queue::Commit::Cancelled));
        assert!(state.is_take_cancelled(b));
        assert!(!queue::commit_written(b));
        TakeId::new(b).cancel(handle.clone()).await.unwrap();
        drop(ticket);
        let c = claim().publish(handle).unwrap().unwrap().0;
        assert_eq!(queue::commit_delivery(b), queue::Commit::Cancelled);
        assert!(!queue::commit_written(b));
        assert!(!state.is_take_cancelled(c));
    });
}

#[tokio::test]
async fn cancel_if_current_skips_stopping_transcribing_and_stop_guarded_takes() {
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(AppState::new().with_take_limit(2))
        .manage(RecorderState(std::sync::Mutex::new(AudioRecorder::new())))
        .build(context)
        .unwrap();
    let handle = app.handle();
    let state = handle.state::<AppState>();
    let generation = state
        .pending_start
        .claim(&state, StartSource::Hotkey, StartPermit::capture(handle))
        .unwrap()
        .publish(handle)
        .unwrap()
        .unwrap()
        .0;
    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();

    // Normal stop already claimed StopInFlightGuard before switching state.
    let stop_guard =
        crate::StopInFlightGuard::try_acquire(state.stop_in_flight.clone(), generation)
            .expect("stop guard");
    assert!(!TakeId::new(generation)
        .cancel_if_current(handle.clone())
        .await
        .unwrap());
    assert!(!state.is_take_cancelled(generation));
    assert_eq!(state.get_current_state(), RecordingState::Recording);
    drop(stop_guard);

    // Take transitioned to Stopping -> Transcribing: cancel_if_current must leave it untouched.
    state
        .transition_recording_state(RecordingState::Stopping)
        .unwrap();
    assert!(!TakeId::new(generation)
        .cancel_if_current(handle.clone())
        .await
        .unwrap());
    assert!(!state.is_take_cancelled(generation));

    let _ticket = queue::stopped(handle, generation).unwrap();
    state
        .transition_recording_state(RecordingState::Transcribing)
        .unwrap();
    let token = state.cancellation_for(generation);
    assert!(!TakeId::new(generation)
        .cancel_if_current(handle.clone())
        .await
        .unwrap());
    assert!(!token.is_cancelled());
    assert_eq!(state.get_current_state(), RecordingState::Transcribing);
}

#[tokio::test]
async fn silence_discard_clears_tinyasr_live_final_entry() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    if !in_child() {
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().app.windows.clear();
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::new().build())
        .manage(AppState::new())
        .manage(RecorderState(std::sync::Mutex::new(AudioRecorder::new())))
        .build(context)
        .unwrap();
    let handle = app.handle();
    let state = handle.state::<AppState>();
    let generation = state
        .pending_start
        .claim(&state, StartSource::Hotkey, StartPermit::capture(handle))
        .unwrap()
        .publish(handle)
        .unwrap()
        .unwrap()
        .0;
    state
        .transition_recording_state(RecordingState::Recording)
        .unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let _tx = crate::tinyasr::live::FINALS.register(generation, "en", stop.clone(), |_| false);
    assert!(crate::tinyasr::live::FINALS.contains(generation));

    // Reports whether a live recorder was stopped; this app has none running.
    assert!(!TakeId::new(generation)
        .cancel_if_current(handle.clone())
        .await
        .unwrap());
    assert_eq!(state.get_current_state(), RecordingState::Idle);
    assert!(!crate::tinyasr::live::FINALS.contains(generation));
    assert!(stop.load(Ordering::SeqCst));
}

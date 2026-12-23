//! Exercise the actual start command, with only native I/O mocked.
use super::*;
use crate::commands::license::{CachedLicense, RuntimeLicenseCache};
use crate::license::{LicenseState, LicenseStatus};
use crate::recording::{secure_input, start_source::StartSource};
use tauri::test::MockRuntime;

struct BeforeCapture(Mutex<Option<Box<dyn FnOnce() + Send>>>);
struct PillProbe {
    shown: std::sync::mpsc::Sender<()>,
    visible: AtomicBool,
    settled: tokio::sync::Notify,
}

pub(super) fn pill_shown<R: Runtime>(app: &AppHandle<R>) {
    if let Some(probe) = app.try_state::<PillProbe>() {
        probe.visible.store(true, AtomicOrdering::SeqCst);
        probe.shown.send(()).unwrap();
    }
}

pub(super) fn pill_hidden<R: Runtime>(app: &AppHandle<R>) {
    if let Some(probe) = app.try_state::<PillProbe>() {
        probe.visible.store(false, AtomicOrdering::SeqCst);
    }
}

pub(super) fn pill_settled<R: Runtime>(app: &AppHandle<R>) {
    if let Some(probe) = app.try_state::<PillProbe>() {
        probe.settled.notify_one();
    }
}

pub(super) fn before_capture<R: Runtime>(app: &AppHandle<R>) {
    let work = app
        .try_state::<BeforeCapture>()
        .and_then(|hook| hook.0.lock().unwrap().take());
    if let Some(work) = work {
        work();
    }
}

#[derive(Clone, Copy)]
enum Case {
    Interrupted,
    ActiveError,
    Replaced,
    DiskFullAtOpen,
    DiskAdmission,
    IncompleteInQueue,
    HeadlessNanoPreview,
}

fn isolated(name: &str, case: Case) {
    const CHILD: &str = "VOICETYPR_START_COMMAND_REGRESSION_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // Recording generations and feedback ownership are process-global.
        // A private child avoids racing unrelated parallel tests.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "--exact",
                &format!("commands::audio::start_command_tests::{name}"),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout).to_string()
                + &String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run(case));
}

#[test]
fn desktop_start_disk_admission_is_exact_but_cli_is_not_gated() {
    isolated(
        "desktop_start_disk_admission_is_exact_but_cli_is_not_gated",
        Case::DiskAdmission,
    );
}

async fn disk_admission(app: &tauri::App<MockRuntime>, root: &std::path::Path) {
    // The free-space hook is process-global; this regression already runs in
    // a private child, so the guard cannot race another test. A regular file
    // where captures/ belongs proves whether validation let the start proceed:
    // only an unblocked start reaches CaptureFiles::create and fails there.
    std::fs::write(root.join("captures"), b"not a directory").unwrap();
    let start = |source| {
        start_recording(
            app.handle().clone(),
            app.state::<RecorderState>(),
            Some(source),
        )
    };
    let low = crate::recording::storage::START_FREE_BYTES - 1;
    let desktop_low = {
        let _free = crate::recording::storage::override_free_bytes_for_test(Some(low));
        start(StartSource::Hotkey).await
    };
    assert_eq!(
        desktop_low,
        Err("Not enough disk space to record".to_string())
    );

    let cli_low = {
        let _free = crate::recording::storage::override_free_bytes_for_test(Some(low));
        start(StartSource::Cli).await
    };
    assert_eq!(cli_low, Err("Capture storage unavailable".to_string()));

    let file_take_low = {
        let _free = crate::recording::storage::override_free_bytes_for_test(Some(low));
        start(StartSource::FileTake).await
    };
    assert_eq!(
        file_take_low,
        Err("Capture storage unavailable".to_string())
    );

    let desktop_exactly_enough = {
        let _free = crate::recording::storage::override_free_bytes_for_test(Some(
            crate::recording::storage::START_FREE_BYTES,
        ));
        start(StartSource::Hotkey).await
    };
    assert_eq!(
        desktop_exactly_enough,
        Err("Capture storage unavailable".to_string())
    );

    let desktop_unknown = {
        let _free = crate::recording::storage::override_free_bytes_for_test(None);
        start(StartSource::Hotkey).await
    };
    assert_eq!(
        desktop_unknown,
        Err("Capture storage unavailable".to_string())
    );
}

#[test]
fn headless_nano_take_never_admits_live_preview() {
    isolated(
        "headless_nano_take_never_admits_live_preview",
        Case::HeadlessNanoPreview,
    );
}

async fn headless_nano_preview(app: &tauri::App<MockRuntime>) {
    let settings = app.store("settings").unwrap();
    settings.set("transcription_mode", serde_json::json!("live_preview"));
    settings.set("streaming_tap_enabled", serde_json::json!(true));
    settings.set("streaming_engine_enabled", serde_json::json!(true));
    let _armed = crate::recording::headless::arm(crate::recording::headless::Spec {
        feed: crate::audio::file_feed::FileFeed::new(vec![0.0; 4]),
        engine: Some("parakeet".into()),
        model: Some("cohere-transcribe-2-nano-8bit".into()),
        stall_ms: None,
        faults: crate::recording::headless::Faults::default(),
        persist: false,
    })
    .unwrap();
    let state = app.state::<AppState>();
    let (generation, _) = state
        .pending_start
        .claim(
            &state,
            StartSource::FileTake,
            secure_input::StartPermit::capture(app.handle()),
        )
        .unwrap()
        .publish(app.handle())
        .unwrap()
        .unwrap();
    assert!(crate::recording::headless::is(generation));

    let preview = start_cleanup::prepare(app.handle(), generation)
        .expect("the published headless start still owns preparation");
    assert!(
        !preview.live,
        "headless preparation must not admit live preview"
    );
    assert!(
        !state.recording_live_preview.load(AtomicOrdering::SeqCst),
        "headless preparation must leave ordinary batch warmup eligible"
    );

    start_cleanup::abort_start(app.handle(), None, generation).unwrap();
    crate::recording::headless::settled(generation);
    assert!(crate::recording::headless::release(generation).is_some());
}

#[test]
fn a_cut_short_take_settles_now_without_delivering_a_live_prefix_or_overtaking_text() {
    isolated(
        "a_cut_short_take_settles_now_without_delivering_a_live_prefix_or_overtaking_text",
        Case::IncompleteInQueue,
    );
}

async fn incomplete_in_queue(app: &tauri::App<MockRuntime>, root: &std::path::Path) {
    use crate::recording::{kept, queue, storage::CaptureFiles};
    let app = app.handle();
    let state = app.state::<AppState>();
    let stop = || {
        let generation = begin_recording_generation();
        state.begin_take_cancellation(generation);
        state.current_recording_path.begin(generation);
        queue::claim(
            &state,
            generation,
            state.cancellation_for(generation),
            StartSource::Hotkey,
        );
        (generation, queue::stopped(app, generation).unwrap())
    };
    let settings = app.store("settings").unwrap();
    settings.set("save_recordings", false);
    settings.set("save_failed_recordings", false);
    let (a, older) = stop();
    let (b, middle) = stop();
    let files = CaptureFiles::create(root).unwrap();
    let path = files.audio_path();
    assert!(state.current_recording_path.replace(b, path.clone()));
    let writer = CaptureFiles::attach_writer(&path).unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::create(&path, spec).unwrap();
    wav.write_sample(9_i16).unwrap();
    wav.finalize().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let provider = crate::cloud_stt::CloudProvider::Soniox;
    CLOUD_WS_FINAL.lock().unwrap().insert(b, (provider, rx));
    tx.send(Ok("prefix".into())).unwrap();
    let error = "Writer thread failed to finalize within timeout";
    let stopped = kept::judge_stopped_capture(
        Some(&path),
        crate::audio::recorder::stop_error_is_incomplete(error),
        false,
        true,
        true,
        false,
    );
    crate::commands::pill_feedback::with_queue_for_test(|q| q.clear());
    assert!(kept::stop_before_delivery(app, b, Some(middle), &stopped).is_err());
    assert!(
        take_cloud_ws_final(b, crate::cloud_stt::CloudProvider::Soniox)
            .await
            .is_none()
    );
    assert!(queue::is_alive(a) && !queue::is_alive(b));
    assert!(state.current_recording_path.get(b).is_none());
    let notices = crate::commands::pill_feedback::with_queue_for_test(std::mem::take);
    let cards: Vec<_> = notices
        .iter()
        .filter(|(key, _)| *key == "dictation-recovery")
        .collect();
    assert_eq!(cards.len(), 1);
    let card = &cards[0].1;
    assert_eq!(card["kind"], "incomplete");
    assert_eq!(card["retry_ready"], false);
    assert_eq!(card["expires_in_ms"], 600_000);
    assert!(!root.join("failed-recordings").exists());
    let id = card["id"].as_str().unwrap().to_string();
    assert!(kept::retry_kept_dictation(app.clone(), id, None)
        .await
        .is_err());
    assert_eq!(current_recording_generation(), b);
    kept::cancel_generation(app, b);
    drop(writer);
    assert!(!kept::has_generation(b));
    let (c, last) = stop();
    let handle = app.clone();
    let landing =
        tokio::spawn(async move { queue::wait_to_land(&handle, c, queue::Landing::Text).await });
    tokio::task::yield_now().await;
    assert!(!landing.is_finished());
    assert!(queue::wait_to_land(app, a, queue::Landing::Text).await);
    drop(older);
    assert!(tokio::time::timeout(Duration::from_secs(2), landing)
        .await
        .unwrap()
        .unwrap());
    drop(last);
    assert!(!queue::has_unfinished(&state));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!kept::has_generation(b));
    assert!(!root.join("failed-recordings").exists());
}

#[test]
fn disk_full_at_wav_open_refuses_without_starting_or_keeping_a_take() {
    isolated(
        "disk_full_at_wav_open_refuses_without_starting_or_keeping_a_take",
        Case::DiskFullAtOpen,
    );
}

async fn disk_full_at_open(app: &tauri::App<MockRuntime>, root: &std::path::Path) {
    use crate::recording::storage::{start_refusal, CaptureFiles, START_FREE_BYTES};
    let state = app.state::<AppState>();
    let publish = || {
        state
            .pending_start
            .claim(
                &state,
                StartSource::Hotkey,
                secure_input::StartPermit::capture(app.handle()),
            )
            .unwrap()
            .publish(app.handle())
            .unwrap()
            .unwrap()
    };
    assert!(start_refusal(Some(START_FREE_BYTES)).is_none());
    let (generation, interrupt) = publish();
    let files = CaptureFiles::create(root).unwrap();
    assert!(state
        .current_recording_path
        .replace(generation, files.audio_path()));
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let open_error = crate::audio::capture_file::create(
        &files.audio_path(),
        spec,
        crate::audio::capture_file::DiskFaults {
            open: true,
            ..Default::default()
        },
    )
    .err()
    .expect("the faulted WAV open must fail");
    assert!(
        matches!(&open_error, hound::Error::IoError(io) if io.raw_os_error() == Some(if cfg!(windows) { 112 } else { 28 }))
    );
    let recorder = app.state::<RecorderState>();
    let rx = recorder
        .0
        .lock()
        .unwrap()
        .inject_wav_open_failure(open_error);
    let readiness = crate::audio::recorder::wait_for_readiness(rx, &interrupt).await;
    let StartReadinessDecision::Failed(error) = decide_start_readiness(readiness, false) else {
        panic!("WAV open failure must not admit recording");
    };
    assert!(crate::audio::recorder::stop_error_is_disk_full(&error));
    crate::commands::pill_feedback::with_queue_for_test(|queued| queued.clear());
    let result = start_cleanup::fail_start(app.handle(), Some(&files), generation, error, true);
    assert_eq!(
        result.unwrap_err().reason(),
        "Not enough disk space to record"
    );
    assert_eq!(state.get_current_state(), RecordingState::Idle);
    assert!(!recorder.0.lock().unwrap().is_recording());
    assert!(state.current_recording_path.get(generation).is_none());
    assert!(!files.writer_pending());
    assert!(!files.audio_path().exists());
    assert!(!crate::recording::kept::has_generation(generation));
    let notices = crate::commands::pill_feedback::with_queue_for_test(std::mem::take);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].0, "dictation-blocked");
    assert_eq!(notices[0].1["kind"], "disk_full");
    drop(files);
    let (next, interrupt) = publish();
    assert_ne!(next, generation);
    assert!(!interrupt.is_interrupted());
    assert_eq!(state.get_current_state(), RecordingState::Starting);
    start_cleanup::abort_start(app.handle(), None, next).unwrap();
}

#[test]
fn secure_input_storage_failure_restores_the_full_start_command() {
    isolated(
        "secure_input_storage_failure_restores_the_full_start_command",
        Case::Interrupted,
    );
}

#[test]
fn ordinary_storage_failure_still_reports_an_error() {
    isolated(
        "ordinary_storage_failure_still_reports_an_error",
        Case::ActiveError,
    );
}

#[test]
fn retired_storage_failure_cannot_clean_up_a_replacement() {
    isolated(
        "retired_storage_failure_cannot_clean_up_a_replacement",
        Case::Replaced,
    );
}

async fn run(case: Case) {
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    // Absolute identifiers isolate the resolver and Store in this tempdir.
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(AppState::new())
        .manage(RecorderState(Mutex::new(AudioRecorder::new())))
        .build(context)
        .unwrap();
    assert_eq!(app.path().app_data_dir().unwrap(), root.path());
    let settings = app.store("settings").unwrap();
    settings.set("pill_indicator_mode", serde_json::json!("when_recording"));
    settings.set("current_model_engine", serde_json::json!("whisper"));
    settings.set("current_model", serde_json::json!("small.en"));
    let _window =
        tauri::WebviewWindowBuilder::new(&app, "pill", tauri::WebviewUrl::App("pill.html".into()))
            .visible(false)
            .build()
            .unwrap();
    // MockRuntime's is_visible() is a constant true. Observe the actual show/
    // hide dispatches instead; the native rendering itself still needs smoke.
    let (shown, shown_rx) = std::sync::mpsc::channel();
    app.manage(PillProbe {
        shown,
        visible: AtomicBool::new(false),
        settled: tokio::sync::Notify::new(),
    });
    let state = app.state::<AppState>();
    *state.license_cache.write().await =
        RuntimeLicenseCache::Ready(CachedLicense::new(LicenseStatus {
            status: LicenseState::Licensed,
            trial_days_left: None,
            license_type: None,
            expires_at: None,
            verification_state: None,
            verification_expires_at: None,
        }));
    if matches!(case, Case::DiskFullAtOpen) {
        return disk_full_at_open(&app, root.path()).await;
    }
    if matches!(case, Case::DiskAdmission) {
        return disk_admission(&app, root.path()).await;
    }
    if matches!(case, Case::IncompleteInQueue) {
        return incomplete_in_queue(&app, root.path()).await;
    }
    if matches!(case, Case::HeadlessNanoPreview) {
        return headless_nano_preview(&app).await;
    }
    // A real filesystem error, without filling the disk or changing permissions:
    // captures cannot be a directory because a regular file occupies its name.
    std::fs::write(root.path().join("captures"), b"not a directory").unwrap();
    let replacement_path = root.path().join("replacement.wav");
    let replacement_for_hook = replacement_path.clone();
    let hook_app = app.handle().clone();
    app.manage(BeforeCapture(Mutex::new(Some(Box::new(move || {
        let state = hook_app.state::<AppState>();
        let generation = current_recording_generation();
        assert_eq!(state.get_current_state(), RecordingState::Starting);
        assert!(escape_bound(&hook_app));
        assert!(!state.pointer_recording.load(AtomicOrdering::SeqCst));
        // Ensure the command's own early show has happened before the edge.
        shown_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        state.esc_pressed_once.store(true, AtomicOrdering::SeqCst);
        match case {
            Case::DiskAdmission
            | Case::DiskFullAtOpen
            | Case::IncompleteInQueue
            | Case::HeadlessNanoPreview => unreachable!(),
            Case::ActiveError => {}
            Case::Interrupted => {
                let (sender, receiver) = std::sync::mpsc::channel();
                let callback_app = hook_app.clone();
                state
                    .trigger_engine
                    .start_with_source_and_status(
                        Arc::new(keytrigger::engine::MockSource::new(vec![(
                            keytrigger::Msg::Control(keytrigger::Control::SecureInput(true)),
                            Duration::ZERO,
                        )])),
                        |_| {},
                        move |edge| {
                            let state = callback_app.state::<AppState>();
                            let interrupted = secure_input::interrupt_capture(
                                &state,
                                generation,
                                edge.enabled,
                                false,
                            );
                            sender.send(interrupted).unwrap();
                        },
                    )
                    .unwrap();
                let interrupted = receiver.recv_timeout(Duration::from_secs(3));
                state.trigger_engine.stop();
                assert!(interrupted.unwrap());
                assert!(!state.capture_interrupts.is_active(generation));
                assert!(
                    !state.is_cancellation_requested(),
                    "Secure Input uses the own-take latch"
                );
                assert!(secure_input::system_stop_must_yield(
                    Some(generation),
                    generation,
                    state.get_current_state()
                ));
            }
            Case::Replaced => {
                state.cancel_capture(generation);
                update_recording_state(&hook_app, RecordingState::Idle, None);
                let replacement = begin_recording_generation();
                state.current_recording_path.begin(replacement);
                state.capture_files.begin(replacement);
                state.capture_interrupts.begin(replacement);
                state.begin_take_cancellation(replacement);
                std::fs::write(&replacement_for_hook, b"replacement").unwrap();
                assert!(state
                    .current_recording_path
                    .replace(replacement, replacement_for_hook));
                update_recording_state(&hook_app, RecordingState::Starting, None);
                crate::trigger::engine_host::rebuild_engine_bindings_for_generation(
                    &hook_app,
                    replacement,
                );
            }
        }
    })))));
    let result = start_recording(
        app.handle().clone(),
        app.state::<RecorderState>(),
        Some(StartSource::Hotkey),
    )
    .await;
    let probe = app.state::<PillProbe>();
    tokio::time::timeout(Duration::from_secs(3), probe.settled.notified())
        .await
        .unwrap();
    assert!(!app
        .state::<RecorderState>()
        .0
        .lock()
        .unwrap()
        .is_recording());
    assert!(state.pending_stop_requested.lock().unwrap().is_none());
    assert!(state.pending_stop_requested.lock().unwrap().is_none());
    match case {
        Case::DiskAdmission
        | Case::DiskFullAtOpen
        | Case::IncompleteInQueue
        | Case::HeadlessNanoPreview => unreachable!(),
        Case::Interrupted => {
            assert_eq!(result, Ok(false));
            assert_eq!(state.get_current_state(), RecordingState::Idle);
            assert!(!escape_bound(app.handle()));
            assert!(!state.esc_pressed_once.load(AtomicOrdering::SeqCst));
            assert!(state.esc_timeout_handle.lock().unwrap().is_none());
            assert!(!crate::commands::pill_feedback::feedback_owned());
            assert!(state
                .current_recording_path
                .get(current_recording_generation())
                .is_none());
            assert!(!probe.visible.load(AtomicOrdering::SeqCst));
            // A later press can claim a new start, rather than queue another stop.
            assert!(state
                .pending_start
                .claim(
                    &state,
                    StartSource::Hotkey,
                    secure_input::StartPermit::capture(app.handle())
                )
                .is_some());
        }
        Case::ActiveError => {
            assert_eq!(result, Err("Capture storage unavailable".into()));
            assert_eq!(state.get_current_state(), RecordingState::Error);
            assert!(!escape_bound(app.handle()));
        }
        Case::Replaced => {
            assert_eq!(result, Ok(false));
            assert_eq!(state.get_current_state(), RecordingState::Starting);
            assert!(escape_bound(app.handle()));
            assert!(state.esc_pressed_once.load(AtomicOrdering::SeqCst));
            assert_eq!(
                state
                    .current_recording_path
                    .get(current_recording_generation()),
                Some(replacement_path.clone())
            );
            assert_eq!(std::fs::read(replacement_path).unwrap(), b"replacement");
            assert!(probe.visible.load(AtomicOrdering::SeqCst));
        }
    }
}

fn escape_bound(app: &AppHandle<MockRuntime>) -> bool {
    app.state::<AppState>()
        .engine_bindings
        .lock()
        .unwrap()
        .iter()
        .any(|binding| binding.id == "escape-cancel")
}

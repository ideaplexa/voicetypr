//! Real retry/Cancel/Escape command paths; only native decoding/UI are mocked.
use super::*;
use crate::recording::{secure_input::StartPermit, start_source::StartSource};
use crate::{commands::audio::RecorderState, AppState, RecordingState};
use std::sync::{mpsc, Arc};
use tauri::{test::MockRuntime, Listener};

#[path = "kept_delivery_tests.rs"]
mod delivery_tests;
pub(super) use delivery_tests::DeliveryIo;

pub(super) struct Work {
    pub(super) started: tokio::sync::Notify,
    pub(super) finish: tokio::sync::Notify,
    pub(super) result: Mutex<Option<Result<(), String>>>,
    pub(super) selection: RetrySelection,
    /// The audio each decoding attempt was handed.
    pub(super) handed: Mutex<Vec<Vec<u8>>>,
}

pub(super) struct Pause {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}
impl Pause {
    pub(super) fn wait(&self) {
        self.entered.send(()).unwrap();
        self.release
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
    }
}
pub(super) struct DeletePause(pub(super) Arc<Pause>);
struct BeforeIdle(Mutex<Option<Arc<Pause>>>);
pub(super) fn before_idle<R: tauri::Runtime>(app: &AppHandle<R>) {
    let pause = app
        .try_state::<BeforeIdle>()
        .and_then(|hook| hook.0.lock().unwrap().take());
    if let Some(pause) = pause {
        pause.wait();
    }
}
fn pause() -> (Arc<Pause>, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered, receiver) = mpsc::channel();
    let (sender, release) = mpsc::channel();
    (
        Arc::new(Pause {
            entered,
            release: Mutex::new(release),
        }),
        receiver,
        sender,
    )
}

fn publish_start(app: &AppHandle<MockRuntime>) -> u64 {
    let state = app.state::<AppState>();
    state
        .pending_start
        .claim(
            &state,
            StartSource::Hotkey,
            StartPermit::capture_state(&state),
        )
        .unwrap()
        .publish(app)
        .unwrap()
        .unwrap()
        .0
}

#[path = "kept_incomplete_tests.rs"]
mod incomplete_tests;

fn child(name: &str) -> bool {
    const CHILD: &str = "VOICETYPR_RETRY_LIFECYCLE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "--exact",
            &format!("recording::kept::lifecycle_tests::{name}"),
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
    false
}

fn mock_app(root: &Path) -> tauri::App<MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(AppState::new())
        .manage(RecorderState(Mutex::new(
            crate::audio::recorder::AudioRecorder::new(),
        )))
        .manage(Work {
            started: Default::default(),
            finish: Default::default(),
            result: Mutex::new(Some(Ok(()))),
            selection: RetrySelection {
                model: "small.en".into(),
                engine: Some("whisper".into()),
            },
            handed: Default::default(),
        })
        .build(context)
        .unwrap();
    assert_eq!(app.path().app_data_dir().unwrap(), root);
    app
}

struct Fixture {
    app: tauri::App<MockRuntime>,
    id: String,
    path: PathBuf,
    index: PathBuf,
    wav: Vec<u8>,
    metadata: Vec<u8>,
    recovery: serde_json::Value,
    _root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let app = mock_app(root.path());
        let source = root.path().join("capture.wav");
        super::availability_tests::writer(&source)
            .finalize()
            .unwrap();
        let mut store = STORE.lock().unwrap();
        let recovery = store
            .retain(
                &root.path().join(persistent::DIRECTORY),
                &source,
                audio::current_recording_generation(),
                RecoveryKind::CloudFailed,
            )
            .unwrap();
        let id = recovery.id;
        let clip = store
            .clips
            .iter_mut()
            .find(|c| c.recovery.id == id)
            .unwrap();
        clip.recovery.retry_failed = true;
        clip.recovery.engine_short = "Soniox".into();
        clip.recovery
            .set_alternative(Some(("small.en".into(), "whisper".into())));
        clip.retry_selection = Some(RetrySelection {
            model: "original-cloud".into(),
            engine: Some("soniox".into()),
        });
        let recovery = serde_json::to_value(&clip.recovery).unwrap();
        let path = clip.path.clone();
        store.persist(&id);
        drop(store);
        let index = path.with_extension("json");
        Self {
            wav: std::fs::read(&path).unwrap(),
            metadata: std::fs::read(&index).unwrap(),
            app,
            id,
            path,
            index,
            recovery,
            _root: root,
        }
    }

    fn assert_retained(&self) {
        assert_eq!(std::fs::read(&self.path).unwrap(), self.wav);
        assert_eq!(std::fs::read(&self.index).unwrap(), self.metadata);
        let store = STORE.lock().unwrap();
        let clip = store
            .clips
            .iter()
            .find(|c| c.recovery.id == self.id)
            .unwrap();
        assert_eq!(serde_json::to_value(&clip.recovery).unwrap(), self.recovery);
        assert!(!clip.busy);
        assert_eq!(clip.retry_generation, None);
        assert_eq!(
            clip.retry_selection.as_ref().unwrap().model,
            "original-cloud"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        STORE.lock().unwrap().clear();
    }
}

#[test]
fn a_refused_cloud_destination_retries_only_the_restored_provider_after_restart() {
    use crate::commands::settings::Settings;
    use crate::recording::origin::Origin;

    if !child("a_refused_cloud_destination_retries_only_the_restored_provider_after_restart") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let generation = audio::begin_recording_generation();
    let origin = Origin::Cloud("soniox".into());
    origin.clone().bind(generation);
    let capture = changed_cloud_destination(&Origin::for_take(generation)).unwrap();
    assert!(changed_cloud_destination(&Origin::Peer([7; 32])).is_none());
    assert!(changed_cloud_destination(&Origin::Local).is_none());
    assert!(changed_cloud_destination(&Origin::Unknown).is_none());
    let source = root.path().join("capture.wav");
    super::availability_tests::writer(&source)
        .finalize()
        .unwrap();
    let dir = root.path().join(persistent::DIRECTORY);
    let mut store = Store::default();
    let kept = store
        .retain_attempt(&dir, &source, generation, capture, None, None)
        .unwrap();
    assert!(kept.source_changed && !kept.retry_failed);
    assert_eq!(kept.kind, RecoveryKind::CloudFailed);
    assert_eq!(kept.engine_short, "Soniox");
    assert!(kept.alt_engine_id.is_none());
    store.restart_from_disk(&dir);
    let clip = &store.clips[0];
    assert_eq!(clip.recovery.id, kept.id);
    assert!(clip.origin == origin && clip.recovery.source_changed);
    assert!(clip.retry_selection.is_none());
    let allowed = |provider: &str, remote| {
        let settings = Settings {
            current_model: provider.into(),
            current_model_engine: provider.into(),
            ..Default::default()
        };
        RetrySelection::resolve(&settings, clip.recovery.kind, None, None, &[], remote)
            .is_ok_and(|selected| clip.origin.allows_retry(selected.engine.as_deref(), false))
    };
    assert!(!allowed("soniox", true));
    assert!(!allowed("deepgram", false));
    assert!(!allowed("whisper", false));
    assert!(allowed("soniox", false));
    store.clear();
}

async fn cancel_case(escape: bool) {
    for engine in [None, Some("small.en".to_owned())] {
        let fixture = Fixture::new();
        let app = fixture.app.handle();
        let state = app.state::<AppState>();
        let work = app.state::<Work>();
        let retry = retry_kept_dictation(app.clone(), fixture.id.clone(), engine);
        tokio::pin!(retry);
        tokio::select! {
            biased;
            result = &mut retry => panic!("retry did not reach decoding: {result:?}"),
            () = work.started.notified() => {}
        }
        assert_eq!(state.get_current_state(), RecordingState::Transcribing);
        crate::commands::pill_feedback::with_queue_for_test(|queued| queued.clear());
        let states = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = states.clone();
        let state_listener = app.listen("recording-state-changed", move |event| {
            let payload: serde_json::Value = serde_json::from_str(event.payload()).unwrap();
            seen.lock()
                .unwrap()
                .push(payload["state"].as_str().unwrap_or_default().to_owned());
        });
        if escape {
            let idle = Arc::new(tokio::sync::Notify::new());
            let signal = idle.clone();
            let listener = app.listen("recording-state-changed", move |event| {
                let payload: serde_json::Value = serde_json::from_str(event.payload()).unwrap();
                if payload["state"] == "idle" {
                    signal.notify_one();
                }
            });
            super::super::escape_handler::handle_escape_key_press(
                &state,
                app,
                keytrigger::KeyPhase::Pressed,
                super::super::escape_handler::EscapeSource::Hook,
            )
            .await;
            assert_eq!(state.get_current_state(), RecordingState::Transcribing);
            assert!(state
                .esc_pressed_once
                .load(std::sync::atomic::Ordering::SeqCst));
            super::super::escape_handler::handle_escape_key_press(
                &state,
                app,
                keytrigger::KeyPhase::Pressed,
                super::super::escape_handler::EscapeSource::Hook,
            )
            .await;
            tokio::time::timeout(Duration::from_secs(3), idle.notified())
                .await
                .unwrap();
            app.unlisten(listener);
        } else {
            audio::cancel_recording(app.clone()).await.unwrap();
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), &mut retry)
                .await
                .unwrap(),
            Err("Retry discarded".into())
        );
        assert_eq!(state.get_current_state(), RecordingState::Idle);
        app.unlisten(state_listener);
        assert!(
            !states.lock().unwrap().iter().any(|s| s == "error"),
            "a user cancel is not an error: {:?}",
            states.lock().unwrap()
        );
        assert!(!state
            .esc_pressed_once
            .load(std::sync::atomic::Ordering::SeqCst));
        assert!(state.esc_timeout_handle.lock().unwrap().is_none());
        fixture.assert_retained();
        let restored = crate::commands::pill_feedback::with_queue_for_test(|queued| {
            assert!(!queued
                .iter()
                .any(|(event, _)| *event == "kept-dictation-expired"));
            queued
                .iter()
                .rev()
                .find(|(event, payload)| {
                    *event == "dictation-recovery" && payload["id"] == fixture.id
                })
                .map(|(_, payload)| payload.clone())
                .expect("cancelled retry must restore its card")
        });
        for key in [
            "generation",
            "id",
            "kind",
            "engine_short",
            "alt_engine_short",
            "alt_engine_id",
            "retry_ready",
            "retry_failed",
        ] {
            assert_eq!(restored[key], fixture.recovery[key], "{key}");
        }
        assert!(
            restored["expires_in_ms"].as_u64().unwrap()
                <= fixture.recovery["expires_in_ms"].as_u64().unwrap()
        );
        tokio::task::yield_now().await;
    }
}

#[test]
fn cancel_command_keeps_retry_audio_index_and_original_failed_card() {
    if !child("cancel_command_keeps_retry_audio_index_and_original_failed_card") {
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(cancel_case(false));
}

#[test]
fn double_escape_keeps_retry_audio_index_and_original_failed_card() {
    if !child("double_escape_keeps_retry_audio_index_and_original_failed_card") {
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(cancel_case(true));
}

#[test]
fn checked_retry_completion_serializes_idle_before_replacement_start() {
    if !child("checked_retry_completion_serializes_idle_before_replacement_start") {
        return;
    }
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            for succeeds in [true, false] {
                let fixture = Fixture::new();
                let app = fixture.app.handle();
                *app.state::<Work>().result.lock().unwrap() = Some(if succeeds {
                    Ok(())
                } else {
                    Err("engine failed".into())
                });
                let retry =
                    tokio::spawn(retry_kept_dictation(app.clone(), fixture.id.clone(), None));
                app.state::<Work>().started.notified().await;
                let (hook, entered, release) = pause();
                app.manage(BeforeIdle(Mutex::new(Some(hook))));
                app.state::<Work>().finish.notify_one();
                // A has passed its generation check, just before publishing Idle.
                entered.recv_timeout(Duration::from_secs(3)).unwrap();
                let replacement = app.clone();
                let (attempted_tx, attempted_rx) = mpsc::channel();
                let (started_tx, started_rx) = mpsc::channel();
                let start = std::thread::spawn(move || {
                    attempted_tx.send(()).unwrap();
                    started_tx.send(publish_start(&replacement)).unwrap();
                });
                attempted_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let early = started_rx.recv_timeout(Duration::from_millis(100));
                let blocked = matches!(early, Err(mpsc::RecvTimeoutError::Timeout));
                // Always release and join before assertions.
                release.send(()).unwrap();
                let generation = early
                    .unwrap_or_else(|_| started_rx.recv_timeout(Duration::from_secs(3)).unwrap());
                start.join().unwrap();
                let result = retry.await.unwrap();
                assert_eq!(result.is_ok(), succeeds);
                assert!(blocked, "B published between A's check and Idle write");
                let state = app.state::<AppState>();
                assert_eq!(audio::current_recording_generation(), generation);
                assert_eq!(state.get_current_state(), RecordingState::Starting);
                assert!(!state.is_cancellation_requested());
                assert_eq!(
                    state.pending_start.with_active(&state, generation, || true),
                    Some(true)
                );
                assert_eq!(fixture.path.exists(), !succeeds);
                assert_eq!(fixture.index.exists(), !succeeds);
            }
        });
}

#[test]
fn replacement_published_before_completion_survives_cancelled_retry_unwind() {
    if !child("replacement_published_before_completion_survives_cancelled_retry_unwind") {
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let fixture = Fixture::new();
            let app = fixture.app.handle();
            let work = app.state::<Work>();
            let retry = retry_kept_dictation(app.clone(), fixture.id.clone(), None);
            tokio::pin!(retry);
            tokio::select! {
                biased;
                result = &mut retry => panic!("retry did not wait: {result:?}"),
                () = work.started.notified() => {}
            }
            let generation = publish_start(app);
            assert_eq!((&mut retry).await, Err("Retry discarded".into()));
            let state = app.state::<AppState>();
            assert_eq!(state.get_current_state(), RecordingState::Starting);
            assert_eq!(audio::current_recording_generation(), generation);
            assert!(!state.is_cancellation_requested());
            fixture.assert_retained();
        });
}

#[test]
fn delayed_delete_completion_cannot_cancel_or_idle_a_replacement() {
    if !child("delayed_delete_completion_cannot_cancel_or_idle_a_replacement") {
        return;
    }
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let fixture = Fixture::new();
            let app = fixture.app.handle();
            let lease = admission::admit(app, &fixture.id, false, None).unwrap();
            let (hook, entered, release) = pause();
            app.manage(DeletePause(hook));
            let deletion = tokio::spawn(discard_kept_dictation(app.clone(), fixture.id.clone()));
            entered.recv_timeout(Duration::from_secs(3)).unwrap();
            let generation = publish_start(app);
            // Also force the pre-I/O cancellation helper to resume with an old target.
            completion::cancelled(app, Some(lease.generation));
            release.send(()).unwrap();
            deletion.await.unwrap().unwrap();
            let state = app.state::<AppState>();
            assert_eq!(audio::current_recording_generation(), generation);
            assert_eq!(state.get_current_state(), RecordingState::Starting);
            assert!(!state.is_cancellation_requested());
            assert!(
                !fixture.path.exists(),
                "explicit Delete audio still deletes"
            );
            assert!(!fixture.index.exists());
            drop(lease);
        });
}

#[test]
fn shutdown_preserves_retry_audio_and_suppresses_late_state_and_card_publication() {
    if !child("shutdown_preserves_retry_audio_and_suppresses_late_state_and_card_publication") {
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let fixture = Fixture::new();
            let app = fixture.app.handle();
            let work = app.state::<Work>();
            let retry = retry_kept_dictation(app.clone(), fixture.id.clone(), None);
            tokio::pin!(retry);
            tokio::select! {
                biased;
                result = &mut retry => panic!("retry did not wait: {result:?}"),
                () = work.started.notified() => {}
            }
            crate::commands::pill_feedback::with_queue_for_test(|queued| queued.clear());
            let states = Arc::new(Mutex::new(Vec::new()));
            let observed = states.clone();
            let listener = app.listen("recording-state-changed", move |event| {
                observed.lock().unwrap().push(event.payload().to_owned());
            });
            cleanup();
            assert!(STORE.lock().unwrap().closed);
            assert_eq!((&mut retry).await, Err("Retry discarded".into()));
            assert!(states.lock().unwrap().is_empty());
            app.unlisten(listener);
            crate::commands::pill_feedback::with_queue_for_test(
                |queued| assert!(queued.is_empty()),
            );
            assert_eq!(std::fs::read(&fixture.path).unwrap(), fixture.wav);
            assert_eq!(std::fs::read(&fixture.index).unwrap(), fixture.metadata);
        });
}

#[test]
fn late_cancel_after_retry_failure_keeps_the_new_failed_card_and_audio() {
    if !child("late_cancel_after_retry_failure_keeps_the_new_failed_card_and_audio") {
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let fixture = Fixture::new();
            let app = fixture.app.handle();
            let work = app.state::<Work>();
            *work.result.lock().unwrap() = Some(Err("engine failed".into()));
            work.finish.notify_one();
            assert_eq!(
                retry_kept_dictation(app.clone(), fixture.id.clone(), None).await,
                Err("Retry failed; recording remains available until expiry".into())
            );
            assert_eq!(
                app.state::<AppState>().get_current_state(),
                RecordingState::Idle
            );
            let metadata = std::fs::read(&fixture.index).unwrap();
            let recovery = STORE.lock().unwrap().clips[0].recovery.clone();
            assert_eq!(recovery.generation, audio::current_recording_generation());
            audio::cancel_recording(app.clone()).await.unwrap();
            super::super::escape_handler::handle_escape_key_press(
                &app.state::<AppState>(),
                app,
                keytrigger::KeyPhase::Pressed,
                super::super::escape_handler::EscapeSource::Hook,
            )
            .await;
            assert_eq!(std::fs::read(&fixture.path).unwrap(), fixture.wav);
            assert_eq!(std::fs::read(&fixture.index).unwrap(), metadata);
            assert_eq!(STORE.lock().unwrap().clips.len(), 1);
            crate::commands::pill_feedback::with_queue_for_test(|queued| {
                assert!(queued
                    .iter()
                    .any(|(event, payload)| *event == "dictation-recovery"
                        && payload["id"] == fixture.id
                        && payload["generation"] == recovery.generation));
                assert!(!queued
                    .iter()
                    .any(|(event, _)| *event == "kept-dictation-expired"));
            });
        });
}

#[test]
fn a_failure_whose_recording_was_kept_shows_only_the_kept_card() {
    if !child("a_failure_whose_recording_was_kept_shows_only_the_kept_card") {
        return;
    }
    use crate::outcome::{present, Outcome, Scope, TranscribeFailed};
    let fixture = Fixture::new();
    let kept = audio::current_recording_generation();
    let recovery = STORE
        .lock()
        .unwrap()
        .clips
        .iter()
        .find(|clip| clip.recovery.id == fixture.id)
        .unwrap()
        .recovery
        .clone();
    crate::commands::pill_feedback::with_queue_for_test(|queued| queued.clear());

    present(
        fixture.app.handle(),
        Scope::take(kept),
        Outcome::Kept(Box::new(recovery)),
    );
    present(
        fixture.app.handle(),
        Scope::take(kept),
        Outcome::TranscribeFailed(TranscribeFailed {
            retry_from_history: true,
        }),
    );
    let shown = crate::commands::pill_feedback::with_queue_for_test(std::mem::take);
    assert_eq!(
        shown
            .iter()
            .map(|(event, payload)| (*event, payload["generation"].as_u64()))
            .collect::<Vec<_>>(),
        vec![("dictation-recovery", Some(kept))]
    );

    let nothing_kept = audio::begin_recording_generation();
    present(
        fixture.app.handle(),
        Scope::take(nothing_kept),
        Outcome::TranscribeFailed(TranscribeFailed {
            retry_from_history: false,
        }),
    );
    assert_eq!(
        crate::commands::pill_feedback::with_queue_for_test(std::mem::take),
        vec![(
            "island-notice",
            serde_json::json!({ "kind": "transcription_failed" })
        )]
    );
}

#[test]
fn failed_retry_preserves_the_incomplete_warning_across_restart() {
    if !child("failed_retry_preserves_the_incomplete_warning_across_restart") {
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = tempfile::tempdir().unwrap();
            let app = mock_app(root.path());
            let source = root.path().join("cut-short.wav");
            super::availability_tests::writer(&source)
                .finalize()
                .unwrap();
            let dir = root.path().join(persistent::DIRECTORY);
            let kept = STORE
                .lock()
                .unwrap()
                .retain_attempt(
                    &dir,
                    &source,
                    audio::current_recording_generation(),
                    RecoveryKind::Incomplete,
                    None,
                    Some(incomplete::PartialAudio {
                        captured_ms: Some(1),
                        disk_full: true,
                    }),
                )
                .unwrap();
            let work = app.state::<Work>();
            *work.result.lock().unwrap() = Some(Err("decode failed".into()));
            work.finish.notify_one();
            assert!(
                retry_kept_dictation(app.handle().clone(), kept.id.clone(), None)
                    .await
                    .is_err()
            );
            assert_eq!(work.handed.lock().unwrap().len(), 1);
            let mut store = STORE.lock().unwrap();
            store.restart_from_disk(&dir);
            let recovery = &store.clips[0].recovery;
            assert_eq!(recovery.id, kept.id);
            assert_eq!(recovery.kind, RecoveryKind::Incomplete);
            assert!(recovery.partial.unwrap().disk_full);
            assert!(recovery.retry_failed && recovery.retry_ready);
            store.clear();
        });
}

#[test]
fn retrying_an_incomplete_take_transcribes_its_surviving_audio_once() {
    if !child("retrying_an_incomplete_take_transcribes_its_surviving_audio_once") {
        return;
    }
    use std::io::{Seek, SeekFrom, Write};
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = tempfile::tempdir().unwrap();
            let app = mock_app(root.path());
            let app = app.handle();
            let files = super::super::storage::CaptureFiles::create(root.path()).unwrap();
            let source = files.audio_path();
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 16_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(&source, spec).unwrap();
            for sample in 0..2_400_i16 {
                writer.write_sample(sample).unwrap();
            }
            writer.finalize().unwrap();
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .open(&source)
                .unwrap();
            file.seek(SeekFrom::Start(40)).unwrap();
            file.write_all(&[0; 4]).unwrap();
            drop(file);
            files.writer_stopped(false);
            assert_eq!(hound::WavReader::open(&source).unwrap().duration(), 0);
            let stopped = judge_stopped_capture(Some(&source), true, false, true, false, false);
            assert_eq!(stopped.keep, Some(RecoveryKind::Incomplete));
            assert!(matches!(
                stopped.note,
                Some(crate::outcome::Note::WriteFailed {
                    captured_ms: Some(150)
                })
            ));
            let dir = root.path().join(persistent::DIRECTORY);
            let id = STORE
                .lock()
                .unwrap()
                .retain(
                    &dir,
                    &source,
                    audio::current_recording_generation(),
                    stopped.keep.unwrap(),
                )
                .unwrap()
                .id;
            drop(files);
            let path = {
                let mut store = STORE.lock().unwrap();
                store.restart_from_disk(&dir);
                assert_eq!(store.clips.len(), 1);
                let clip = &store.clips[0];
                assert_eq!(clip.recovery.id, id);
                assert_eq!(clip.recovery.kind, RecoveryKind::Incomplete);
                assert!(clip.recovery.retry_ready);
                clip.path.clone()
            };
            let index = path.with_extension("json");
            let kept = std::fs::read(&path).unwrap();
            assert!(index.exists());

            let work = app.state::<Work>();
            assert!(work.handed.lock().unwrap().is_empty());
            work.finish.notify_one();
            assert_eq!(
                retry_kept_dictation(app.clone(), id.clone(), None).await,
                Ok(())
            );
            let handed = std::mem::take(&mut *work.handed.lock().unwrap());
            assert_eq!(handed.len(), 1, "decoded once");
            assert_eq!(handed[0], kept);
            let mut audio = hound::WavReader::new(std::io::Cursor::new(&handed[0])).unwrap();
            assert_eq!(audio.duration(), 2_400);
            assert!(audio.samples::<i16>().map(Result::unwrap).eq(0..2_400_i16));
            // Resolved: nothing is left to deliver a second time.
            assert!(!path.exists() && !index.exists());
            assert!(STORE.lock().unwrap().clips.is_empty());
            assert_eq!(
                app.state::<AppState>().get_current_state(),
                RecordingState::Idle
            );
            assert!(retry_kept_dictation(app.clone(), id.clone(), None)
                .await
                .is_err());
            assert!(work.handed.lock().unwrap().is_empty());
            STORE.lock().unwrap().clear();
        });
}

#[tokio::test]
async fn early_peer_change_keeps_retry_bound_to_the_original_computer() {
    use crate::recording::origin::Origin;
    use crate::remote::settings::{ConnectionStatus, RemoteSettings};
    use tauri::async_runtime::Mutex as AsyncMutex;

    if !child("early_peer_change_keeps_retry_bound_to_the_original_computer") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let app = mock_app(root.path());
    let mut settings = RemoteSettings::default();
    let a = settings.add_connection("a.invalid".into(), 1234, None, None, None);
    let b = settings.add_connection("b.invalid".into(), 1234, None, None, None);
    for (server, peer) in [(&a, [1; 32]), (&b, [2; 32])] {
        settings.update_connection_status(&server.id, ConnectionStatus::Online, None, None);
        settings.observed_peers.insert(server.id.clone(), peer);
    }
    settings.set_active_connection(Some(a.id.clone())).unwrap();
    app.manage(AsyncMutex::new(settings));
    let route = audio::route::TakeRoute::capture(app.handle());
    let origin = Origin::capture(&route, "soniox");
    let generation = audio::begin_recording_generation();
    origin.clone().bind(generation);
    let state = app.state::<AsyncMutex<RemoteSettings>>();
    let capture = {
        let mut settings = state.lock().await;
        let classify = |settings: &RemoteSettings| {
            changed_destination(&origin, same_peer_failure(Some(&route), settings))
        };
        for status in [ConnectionStatus::Offline, ConnectionStatus::AuthFailed] {
            settings.update_connection_status(&a.id, status, None, None);
            settings.observed_peers.insert(a.id.clone(), [1; 32]);
            assert!(classify(&settings).is_none());
            settings.observed_peers.remove(&a.id);
            assert!(classify(&settings).is_none());
            settings.observed_peers.insert(a.id.clone(), [3; 32]);
            assert!(classify(&settings).unwrap().source_changed);
            settings.observed_peers.remove(&a.id);
        }
        settings.update_connection_status(&a.id, ConnectionStatus::Online, None, None);
        assert!(classify(&settings).unwrap().source_changed);
        settings.observed_peers.insert(a.id.clone(), [3; 32]);
        assert!(classify(&settings).unwrap().source_changed);
        settings.observed_peers.insert(a.id.clone(), [1; 32]);
        settings.set_active_connection(None).unwrap();
        assert!(classify(&settings).unwrap().source_changed);
        settings.set_active_connection(Some(b.id.clone())).unwrap();
        classify(&settings).unwrap()
    };
    assert!(capture.source_changed);
    assert_eq!(capture.kind, RecoveryKind::RemoteOffline);
    let source = root.path().join("capture.wav");
    super::availability_tests::writer(&source)
        .finalize()
        .unwrap();
    let dir = root.path().join(persistent::DIRECTORY);
    let mut store = Store::default();
    let kept = store
        .retain_attempt(&dir, &source, generation, capture, None, None)
        .unwrap();
    store.restart_from_disk(&dir);
    let clip = &store.clips[0];
    assert!(clip.origin == origin && clip.recovery.source_changed);
    assert_eq!(clip.recovery.id, kept.id);
    assert!(!clip.recovery.retry_failed && clip.retry_selection.is_none());
    assert_eq!(alternative_for(clip, &[], None), None);
    let local = ("small.en".to_owned(), "whisper".to_owned());
    assert_eq!(
        alternative_for(clip, std::slice::from_ref(&local), Some("small.en")),
        Some(local)
    );
    assert!(clip.origin.check_selected_peer(app.handle()).await.is_err());
    state
        .lock()
        .await
        .set_active_connection(Some(a.id))
        .unwrap();
    clip.origin.check_selected_peer(app.handle()).await.unwrap();
    store.clear();
}

#[tokio::test]
async fn first_peer_veto_keeps_the_original_source_after_restart() {
    use crate::commands::audio::TranscriptionFailure;
    use crate::recording::{island::capture_recovery_for_failure, origin::Origin};
    use crate::remote::client::{RemoteClientError, RemoteEndpoint};
    use crate::remote::settings::{ConnectionStatus, RemoteSettings};
    use crate::transcription::engines::ActiveEngineSelection;
    use tauri::async_runtime::Mutex as AsyncMutex;

    if !child("first_peer_veto_keeps_the_original_source_after_restart") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let app = mock_app(root.path());
    let mut settings = RemoteSettings::default();
    let peer = settings.add_connection("fixture.invalid".into(), 1234, None, None, None);
    settings
        .set_active_connection(Some(peer.id.clone()))
        .unwrap();
    settings.update_connection_status(&peer.id, ConnectionStatus::Online, None, None);
    settings.observed_peers.insert(peer.id.clone(), [7; 32]);
    app.manage(AsyncMutex::new(settings));
    let origin = Origin::Peer([7; 32]);
    let selected = ActiveEngineSelection::Remote {
        server_id: peer.id.clone(),
        server_name: String::new(),
        host: peer.host.clone(),
        port: peer.port,
        password: None,
        fingerprint: None,
        plaintext_allowed: false,
    };
    let check = || origin.check_peer(app.handle(), &peer.id, &peer.host, peer.port);
    check().await.unwrap();
    app.state::<AsyncMutex<RemoteSettings>>()
        .lock()
        .await
        .observed_peers
        .insert(peer.id.clone(), [8; 32]);
    let refusal = TranscriptionFailure::Local {
        code: None,
        message: check().await.unwrap_err(),
    };
    let classify = |failure| capture_recovery_for_failure(failure, &selected).unwrap();
    let capture = classify(&refusal);
    assert_eq!(capture.kind, RecoveryKind::RemoteOffline);
    assert!(capture.source_changed);
    let transport = TranscriptionFailure::Remote(RemoteClientError::ConnectFailed {
        endpoint: RemoteEndpoint::Transcribe,
        detail: crate::recording::origin::REFUSED.into(),
    });
    assert!(!classify(&transport).source_changed);
    assert!(
        !classify(&TranscriptionFailure::Local {
            code: None,
            message: "read failed".into()
        })
        .source_changed
    );
    let generation = audio::begin_recording_generation();
    origin.clone().bind(generation);
    let source = root.path().join("capture.wav");
    super::availability_tests::writer(&source)
        .finalize()
        .unwrap();
    let dir = root.path().join(persistent::DIRECTORY);
    let mut store = Store::default();
    let kept = store
        .retain_attempt(&dir, &source, generation, capture, None, None)
        .unwrap();
    let index = dir.join(format!("{}.json", kept.id));
    let read =
        || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&index).unwrap()).unwrap();
    let before = read();
    assert_eq!(before["recovery"]["source_changed"], true);
    assert!(!before["recovery"].to_string().contains(&peer.host));
    store.restart_from_disk(&dir);
    let clip = &store.clips[0];
    assert_eq!(clip.recovery.id, kept.id);
    assert!(clip.origin == origin && clip.recovery.source_changed);
    assert!(!clip.recovery.retry_failed && clip.retry_selection.is_none());
    assert_eq!(clip.recovery.engine_short, "Your other computer");
    let after = read();
    assert_eq!(before["expires_at_ms"], after["expires_at_ms"]);
    assert_eq!(before["origin"], after["origin"]);
    let local = ("small.en".to_owned(), "whisper".to_owned());
    assert_eq!(
        alternative_for(clip, std::slice::from_ref(&local), Some("small.en")),
        Some(local)
    );
    store.clear();
}

#[test]
fn source_refusal_survives_refresh_without_replacing_the_route_or_the_take() {
    if !child("source_refusal_survives_refresh_without_replacing_the_route_or_the_take") {
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let fixture = Fixture::new();
            let app = fixture.app.handle();
            let work = app.state::<Work>();
            let retry = |engine| retry_kept_dictation(app.clone(), fixture.id.clone(), engine);
            let origin = crate::recording::origin::Origin::Peer([7; 32]);
            {
                let mut store = STORE.lock().unwrap();
                let clip = &mut store.clips[0];
                clip.origin = origin.clone();
                clip.retry_selection = Some(RetrySelection {
                    model: String::new(),
                    engine: None,
                });
                store.persist(&fixture.id);
            }
            let before: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&fixture.index).unwrap()).unwrap();
            *work.result.lock().unwrap() = Some(Err(crate::recording::origin::REFUSED.into()));
            work.finish.notify_one();
            assert_eq!(
                retry(None).await,
                Err(crate::recording::origin::REFUSED.into())
            );
            let after: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&fixture.index).unwrap()).unwrap();
            assert_eq!(before["expires_at_ms"], after["expires_at_ms"]);
            assert_eq!(before["selection"], after["selection"]);
            assert_eq!(after["recovery"]["source_changed"], true);
            assert!(after["recovery"].get("origin").is_none());
            assert!(after["recovery"].get("retry_failed").is_none());
            assert_eq!(fixture.wav, std::fs::read(&fixture.path).unwrap());
            {
                let mut store = STORE.lock().unwrap();
                store.restart_from_disk(fixture.index.parent().unwrap());
                let clip = &store.clips[0];
                assert_eq!(clip.recovery.id, fixture.id);
                assert!(clip.origin == origin && clip.recovery.source_changed);
                assert!(!clip.recovery.retry_failed);
                let local = vec![("small.en".to_owned(), "whisper".to_owned())];
                assert_eq!(alternative_for(clip, &local, None), Some(local[0].clone()));
                let selection = RetrySelection::resolve(
                    &Default::default(),
                    clip.recovery.kind,
                    clip.retry_selection.as_ref(),
                    Some("small.en"),
                    &local,
                    false,
                )
                .unwrap();
                assert!(clip.origin.allows_retry(selection.engine.as_deref(), true));
            }
            *work.result.lock().unwrap() = Some(Err("decode failed".into()));
            work.finish.notify_one();
            assert_eq!(
                retry(Some("small.en".into())).await,
                Err("Retry failed; recording remains available until expiry".into())
            );
            {
                let store = STORE.lock().unwrap();
                let clip = &store.clips[0];
                assert!(clip.recovery.retry_failed && !clip.recovery.source_changed);
                assert_eq!(clip.recovery.id, fixture.id);
            }
            *work.result.lock().unwrap() = Some(Ok(()));
            work.finish.notify_one();
            assert_eq!(retry(Some("small.en".into())).await, Ok(()));
            assert!(!fixture.path.exists());
        });
}

#[test]
fn a_late_cloud_veto_preserves_the_pinned_retry() {
    if !child("a_late_cloud_veto_preserves_the_pinned_retry") {
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            use crate::cloud_stt::CloudProvider::Soniox;
            use crate::remote::settings::{ConnectionStatus, RemoteSettings};
            use tauri::async_runtime::Mutex as AsyncMutex;

            let fixture = Fixture::new();
            let app = fixture.app.handle();
            let work = app.state::<Work>();
            app.manage(AsyncMutex::new(RemoteSettings::default()));
            let settings = app.store("settings").unwrap();
            let check = || audio::route::check_file_cloud(app, Some("soniox"), Soniox);
            let state = app.state::<AsyncMutex<RemoteSettings>>();
            settings.set("current_model_engine", "soniox");
            state.lock().await.direct_provider = audio::route::stored_provider(app);
            assert!(check().await.is_ok());
            {
                let mut store = STORE.lock().unwrap();
                store.clips[0].origin = crate::recording::origin::Origin::Cloud("soniox".into());
                store.persist(&fixture.id);
            }
            let entry = || {
                serde_json::from_slice::<serde_json::Value>(&std::fs::read(&fixture.index).unwrap())
                    .unwrap()
            };
            let before = entry();
            for lan in [false, true] {
                if lan {
                    settings.set("current_model_engine", "soniox");
                    let mut remote = state.lock().await;
                    let server =
                        remote.add_connection("fixture.invalid".into(), 1234, None, None, None);
                    remote.update_connection_status(
                        &server.id,
                        ConnectionStatus::Online,
                        None,
                        None,
                    );
                    remote.set_active_connection(Some(server.id)).unwrap();
                } else {
                    settings.set("current_model_engine", "deepgram");
                }
                state.lock().await.direct_provider = audio::route::stored_provider(app);
                let refusal = check().await.unwrap_err();
                *work.result.lock().unwrap() = Some(Err(refusal));
                work.finish.notify_one();
                assert_eq!(
                    retry_kept_dictation(app.clone(), fixture.id.clone(), None).await,
                    Err(crate::recording::origin::REFUSED.into())
                );
                let after = entry();
                for field in ["origin", "selection", "expires_at_ms"] {
                    assert_eq!(before[field], after[field]);
                }
                assert_eq!(after["recovery"]["id"], fixture.id);
                assert_eq!(after["recovery"]["source_changed"], true);
                assert!(after["recovery"].get("retry_failed").is_none());
                assert!(!after["recovery"].to_string().contains("fixture.invalid"));
            }
            *work.result.lock().unwrap() = Some(Ok(()));
            work.finish.notify_one();
            assert_eq!(
                retry_kept_dictation(app.clone(), fixture.id.clone(), Some("small.en".into()))
                    .await,
                Ok(())
            );
            assert!(!fixture.path.exists());
        });
}

use super::*;
use crate::recording::{queue, storage::CaptureFiles};

fn run(name: &str, test: impl std::future::Future<Output = ()>) {
    if child(&format!("incomplete_tests::{name}")) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test);
    }
}

fn wav(path: &Path, frames: usize, channels: u16) {
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..frames * channels as usize {
        writer.write_sample(i as i16).unwrap();
    }
    writer.finalize().unwrap();
}

fn stop(app: &AppHandle<MockRuntime>, files: &CaptureFiles, pending: bool) -> u64 {
    let state = app.state::<AppState>();
    let generation = audio::begin_recording_generation();
    state.begin_take_cancellation(generation);
    state.current_recording_path.begin(generation);
    let path = files.audio_path();
    assert!(state
        .current_recording_path
        .replace(generation, path.clone()));
    queue::claim(
        &state,
        generation,
        state.cancellation_for(generation),
        StartSource::Hotkey,
    );
    let ticket = queue::stopped(app, generation).unwrap();
    files.writer_stopped(pending);
    let stopped = judge_stopped_capture(Some(&path), true, false, pending, pending, false);
    crate::commands::pill_feedback::with_queue_for_test(|q| q.clear());
    assert!(stop_before_delivery(app, generation, Some(ticket), &stopped).is_err());
    assert!(!queue::is_alive(generation));
    generation
}

#[test]
fn interrupted_lan_take_survives_restart_without_authorizing_the_saved_provider() {
    run(
        "interrupted_lan_take_survives_restart_without_authorizing_the_saved_provider",
        async {
            use crate::commands::audio::route::TakeRoute;
            use crate::recording::origin::{peer, Origin};
            use crate::remote::settings::{ConnectionStatus, RemoteSettings};
            use tauri::async_runtime::Mutex as AsyncMutex;

            let root = tempfile::tempdir().unwrap();
            let app = mock_app(root.path());
            let app = app.handle();
            let state = app.state::<AppState>();
            let mut settings = RemoteSettings::default();
            let c = settings.add_connection("fixture.invalid".into(), 47842, None, None, None);
            let identity = peer(&c, "first-installation").unwrap();
            settings.observed_peers.insert(c.id.clone(), identity);
            settings.set_active_connection(Some(c.id.clone())).unwrap();
            settings.update_connection_status(&c.id, ConnectionStatus::Online, None, None);
            app.manage(AsyncMutex::new(settings));
            let remote = app.state::<AsyncMutex<RemoteSettings>>();
            let generation = audio::begin_recording_generation();
            state.begin_take_cancellation(generation);
            queue::claim(
                &state,
                generation,
                state.cancellation_for(generation),
                StartSource::Hotkey,
            );
            let route = TakeRoute::capture(app);
            Origin::capture(&route, "deepgram").bind(generation);
            let files = CaptureFiles::create(root.path()).unwrap();
            let path = files.audio_path();
            wav(&path, 16_000, 1);
            state.current_recording_path.begin(generation);
            assert!(state
                .current_recording_path
                .replace(generation, path.clone()));
            let ticket = queue::stopped(app, generation).unwrap();
            files.writer_stopped(false);
            let stopped = judge_stopped_capture(Some(&path), true, true, false, false, false);
            assert!(stop_before_delivery(app, generation, Some(ticket), &stopped).is_err());
            drop(files);
            let dir = root.path().join(persistent::DIRECTORY);
            let origin = {
                let mut store = STORE.lock().unwrap();
                assert!(store.clips[0].origin == Origin::Peer(identity));
                let id = store.clips[0].recovery.id.clone();
                let data = std::fs::read_to_string(dir.join(format!("{id}.json"))).unwrap();
                for text in [&c.id, &c.host, "first-installation"] {
                    assert!(!data.contains(text));
                }
                store.restart_from_disk(&dir);
                assert!(store.clips[0].recovery.retry_ready);
                assert!(store.clips[0].origin == Origin::Peer(identity));
                store.clips[0].origin.clone()
            };
            assert!(origin.check_peer(app, &c.id, &c.host, c.port).await.is_ok());
            for changed in ["", "  ", "unknown", "replacement"] {
                assert!(origin.verify_probe(peer(&c, changed)).is_err());
            }
            assert!(origin.verify_probe(Some(identity)).is_ok());
            remote
                .lock()
                .await
                .observed_peers
                .insert(c.id.clone(), peer(&c, "replacement").unwrap());
            assert!(origin
                .check_peer(app, &c.id, &c.host, c.port)
                .await
                .is_err());
            remote
                .lock()
                .await
                .observed_peers
                .insert(c.id.clone(), identity);
            assert!(origin
                .check_peer(app, &c.id, &c.host, c.port + 1)
                .await
                .is_err());
            remote.lock().await.remove_connection(&c.id).unwrap();
            assert!(origin
                .check_peer(app, &c.id, &c.host, c.port)
                .await
                .is_err());
            for engine in ["deepgram", "soniox"] {
                let saved = crate::commands::settings::Settings {
                    current_model_engine: engine.into(),
                    current_model: engine.into(),
                    ..Default::default()
                };
                let stale = RetrySelection::resolve(
                    &saved,
                    RecoveryKind::Incomplete,
                    None,
                    None,
                    &[],
                    false,
                )
                .unwrap();
                assert!(!origin.allows_retry(stale.engine.as_deref(), false));
                assert!(!Origin::Unknown.allows_retry(stale.engine.as_deref(), false));
                assert!(Origin::capture(&TakeRoute::Direct, engine)
                    .allows_retry(stale.engine.as_deref(), false));
            }
            assert!(origin.allows_retry(Some("whisper"), true));
            assert!(STORE.lock().unwrap().clips[0].path.exists());
        },
    );
}

#[test]
fn a_torn_multichannel_size_uses_whole_frames_on_disk() {
    let data = tempfile::tempdir().unwrap();
    let files = CaptureFiles::create(data.path()).unwrap();
    let path = files.audio_path();
    wav(&path, 16_064, 3);
    let mut bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[60..64], b"data");
    bytes[65..68].fill(0);
    std::fs::write(&path, bytes).unwrap();
    files.writer_stopped(false);
    assert_eq!(salvage_stopped_capture(&path), Salvage::Audio(1004));
    assert_eq!(hound::WavReader::open(&path).unwrap().duration(), 16_064);
}

#[test]
fn an_unwritable_index_keeps_the_capture_and_duration_after_a_late_finish() {
    run(
        "an_unwritable_index_keeps_the_capture_and_duration_after_a_late_finish",
        async {
            let root = tempfile::tempdir().unwrap();
            let app = mock_app(root.path());
            let files = CaptureFiles::create(root.path()).unwrap();
            let path = files.audio_path();
            let guard = CaptureFiles::attach_writer(&path).unwrap();
            wav(&path, 16_000, 1);
            drop(guard);
            let dir = root.path().join(persistent::DIRECTORY);
            std::fs::write(&dir, b"unavailable").unwrap();
            let generation = stop(app.handle(), &files, true);
            drop(files);
            assert!(has_generation(generation) && path.exists());
            let mut store = STORE.lock().unwrap();
            let recovery = &store.clips[0].recovery;
            assert!(recovery.unsaved && recovery.retry_ready);
            assert_eq!(recovery.partial.unwrap().captured_ms, Some(1000));
            let id = recovery.id.clone();
            std::fs::remove_file(&dir).unwrap();
            assert!(!store.refresh_incomplete(&id).unwrap().unsaved);
            store.restart_from_disk(&dir);
            assert_eq!(
                store.clips[0].recovery.partial.unwrap().captured_ms,
                Some(1000)
            );
            store.clear();
        },
    );
}

#[test]
fn an_empty_result_is_tagged_before_another_take_can_own_the_pill() {
    run(
        "an_empty_result_is_tagged_before_another_take_can_own_the_pill",
        async {
            let root = tempfile::tempdir().unwrap();
            let app = mock_app(root.path());
            let files = CaptureFiles::create(root.path()).unwrap();
            wav(&files.audio_path(), 0, 1);
            let generation = stop(app.handle(), &files, false);
            let notes = crate::commands::pill_feedback::with_queue_for_test(std::mem::take);
            assert!(notes.iter().any(|(event, payload)| {
                *event == "dictation-note"
                    && payload["generation"] == generation
                    && payload["queued_take"] == true
                    && payload["captured_ms"] == 0
            }));
            assert!(!has_generation(generation));
        },
    );
}

#[test]
fn an_older_empty_writer_still_reports_loss_after_a_new_take() {
    run(
        "an_older_empty_writer_still_reports_loss_after_a_new_take",
        async {
            let root = tempfile::tempdir().unwrap();
            let app = mock_app(root.path());
            let files = CaptureFiles::create(root.path()).unwrap();
            let writer = CaptureFiles::attach_writer(&files.audio_path()).unwrap();
            wav(&files.audio_path(), 0, 1);
            let generation = stop(app.handle(), &files, true);
            assert!(has_generation(generation));
            let next = audio::begin_recording_generation();
            app.state::<AppState>().begin_take_cancellation(next);
            drop(writer);
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let loss = crate::commands::pill_feedback::with_queue_for_test(|q| {
                        q.iter().any(|(event, payload)| {
                            *event == "dictation-note"
                                && payload["generation"] == generation
                                && payload["captured_ms"] == 0
                                && payload["queued_take"] == true
                        })
                    });
                    if loss {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert!(!has_generation(generation));
            assert!(app.state::<Work>().handed.lock().unwrap().is_empty());
        },
    );
}

#[test]
fn a_failed_tombstone_cannot_reissue_a_consumed_recording() {
    run(
        "a_failed_tombstone_cannot_reissue_a_consumed_recording",
        async {
            let root = tempfile::tempdir().unwrap();
            let app = mock_app(root.path());
            let files = CaptureFiles::create(root.path()).unwrap();
            wav(&files.audio_path(), 16000, 1);
            stop(app.handle(), &files, false);
            let (id, path) = {
                let store = STORE.lock().unwrap();
                let clip = &store.clips[0];
                (clip.recovery.id.clone(), clip.path.clone())
            };
            let work = app.state::<Work>();
            let attempt =
                tokio::spawn(retry_kept_dictation(app.handle().clone(), id.clone(), None));
            tokio::time::timeout(Duration::from_secs(2), work.started.notified())
                .await
                .unwrap();
            let index = path.with_extension("json");
            for item in [&index, &path] {
                std::fs::remove_file(item).unwrap();
                std::fs::create_dir(item).unwrap();
            }
            work.finish.notify_one();
            assert!(attempt.await.unwrap().is_ok());
            std::fs::remove_dir(&index).unwrap();
            std::fs::remove_dir(&path).unwrap();
            wav(&path, 16000, 1);
            assert!(with_live_recoveries(|rows| rows.is_empty()));
            assert!(retry_kept_dictation(app.handle().clone(), id, None)
                .await
                .is_err());
            assert_eq!(work.handed.lock().unwrap().len(), 1);
            tokio::time::timeout(Duration::from_secs(3), async {
                while path.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        },
    );
}

#[test]
fn temporary_capture_is_unlinked_on_quit_even_while_the_writer_is_attached() {
    run(
        "temporary_capture_is_unlinked_on_quit_even_while_the_writer_is_attached",
        async {
            let root = tempfile::tempdir().unwrap();
            let app = mock_app(root.path());
            let settings = app.store("settings").unwrap();
            settings.set("save_recordings", false);
            settings.set("save_failed_recordings", false);
            let files = CaptureFiles::create(root.path()).unwrap();
            let path = files.audio_path();
            let _writer = CaptureFiles::attach_writer(&path).unwrap();
            wav(&path, 16_000, 1);
            stop(app.handle(), &files, true);
            cleanup();
            assert!(!path.exists());
            assert!(!root.path().join(persistent::DIRECTORY).exists());
        },
    );
}

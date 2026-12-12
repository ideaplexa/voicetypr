use super::*;
use crate::commands::audio::{
    get_recording_config, start_recording_with_permit, AudioRecorder, RecorderState,
};
use crate::commands::license::{CachedLicense, RuntimeLicenseCache};
use crate::license::{LicenseState, LicenseStatus};
use crate::recording::{deferred_start, secure_input::StartPermit};
use futures_util::poll;
use tauri_plugin_store::StoreExt;

fn profile(root: &tempfile::TempDir) -> tauri::App<tauri::test::MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(crate::AppState::new())
        .manage(RecorderState(std::sync::Mutex::new(AudioRecorder::new())))
        .manage(Mutex::new(RemoteSettings::default()))
        .build(context)
        .unwrap()
}

async fn choose<R: Runtime>(app: &AppHandle<R>, engine: &str) {
    let store = app.store("settings").unwrap();
    store.set("pill_indicator_mode", "never");
    store.set("current_model_engine", engine);
    store.set(
        "current_model",
        if engine == "whisper" { "small" } else { engine },
    );
    store.save().unwrap();
    app.state::<Mutex<RemoteSettings>>()
        .lock()
        .await
        .direct_provider = stored_provider(app);
    crate::commands::audio::invalidate_recording_config_cache(app).await;
}

#[tokio::test]
async fn neither_the_mic_handover_nor_a_license_wait_can_approve_a_different_cloud() {
    let root = tempfile::tempdir().unwrap();
    let app = profile(&root);
    let app = app.handle();
    let state = app.state::<crate::AppState>();
    for original in ["whisper", "soniox"] {
        for during_validation in [false, true] {
            choose(app, original).await;
            *state.license_cache.write().await = RuntimeLicenseCache::Loading;
            let intent = (StartPermit::capture(app), TakeRoute::capture(app));
            let (handover, _) =
                deferred_start::wait_for_mic(app, deferred_start::defer(app), async {
                    if !during_validation {
                        choose(app, "deepgram").await;
                    }
                    true
                })
                .await
                .unwrap();
            let work = deferred_start::start(
                Some(&handover),
                start_recording_with_permit(app.clone(), app.state(), None, intent),
            );
            tokio::pin!(work);
            if during_validation {
                assert!(poll!(&mut work).is_pending());
                choose(app, "deepgram").await;
                *state.license_cache.write().await =
                    RuntimeLicenseCache::Ready(CachedLicense::new(LicenseStatus {
                        status: LicenseState::Licensed,
                        trial_days_left: None,
                        license_type: None,
                        expires_at: None,
                        verification_state: None,
                        verification_expires_at: None,
                    }));
            }
            assert_eq!(work.await.unwrap_err().reason(), SOURCE_CHANGED);
            assert_eq!(state.get_current_state(), crate::RecordingState::Idle);
            assert!(!state.pending_start.cancel());
            let next = TakeRoute::capture(app);
            assert!(next.accepts_engine("deepgram"));
            choose(app, "deepgram").await;
            assert!(next == TakeRoute::read(app).await);
        }
    }
}

#[tokio::test]
async fn a_started_local_take_keeps_its_model_but_not_unrelated_preferences() {
    let root = tempfile::tempdir().unwrap();
    let app = profile(&root);
    let app = app.handle();
    choose(app, "whisper").await;
    let route = TakeRoute::capture(app).at_capture("whisper", "small");
    choose(app, "cohere").await;
    app.store("settings").unwrap().set("speech_language", "hi");
    let mut stop = get_recording_config(app).await.unwrap();
    assert_ne!(stop.speech_language, "hi");
    route.restore_direct(app, &mut stop);
    assert_eq!(
        (
            stop.current_engine.as_str(),
            stop.current_model.as_str(),
            stop.speech_language.as_str()
        ),
        ("whisper", "small", "hi")
    );
    assert!(route
        .destination(&*app.state::<Mutex<RemoteSettings>>().lock().await)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn stale_provider_mirrors_never_authorize_network_or_capture() {
    let root = tempfile::tempdir().unwrap();
    let app = profile(&root);
    let app = app.handle();
    choose(app, "soniox").await;
    let route = TakeRoute::capture(app);
    let cached = get_recording_config(app).await.unwrap();
    assert!(route.admits(app, &cached.current_engine));
    app.store("settings")
        .unwrap()
        .set("current_model_engine", "whisper");
    assert!(!route.admits(app, &cached.current_engine));
    assert!(!current_cloud(app, CloudProvider::Soniox));
    assert!(check_file_cloud(app, Some("soniox"), CloudProvider::Soniox)
        .await
        .is_err());
    choose(app, "whisper").await;
    app.store("settings")
        .unwrap()
        .set("current_model_engine", "soniox");
    assert!(!current_cloud(app, CloudProvider::Soniox));
    assert!(check_file_cloud(app, Some("soniox"), CloudProvider::Soniox)
        .await
        .is_err());
}

#[test]
fn refusing_a_changed_cloud_source_keeps_the_take_without_reporting_a_missing_model() {
    use crate::recording::island::{recovery_for_failure, RecoveryKind};
    use crate::transcription::error::{TranscriptionError, TranscriptionErrorCode};
    let selection = crate::commands::audio::ActiveEngineSelection::Cloud {
        provider: CloudProvider::Soniox,
        model_name: "soniox".into(),
    };
    for message in [CLOUD_CHANGED, crate::recording::origin::REFUSED] {
        let failure = crate::commands::audio::desktop_failure_from_transcription_error(
            TranscriptionError::new(
                TranscriptionErrorCode::EngineUnavailable,
                crate::transcription::TranscriptionSource::DesktopRecording,
                message,
            ),
        );
        assert_eq!(
            recovery_for_failure(&failure, &selection),
            Some(RecoveryKind::CloudFailed)
        );
    }
}

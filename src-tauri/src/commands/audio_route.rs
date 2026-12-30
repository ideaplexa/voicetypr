use crate::cloud_stt::CloudProvider;
use crate::remote::settings::{ConnectionStatus, RemoteSettings, RouteStore, SavedConnection};
use tauri::{async_runtime::Mutex, AppHandle, Manager, Runtime};
use tauri_plugin_store::StoreExt;

pub(super) const SOURCE_CHANGED: &str = "The dictation source changed or is unavailable";
pub(crate) const CLOUD_CHANGED: &str =
    "The transcription source changed. Check Transcription and try again.";

pub(crate) struct DesktopFile {
    pub(super) cancellation: crate::transcription::request::CancellationToken,
    pub(super) first_try: bool,
    pub(super) peer: Option<crate::recording::origin::Origin>,
}

impl DesktopFile {
    pub(super) fn new(
        cancellation: crate::transcription::request::CancellationToken,
        engine: Option<&str>,
        binding: Option<&str>,
    ) -> Result<Self, String> {
        use crate::recording::origin::{Origin, REFUSED};
        let peer = match (engine, binding) {
            (Some(_), None) => None,
            (None, Some(binding)) => {
                let mut bytes = [0; 32];
                hex::decode_to_slice(binding, &mut bytes).map_err(|_| REFUSED)?;
                Some(Origin::Peer(bytes))
            }
            _ => return Err(REFUSED.into()),
        };
        Ok(Self {
            cancellation,
            first_try: false,
            peer,
        })
    }

    pub(crate) fn first_try(
        peer: Option<crate::recording::origin::Origin>,
        cancellation: crate::transcription::request::CancellationToken,
    ) -> Self {
        Self {
            cancellation,
            first_try: true,
            peer,
        }
    }
}

pub(crate) fn stored_provider<R: Runtime>(app: &AppHandle<R>) -> Option<CloudProvider> {
    app.store("settings")
        .ok()
        .and_then(|s| s.get("current_model_engine"))
        .and_then(|v| CloudProvider::from_id(v.as_str()?))
}

pub(crate) fn current_cloud<R: Runtime>(app: &AppHandle<R>, provider: CloudProvider) -> bool {
    stored_provider(app) == Some(provider) && TakeRoute::capture(app) == TakeRoute::Cloud(provider)
}

pub(crate) async fn guard_submissions<R: Runtime, T>(
    app: &AppHandle<R>,
    provider: CloudProvider,
    cancellation: &crate::transcription::request::CancellationToken,
    attempt: impl std::future::Future<Output = T>,
) -> T {
    let app = app.clone();
    let cancellation = cancellation.clone();
    crate::cloud_stt::common::guard_submissions(
        move || !cancellation.is_cancelled() && current_cloud(&app, provider),
        attempt,
    )
    .await
}

pub(crate) async fn check_file_cloud<R: Runtime>(
    app: &AppHandle<R>,
    engine_hint: Option<&str>,
    provider: crate::cloud_stt::CloudProvider,
) -> Result<(), String> {
    let route = TakeRoute::read(app).await;
    if route == TakeRoute::Unconfirmed {
        return Err("Couldn’t read network settings. Choose one in Transcription.".into());
    }
    if route != TakeRoute::Cloud(provider)
        || engine_hint.and_then(crate::cloud_stt::CloudProvider::from_id) != Some(provider)
        || stored_provider(app) != Some(provider)
    {
        return Err(CLOUD_CHANGED.into());
    }
    Ok(())
}

pub(super) fn may_open_cloud<R: Runtime>(app: &AppHandle<R>, generation: u64) -> bool {
    let state = app.state::<crate::AppState>();
    if state.is_take_cancelled(generation) {
        return false;
    }
    let remote = app.state::<Mutex<RemoteSettings>>();
    let Ok(settings) = remote.try_lock() else {
        return false;
    };
    if settings.active_connection_id.is_some() || settings.route_store == RouteStore::Unconfirmed {
        state
            .capture_route
            .replace(generation, TakeRoute::Unavailable);
        return false;
    }
    true
}

#[derive(PartialEq, Eq)]
pub(crate) enum TakeRoute {
    Direct,
    Cloud(CloudProvider),
    CapturedDirect {
        engine: String,
        model: String,
    },
    Remote {
        id: String,
        host: String,
        port: u16,
        peer: Option<[u8; 32]>,
    },
    Busy,
    Unconfirmed,
    Unavailable,
}

impl TakeRoute {
    pub(crate) fn capture<R: Runtime>(app: &AppHandle<R>) -> Self {
        let Some(remote) = app.try_state::<Mutex<RemoteSettings>>() else {
            return Self::Unavailable;
        };
        let Ok(settings) = remote.try_lock() else {
            return Self::Busy;
        };
        Self::from_settings(&settings)
    }

    pub(super) async fn read<R: Runtime>(app: &AppHandle<R>) -> Self {
        let Some(remote) = app.try_state::<Mutex<RemoteSettings>>() else {
            return Self::Unavailable;
        };
        let settings = remote.lock().await;
        Self::from_online_settings(&settings)
    }

    /// Fast synchronous equivalent of `read` when `RemoteSettings` is uncontended.
    /// Returns `None` if the lock is currently held (caller falls back to `read`).
    pub(super) fn try_read<R: Runtime>(app: &AppHandle<R>) -> Option<Self> {
        let Some(remote) = app.try_state::<Mutex<RemoteSettings>>() else {
            return Some(Self::Unavailable);
        };
        let settings = remote.try_lock().ok()?;
        Some(Self::from_online_settings(&settings))
    }

    fn from_online_settings(settings: &RemoteSettings) -> Self {
        if settings
            .get_active_connection()
            .is_some_and(|c| c.status != ConnectionStatus::Online)
        {
            return Self::Unavailable;
        }
        Self::from_settings(settings)
    }

    fn from_settings(settings: &RemoteSettings) -> Self {
        if settings.route_store == RouteStore::Unconfirmed {
            return Self::Unconfirmed;
        }
        match settings.get_active_connection() {
            Some(c) => Self::Remote {
                peer: settings.observed_peers.get(&c.id).copied(),
                id: c.id.clone(),
                host: c.host.clone(),
                port: c.port,
            },
            None if settings.active_connection_id.is_none() => {
                settings.direct_provider.map_or(Self::Direct, Self::Cloud)
            }
            None => Self::Unavailable,
        }
    }

    pub(super) fn confirm(self, current: Self) -> Self {
        if self == current {
            self
        } else {
            Self::Unavailable
        }
    }

    pub(crate) fn direct(&self) -> bool {
        matches!(
            self,
            Self::Direct | Self::Cloud(_) | Self::CapturedDirect { .. }
        )
    }

    pub(crate) fn accepts_engine(&self, engine: &str) -> bool {
        match self {
            Self::Direct => CloudProvider::from_id(engine).is_none(),
            Self::Cloud(expected) => CloudProvider::from_id(engine) == Some(*expected),
            Self::Remote { peer: Some(_), .. } => true,
            _ => false,
        }
    }

    pub(crate) fn admits<R: Runtime>(&self, app: &AppHandle<R>, engine: &str) -> bool {
        self.accepts_engine(engine)
            && match self {
                Self::Cloud(provider) => current_cloud(app, *provider),
                Self::Direct => {
                    stored_provider(app).is_none() && Self::capture(app) == Self::Direct
                }
                _ => true,
            }
    }

    pub(crate) fn at_capture(self, engine: &str, model: &str) -> Self {
        if self.direct() {
            Self::CapturedDirect {
                engine: engine.into(),
                model: model.into(),
            }
        } else {
            self
        }
    }

    pub(super) fn restore_direct<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        config: &mut super::RecordingConfig,
    ) {
        if let Self::CapturedDirect { engine, model } = self {
            if config.current_engine != *engine
                || (config.current_model != *model && CloudProvider::from_id(engine).is_none())
            {
                config.current_model.clone_from(model);
                config.current_engine.clone_from(engine);
                let requested = config.language.requested().to_owned();
                config.language = crate::commands::speech_language::resolve_for_source(
                    app, engine, model, &requested,
                );
                config.speech_language = config.language.used().unwrap_or(&requested).to_owned();
            }
        }
    }

    pub(super) fn destination(
        self,
        settings: &RemoteSettings,
    ) -> Result<Option<SavedConnection>, ()> {
        if matches!(self, Self::CapturedDirect { .. }) && Self::from_settings(settings).direct() {
            return Ok(None);
        }
        match self.confirm(Self::from_settings(settings)) {
            Self::Direct | Self::Cloud(_) => Ok(None),
            Self::Remote { .. } => settings
                .get_active_connection()
                .filter(|c| matches!(c.status, ConnectionStatus::Online))
                .cloned()
                .map(Some)
                .ok_or(()),
            Self::Busy | Self::Unavailable | Self::Unconfirmed | Self::CapturedDirect { .. } => {
                Err(())
            }
        }
    }
}

#[cfg(test)]
#[path = "audio_direct_tests.rs"]
mod direct_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::capture_slot::CaptureSlot;

    fn selected() -> RemoteSettings {
        let mut settings = RemoteSettings::default();
        let server = settings.add_connection("127.0.0.1".into(), 1234, None, None, None);
        settings.observed_peers.insert(
            server.id.clone(),
            crate::recording::origin::peer(&server, "test-machine").unwrap(),
        );
        settings.update_connection_status(&server.id, ConnectionStatus::Online, None, None);
        settings.set_active_connection(Some(server.id)).unwrap();
        settings
    }

    #[tokio::test]
    async fn file_cloud_requires_a_confirmed_current_provider_and_an_explicit_hint() {
        use crate::cloud_stt::CloudProvider::Deepgram;
        use tauri_plugin_store::StoreExt;

        let root = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = root.path().to_str().unwrap().into();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .manage(Mutex::new(selected()))
            .build(context)
            .unwrap();
        let app = app.handle();
        let state = app.state::<Mutex<RemoteSettings>>();
        let store = app.store("settings").unwrap();
        store.set("current_model_engine", "deepgram");
        state.lock().await.direct_provider = stored_provider(app);
        let check = || check_file_cloud(app, Some("deepgram"), Deepgram);
        assert!(check().await.is_err());
        state.lock().await.set_active_connection(None).unwrap();
        assert!(check_file_cloud(app, None, Deepgram).await.is_err());
        assert!(check().await.is_ok());
        state.lock().await.route_store = RouteStore::Unconfirmed;
        assert!(check().await.is_err());
        state.lock().await.confirm_model_choice(
            &["current_model".into(), "current_model_engine".into()],
            "deepgram",
        );
        assert!(check().await.is_ok());
        store.set("current_model_engine", "whisper");
        assert!(check().await.is_err());
    }

    #[tokio::test]
    async fn file_peer_binding_survives_validation_but_not_replacement_under_the_same_id() {
        let app = tauri::test::mock_builder()
            .manage(Mutex::new(selected()))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let app = app.handle();
        let state = app.state::<Mutex<RemoteSettings>>();
        let binding = {
            let settings = state.lock().await;
            let c = settings.get_active_connection().unwrap();
            hex::encode(settings.observed_peers[&c.id])
        };
        assert!(DesktopFile::new(Default::default(), None, None).is_err());
        assert!(DesktopFile::new(Default::default(), None, Some("invalid")).is_err());
        assert!(DesktopFile::new(Default::default(), Some("deepgram"), Some(&binding)).is_err());
        let file = DesktopFile::new(Default::default(), None, Some(&binding)).unwrap();
        let peer = file.peer.unwrap();
        peer.check_selected_peer(app).await.unwrap();
        let mut settings = state.lock().await;
        let c = settings.get_active_connection().unwrap().clone();
        settings.observed_peers.insert(
            c.id.clone(),
            crate::recording::origin::peer(&c, "another-machine").unwrap(),
        );
        drop(settings);
        assert!(peer.check_selected_peer(app).await.is_err());
        assert!(peer.check_peer(app, &c.id, &c.host, c.port).await.is_err());
    }

    #[tokio::test]
    async fn an_online_peer_without_a_known_identity_refuses_before_capture() {
        use crate::commands::audio::{start_recording, AudioRecorder, RecorderState};
        use crate::outcome::{Outcome, Refusal};
        use tauri_plugin_store::StoreExt;

        let root = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = root.path().to_str().unwrap().into();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .manage(crate::AppState::new())
            .manage(RecorderState(std::sync::Mutex::new(AudioRecorder::new())))
            .manage(Mutex::new(selected()))
            .build(context)
            .unwrap();
        let app = app.handle();
        app.store("settings")
            .unwrap()
            .set("pill_indicator_mode", "never");
        let state = app.state::<crate::AppState>();
        app.state::<Mutex<RemoteSettings>>()
            .lock()
            .await
            .observed_peers
            .clear();
        assert!(matches!(
            TakeRoute::capture(app),
            TakeRoute::Remote { peer: None, .. }
        ));
        let (result, shown) =
            crate::outcome::capture(start_recording(app.clone(), app.state(), None)).await;
        assert_eq!(
            result.unwrap_err(),
            "Selected remote unavailable. Reconnect or choose another source."
        );
        assert!(matches!(
            shown.as_slice(),
            [Outcome::Refused(Refusal::NoSource {
                remote_unavailable: true,
                cloud_key_missing: false,
            })]
        ));
        assert_eq!(state.get_current_state(), crate::RecordingState::Idle);
        assert!(!app
            .state::<RecorderState>()
            .0
            .lock()
            .unwrap()
            .is_recording());
        assert!(!state.pending_start.cancel());
    }

    #[tokio::test]
    async fn busy_source_refuses_start_before_waiting_or_publishing_a_take() {
        use crate::commands::audio::{
            start_recording, start_recording_with_permit, AudioRecorder, RecorderState,
        };
        use crate::outcome::{Outcome, StartFailure};
        use futures_util::FutureExt;
        use tauri_plugin_store::StoreExt;

        let root = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = root.path().to_str().unwrap().into();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .manage(crate::AppState::new())
            .manage(RecorderState(std::sync::Mutex::new(AudioRecorder::new())))
            .manage(Mutex::new(RemoteSettings::default()))
            .build(context)
            .unwrap();
        let app = app.handle();
        app.store("settings")
            .unwrap()
            .set("pill_indicator_mode", serde_json::json!("never"));
        let state = app.state::<crate::AppState>();
        let remote = app.state::<Mutex<RemoteSettings>>();
        for settings in [RemoteSettings::default(), selected()] {
            let mut locked = remote.try_lock().unwrap();
            *locked = settings;
            let pending = (
                crate::recording::secure_input::StartPermit::capture(app),
                TakeRoute::capture(app),
            );
            let (result, shown) = crate::outcome::capture(start_recording(
                app.clone(),
                app.state::<RecorderState>(),
                None,
            ))
            .now_or_never()
            .expect("Start waited for routing while the source was busy");
            assert_eq!(result.unwrap_err(), "The dictation source is busy");
            assert!(matches!(
                shown.as_slice(),
                [Outcome::StartFailed(StartFailure::Other)]
            ));
            assert_eq!(state.get_current_state(), crate::RecordingState::Idle);
            assert!(!state.pending_start.cancel());
            assert!(!app
                .state::<RecorderState>()
                .0
                .lock()
                .unwrap()
                .is_recording());
            drop(locked);
            let delayed = start_recording_with_permit(
                app.clone(),
                app.state::<RecorderState>(),
                None,
                pending,
            )
            .now_or_never()
            .expect("a delayed press must not re-read the source");
            assert_eq!(
                delayed.unwrap_err().reason(),
                "The dictation source is busy"
            );
            assert!(!state.pending_start.cancel());
            let next = TakeRoute::capture(app);
            let settings = remote.try_lock().unwrap();
            assert_eq!(
                next.destination(&settings).unwrap().is_some(),
                settings.active_connection_id.is_some()
            );
        }
    }

    #[test]
    fn losing_the_selected_server_never_authorizes_the_saved_cloud_engine() {
        for change in [
            "offline", "unknown", "removed", "cleared", "missing", "replaced", "edited",
        ] {
            for during_start in [true, false] {
                let mut settings = selected();
                let mut route = TakeRoute::from_settings(&settings);
                let id = settings.active_connection_id.clone().unwrap();
                match change {
                    "offline" => settings.update_connection_status(
                        &id,
                        ConnectionStatus::Offline,
                        None,
                        None,
                    ),
                    "unknown" => settings.update_connection_status(
                        &id,
                        ConnectionStatus::Unknown,
                        None,
                        None,
                    ),
                    "removed" => settings.remove_connection(&id).unwrap(),
                    "cleared" => settings.set_active_connection(None).unwrap(),
                    "missing" => settings.saved_connections.clear(),
                    "replaced" => settings = selected(),
                    "edited" => settings.saved_connections[0].port += 1,
                    _ => unreachable!(),
                }
                if during_start {
                    route = route.confirm(TakeRoute::from_settings(&settings));
                }
                assert!(!route.direct(), "{change}");
                assert!(route.destination(&settings).is_err(), "{change}");
            }
        }
    }

    #[tokio::test]
    async fn an_already_changed_route_refuses_the_handed_over_start() {
        use crate::commands::audio::{start_recording_with_permit, AudioRecorder, RecorderState};
        use crate::recording::secure_input::StartPermit;
        use tauri_plugin_store::StoreExt;
        let root = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = root.path().to_str().unwrap().into();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .manage(crate::AppState::new())
            .manage(RecorderState(std::sync::Mutex::new(AudioRecorder::new())))
            .manage(Mutex::new(selected()))
            .build(context)
            .unwrap();
        let app = app.handle();
        app.store("settings")
            .unwrap()
            .set("pill_indicator_mode", serde_json::json!("never"));
        let remote = app.state::<Mutex<RemoteSettings>>();
        let initial = TakeRoute::capture(app);
        let id = remote.lock().await.active_connection_id.clone().unwrap();
        remote
            .lock()
            .await
            .update_connection_status(&id, ConnectionStatus::Offline, None, None);
        assert!(TakeRoute::read(app).await == TakeRoute::Unavailable);
        remote
            .lock()
            .await
            .update_connection_status(&id, ConnectionStatus::Online, None, None);
        assert!(initial == TakeRoute::read(app).await);
        for next in [selected(), RemoteSettings::default()] {
            let press = (StartPermit::capture(app), TakeRoute::capture(app));
            *remote.lock().await = next;
            let result = start_recording_with_permit(app.clone(), app.state(), None, press).await;
            assert_eq!(result.unwrap_err().reason(), SOURCE_CHANGED);
            assert_eq!(
                app.state::<crate::AppState>().get_current_state(),
                crate::RecordingState::Idle
            );
        }
    }

    #[test]
    fn reconnect_keeps_the_same_target_and_next_take_can_use_cloud() {
        let mut settings = selected();
        let id = settings.active_connection_id.clone().unwrap();
        let route = TakeRoute::from_settings(&settings);
        settings.update_connection_status(&id, ConnectionStatus::Offline, None, None);
        let route = route.confirm(TakeRoute::from_settings(&settings));
        assert!(!route.direct());
        settings.update_connection_status(&id, ConnectionStatus::Online, None, None);
        assert!(route
            .destination(&settings)
            .unwrap()
            .is_some_and(|c| c.id == id));

        let slot = CaptureSlot::default();
        slot.begin(1);
        assert!(slot.replace(1, TakeRoute::from_settings(&settings)));
        settings.set_active_connection(None).unwrap();
        slot.begin(2);
        assert!(slot.replace(2, TakeRoute::from_settings(&settings)));
        assert!(!slot.replace(1, TakeRoute::Unavailable));
        assert!(slot.take(1).is_none());
        let next = slot.take(2).unwrap();
        assert!(next.direct());
        assert!(next.destination(&settings).unwrap().is_none());
    }

    #[test]
    fn a_lan_selection_during_device_start_blocks_the_deferred_socket_and_batch() {
        let app = tauri::test::mock_builder()
            .manage(crate::AppState::new())
            .manage(Mutex::new(RemoteSettings::default()))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let state = app.state::<crate::AppState>();
        state.begin_take_cancellation(1);
        let route = &state.capture_route;
        route.begin(1);
        assert!(route.replace(1, TakeRoute::Direct));
        assert!(may_open_cloud(app.handle(), 1));
        let remote = app.state::<Mutex<RemoteSettings>>();
        *remote.blocking_lock() = selected();
        assert!(!may_open_cloud(app.handle(), 1));
        remote.blocking_lock().set_active_connection(None).unwrap();
        assert!(route
            .take(1)
            .unwrap()
            .destination(&remote.blocking_lock())
            .is_err());
        state.request_cancellation();
        assert!(!may_open_cloud(app.handle(), 1));
        state.begin_take_cancellation(2);
        assert!(may_open_cloud(app.handle(), 2));
    }

    #[tokio::test]
    async fn a_waiting_start_cannot_acquire_a_new_destination() {
        use crate::recording::deferred_start::{defer, start, wait_for_mic};
        let app = tauri::test::mock_builder()
            .manage(crate::AppState::new())
            .manage(Mutex::new(RemoteSettings::default()))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let app = app.handle();
        let remote = app.state::<Mutex<RemoteSettings>>();
        for (initial, next) in [
            (selected(), RemoteSettings::default()),
            (selected(), selected()),
            (RemoteSettings::default(), selected()),
        ] {
            *remote.lock().await = initial;
            let route = TakeRoute::capture(app);
            let (handover, _) = wait_for_mic(app, defer(app), async {
                *remote.lock().await = next;
                true
            })
            .await
            .unwrap();
            let route = start(Some(&handover), async {
                route.confirm(TakeRoute::read(app).await)
            })
            .await;
            assert!(!route.direct());
            let settings = remote.lock().await;
            assert!(route.destination(&settings).is_err());
        }

        let route = TakeRoute::capture(app);
        assert!(!route.direct());
        let id = defer(app);
        assert!(app
            .state::<crate::AppState>()
            .pending_start
            .deferred()
            .cancel());
        assert!(wait_for_mic(app, id, async { true }).await.is_none());
        let mut locked = remote.lock().await;
        let unavailable = TakeRoute::capture(app);
        locked.set_active_connection(None).unwrap();
        assert!(unavailable.destination(&locked).is_err());
        drop(locked);
        let next = TakeRoute::capture(app);
        assert!(next.direct());
        let settings = remote.lock().await;
        assert!(next.destination(&settings).unwrap().is_none());
    }
}

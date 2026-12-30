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
#[path = "audio_route_tests.rs"]
mod tests;

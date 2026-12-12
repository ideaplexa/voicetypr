use crate::cloud_stt::CloudProvider;
use crate::commands::audio::route::TakeRoute;
use crate::remote::settings::{ConnectionStatus, RemoteSettings, SavedConnection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{async_runtime::Mutex, AppHandle, Manager, Runtime};

pub(crate) const REFUSED: &str =
    "The original source isn’t available. Reconnect it or choose an on-device model.";

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) enum Origin {
    #[default]
    Unknown,
    Local,
    Cloud(String),
    Peer([u8; 32]),
}

pub(crate) fn peer(server: &SavedConnection, machine: &str) -> Option<[u8; 32]> {
    if machine.trim().is_empty() || machine.trim().eq_ignore_ascii_case("unknown") {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(b"voicetypr.kept.peer.v1");
    for part in [&server.id, &server.host, machine] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.update(server.port.to_le_bytes());
    hash.update(server.created_at.to_le_bytes());
    Some(hash.finalize().into())
}

impl Origin {
    pub(crate) fn capture(route: &TakeRoute, engine: &str) -> Self {
        match route {
            TakeRoute::Cloud(provider) => Self::Cloud(provider.id().into()),
            TakeRoute::Direct => match CloudProvider::from_id(engine) {
                Some(provider) => Self::Cloud(provider.id().into()),
                None => Self::Local,
            },
            TakeRoute::Remote {
                peer: Some(peer), ..
            } => Self::Peer(*peer),
            _ => Self::Unknown,
        }
    }

    pub(crate) fn bind(self, generation: u64) {
        super::queue::with_record(generation, |r| r.origin = self);
    }

    pub(crate) fn for_take(generation: u64) -> Self {
        super::queue::with_record(generation, |r| r.origin.clone()).unwrap_or_default()
    }

    pub(crate) fn allows_retry(&self, engine: Option<&str>, explicit_local: bool) -> bool {
        match engine {
            None => matches!(self, Self::Peer(_)),
            Some("whisper" | "whisper.cpp" | "parakeet") => {
                explicit_local || matches!(self, Self::Local | Self::Unknown)
            }
            Some(id) => matches!(self, Self::Cloud(saved) if saved == id),
        }
    }

    pub(crate) fn verify_probe(&self, observed: Option<[u8; 32]>) -> Result<(), String> {
        if matches!(self, Self::Peer(expected) if Some(*expected) == observed) {
            Ok(())
        } else {
            Err(REFUSED.into())
        }
    }

    pub(crate) async fn check_peer<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        id: &str,
        host: &str,
        port: u16,
    ) -> Result<(), String> {
        let state = app.state::<Mutex<RemoteSettings>>();
        let settings = state.lock().await;
        let Some(c) = settings.get_active_connection() else {
            return Err(REFUSED.into());
        };
        if c.id == id
            && c.host == host
            && c.port == port
            && c.status == ConnectionStatus::Online
            && matches!(self, Self::Peer(expected) if Some(expected) == settings.observed_peers.get(id))
        {
            Ok(())
        } else {
            Err(REFUSED.into())
        }
    }

    pub(crate) async fn check_selected_peer<R: Runtime>(
        &self,
        app: &AppHandle<R>,
    ) -> Result<(), String> {
        let state = app.state::<Mutex<RemoteSettings>>();
        let settings = state.lock().await;
        if settings.get_active_connection().is_some_and(|c| {
            c.status == ConnectionStatus::Online
                && matches!(self, Self::Peer(expected) if Some(expected) == settings.observed_peers.get(&c.id))
        }) {
            Ok(())
        } else {
            Err(REFUSED.into())
        }
    }
}

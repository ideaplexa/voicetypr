use std::time::Instant;

use super::super::http::{count_recent_clients, RECENT_CLIENT_WINDOW};
use super::super::transcription::SharedServerState;
use super::handle::BindingResult;
use super::manager::RemoteServerManager;

/// Information about the sharing status
#[derive(Debug, Clone, serde::Serialize)]
pub struct SharingStatus {
    pub tls_fingerprint: Option<String>,
    /// Whether sharing is currently enabled
    pub enabled: bool,
    /// Port the server is listening on (if enabled)
    pub port: Option<u16>,
    /// Name of the model being shared (if enabled)
    pub model_name: Option<String>,
    /// Server display name (if enabled)
    pub server_name: Option<String>,
    /// Number of active connections (placeholder for future)
    pub active_connections: u32,
    /// Whether authentication is required.
    pub password_configured: bool,
    /// Results of IP binding attempts (shows which addresses are active)
    pub binding_results: Vec<BindingResult>,
}

impl RemoteServerManager {
    /// Get the current sharing status
    pub fn get_status(&self) -> SharingStatus {
        if let Some(handle) = &self.handle {
            let config = self.config.as_ref();
            let active_connections = self
                .client_activity
                .as_ref()
                .and_then(|map| map.lock().ok())
                .map(|mut map| count_recent_clients(&mut map, Instant::now(), RECENT_CLIENT_WINDOW))
                .unwrap_or(0);
            SharingStatus {
                enabled: true,
                tls_fingerprint: Some(handle.tls_fingerprint.clone()),
                port: Some(handle.port),
                model_name: self
                    .shared_state
                    .as_ref()
                    .map(SharedServerState::get_model_name),
                server_name: config.map(|c| c.server_name.clone()),
                active_connections,
                password_configured: config
                    .and_then(|c| c.password.as_deref())
                    .is_some_and(|p| !p.trim().is_empty()),
                binding_results: handle.binding_results.clone(),
            }
        } else {
            SharingStatus {
                enabled: false,
                tls_fingerprint: None,
                port: None,
                model_name: None,
                server_name: None,
                active_connections: 0,
                password_configured: false,
                binding_results: Vec::new(),
            }
        }
    }
}

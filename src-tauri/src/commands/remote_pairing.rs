use crate::remote::{
    client::{self, RemoteServerConnection},
    server::StatusResponse,
};

/// Explicit user choice for an endpoint reviewed in the pairing dialog.
#[derive(serde::Deserialize)]
pub struct TrustChoice {
    pub(super) fingerprint: Option<String>,
    pub(super) plaintext_allowed: bool,
}
impl TrustChoice {
    pub(super) fn pin(&self) -> Result<Option<crate::remote::settings::TlsPin>, String> {
        if self.fingerprint.is_some() == self.plaintext_allowed {
            return Err("Choose one server trust method".into());
        }
        self.fingerprint
            .clone()
            .map(crate::remote::settings::TlsPin::manual)
            .transpose()
    }
    pub(super) fn connection(
        &self,
        host: &str,
        port: u16,
        password: Option<String>,
    ) -> RemoteServerConnection {
        RemoteServerConnection::new(host.into(), port, password)
            .with_trust(self.fingerprint.clone(), self.plaintext_allowed)
    }
}

#[tauri::command]
pub async fn probe_remote_identity(
    host: String,
    port: u16,
    tls_only: bool,
) -> Result<Option<String>, String> {
    client::probe_transport(&host, port, tls_only).await
}

/// Test connection to a remote server by host/port/password (before saving)
/// Returns specific error types: "connection_failed", "auth_failed", or success
#[tauri::command]
pub async fn test_remote_connection(
    trust: Option<TrustChoice>,
    host: String,
    port: u16,
    password: Option<String>,
) -> Result<StatusResponse, String> {
    let trust = trust.ok_or("Verify the server before testing")?;
    trust.pin()?;
    client::test_connection(&trust.connection(&host, port, password))
        .await
        .map_err(|e| e.to_string())
}

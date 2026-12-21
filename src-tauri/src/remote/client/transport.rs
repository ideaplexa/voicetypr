use reqwest::StatusCode;
use serde::Deserialize;
use std::time::Duration;

use super::error::{RemoteClientError, RemoteEndpoint};
use super::http::read_capped_bytes;
use super::types::RemoteServerConnection;

impl RemoteServerConnection {
    pub(super) async fn transport(
        &self,
        endpoint: RemoteEndpoint,
    ) -> Result<Option<rustls::ClientConfig>, RemoteClientError> {
        let refused = |detail: &str| RemoteClientError::ConnectFailed {
            endpoint,
            detail: detail.into(),
        };
        if let Some(pin) = &self.fingerprint {
            return crate::tls::sharing::pinned(pin)
                .map(Some)
                .map_err(|_| refused("Invalid server fingerprint"));
        }
        if probe_transport(&self.host, self.port, false)
            .await
            .map_err(|e| refused(&e))?
            .is_some()
        {
            return Err(refused(
                "Verify the host fingerprint in Edit Server or supply --server-fingerprint.",
            ));
        }
        if !self.plaintext_allowed {
            return Err(refused("Unencrypted server. Explicit consent is required."));
        }
        Ok(None)
    }

    pub(super) async fn builder(
        &self,
        endpoint: RemoteEndpoint,
    ) -> Result<reqwest::ClientBuilder, RemoteClientError> {
        let builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none());
        Ok(match self.transport(endpoint).await? {
            Some(config) => builder.https_only(true).tls_backend_preconfigured(config),
            None => builder,
        })
    }
}

/// A pin can only be replaced by another TLS identity. Never send credentials
/// during discovery, including the legacy protocol check.
pub async fn probe_transport(
    host: &str,
    port: u16,
    tls_only: bool,
) -> Result<Option<String>, String> {
    if rustls::pki_types::ServerName::try_from(host).is_err() {
        return Err("Invalid server address".into());
    }
    if let Some(pin) = crate::tls::sharing::probe(host, port).await {
        return Ok(Some(pin));
    }
    if tls_only {
        return Err("Could not verify the TLS server".into());
    }
    let url = RemoteServerConnection::new(host.into(), port, None).status_url();
    let failed = || "Could not verify legacy server protocol".to_string();
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| failed())?
        .get(url)
        .send()
        .await
        .map_err(|_| failed())?;
    if response.status() == StatusCode::UPGRADE_REQUIRED {
        return Err("Refusing unencrypted access to a TLS server".into());
    }
    // Older Voicetypr hosts (<=2.1.0, protocol v2) return 401 on unauthenticated
    // /status when a sharing password is set. A TLS v3 host answers 426 above,
    // never 401. Return Ok(None) so the UI/CLI can ask for explicit plaintext
    // consent without ever transmitting the password before consent.
    if response.status() == StatusCode::UNAUTHORIZED {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(failed());
    }
    let bytes = read_capped_bytes(response, RemoteEndpoint::Status, 65536, 5000)
        .await
        .map_err(|_| failed())?;
    #[derive(Deserialize)]
    struct LegacyStatus {
        protocol_version: u16,
    }
    let status: LegacyStatus = serde_json::from_slice(&bytes).map_err(|_| failed())?;
    if status.protocol_version >= 3 {
        return Err("Refusing unencrypted access to a TLS server".into());
    }
    Ok(None)
}

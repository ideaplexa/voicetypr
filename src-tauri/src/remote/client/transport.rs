use reqwest::StatusCode;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::error::{RemoteClientError, RemoteEndpoint};
use super::http::read_capped_bytes;
use super::types::RemoteServerConnection;

const MAX_CLIENT_CACHE_ENTRIES: usize = 16;

type ClientCacheKey = (String, u16, String);

static PROBE_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
});

static CLIENT_CACHE: LazyLock<Mutex<HashMap<ClientCacheKey, (Instant, reqwest::Client)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn get_cached_client(key: &ClientCacheKey) -> Option<reqwest::Client> {
    let mut cache = CLIENT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.get_mut(key).map(|(last_used, client)| {
        *last_used = Instant::now();
        client.clone()
    })
}

fn insert_cached_client(key: ClientCacheKey, client: reqwest::Client) {
    let mut cache = CLIENT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if !cache.contains_key(&key) && cache.len() >= MAX_CLIENT_CACHE_ENTRIES {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, (last_used, _))| *last_used)
            .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest);
        }
    }
    cache.insert(key, (Instant::now(), client));
}

impl RemoteServerConnection {
    pub(super) async fn transport(
        &self,
        endpoint: RemoteEndpoint,
    ) -> Result<Option<rustls::ClientConfig>, RemoteClientError> {
        let refused = |detail: &str| RemoteClientError::ConnectFailed {
            endpoint,
            detail: detail.into(),
        };
        if crate::enterprise_policy::current().blocks_network_sharing() {
            return Err(refused(crate::enterprise_policy::NETWORK_SHARING_BLOCKED));
        }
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

    /// Return a pooled pinned-TLS `reqwest::Client` keyed by `(host, port, fingerprint)`
    /// (bounded to 16 entries) so callers can reuse keep-alive connections and apply
    /// per-request timeouts without rebuilding TLS state each call. Legacy plaintext
    /// connections always re-probe TLS upgrades via `builder`.
    #[allow(dead_code)]
    pub(super) async fn cached_client(
        &self,
        endpoint: RemoteEndpoint,
    ) -> Result<reqwest::Client, RemoteClientError> {
        if let Some(pin) = &self.fingerprint {
            let key = (self.host.clone(), self.port, pin.clone());
            if let Some(client) = get_cached_client(&key) {
                return Ok(client);
            }
            let client = self.builder(endpoint).await?.build().map_err(|e| {
                RemoteClientError::RequestBuild {
                    endpoint,
                    detail: e.to_string(),
                }
            })?;
            insert_cached_client(key, client.clone());
            return Ok(client);
        }
        self.builder(endpoint)
            .await?
            .build()
            .map_err(|e| RemoteClientError::RequestBuild {
                endpoint,
                detail: e.to_string(),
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
    if crate::enterprise_policy::current().blocks_network_sharing() {
        return Err(crate::enterprise_policy::NETWORK_SHARING_BLOCKED.into());
    }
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
    let response = PROBE_CLIENT
        .get(url)
        .timeout(Duration::from_secs(5))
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

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn plaintext_transport_always_reprobes_to_detect_tls_upgrades() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/status"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "protocol_version": 2 })),
            )
            .expect(2)
            .mount(&server)
            .await;

        let addr = server.address();
        let mut conn = RemoteServerConnection::new(addr.ip().to_string(), addr.port(), None);
        conn.plaintext_allowed = true;

        assert!(conn.transport(RemoteEndpoint::Transcribe).await.is_ok());
        assert!(conn.transport(RemoteEndpoint::Transcribe).await.is_ok());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[test]
    fn client_cache_is_bounded_to_max_entries() {
        for idx in 0..(MAX_CLIENT_CACHE_ENTRIES + 8) {
            let key = (
                format!("cache-bound-{idx}.local"),
                47842,
                format!("pin-{idx}"),
            );
            insert_cached_client(key, reqwest::Client::new());
        }
        let len = CLIENT_CACHE.lock().unwrap().len();
        assert!(len <= MAX_CLIENT_CACHE_ENTRIES, "cache len={len}");
    }
}

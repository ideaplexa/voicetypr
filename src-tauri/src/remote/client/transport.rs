use reqwest::StatusCode;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::error::{RemoteClientError, RemoteEndpoint};
use super::http::read_capped_bytes;
use super::types::RemoteServerConnection;

const MAX_CLIENT_CACHE_ENTRIES: usize = 16;
const MAX_PROBE_CACHE_ENTRIES: usize = 64;
const PLAINTEXT_PROBE_CACHE_TTL: Duration = Duration::from_secs(60);

type ClientCacheKey = (String, u16, Option<String>);
type ProbeCacheKey = (String, u16);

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

static PLAINTEXT_PROBE_CACHE: LazyLock<Mutex<HashMap<ProbeCacheKey, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn probe_cache_hit(host: &str, port: u16) -> bool {
    let mut cache = PLAINTEXT_PROBE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let key = (host.to_string(), port);
    if let Some(&verified_at) = cache.get(&key) {
        if verified_at.elapsed() < PLAINTEXT_PROBE_CACHE_TTL {
            return true;
        }
        cache.remove(&key);
    }
    false
}

fn record_plaintext_probe(host: &str, port: u16) {
    let mut cache = PLAINTEXT_PROBE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    cache.retain(|_, verified_at| verified_at.elapsed() < PLAINTEXT_PROBE_CACHE_TTL);
    if cache.len() >= MAX_PROBE_CACHE_ENTRIES {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, verified_at)| **verified_at)
            .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest);
        }
    }
    cache.insert((host.to_string(), port), now);
}

/// Evict cached transport probe and pooled HTTP clients for `(host, port)`
/// (e.g., after a connection error or server security upgrade).
#[allow(dead_code)]
pub(super) fn invalidate_transport_cache(host: &str, port: u16) {
    PLAINTEXT_PROBE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(host.to_string(), port));
    CLIENT_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(h, p, _), _| !(h == host && *p == port));
}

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
        if let Some(pin) = &self.fingerprint {
            return crate::tls::sharing::pinned(pin)
                .map(Some)
                .map_err(|_| refused("Invalid server fingerprint"));
        }
        if self.plaintext_allowed && probe_cache_hit(&self.host, self.port) {
            return Ok(None);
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
        record_plaintext_probe(&self.host, self.port);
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

    /// Return a pooled `reqwest::Client` keyed by `(host, port, fingerprint)`
    /// (bounded to 16 entries) so callers can reuse keep-alive connections and
    /// apply per-request timeouts without rebuilding TLS state each call.
    #[allow(dead_code)]
    pub(super) async fn cached_client(
        &self,
        endpoint: RemoteEndpoint,
    ) -> Result<reqwest::Client, RemoteClientError> {
        let key = (self.host.clone(), self.port, self.fingerprint.clone());
        if self.fingerprint.is_some()
            || (self.plaintext_allowed && probe_cache_hit(&self.host, self.port))
        {
            if let Some(client) = get_cached_client(&key) {
                return Ok(client);
            }
        }
        let client =
            self.builder(endpoint)
                .await?
                .build()
                .map_err(|e| RemoteClientError::RequestBuild {
                    endpoint,
                    detail: e.to_string(),
                })?;
        insert_cached_client(key, client.clone());
        Ok(client)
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
        invalidate_transport_cache(host, port);
        return Ok(Some(pin));
    }
    if tls_only {
        invalidate_transport_cache(host, port);
        return Err("Could not verify the TLS server".into());
    }
    let url = RemoteServerConnection::new(host.into(), port, None).status_url();
    let failed = || {
        invalidate_transport_cache(host, port);
        "Could not verify legacy server protocol".to_string()
    };
    let response = PROBE_CLIENT
        .get(url)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| failed())?;
    if response.status() == StatusCode::UPGRADE_REQUIRED {
        invalidate_transport_cache(host, port);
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
        invalidate_transport_cache(host, port);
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
    async fn plaintext_probe_is_cached_and_invalidated_cleanly() {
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
        // Clear any entry from an earlier parallel test that used the same ephemeral port.
        invalidate_transport_cache(&conn.host, conn.port);

        assert!(conn.transport(RemoteEndpoint::Transcribe).await.is_ok());
        // Second call within TTL hits the probe cache (no second /status GET).
        assert!(conn.transport(RemoteEndpoint::Transcribe).await.is_ok());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);

        // Invalidation forces a fresh probe on the next call.
        invalidate_transport_cache(&conn.host, conn.port);
        assert!(conn.transport(RemoteEndpoint::Transcribe).await.is_ok());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
        invalidate_transport_cache(&conn.host, conn.port);
    }

    #[test]
    fn client_cache_is_bounded_to_max_entries() {
        for idx in 0..(MAX_CLIENT_CACHE_ENTRIES + 8) {
            let key = (format!("cache-bound-{idx}.local"), 47842, None);
            insert_cached_client(key, reqwest::Client::new());
        }
        let len = CLIENT_CACHE.lock().unwrap().len();
        assert!(len <= MAX_CLIENT_CACHE_ENTRIES, "cache len={len}");
    }
}

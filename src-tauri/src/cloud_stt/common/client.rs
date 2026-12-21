use super::error::{classify_reqwest_err, is_transient, log_http_body, SttError};

/// Authorization header scheme for a provider's REST API.
#[derive(Clone, Copy)]
pub(in crate::cloud_stt) enum AuthScheme {
    /// `Authorization: Bearer <key>`
    Bearer,
    /// `Authorization: Token <key>` (Deepgram)
    Token,
}

/// Total deadline for a single cloud STT **transcription/upload/poll** request.
///
/// This MUST be at least as large as the largest deadline a caller hands a
/// cloud request, so that the caller's shared deadline — never reqwest — is
/// what bounds a legitimately long upload. The transcription executor wraps
/// cloud calls in `tokio::time::timeout` using a watchdog budget clamped to
/// 30 min (`transcription_watchdog_budget`, MAX_SECONDS = 30 * 60). The
/// previous hard-coded 120 s cap fired *before* that budget for every request
/// (the floor is 180 s), dropping valid long-file jobs as `SttError::Timeout`.
/// Matching the 30 min ceiling makes the executor/poll budget the binding
/// deadline while still bounding a request that connects but never responds
/// for the direct (non-executor) upload callers and each individual Soniox
/// poll request.
///
/// Only transcription traffic uses this; validation uses the much shorter
/// [`VALIDATE_TIMEOUT`] — see [`build_client`].
pub(super) const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// Short, interactive deadline for an API-key **validation** GET.
///
/// Validation hits a tiny authenticated listing endpoint that answers in well
/// under a second. A connected-but-unresponsive endpoint must fail fast rather
/// than pin the validation command for the transcription budget: `get_validate`
/// retries a transient timeout once via `with_retry`, so the shared 30-min
/// client would have held a hung endpoint for ~1 hour. This stays far below
/// [`REQUEST_TIMEOUT`] so that risk cannot occur on the validation path.
const VALIDATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Build an HTTPS-only reqwest client with the given per-request deadline.
fn build_client(timeout: std::time::Duration) -> reqwest::Client {
    let builder = reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(std::time::Duration::from_secs(15));
    // Cloud STT sends an API key (Authorization header) and the raw audio in
    // the request body, so the client must never speak plaintext HTTP. Force
    // HTTPS so a misconfigured — or future user-supplied — base URL cannot
    // leak them. reqwest's https_only has no loopback carve-out, and loopback
    // HTTP is used only by the in-tree wiremock tests, so the guard is compiled
    // out under cfg(test) to keep those tests green.
    #[cfg(not(test))]
    let builder = builder.https_only(true);
    builder.build().unwrap_or_else(|_| reqwest::Client::new())
}

#[cfg(not(test))]
static SHARED_CLIENT: std::sync::LazyLock<reqwest::Client> =
    std::sync::LazyLock::new(|| build_client(REQUEST_TIMEOUT));

pub(in crate::cloud_stt) fn http_client() -> reqwest::Client {
    #[cfg(test)]
    {
        // Wiremock servers use ephemeral ports that can be recycled between
        // parallel tests. Isolate their connection pools so a stale keep-alive
        // socket cannot reach a later server that inherited the same port.
        build_client(REQUEST_TIMEOUT)
    }
    #[cfg(not(test))]
    {
        SHARED_CLIENT.clone()
    }
}

// Fire-and-forget: warm the shared pool's DNS+TCP+TLS for `origin`; result ignored.
pub(in crate::cloud_stt) async fn warm_origin(origin: &str) {
    let _ = http_client()
        .head(origin)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await;
}

/// The per-request deadline applied to **validation** traffic. Production uses
/// [`VALIDATE_TIMEOUT`]; tests may shrink it via
/// [`set_validate_timeout_override`] so the behavioral timeout regression test
/// runs in milliseconds instead of waiting on the full 30 s.
fn validate_request_timeout() -> std::time::Duration {
    #[cfg(test)]
    {
        if let Some(ms) = VALIDATE_TIMEOUT_OVERRIDE.with(|c| c.get()) {
            return std::time::Duration::from_millis(ms);
        }
    }
    VALIDATE_TIMEOUT
}

// Test seam: shrink the validation request deadline (millisecond precision).
#[cfg(test)]
thread_local! {
    static VALIDATE_TIMEOUT_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(super) fn set_validate_timeout_override(ms: Option<u64>) {
    VALIDATE_TIMEOUT_OVERRIDE.with(|c| c.set(ms));
}

pub(in crate::cloud_stt) fn validation_client() -> reqwest::Client {
    build_client(validate_request_timeout())
}

pub(in crate::cloud_stt) async fn with_retry<T, F, Fut>(mut op: F) -> Result<T, SttError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, SttError>>,
{
    match op().await {
        Ok(v) => Ok(v),
        Err(e) if is_transient(&e) => {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            op().await
        }
        Err(e) => Err(e),
    }
}

/// Validate a key with a GET request to an authenticated listing endpoint.
pub(in crate::cloud_stt) async fn get_validate(
    url: &str,
    scheme: AuthScheme,
    key: &str,
    provider_name: &str,
) -> Result<(), SttError> {
    let client = validation_client();
    with_retry(|| {
        let client = client.clone();
        async move {
            let req = match scheme {
                AuthScheme::Bearer => client.get(url).bearer_auth(key),
                AuthScheme::Token => client
                    .get(url)
                    .header("Authorization", format!("Token {}", key)),
            };
            let resp = req.send().await.map_err(|e| classify_reqwest_err(&e))?;
            if resp.status().is_success() {
                Ok(())
            } else {
                Err(log_http_body(resp, provider_name).await)
            }
        }
    })
    .await
}

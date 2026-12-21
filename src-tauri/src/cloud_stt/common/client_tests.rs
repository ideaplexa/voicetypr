use super::{get_validate, warm_origin, AuthScheme, SttError};
use std::time::{Duration, Instant};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn get_validate_succeeds_on_200() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .and(header("authorization", "Bearer k"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    get_validate(
        &format!("{}/models", server.uri()),
        AuthScheme::Bearer,
        "k",
        "Groq",
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn get_validate_maps_auth_error_without_retry() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;

    let error = get_validate(
        &format!("{}/models", server.uri()),
        AuthScheme::Bearer,
        "k",
        "Groq",
    )
    .await
    .unwrap_err();

    assert!(matches!(error, SttError::Auth));
    assert_eq!(error.message("Groq"), "Invalid Groq API key");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn get_validate_retries_500_once_then_returns_server() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(500))
        .expect(2)
        .mount(&server)
        .await;

    let error = get_validate(
        &format!("{}/models", server.uri()),
        AuthScheme::Bearer,
        "k",
        "Groq",
    )
    .await
    .unwrap_err();

    assert!(matches!(error, SttError::Server));
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}
#[test]
fn http_request_timeout_never_preempts_executor_budget() {
    // The executor clamps its cloud watchdog budget to [180s, 30 min] via
    // transcription_watchdog_budget. The HTTP client's total request
    // timeout must be >= that ceiling so a legitimately long upload is
    // bounded by the executor's shared deadline — never killed early by
    // reqwest (the previous 120s cap dropped long jobs as SttError::Timeout
    // before the budget elapsed).
    let max_budget = crate::commands::audio::transcription_watchdog_budget(Some(u64::MAX));
    assert!(
        super::REQUEST_TIMEOUT >= max_budget,
        "HTTP request timeout ({:?}) must be >= the max executor budget ({max_budget:?})",
        super::REQUEST_TIMEOUT
    );
    // And it must remain a real, generous finite deadline for direct callers.
    assert!(super::REQUEST_TIMEOUT.as_secs() >= 30 * 60);
}

#[tokio::test]
async fn get_validate_bounded_by_short_deadline_not_transcription_budget() {
    // Regression: validation used the shared 30-min transcription client,
    // so a connected-but-unresponsive validation endpoint held the
    // validation command for ~1 h (`with_retry` doubles the budget on the
    // transient Timeout). Validation must now use a short, interactive
    // deadline.
    //
    // We shrink that deadline via the test seam and point get_validate at a
    // server that accepts the connection but delays its answer far past the
    // deadline. The call must surface SttError::Timeout well within the
    // transcription budget. If get_validate were reverted to http_client()
    // (30-min client) this would hang until the 5 s outer timeout fails the
    // test — so this genuinely guards the fix.
    super::set_validate_timeout_override(Some(500));
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
        .expect(2) // a transient Timeout is retried once
        .mount(&server)
        .await;

    let start = Instant::now();
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        get_validate(
            &format!("{}/models", server.uri()),
            AuthScheme::Bearer,
            "k",
            "Groq",
        ),
    )
    .await;
    super::set_validate_timeout_override(None);

    let elapsed = start.elapsed();
    let err = outcome
        .expect("validation must return under the short deadline, not hang")
        .unwrap_err();
    assert!(matches!(err, SttError::Timeout), "got {err:?}");
    // Two attempts (500 ms deadline each) plus a 400 ms backoff land far
    // below the 30-min transcription budget.
    assert!(
        elapsed < Duration::from_secs(5),
        "validation took {elapsed:?}; the short deadline is not in effect"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn warm_origin_sends_head_and_is_nonfatal_on_error() {
    // 200: the HEAD goes out on the shared client and completes (not a no-op).
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    warm_origin(&server.uri()).await;
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // 500: fire-and-forget swallows the non-2xx; still exactly one request.
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    warm_origin(&server.uri()).await;
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[test]
fn samples_encode_as_little_endian_s16() {
    // 1 == 0x0001 -> [0x01, 0x00]; -1 == 0xFFFF -> [0xFF, 0xFF]; 256 -> [0x00, 0x01].
    assert_eq!(
        super::samples_to_le_bytes(&[1, -1, 256]),
        vec![1, 0, 255, 255, 0, 1]
    );
    assert!(super::samples_to_le_bytes(&[]).is_empty());
}

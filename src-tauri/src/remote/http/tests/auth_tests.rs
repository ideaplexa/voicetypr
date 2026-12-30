use super::support::*;

// ------------------------------------------------------------------------
// Auth regression: empty configured password / empty provided key (#1)
// ------------------------------------------------------------------------

#[test]
fn auth_matches_rejects_empty_strings() {
    // `"" == ""` must never authorize; an empty key/value is never a credential.
    assert!(!auth_matches("", ""));
    assert!(!auth_matches("", "secret"));
    assert!(!auth_matches("secret", ""));
    assert!(auth_matches("secret", "secret"));
}

#[tokio::test]
async fn transcribe_rejects_empty_configured_password_with_empty_key() {
    // A configured-but-empty password (`Some("")`) plus an empty X-Voicetypr-Key
    // must NOT authorize via `"" == ""`. Fail closed with 401.
    let ctx = Arc::new(PasswordedControlContext {
        password: String::new(),
        model_name: "base.en".to_string(),
        allow_model_control: true,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("content-type", "audio/wav")
        .header(AUTH_HEADER, "")
        .body(vec![0u8; 32])
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 401);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "unauthorized");
}

#[tokio::test]
async fn transcribe_rejects_empty_configured_password_with_no_key() {
    // No key against an empty configured password: still 401 (never treated as open).
    let ctx = Arc::new(PasswordedControlContext {
        password: String::new(),
        model_name: "base.en".to_string(),
        allow_model_control: true,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("content-type", "audio/wav")
        .body(vec![0u8; 32])
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn transcribe_rejects_empty_provided_key_for_nonempty_password() {
    // An empty X-Voicetypr-Key must never authorize a non-empty password.
    let ctx = Arc::new(PasswordedControlContext {
        password: "secret".to_string(),
        model_name: "base.en".to_string(),
        allow_model_control: true,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("content-type", "audio/wav")
        .header(AUTH_HEADER, "")
        .body(vec![0u8; 32])
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn repeated_bad_keys_trigger_429_with_retry_after_and_valid_key_resets() {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    let ctx = Arc::new(PasswordedControlContext {
        password: "secret".to_string(),
        model_name: "base.en".to_string(),
        allow_model_control: true,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let attacker = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)), 50000);
    let other_peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 6)), 50001);

    // 4 bad attempts, then 1 valid attempt: counter resets.
    for _ in 0..4 {
        let resp = warp::test::request()
            .method("GET")
            .path("/api/v1/status")
            .remote_addr(attacker)
            .header(AUTH_HEADER, "wrong")
            .reply(&routes)
            .await;
        assert_eq!(resp.status(), 401);
    }

    let ok_resp = warp::test::request()
        .method("GET")
        .path("/api/v1/status")
        .remote_addr(attacker)
        .header(AUTH_HEADER, "secret")
        .reply(&routes)
        .await;
    assert_eq!(ok_resp.status(), 200);

    // Now 5 consecutive bad attempts across status/transcribe/control all get 401...
    for attempt in 0..5 {
        let resp = if attempt % 2 == 0 {
            warp::test::request()
                .method("GET")
                .path("/api/v1/status")
                .remote_addr(attacker)
                .header(AUTH_HEADER, "wrong")
                .reply(&routes)
                .await
        } else {
            warp::test::request()
                .method("POST")
                .path("/api/v1/transcribe")
                .remote_addr(attacker)
                .header("content-type", "audio/wav")
                .header(AUTH_HEADER, "wrong")
                .body(vec![0u8; 32])
                .reply(&routes)
                .await
        };
        assert_eq!(resp.status(), 401, "attempt {attempt} should be 401");
    }

    // ...and the 6th attempt from the same IP is locked out with 429 + Retry-After.
    let locked = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .remote_addr(attacker)
        .header("content-type", "audio/wav")
        .header(AUTH_HEADER, "secret")
        .body(vec![0u8; 32])
        .reply(&routes)
        .await;
    assert_eq!(locked.status(), 429);
    let retry_after: u64 = locked
        .headers()
        .get("retry-after")
        .expect("429 response must include Retry-After header")
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&retry_after));

    // A different IP is unaffected by the attacker's lockout.
    let peer_resp = warp::test::request()
        .method("GET")
        .path("/api/v1/status")
        .remote_addr(other_peer)
        .header(AUTH_HEADER, "secret")
        .reply(&routes)
        .await;
    assert_eq!(peer_resp.status(), 200);
}

#[test]
fn retry_after_rounds_fractional_seconds_upward() {
    use crate::remote::http::AuthRateLimiter;
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::{Duration, Instant};

    let limiter = AuthRateLimiter::new();
    let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 42));
    let t0 = Instant::now();

    for _ in 0..5 {
        limiter.record_failure_at(ip, t0);
    }

    // 59.8s remaining must report 60, not 59.
    assert_eq!(
        limiter.check_locked_out_at(ip, t0 + Duration::from_millis(200)),
        Some(60)
    );
    // Exact whole second (59.0s remaining) reports 59.
    assert_eq!(
        limiter.check_locked_out_at(ip, t0 + Duration::from_secs(1)),
        Some(59)
    );
    // Sub-second remainder (1ms left) rounds up to 1.
    assert_eq!(
        limiter.check_locked_out_at(ip, t0 + Duration::from_millis(59_999)),
        Some(1)
    );
    // Once the 60s window expires, the IP is unlocked.
    assert_eq!(
        limiter.check_locked_out_at(ip, t0 + Duration::from_secs(60)),
        None
    );
}

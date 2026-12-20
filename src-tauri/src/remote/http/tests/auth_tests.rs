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

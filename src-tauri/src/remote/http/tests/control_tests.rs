use super::support::*;

#[tokio::test]
async fn test_control_models_requires_password_when_unconfigured() {
    let ctx = Arc::new(MockContext);
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("GET")
        .path("/api/v1/control/models")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 403);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "control_requires_password");
}

#[tokio::test]
async fn test_control_models_rejects_missing_password() {
    let ctx = Arc::new(PasswordedControlContext {
        password: "secret".to_string(),
        model_name: "base.en".to_string(),
        allow_model_control: true,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("GET")
        .path("/api/v1/control/models")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn test_control_models_patch_rejects_missing_password_before_body() {
    let ctx = Arc::new(PasswordedControlContext {
        password: "secret".to_string(),
        model_name: "base.en".to_string(),
        allow_model_control: true,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("PATCH")
        .path("/api/v1/control/models")
        .header("content-type", "application/json")
        .body(vec![b'a'; MAX_CONTROL_BODY_BYTES as usize + 1])
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 401);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "unauthorized");
}

#[tokio::test]
async fn test_control_models_get_returns_snapshot_with_auth() {
    let ctx = Arc::new(PasswordedControlContext {
        password: "secret".to_string(),
        model_name: "base.en".to_string(),
        allow_model_control: true,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("GET")
        .path("/api/v1/control/models")
        .header(AUTH_HEADER, "secret")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    let body: RemoteModelControlSnapshot = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.current.id, "base.en");
    assert!(!body.available.is_empty());
}

#[tokio::test]
async fn test_control_models_patch_validates_unknown_model() {
    let ctx = Arc::new(PasswordedControlContext {
        password: "secret".to_string(),
        model_name: "base.en".to_string(),
        allow_model_control: true,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("PATCH")
        .path("/api/v1/control/models")
        .header(AUTH_HEADER, "secret")
        .header("content-type", "application/json")
        .body(r#"{"model":"missing","engine":"whisper"}"#)
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 400);
}

#[tokio::test]
async fn test_control_models_patch_updates_model_with_auth() {
    let ctx = Arc::new(PasswordedControlContext {
        password: "secret".to_string(),
        model_name: "base.en".to_string(),
        allow_model_control: true,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("PATCH")
        .path("/api/v1/control/models")
        .header(AUTH_HEADER, "secret")
        .header("content-type", "application/json")
        .body(r#"{"model":"large-v3-turbo","engine":"whisper"}"#)
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    let body: RemoteModelControlSnapshot = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.current.id, "large-v3-turbo");
}
#[tokio::test]
async fn test_control_models_rejects_when_host_opt_in_disabled() {
    let ctx = Arc::new(PasswordedControlContext {
        password: "secret".to_string(),
        model_name: "base.en".to_string(),
        allow_model_control: false,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("GET")
        .path("/api/v1/control/models")
        .header(AUTH_HEADER, "secret")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 403);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "model_control_disabled");
}

#[tokio::test]
async fn test_control_models_patch_rejects_when_host_opt_in_disabled() {
    let ctx = Arc::new(PasswordedControlContext {
        password: "secret".to_string(),
        model_name: "base.en".to_string(),
        allow_model_control: false,
    });
    let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

    let response = warp::test::request()
        .method("PATCH")
        .path("/api/v1/control/models")
        .header(AUTH_HEADER, "secret")
        .header("content-type", "application/json")
        .body(r#"{"model":"large-v3-turbo","engine":"whisper"}"#)
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 403);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "model_control_disabled");
}

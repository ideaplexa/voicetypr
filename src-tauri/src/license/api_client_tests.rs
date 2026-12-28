use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use warp::Filter;

fn test_client(base_url: String) -> LicenseApiClient {
    LicenseApiClient {
        client: reqwest::Client::new(),
        base_url,
    }
}

#[test]
fn test_api_client_creation() {
    let first = LicenseApiClient::new();
    let second = LicenseApiClient::new();
    assert!(first.is_ok());
    assert!(second.is_ok());
    assert!(SHARED_LICENSE_CLIENT.get().is_some());
}

#[tokio::test]
async fn local_only_sends_no_license_or_trial_check() {
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    let route = warp::any().map(move || {
        seen.fetch_add(1, Ordering::SeqCst);
        "{}"
    });
    let (address, server) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
    let server_task = tokio::spawn(server);
    let client = test_client(format!("http://{}", address));
    let _policy =
        crate::enterprise_policy::override_for_test(crate::enterprise_policy::EnterprisePolicy {
            local_only: true,
            ..Default::default()
        });

    let validation = client
        .validate_license("VT-TEST-LICENSE", "device", None)
        .await;
    let trial = client.trial_status("device").await;

    server_task.abort();
    assert_eq!(
        validation.unwrap_err().kind,
        LicenseValidationFailureKind::Unavailable
    );
    assert!(trial.is_err());
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn validation_retries_service_failures_then_succeeds() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_for_route = Arc::clone(&attempts);
    let route = warp::path!("license" / "validate")
        .and(warp::post())
        .map(move || {
            let attempt = attempts_for_route.fetch_add(1, Ordering::SeqCst) + 1;
            let (body, status) = if attempt < MAX_RETRIES as usize {
                (
                    json!({
                        "success": false,
                        "error": "service_unavailable",
                        "message": "License service unavailable"
                    }),
                    warp::http::StatusCode::SERVICE_UNAVAILABLE,
                )
            } else {
                (
                    json!({
                        "success": true,
                        "data": { "valid": true },
                        "message": null
                    }),
                    warp::http::StatusCode::OK,
                )
            };
            warp::reply::with_status(warp::reply::json(&body), status)
        });
    let (address, server) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
    let server_task = tokio::spawn(server);
    let client = test_client(format!("http://{}", address));

    let result = client
        .validate_license(
            "VT-TEST-LICENSE",
            "0000000000000000000000000000000000000000000000000000000000000000",
            Some("2.0.4"),
        )
        .await;

    server_task.abort();
    assert!(result.is_ok());
    assert_eq!(attempts.load(Ordering::SeqCst), MAX_RETRIES as usize);
}

#[tokio::test]
async fn validation_classifies_client_rejection_without_retrying() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_for_route = Arc::clone(&attempts);
    let route = warp::path!("license" / "validate")
        .and(warp::post())
        .map(move || {
            attempts_for_route.fetch_add(1, Ordering::SeqCst);
            warp::reply::with_status(
                warp::reply::json(&json!({
                    "success": false,
                    "error": "license_revoked",
                    "message": "License revoked"
                })),
                warp::http::StatusCode::NOT_FOUND,
            )
        });
    let (address, server) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
    let server_task = tokio::spawn(server);
    let client = test_client(format!("http://{}", address));

    let result = client
        .validate_license(
            "VT-TEST-LICENSE",
            "0000000000000000000000000000000000000000000000000000000000000000",
            Some("2.0.4"),
        )
        .await;

    server_task.abort();
    let error = result.unwrap_err();
    assert_eq!(error.kind, LicenseValidationFailureKind::Rejected);
    assert_eq!(error.message, "License revoked");
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

fn trial_reply(started: bool) -> warp::reply::Json {
    warp::reply::json(&json!({
        "success": true,
        "data": {
            "started": started,
            "isExpired": false,
            "daysLeft": if started { 7 } else { 0 },
            "expiresAt": started.then_some("2026-11-21T12:00:00.000Z"),
        },
        "message": "Success"
    }))
}

/// The trial clock starts on the user's click only: reading the status
/// leaves a device without a trial until `start_trial` is called.
#[tokio::test]
async fn reading_trial_status_never_starts_the_trial() {
    let server_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let read = Arc::clone(&server_started);
    let status = warp::path!("trial" / "status")
        .and(warp::post())
        .map(move || trial_reply(read.load(Ordering::SeqCst)));
    let write = Arc::clone(&server_started);
    let sent = Arc::new(std::sync::Mutex::new(serde_json::Value::Null));
    let sent_for_route = Arc::clone(&sent);
    let start = warp::path!("trial" / "start")
        .and(warp::post())
        .and(warp::body::json())
        .map(move |body: serde_json::Value| {
            *sent_for_route.lock().unwrap() = body;
            write.store(true, Ordering::SeqCst);
            trial_reply(true)
        });
    let (address, server) = warp::serve(status.or(start)).bind_ephemeral(([127, 0, 0, 1], 0));
    let server_task = tokio::spawn(server);
    let client = test_client(format!("http://{}", address));
    let device = "0000000000000000000000000000000000000000000000000000000000000000";

    let before = client.trial_status(device).await.unwrap().data;
    let started_by_reading = server_started.load(Ordering::SeqCst);
    let begun = client
        .start_trial(device, "Priya Raman", "priya@example.com", "notice-1")
        .await
        .unwrap()
        .data;
    let after = client.trial_status(device).await.unwrap().data;

    server_task.abort();
    assert!(!before.started);
    assert!(!started_by_reading);
    assert!(begun.started);
    assert_eq!(begun.days_left, Some(7));
    assert!(after.started);
    assert_eq!(
        *sent.lock().unwrap(),
        json!({
            "deviceHash": device,
            "name": "Priya Raman",
            "email": "priya@example.com",
            "noticeVersion": "notice-1"
        })
    );
}

async fn start_against(status: u16, message: &str) -> Result<TrialCheckResponse, TrialStartError> {
    let body = json!({ "success": false, "error": "x", "message": message });
    let route = warp::path!("trial" / "start")
        .and(warp::post())
        .map(move || {
            warp::reply::with_status(
                warp::reply::json(&body),
                warp::http::StatusCode::from_u16(status).unwrap(),
            )
        });
    let (address, server) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
    let server_task = tokio::spawn(server);
    let result = test_client(format!("http://{}", address))
        .start_trial(
            &"0".repeat(64),
            "Priya Raman",
            "priya@example.com",
            "notice-1",
        )
        .await;
    server_task.abort();
    result
}

/// A failed start says why, so the app never reports an unreachable
/// server as an ended trial.
#[tokio::test]
async fn failed_trial_start_reports_the_reason() {
    assert_eq!(
        start_against(400, "email: That email doesn’t look right")
            .await
            .unwrap_err(),
        TrialStartError::InvalidEmail
    );
    assert_eq!(
        start_against(400, "name: Enter your name")
            .await
            .unwrap_err(),
        TrialStartError::InvalidName
    );
    assert_eq!(
        start_against(409, "This email has already been used for a trial.")
            .await
            .unwrap_err(),
        TrialStartError::EmailUsed
    );
    assert_eq!(
        start_against(429, "Too many attempts").await.unwrap_err(),
        TrialStartError::RateLimited
    );
    assert_eq!(
        start_against(503, "Service unavailable").await.unwrap_err(),
        TrialStartError::Unreachable
    );
    assert_eq!(
        start_against(500, "An internal error occurred")
            .await
            .unwrap_err(),
        TrialStartError::Failed
    );

    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = closed.local_addr().unwrap();
    drop(closed);
    let unreachable = test_client(format!("http://{}", address))
        .start_trial(
            &"0".repeat(64),
            "Priya Raman",
            "priya@example.com",
            "notice-1",
        )
        .await
        .unwrap_err();
    assert_eq!(unreachable, TrialStartError::Unreachable);
}

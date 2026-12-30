use super::client::{AccountApiClient, AccountError};
use super::session::AccountSessionManager;
use super::storage::{decode, SessionStore};
use super::types::*;
use chrono::{Duration, Utc};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone)]
pub(super) struct Recorded {
    pub(super) route: String,
    pub(super) authorization: Option<String>,
    pub(super) body: Value,
}

pub(super) type Reply = (u16, Value);
pub(super) type Log = Arc<Mutex<Vec<Recorded>>>;

/// Serves `reply` on a local port and records every request.
pub(super) async fn serve(
    reply: impl Fn(&Recorded) -> Reply + Send + Sync + 'static,
) -> (String, Log) {
    crate::tls::initialize_tls();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    let reply = Arc::new(reply);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream, seen.clone(), reply.clone()));
        }
    });
    (base, log)
}

async fn answer(mut stream: TcpStream, log: Log, reply: Arc<impl Fn(&Recorded) -> Reply>) {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    let request = loop {
        let read = stream.read(&mut chunk).await.unwrap();
        if read == 0 {
            return;
        }
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(request) = parse(&bytes) {
            break request;
        }
    };
    log.lock().unwrap().push(request.clone());
    let (status, body) = reply(&request);
    // Long enough for a second caller to arrive while a refresh is in flight,
    // or for a sign-out to land while a code is being checked.
    let delay = match request.route.as_str() {
        REFRESH => 50,
        VERIFY => 200,
        _ => 0,
    };
    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    let body = body.to_string();
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
}

/// `None` until the whole request has arrived.
fn parse(bytes: &[u8]) -> Option<Recorded> {
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&bytes[..end]).unwrap();
    let header = |name: &str| {
        head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_string())
        })
    };
    let length: usize = header("content-length").map_or(0, |v| v.parse().unwrap());
    let body = bytes.get(end + 4..end + 4 + length)?;
    let mut line = head.lines().next().unwrap().split(' ');
    Some(Recorded {
        route: format!("{} {}", line.next()?, line.next()?),
        authorization: header("authorization"),
        body: serde_json::from_slice(body).unwrap_or(Value::Null),
    })
}

#[derive(Clone, Default)]
pub(super) struct MemoryStore(pub(super) Arc<Mutex<Option<String>>>, Arc<AtomicBool>);

impl SessionStore for MemoryStore {
    fn load(&self) -> Result<Option<StoredAccountSession>, AccountError> {
        self.0.lock().unwrap().as_deref().map(decode).transpose()
    }
    fn save(&self, session: &StoredAccountSession) -> Result<(), AccountError> {
        if self.1.load(Ordering::SeqCst) {
            return Err(AccountError::Storage);
        }
        *self.0.lock().unwrap() = Some(serde_json::to_string(session).unwrap());
        Ok(())
    }
    fn delete(&self) -> Result<(), AccountError> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

pub(super) fn account_json() -> Value {
    json!({"id": "acc_1", "email": "person@example.com", "name": null,
           "createdAt": "2026-01-01T00:00:00.000Z"})
}

pub(super) fn device_json() -> Value {
    json!({"id": "dev_1", "deviceName": "Desk", "osType": "macos", "osVersion": "15.0",
           "appVersion": "2.1.0", "lastSeenAt": "2026-01-01T00:00:00.000Z",
           "createdAt": "2026-01-01T00:00:00.000Z", "current": true})
}

pub(super) fn session_json(access: &str, refresh: &str, expires_in: i64) -> Value {
    json!({"accessToken": access, "refreshToken": refresh,
           "expiresAt": (Utc::now() + Duration::seconds(expires_in)).to_rfc3339(),
           "account": account_json(), "device": device_json()})
}

fn me_json() -> Value {
    json!({"account": account_json(), "devices": [device_json()],
           "entitlement": {"tier": "trial", "status": "active", "billingCycle": null,
               "currentPeriodEnd": null, "maxDevices": null,
               "trialExpiresAt": "2026-02-01T00:00:00.000Z", "source": "trial"}})
}

pub(super) fn ok(data: Value) -> Reply {
    (
        200,
        json!({"success": true, "data": data, "message": "Success"}),
    )
}

pub(super) fn fail(status: u16, code: &str) -> Reply {
    (
        status,
        json!({"success": false, "error": code, "message": "server text"}),
    )
}

pub(super) fn manager(base: String, store: &MemoryStore) -> AccountSessionManager {
    crate::tls::initialize_tls();
    AccountSessionManager::new(
        AccountApiClient::with_base_url(base).unwrap(),
        Box::new(store.clone()),
    )
}

pub(super) fn signed_in(expires_in: i64) -> MemoryStore {
    let store = MemoryStore::default();
    let session = session_json("access-old", "refresh-old", expires_in);
    *store.0.lock().unwrap() = Some(session.to_string());
    store
}

pub(super) fn routes(log: &Log) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .map(|r| r.route.clone())
        .collect()
}

pub(super) fn count(log: &Log, route: &str) -> usize {
    routes(log).iter().filter(|r| *r == route).count()
}

const REFRESH: &str = "POST /api/v1/auth/refresh";
const ME: &str = "GET /api/v1/account/me";
const VERIFY: &str = "POST /api/v1/auth/email/verify";

fn device_info() -> DeviceInfo {
    DeviceInfo {
        device_hash: "a".repeat(64),
        device_name: Some("Desk".into()),
        os_type: Some("macos".into()),
        os_version: Some("15.0".into()),
        app_version: Some("2.1.0".into()),
    }
}

#[tokio::test]
async fn sign_in_sends_the_contract_fields_and_saves_the_session() {
    let (base, log) = serve(|request| match request.route.as_str() {
        "POST /api/v1/auth/email/start" => ok(json!({"expiresInSeconds": 600})),
        _ => ok(session_json("access-1", "refresh-1", 900)),
    })
    .await;
    let store = MemoryStore::default();
    let account = manager(base, &store);
    let device = device_info();

    let started = account
        .start_email_otp(" person@example.com ")
        .await
        .unwrap();
    let snapshot = account
        .verify_email_otp("person@example.com", " 123456 ", &device)
        .await
        .unwrap();

    assert_eq!(started.expires_in_seconds, 600);
    let log = log.lock().unwrap();
    assert_eq!(log[0].body, json!({"email": "person@example.com"}));
    assert_eq!(log[1].route, "POST /api/v1/auth/email/verify");
    assert_eq!(
        log[1].body,
        json!({"email": "person@example.com", "code": "123456", "deviceHash": "a".repeat(64),
               "deviceName": "Desk", "osType": "macos", "osVersion": "15.0",
               "appVersion": "2.1.0"})
    );
    let saved = store.load().unwrap().unwrap();
    assert_eq!(saved.refresh_token, "refresh-1");
    let shown = serde_json::to_string(&snapshot).unwrap();
    assert!(!shown.contains("access-1") && !shown.contains("refresh-1"));
}

#[tokio::test]
async fn concurrent_callers_share_one_refresh() {
    let (base, log) = serve(|request| match request.route.as_str() {
        REFRESH => ok(session_json("access-new", "refresh-new", 900)),
        _ => ok(me_json()),
    })
    .await;
    let store = signed_in(-10);
    let account = manager(base, &store);

    let (first, second) = tokio::join!(account.me(), account.me());

    assert!(first.unwrap().is_some() && second.unwrap().is_some());
    assert_eq!(count(&log, REFRESH), 1);
    let log = log.lock().unwrap();
    assert_eq!(log[0].body, json!({"refreshToken": "refresh-old"}));
    assert!(log[1..]
        .iter()
        .all(|r| r.authorization.as_deref() == Some("Bearer access-new")));
}

#[tokio::test]
async fn token_close_to_expiry_is_refreshed_first() {
    let (base, log) = serve(|request| match request.route.as_str() {
        REFRESH => ok(session_json("access-new", "refresh-new", 900)),
        _ => ok(me_json()),
    })
    .await;

    manager(base, &signed_in(30)).me().await.unwrap();

    assert_eq!(routes(&log), [REFRESH, ME]);
}

#[tokio::test]
async fn unauthorized_call_refreshes_once_and_retries() {
    let (base, log) = serve(|request| match request.route.as_str() {
        REFRESH => ok(session_json("access-new", "refresh-new", 900)),
        _ if request.authorization.as_deref() == Some("Bearer access-old") => {
            fail(401, "unauthorized")
        }
        _ => ok(me_json()),
    })
    .await;
    let store = signed_in(900);

    let me = manager(base, &store).me().await.unwrap().unwrap();

    assert_eq!(me.entitlement.tier, "trial");
    assert_eq!(routes(&log), [ME, REFRESH, ME]);
    assert_eq!(store.load().unwrap().unwrap().refresh_token, "refresh-new");
}

#[tokio::test]
async fn refused_refresh_signs_out() {
    let (base, log) = serve(|_| fail(401, "unauthorized")).await;
    let store = signed_in(900);
    let account = manager(base, &store);

    assert_eq!(
        account.me().await.unwrap_err(),
        AccountError::SessionExpired
    );
    assert!(store.load().unwrap().is_none());
    assert!(account.me().await.unwrap().is_none());
    assert_eq!(routes(&log), [ME, REFRESH]);
}

#[tokio::test]
async fn unavailable_refresh_keeps_the_session() {
    let (base, _log) = serve(|_| fail(503, "auth_unavailable")).await;
    let store = signed_in(-10);

    let error = manager(base, &store).me().await.unwrap_err();

    assert_eq!(error, AccountError::Unavailable);
    assert!(store.load().unwrap().is_some());
}

#[tokio::test]
async fn a_failed_save_after_refresh_never_reuses_the_spent_token() {
    let (base, log) = serve(|request| match request.route.as_str() {
        REFRESH if request.body["refreshToken"] == "refresh-old" => {
            ok(session_json("access-1", "refresh-1", 30))
        }
        REFRESH => ok(session_json("access-2", "refresh-2", 900)),
        _ => ok(me_json()),
    })
    .await;
    let store = signed_in(-10);
    let account = manager(base, &store);
    store.1.store(true, Ordering::SeqCst);

    account.me().await.unwrap();
    account.me().await.unwrap();
    account.me().await.unwrap();
    assert_eq!(store.load().unwrap().unwrap().refresh_token, "refresh-old");
    store.1.store(false, Ordering::SeqCst);
    account.me().await.unwrap();

    assert_eq!(store.load().unwrap().unwrap().refresh_token, "refresh-2");
    let sent: Vec<Value> = log
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.route == REFRESH)
        .map(|r| r.body["refreshToken"].clone())
        .collect();
    assert_eq!(sent, ["refresh-old", "refresh-1"]);
}

#[tokio::test]
async fn logout_during_verify_keeps_this_device_signed_out() {
    let (base, log) = serve(|request| match request.route.as_str() {
        VERIFY => ok(session_json("access-late", "refresh-late", 900)),
        _ => ok(json!({"loggedOut": true})),
    })
    .await;
    let store = signed_in(900);
    let account = manager(base, &store);
    let device = device_info();

    let (verified, ()) = tokio::join!(
        account.verify_email_otp("person@example.com", "123456", &device),
        async {
            while count(&log, VERIFY) == 0 {
                tokio::task::yield_now().await;
            }
            account.logout().await.unwrap();
        }
    );

    assert_eq!(verified.unwrap_err(), AccountError::SignedOut);
    assert!(store.load().unwrap().is_none());
    let last = log.lock().unwrap().last().unwrap().clone();
    assert_eq!(last.route, "POST /api/v1/auth/logout");
    assert_eq!(last.body, json!({"refreshToken": "refresh-late"}));
}

#[tokio::test]
async fn logout_revokes_on_the_server_and_clears_locally() {
    let (base, log) = serve(|_| ok(json!({"loggedOut": true}))).await;
    let store = signed_in(900);

    manager(base, &store).logout().await.unwrap();

    assert!(store.load().unwrap().is_none());
    let log = log.lock().unwrap();
    assert_eq!(log[0].route, "POST /api/v1/auth/logout");
    assert_eq!(log[0].body, json!({"refreshToken": "refresh-old"}));
    assert_eq!(log[0].authorization.as_deref(), Some("Bearer access-old"));
}

#[tokio::test]
async fn local_only_logout_clears_the_session_without_a_request() {
    let (base, log) = serve(|_| ok(json!({"loggedOut": true}))).await;
    let store = signed_in(900);
    let _policy =
        crate::enterprise_policy::override_for_test(crate::enterprise_policy::EnterprisePolicy {
            local_only: true,
            ..Default::default()
        });

    manager(base, &store).logout().await.unwrap();

    assert!(store.load().unwrap().is_none());
    assert!(log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn logout_clears_locally_when_the_server_is_unreachable() {
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", port.local_addr().unwrap());
    drop(port);
    let store = signed_in(900);

    manager(base, &store).logout().await.unwrap();

    assert!(store.load().unwrap().is_none());
}

#[tokio::test]
async fn unreadable_session_is_kept_until_logout() {
    let store = MemoryStore::default();
    *store.0.lock().unwrap() = Some("not json".into());
    let account = manager("http://127.0.0.1:1/api/v1".into(), &store);

    assert_eq!(account.me().await.unwrap_err(), AccountError::Storage);
    assert!(store.0.lock().unwrap().is_some());
    account.logout().await.unwrap();
    assert!(store.0.lock().unwrap().is_none());
}

#[tokio::test]
async fn device_and_trial_calls_use_the_contract_shape() {
    let (base, log) = serve(|request| match request.route.as_str() {
        "POST /api/v1/account/trial/start" => ok(json!({"started": true, "isExpired": false,
            "daysLeft": 7, "expiresAt": "2026-02-01T00:00:00.000Z"})),
        _ => ok(json!({"revoked": true})),
    })
    .await;
    let store = signed_in(900);
    let account = manager(base, &store);

    let trial = account.start_trial(None, Some("v1")).await.unwrap();
    account.revoke_device("dev_other").await.unwrap();
    assert!(store.load().unwrap().is_some());
    let rejected = account.revoke_device("../x").await.unwrap_err();
    account.revoke_device("dev_1").await.unwrap();

    assert_eq!(trial.days_left, 7);
    assert_eq!(rejected, AccountError::DeviceNotFound);
    assert!(store.load().unwrap().is_none());
    assert_eq!(log.lock().unwrap()[0].body, json!({"noticeVersion": "v1"}));
    assert_eq!(
        routes(&log)[1..],
        [
            "POST /api/v1/account/devices/dev_other/revoke",
            "POST /api/v1/account/devices/dev_1/revoke"
        ]
    );
}

#[tokio::test]
async fn server_errors_map_to_fixed_codes() {
    for (status, code, expected) in [
        (400, "invalid_code", AccountError::InvalidCode),
        (400, "email_not_allowed", AccountError::EmailNotAllowed),
        (409, "trial_email_used", AccountError::TrialEmailUsed),
        (429, "rate_limited", AccountError::RateLimited),
        (
            429,
            "code_attempts_exceeded",
            AccountError::CodeAttemptsExceeded,
        ),
        (503, "auth_unavailable", AccountError::Unavailable),
    ] {
        let (base, _log) = serve(move |_| fail(status, code)).await;
        let account = manager(base, &MemoryStore::default());

        let error = account.start_email_otp("a@example.com").await.unwrap_err();

        assert_eq!(error, expected);
    }
}

#[test]
fn debug_output_hides_secrets() {
    let response: AuthSessionResponse =
        serde_json::from_value(session_json("secret-access", "secret-refresh", 900)).unwrap();
    let response_debug = format!("{response:?}");
    let stored_debug = format!("{:?}", StoredAccountSession::from(response));

    for output in [response_debug, stored_debug] {
        for secret in ["secret-access", "secret-refresh", "person@example.com"] {
            assert!(!output.contains(secret), "{output}");
        }
    }
}

#[tokio::test]
async fn credits_and_the_billing_portal_use_the_contract_fields() {
    let (base, log) = serve(|request| match request.route.as_str() {
        "GET /api/v1/account/credits" => ok(json!({"source": "polar", "tier": "plus",
            "status": "active", "billingCycle": "monthly",
            "currentPeriodEnd": "2027-01-01T00:00:00.000Z",
            "meter": {"meterId": "m1", "creditedUnits": 100, "consumedUnits": 40.5,
                      "balance": 59.5}})),
        _ => ok(json!({"url": "https://polar.sh/portal?token=secret-canary",
                       "expiresAt": "2027-01-01T00:00:00.000Z"})),
    })
    .await;
    let account = manager(base, &signed_in(900));

    let credits = account.credits().await.unwrap();
    assert_eq!(
        serde_json::to_value(&credits).unwrap()["meter"],
        json!({"meterId": "m1", "creditedUnits": 100.0, "consumedUnits": 40.5,
               "balance": 59.5})
    );
    assert_eq!(credits.billing_cycle.as_deref(), Some("monthly"));

    let portal = account.billing_portal().await.unwrap();
    assert_eq!(portal.expires_at, "2027-01-01T00:00:00.000Z");
    assert!(!format!("{portal:?}").contains("secret-canary"));
    assert_eq!(count(&log, "POST /api/v1/account/billing-portal"), 1);
}

#[tokio::test]
async fn a_billing_portal_that_is_not_https_is_refused() {
    for url in [
        "http://polar.sh/portal",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "not a url",
    ] {
        let (base, _) = serve(move |_| ok(json!({"url": url, "expiresAt": "x"}))).await;
        let result = manager(base, &signed_in(900)).billing_portal().await;
        assert!(
            matches!(result, Err(AccountError::InvalidResponse)),
            "{url}"
        );
    }
}

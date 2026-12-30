use super::*;
use crate::license::offline_lic::tests::{payload, Signer};

fn policy_from(json: &str) -> EnterprisePolicy {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(POLICY_FILE);
    std::fs::write(&path, json).unwrap();
    load_policy(&path).0
}

fn blocks(policy: &EnterprisePolicy) -> [bool; 6] {
    [
        policy.blocks_cloud_stt(),
        policy.blocks_cloud_polish(),
        policy.blocks_sync(),
        policy.blocks_telemetry(),
        policy.blocks_auto_update(),
        policy.blocks_network_sharing(),
    ]
}

fn local_only() -> EnterprisePolicy {
    EnterprisePolicy {
        local_only: true,
        ..Default::default()
    }
}

#[test]
fn a_missing_file_is_unmanaged_and_blocks_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let policy = load_policy(&dir.path().join(POLICY_FILE)).0;
    assert_eq!(policy, EnterprisePolicy::default());
    assert_eq!(blocks(&policy), [false; 6]);
}

#[test]
fn a_valid_file_sets_exactly_its_flags() {
    let policy = policy_from(r#"{"disable_cloud_stt": true, "disable_telemetry": true}"#);
    assert!(policy.managed);
    assert!(!policy.local_only);
    assert_eq!(blocks(&policy), [true, false, false, true, false, false]);
    let with_mark = policy_from("\u{feff}{\"disable_sync\": true}");
    assert_eq!(
        blocks(&with_mark),
        [false, false, true, false, false, false]
    );
}

#[test]
fn local_only_blocks_every_outbound_path() {
    let policy = policy_from(r#"{"local_only": true}"#);
    assert_eq!(blocks(&policy), [true; 6]);
    let user = effective(&EnterprisePolicy::default(), true);
    assert!(!user.managed);
    assert_eq!(blocks(&user), [true; 6]);
    // The user's switch being off never loosens the administrator's.
    assert_eq!(blocks(&effective(&policy, false)), [true; 6]);
}

#[test]
fn a_broken_or_misspelt_policy_fails_closed() {
    for json in [
        "{",
        "",
        r#"{"local_onyl": true}"#,
        r#"{"local_only": "yes"}"#,
    ] {
        let policy = policy_from(json);
        assert!(policy.managed && policy.local_only, "{json}");
    }
    // Present but unreadable as a file.
    let dir = tempfile::tempdir().unwrap();
    assert!(load_policy(dir.path()).0.local_only);
}

#[test]
fn a_license_requiring_local_only_enforces_it_even_after_expiry() {
    let signer = Signer::new();
    let past = chrono::Utc::now() - chrono::Duration::days(1);
    for (end, required) in [(None, true), (Some(past), true), (None, false)] {
        let admin = tempfile::tempdir().unwrap();
        std::fs::write(
            admin.path().join(offline_lic::LICENSE_FILE),
            signer.sign(&payload(end, required)),
        )
        .unwrap();
        let machine = load_machine(Some(admin.path()), None, Some(signer.public_key()));
        assert!(machine.license.is_some());
        assert_eq!(machine.policy.local_only, required);
    }
}

#[test]
fn the_policy_may_move_the_license() {
    let signer = Signer::new();
    let admin = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let moved = elsewhere.path().join("org.lic");
    std::fs::write(&moved, signer.sign(&payload(None, false))).unwrap();
    std::fs::write(
        admin.path().join(POLICY_FILE),
        serde_json::json!({ "offline_license_path": moved }).to_string(),
    )
    .unwrap();
    let machine = load_machine(Some(admin.path()), None, Some(signer.public_key()));
    assert!(machine.license.is_some());
}

#[test]
fn the_saved_user_switch_is_read_from_the_settings_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings");
    assert!(!stored_user_setting(&path));
    std::fs::write(&path, r#"{"local_only_mode": true}"#).unwrap();
    assert!(stored_user_setting(&path));
}

#[tokio::test]
async fn local_only_refuses_cloud_engines_and_lan_before_any_request() {
    let _policy = override_for_test(local_only());
    for provider in crate::cloud_stt::CloudProvider::ALL {
        assert_eq!(
            provider.validate_key("not-a-real-key").await,
            Err(CLOUD_STT_BLOCKED.to_string())
        );
    }
    assert!(
        crate::remote::client::probe_transport("127.0.0.1", 9, false)
            .await
            .is_err_and(|error| error == NETWORK_SHARING_BLOCKED)
    );
    assert_eq!(
        crate::account::ensure_allowed(),
        Err(crate::account::AccountError::BlockedByPolicy)
    );
}

#[tokio::test]
async fn blocked_polish_still_reaches_a_server_on_this_computer() {
    use crate::ai::contract::AiPolishRequest;
    use crate::ai::error::AiProviderError;
    use crate::ai::executor::AiExecutor;

    let _policy = override_for_test(local_only());
    let polish = |provider: &str, base_url: &str| {
        let executor = AiExecutor::new(
            reqwest::Client::new(),
            std::sync::Arc::new(|_| None),
            base_url.to_string(),
            true,
        );
        let request = AiPolishRequest {
            kind: Default::default(),
            max_output_tokens: None,
            provider_id: provider.to_string(),
            model_id: "test-model".to_string(),
            reasoning_level: None,
            fast_mode: false,
            input_text: "hello".to_string(),
            reference: None,
            indic: None,
            needs_output_language_transform: false,
            prompt: "Fix punctuation".to_string(),
            prompt_cache_prefix_len: None,
            timeout_ms: 2_000,
        };
        async move {
            executor
                .polish(request, tokio_util::sync::CancellationToken::new())
                .await
                .err()
                .map(|failure| failure.error)
        }
    };
    for (provider, url) in [
        ("openai", "http://127.0.0.1:9/v1"),
        ("claude-code", "http://127.0.0.1:9/v1"),
        ("custom", "https://llm.example.com/v1"),
        ("custom", "http://localhost.example.com/v1"),
    ] {
        assert_eq!(
            polish(provider, url).await,
            Some(AiProviderError::PolicyBlocked),
            "{provider} {url}"
        );
    }
    // Nothing listens on the discard port: the request was tried, not blocked.
    assert_ne!(
        polish("custom", "http://127.0.0.1:9/v1").await,
        Some(AiProviderError::PolicyBlocked)
    );
}

#[test]
fn a_policy_that_is_not_an_object_fails_closed() {
    for json in ["[]", "[false]", r#""true""#, "true", "null"] {
        let policy = policy_from(json);
        assert!(policy.managed && policy.local_only, "{json}");
    }
}

#[cfg(unix)]
#[test]
fn a_linked_policy_fails_closed_even_when_it_dangles() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real.json");
    std::fs::write(&real, "{}").unwrap();
    let link = dir.path().join(POLICY_FILE);
    for target in [dir.path().join("missing.json"), real] {
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let policy = load_policy(&link).0;
        assert!(policy.managed && policy.local_only);
    }
}

#[tokio::test]
async fn switching_local_only_on_drops_open_and_deferred_streams() {
    let app = tauri::test::mock_app();
    let open = egress_token();
    let dropped = std::sync::Arc::new(());
    let held = dropped.clone();
    let stream = tokio::spawn({
        let open = open.clone();
        async move {
            unless_revoked(&open, async move {
                let _socket = held;
                std::future::pending::<()>().await
            })
            .await
        }
    });
    tokio::task::yield_now().await;

    apply_user_setting(app.handle(), false).await;
    assert!(!open.is_cancelled());
    apply_user_setting(app.handle(), true).await;

    assert_eq!(stream.await.unwrap(), None);
    assert_eq!(std::sync::Arc::strong_count(&dropped), 1);
    // A connection deferred from before the switch is never opened.
    let opened = unless_revoked(&open, async { unreachable!("opened after revocation") }).await;
    assert_eq!(opened, None::<()>);
    set_user_local_only(false);
}

#[tokio::test]
async fn a_loopback_server_cannot_redirect_polish_text_elsewhere() {
    use crate::ai::contract::AiPolishRequest;
    use crate::ai::executor::AiExecutor;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use warp::Filter;

    crate::tls::initialize_tls();
    let hits = |counter: &Arc<AtomicUsize>| counter.load(Ordering::SeqCst);
    let (first, second) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let seen = second.clone();
    let (elsewhere, server) = warp::serve(warp::any().map(move || {
        seen.fetch_add(1, Ordering::SeqCst);
        "leaked"
    }))
    .bind_ephemeral(([127, 0, 0, 1], 0));
    tokio::spawn(server);
    let asked = first.clone();
    let location = format!("http://{elsewhere}/steal");
    let (local, server) = warp::serve(warp::any().map(move || {
        asked.fetch_add(1, Ordering::SeqCst);
        warp::reply::with_header(warp::http::StatusCode::FOUND, "location", location.clone())
    }))
    .bind_ephemeral(([127, 0, 0, 1], 0));
    tokio::spawn(server);

    let _policy = override_for_test(local_only());
    let executor = AiExecutor::new(
        reqwest::Client::new(),
        Arc::new(|_| None),
        format!("http://{local}/v1"),
        true,
    );
    let request = AiPolishRequest {
        kind: Default::default(),
        max_output_tokens: None,
        provider_id: "custom".to_string(),
        model_id: "test-model".to_string(),
        reasoning_level: None,
        fast_mode: false,
        input_text: "private words".to_string(),
        reference: None,
        indic: None,
        needs_output_language_transform: false,
        prompt: "Fix punctuation".to_string(),
        prompt_cache_prefix_len: None,
        timeout_ms: 5_000,
    };
    let result = executor
        .polish(request, tokio_util::sync::CancellationToken::new())
        .await;

    assert!(result.is_err());
    assert!(hits(&first) >= 1);
    assert_eq!(hits(&second), 0);
}

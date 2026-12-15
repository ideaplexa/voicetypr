use super::client::{self, RemoteClientError, RemoteServerConnection};
use crate::tls::sharing;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use warp::Filter;

#[test]
fn persisted_identity_is_stable_and_write_failure_is_fatal() {
    let mut item = None;
    let (_, first) = sharing::load("fixture1", None, |value| {
        item = Some(value.to_owned());
        Ok(())
    })
    .unwrap();
    let (_, second) = sharing::load("fixture2", item, |_| panic!("must not rotate")).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.len(), 64);
    assert!(sharing::load("fixture1", None, |_| Err("storage unavailable".into())).is_err());
    assert!(
        sharing::load("fixture1", Some("invalid".into()), |_| panic!(
            "must not rotate"
        ))
        .is_err()
    );
}

#[tokio::test]
async fn tls_listener_serves_pinned_clients_only() {
    let (acceptor, pin) = sharing::load("fixture1", None, |_| Ok(())).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let incoming = super::lifecycle::tls_incoming(listener, acceptor);
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let route = warp::any().map(move || {
        count.fetch_add(1, Ordering::SeqCst);
        warp::reply::json(&serde_json::json!({
            "status":"ok", "version":"1", "name":"host", "machine_id":"fixture",
            "model":"tiny", "protocol_version":3, "text":"ok", "duration_ms":0
        }))
    });
    let task = tokio::spawn(
        warp::serve(route).serve_incoming_with_graceful_shutdown(incoming, std::future::pending()),
    );
    let host = "127.0.0.1";
    assert_eq!(
        client::probe_transport(host, addr.port(), false)
            .await
            .unwrap(),
        Some(pin.clone())
    );
    let conn = RemoteServerConnection::new(host.into(), addr.port(), Some("fixture".into()))
        .with_trust(Some(pin), true);
    assert!(conn.status_url().starts_with("https://"));
    assert!(conn.transcribe_url().starts_with("https://"));
    assert!(conn.model_control_url().starts_with("https://"));
    assert!(reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(conn.status_url())
        .send()
        .await
        .is_err());
    let changed = conn.clone().with_trust(Some("00".repeat(32)), true);
    let err = client::test_connection(&changed).await.unwrap_err();
    assert!(
        matches!(err, RemoteClientError::IdentityChanged { .. }),
        "{err:?}"
    );
    let audio = || client::TranscriptionRequest::new(vec![1], client::TranscriptionSource::Upload);
    assert!(matches!(
        client::transcribe_audio(&changed, audio(), 5000).await,
        Err(RemoteClientError::IdentityChanged { .. })
    ));
    for method in ["GET", "POST"] {
        let mut tcp = TcpStream::connect(addr).await.unwrap();
        tcp.write_all(format!("{method} /api/v1/status HTTP/1.1\r\nHost: localhost\r\nX-Voicetypr-Key: fixture\r\nContent-Length: 1\r\n\r\nx").as_bytes()).await.unwrap();
        let mut buf = [0; 512];
        let n = tcp.read(&mut buf).await.unwrap();
        assert!(buf[..n].starts_with(b"HTTP/1.1 426 Upgrade Required"));
    }
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    assert_eq!(
        client::test_connection(&conn)
            .await
            .unwrap()
            .protocol_version,
        3
    );
    assert_eq!(
        client::transcribe_audio(&conn, audio(), 5000)
            .await
            .unwrap()
            .text,
        "ok"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    task.abort();
}

#[tokio::test]
async fn legacy_probe_is_tls_first_and_never_authenticates_downgrade() {
    for version in [2, 3] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let saved: super::settings::SavedConnection = serde_json::from_value(serde_json::json!({
            "host":"127.0.0.1", "port":port, "id":"a", "created_at":1, "password":"fixture"
        }))
        .unwrap();
        assert!(saved.tls.is_none() && !saved.plaintext_allowed);
        let conn = RemoteServerConnection::from_saved(&saved);
        let task = tokio::spawn(async move {
            let (mut tls, _) = listener.accept().await.unwrap();
            assert_eq!(tls.read_u8().await.unwrap(), 0x16);
            drop(tls);
            let (mut plain, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 4096];
            let n = plain.read(&mut bytes).await.unwrap();
            let request = String::from_utf8_lossy(&bytes[..n]).to_ascii_lowercase();
            assert!(request.starts_with("get /api/v1/status"));
            assert!(!request.contains("voicetypr-key"));
            let body = format!("{{\"protocol_version\":{version}}}");
            plain
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
        let err = tokio::time::timeout(Duration::from_secs(8), client::test_connection(&conn))
            .await
            .unwrap()
            .unwrap_err();
        task.await.unwrap();
        assert!(err
            .to_string()
            .contains(if version == 2 { "consent" } else { "Refusing" }));
    }
}

#[tokio::test]
async fn rotated_identity_never_retries_plaintext() {
    let (_, original) = sharing::load("fixture1", None, |_| Ok(())).unwrap();
    let (rotated, _) = sharing::load("fixture1", None, |_| Ok(())).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut saved = super::settings::RemoteSettings::default().add_connection(
        "127.0.0.1".into(),
        listener.local_addr().unwrap().port(),
        Some("fixture".into()),
        None,
        None,
    );
    saved.tls = Some(super::settings::TlsPin::manual(original.clone()).unwrap());
    saved.plaintext_allowed = true;
    let connection = RemoteServerConnection::from_saved(&saved);
    let request = tokio::spawn(async move { client::test_connection(&connection).await });
    let (tcp, _) = listener.accept().await.unwrap();
    assert!(rotated.accept(tcp).await.is_err());
    let error = tokio::select! {
        result=request=>result.unwrap().unwrap_err(),
        _=listener.accept()=>panic!("no second connection permitted"),
    };
    assert_eq!(
        crate::commands::remote::connection_status_for_remote_error(&error),
        super::settings::ConnectionStatus::IdentityChanged
    );
    assert_eq!(saved.tls.unwrap().fingerprint, original);
}

#[tokio::test]
async fn password_protected_legacy_v2_host_reaches_consent_without_leaking_key() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let saw_key_before_consent = Arc::new(AtomicUsize::new(0));
    let saw_key_clone = saw_key_before_consent.clone();

    let server = tokio::spawn(async move {
        // 1. TLS probe fails (legacy plaintext host closes connection)
        let (mut tls_probe, _) = listener.accept().await.unwrap();
        assert_eq!(tls_probe.read_u8().await.unwrap(), 0x16);
        drop(tls_probe);

        // 2. Unauthenticated plaintext /status returns 401 on a protected v2 host
        let (mut plain_probe, _) = listener.accept().await.unwrap();
        let mut buf = [0; 4096];
        let n = plain_probe.read(&mut buf).await.unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
        if req.contains("voicetypr-key") {
            saw_key_clone.fetch_add(1, Ordering::SeqCst);
        }
        plain_probe
            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\n\r\n{}")
            .await
            .unwrap();
        drop(plain_probe);

        // 3. After user explicitly grants plaintext consent, test_connection probes
        //    TLS first, then plaintext /status (401), then sends authenticated /status.
        let (mut tls_probe2, _) = listener.accept().await.unwrap();
        assert_eq!(tls_probe2.read_u8().await.unwrap(), 0x16);
        drop(tls_probe2);

        let (mut plain_probe2, _) = listener.accept().await.unwrap();
        let n = plain_probe2.read(&mut buf).await.unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
        assert!(!req.contains("voicetypr-key"));
        plain_probe2
            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\n\r\n{}")
            .await
            .unwrap();
        drop(plain_probe2);

        let (mut authed, _) = listener.accept().await.unwrap();
        let n = authed.read(&mut buf).await.unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
        assert!(req.contains("x-voicetypr-key: secret-pw"));
        let body = r#"{"status":"ok","version":"2.1.0","name":"legacy","machine_id":"m1","model":"tiny","protocol_version":2}"#;
        authed
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    });

    // Unconsented probe succeeds as legacy (None) without sending password.
    assert_eq!(
        client::probe_transport("127.0.0.1", port, false)
            .await
            .unwrap(),
        None
    );
    assert_eq!(saw_key_before_consent.load(Ordering::SeqCst), 0);

    // Consented legacy connection authenticates cleanly against the v2 host.
    let conn = RemoteServerConnection::new("127.0.0.1".into(), port, Some("secret-pw".into()))
        .with_trust(None, true);
    let status = client::test_connection(&conn).await.unwrap();
    assert_eq!(status.protocol_version, 2);
    server.await.unwrap();
}

#[tokio::test]
async fn silent_tcp_burst_does_not_starve_legitimate_tls_clients() {
    let (acceptor, pin) = sharing::load("fixture1", None, |_| Ok(())).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let incoming = super::lifecycle::tls_incoming_with_timeouts(
        listener,
        acceptor,
        Duration::from_millis(200),
        Duration::from_secs(2),
        Duration::from_millis(400),
        16,
    );
    let route = warp::any().map(|| {
        warp::reply::json(&serde_json::json!({
            "status":"ok", "version":"1", "name":"host", "machine_id":"fixture",
            "model":"tiny", "protocol_version":3
        }))
    });
    let task = tokio::spawn(
        warp::serve(route).serve_incoming_with_graceful_shutdown(incoming, std::future::pending()),
    );

    // Open silent TCP connections that send zero bytes.
    let mut silent = Vec::new();
    for _ in 0..8 {
        silent.push(TcpStream::connect(addr).await.unwrap());
    }

    // Legitimate pinned TLS client still connects and completes cleanly.
    let conn = RemoteServerConnection::new("127.0.0.1".into(), addr.port(), None)
        .with_trust(Some(pin), false);
    let status = tokio::time::timeout(Duration::from_secs(5), client::test_connection(&conn))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.protocol_version, 3);

    drop(silent);
    task.abort();
}

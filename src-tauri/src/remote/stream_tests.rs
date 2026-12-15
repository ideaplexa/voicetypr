use super::*;
use crate::{
    remote::{
        client,
        http::{self, ServerContext},
        lifecycle::tls_incoming,
        settings::TlsPin,
        upload::UploadLimits,
    },
    transcription::{TranscriptionJob, TranscriptionResult, TranscriptionSource},
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::{
    net::TcpListener,
    sync::{RwLock, Semaphore},
};
use tokio_tungstenite::tungstenite::Error;

struct Host {
    pin: String,
    guard: Arc<Semaphore>,
    requests: AtomicUsize,
    cache: Arc<RwLock<crate::commands::license::RuntimeLicenseCache>>,
    shutdown: tokio_util::sync::CancellationToken,
}
impl ServerContext for Host {
    fn tls_fingerprint(&self) -> Option<String> {
        Some(self.pin.clone())
    }
    fn get_password(&self) -> Option<String> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        Some("fixture".into())
    }
    fn stream_shutdown(&self) -> tokio_util::sync::CancellationToken {
        self.shutdown.clone()
    }
    fn get_model_name(&self) -> String {
        "tiny".into()
    }
    fn get_server_name(&self) -> String {
        "fixture".into()
    }
    fn license_cache(&self) -> Arc<RwLock<crate::commands::license::RuntimeLicenseCache>> {
        self.cache.clone()
    }
    fn preview_window(
        &self,
        wav: &[u8],
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        assert_eq!(self.guard.available_permits(), 1);
        assert_eq!(hound::WavReader::new(wav).unwrap().duration(), 16000);
        Ok(result("preview"))
    }
    fn transcribe(
        &self,
        wav: &[u8],
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        assert_eq!(self.guard.available_permits(), 0);
        assert_eq!(hound::WavReader::new(wav).unwrap().duration(), 16000);
        Ok(result("authoritative"))
    }
}
fn result(text: &str) -> TranscriptionResult {
    let job = TranscriptionJob::from_legacy_settings(
        TranscriptionSource::RemoteServer,
        "whisper",
        "tiny",
        None,
        false,
    );
    TranscriptionResult::new(&job, text)
        .with_processing_duration_ms(Some(35))
        .with_transcript_language(Some("en".into()))
}
struct Fixture {
    peer: Peer,
    host: Arc<Host>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
        self.host.shutdown.cancel()
    }
}
async fn fixture(limits: UploadLimits) -> Fixture {
    let (acceptor, pin) = crate::tls::sharing::load("fixture1", None, |_| Ok(())).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = Peer::new(
        "127.0.0.1".into(),
        listener.local_addr().unwrap().port(),
        Some("fixture".into()),
    )
    .with_trust(Some(pin.clone()), false);
    let host = Arc::new(Host {
        pin,
        cache: http::licensed_host_cache(),
        guard: Arc::new(Semaphore::new(1)),
        requests: AtomicUsize::new(0),
        shutdown: Default::default(),
    });
    let routes = http::create_routes_with_limits(
        host.clone(),
        host.guard.clone(),
        Default::default(),
        Duration::from_secs(5),
        512 * 1024,
        limits,
    );
    let task = tokio::spawn(warp::serve(routes).serve_incoming_with_graceful_shutdown(
        tls_incoming(listener, acceptor),
        std::future::pending(),
    ));
    Fixture { peer, host, task }
}
fn start() -> Control {
    Control::Start {
        session_id: 7,
        sample_rate: 16000,
        channels: 1,
        language: None,
        context: None,
    }
}
async fn next(ws: &mut Socket) -> Message {
    timeout(Duration::from_secs(4), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}
async fn event(ws: &mut Socket) -> Event {
    serde_json::from_str(next(ws).await.to_text().unwrap()).unwrap()
}
async fn open(f: &Fixture) -> Socket {
    let mut ws = connect(&f.peer).await.unwrap();
    ws.send(Message::text(serde_json::to_string(&start()).unwrap()))
        .await
        .unwrap();
    assert!(matches!(
        event(&mut ws).await,
        Event::Started { session_id: 7, .. }
    ));
    ws
}
async fn close(ws: &mut Socket, expected: u16) {
    let Message::Close(Some(frame)) = next(ws).await else {
        panic!("expected close")
    };
    assert_eq!(u16::from(frame.code), expected)
}
async fn batch(peer: &Peer) -> Result<TranscribeResponse, client::RemoteClientError> {
    let mut data = std::io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(
        &mut data,
        hound::WavSpec {
            sample_rate: 16000,
            channels: 1,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..16000 {
        w.write_sample(1i16).unwrap();
    }
    w.finalize().unwrap();
    client::transcribe_audio(
        peer,
        client::TranscriptionRequest::new(
            data.into_inner(),
            client::TranscriptionSource::LiveRecording,
        ),
        3000,
    )
    .await
}
#[tokio::test]
async fn pinned_round_trip_and_concurrent_batch() {
    let f = fixture(Default::default()).await;
    assert!(
        client::test_connection(&f.peer)
            .await
            .unwrap()
            .capabilities
            .unwrap()
            .supports_streaming
    );
    let ws = connect(&f.peer).await.unwrap();
    let (tx, rx) = mpsc::channel(8);
    let (events, mut seen) = mpsc::unbounded_channel();
    let client = tokio::spawn(exchange(ws, start(), rx, move |e| events.send(e).unwrap()));
    tx.send(Input::Audio(vec![0; 32000])).await.unwrap();
    assert!(matches!(seen.recv().await, Some(Event::Started { .. })));
    assert!(
        matches!(timeout(Duration::from_secs(4),seen.recv()).await.unwrap(),Some(Event::Partial{tentative,revision:1,..}) if tentative=="preview")
    );
    assert_eq!(batch(&f.peer).await.unwrap().text, "authoritative");
    tx.send(Input::Stop).await.unwrap();
    let r = timeout(Duration::from_secs(4), client)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(r.text, "authoritative");
    assert_eq!(r.model, "tiny");
    assert_eq!(r.duration_ms, 35);
    assert_eq!(r.transcript_language.as_deref(), Some("en"));
}
#[tokio::test]
async fn pin_auth_and_license_precede_upgrade() {
    let f = fixture(Default::default()).await;
    let wrong = f.peer.clone().with_trust(Some("00".repeat(32)), false);
    assert!(connect(&wrong).await.is_none());
    assert_eq!(f.host.requests.load(Ordering::SeqCst), 0);
    for code in [401, 403] {
        let mut req = format!("wss://127.0.0.1:{}/api/v1/transcribe/stream", f.peer.port)
            .into_client_request()
            .unwrap();
        if code == 403 {
            *f.host.cache.write().await = crate::commands::license::RuntimeLicenseCache::Failed;
            req.headers_mut()
                .insert("X-Voicetypr-Key", "fixture".parse().unwrap());
        }
        let config = crate::tls::sharing::pinned(&f.host.pin).unwrap();
        let err = connect_async_tls_with_config(
            req,
            None,
            true,
            Some(Connector::Rustls(Arc::new(config))),
        )
        .await
        .unwrap_err();
        assert!(matches!(err,Error::Http(r) if r.status().as_u16()==code));
    }
}
#[tokio::test]
async fn busy_cancel_timeout_and_size() {
    let f = fixture(Default::default()).await;
    let mut ws = open(&f).await;
    let mut other = connect(&f.peer).await.unwrap();
    assert!(matches!(event(&mut other).await, Event::Error { .. }));
    close(&mut other, 1013).await;
    ws.send(Message::text(r#"{"type":"cancel"}"#))
        .await
        .unwrap();
    assert!(matches!(event(&mut ws).await, Event::Cancelled { .. }));
    assert!(next(&mut ws).await.is_close());
    for (limits, size, code) in [
        (UploadLimits::default(), CHUNK + 1, 1009),
        (
            UploadLimits {
                budget: Arc::new(Semaphore::new(64)),
                ..Default::default()
            },
            32,
            1009,
        ),
        (
            UploadLimits {
                deadline: Some(Duration::from_millis(300)),
                ..Default::default()
            },
            0,
            1008,
        ),
    ] {
        let fixture = fixture(limits).await;
        let mut ws = open(&fixture).await;
        if size != 0 {
            ws.send(Message::binary(vec![0; size])).await.unwrap();
        }
        assert!(matches!(event(&mut ws).await, Event::Error { .. }));
        close(&mut ws, code).await;
    }
}
#[tokio::test]
async fn gated_or_disconnected_keeps_batch_authority() {
    let f = fixture(Default::default()).await;
    let mut saved: SavedConnection = serde_json::from_value(serde_json::json!({
        "id":"fixture", "host":"127.0.0.1", "port":f.peer.port, "created_at":1
    }))
    .unwrap();
    let job = TranscriptionJob::from_legacy_settings(
        TranscriptionSource::DesktopRecording,
        "remote",
        "tiny",
        None,
        false,
    );
    saved.tls = Some(TlsPin::manual(f.host.pin.clone()).unwrap());
    assert!(!eligible(&saved));
    saved.capabilities = Some(serde_json::from_str("{}").unwrap());
    assert!(!eligible(&saved));
    saved.capabilities = Some(serde_json::from_str(r#"{"supports_streaming":false}"#).unwrap());
    assert!(!eligible(&saved));
    let fallback = final_or_batch(u64::MAX, &f.peer, &job, batch(&f.peer))
        .await
        .unwrap();
    assert_eq!(fallback.text, "authoritative");
    saved.capabilities.as_mut().unwrap().supports_streaming = true;
    assert!(eligible(&saved));
    saved.tls = None;
    assert!(!eligible(&saved));
    let ws = connect(&f.peer).await.unwrap();
    let (tx, rx) = mpsc::channel(8);
    let shutdown = f.host.shutdown.clone();
    tx.send(Input::Audio(vec![0; 32000])).await.unwrap();
    let streamed = timeout(
        Duration::from_secs(4),
        exchange(ws, start(), rx, |event| {
            if matches!(event, Event::Partial { .. }) {
                shutdown.cancel()
            }
        }),
    )
    .await
    .unwrap();
    assert!(streamed.is_none());
    let (sender, result) = oneshot::channel();
    if let Some(response) = streamed {
        sender.send(response).unwrap();
    } else {
        drop(sender);
    }
    PENDING.lock().unwrap().insert(
        u64::MAX,
        Pending {
            peer: f.peer.clone(),
            language: None,
            result,
        },
    );
    let fallback = final_or_batch(u64::MAX, &f.peer, &job, batch(&f.peer))
        .await
        .unwrap();
    assert_eq!(fallback.text, "authoritative");
}

#[tokio::test]
async fn start_must_precede_audio_and_have_a_supported_format() {
    for frame in [
        Message::binary(vec![0; 32]),
        Message::text(r#"{"type":"stop"}"#),
        Message::text(r#"{"type":"start","session_id":1,"sample_rate":7999,"channels":1}"#),
        Message::text(r#"{"type":"start","session_id":1,"sample_rate":16000,"channels":3}"#),
    ] {
        let f = fixture(Default::default()).await;
        let mut ws = connect(&f.peer).await.unwrap();
        ws.send(frame).await.unwrap();
        assert!(matches!(event(&mut ws).await, Event::Error { .. }));
        close(&mut ws, 1008).await;
    }
}

#[tokio::test]
async fn cancel_while_waiting_for_final_turn_releases_budget() {
    let limits = UploadLimits::default();
    let budget = limits.budget.clone();
    let initial = budget.available_permits();
    let f = fixture(limits).await;
    let _busy = f.host.guard.acquire().await.unwrap();
    let mut ws = open(&f).await;
    ws.send(Message::binary(vec![0; 32000])).await.unwrap();
    ws.send(Message::text(r#"{"type":"stop"}"#)).await.unwrap();
    ws.send(Message::text(r#"{"type":"cancel"}"#))
        .await
        .unwrap();
    assert!(matches!(event(&mut ws).await, Event::Cancelled { .. }));
    assert!(next(&mut ws).await.is_close());
    assert_eq!(budget.available_permits(), initial);
}

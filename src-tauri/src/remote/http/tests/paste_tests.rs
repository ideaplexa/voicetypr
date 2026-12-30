use super::support::*;
use crate::remote::http::DELIVERY_HEADER;
use warp::{Filter, Rejection, Reply};

struct PasteContext {
    password: Option<String>,
    allow_paste: bool,
    transcript: String,
    deliver_result: Result<bool, String>,
    delivered_calls: Mutex<Vec<String>>,
    transcribe_calls: AtomicU32,
}

impl PasteContext {
    fn new(password: Option<&str>, allow_paste: bool) -> Self {
        Self {
            password: password.map(str::to_string),
            allow_paste,
            transcript: "hello from the phone".to_string(),
            deliver_result: Ok(true),
            delivered_calls: Mutex::new(Vec::new()),
            transcribe_calls: AtomicU32::new(0),
        }
    }

    fn with_transcript(mut self, transcript: &str) -> Self {
        self.transcript = transcript.to_string();
        self
    }

    fn with_delivery(mut self, result: Result<bool, String>) -> Self {
        self.deliver_result = result;
        self
    }

    fn calls(&self) -> Vec<String> {
        self.delivered_calls.lock().unwrap().clone()
    }
}

impl ServerContext for PasteContext {
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        licensed_host_cache()
    }

    fn get_model_name(&self) -> String {
        "base.en".to_string()
    }

    fn get_server_name(&self) -> String {
        "paste-host".to_string()
    }

    fn get_password(&self) -> Option<String> {
        self.password.clone()
    }

    fn allow_remote_paste(&self) -> bool {
        self.allow_paste
    }

    fn transcribe(
        &self,
        _audio_data: &[u8],
        _spoken_language: Option<&str>,
        _transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
        let job = crate::transcription::TranscriptionJob::from_legacy_settings(
            crate::transcription::TranscriptionSource::RemoteServer,
            "remote",
            "base.en",
            None,
            false,
        );
        Ok(
            crate::transcription::TranscriptionResult::new(&job, self.transcript.clone())
                .with_transcript_language(Some("en".into())),
        )
    }

    fn prepare_paste(&self, take: &TranscriptionResult) -> Result<String, String> {
        use crate::writing::{FormatStageSettings, TextReplacementRule, WritingSettings};
        let settings = WritingSettings {
            replacements: vec![TextReplacementRule {
                from: "voice typer".into(),
                to: "VoiceTypr".into(),
                enabled: true,
                language: None,
            }],
            spoken_punctuation: true,
            ..Default::default()
        };
        Ok(crate::remote::paste::prepare(
            take,
            &settings,
            FormatStageSettings {
                paragraphs: true,
                remove_fillers: true,
            },
        ))
    }

    fn deliver_to_cursor(&self, text: &str) -> Result<bool, String> {
        self.delivered_calls.lock().unwrap().push(text.to_string());
        self.deliver_result.clone()
    }
}

fn paste_routes(
    ctx: Arc<PasteContext>,
    guard: Arc<Semaphore>,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    create_routes(ctx, guard, test_client_activity())
}

fn request_with_delivery(delivery: Option<&str>, key: Option<&str>) -> warp::test::RequestBuilder {
    let mut request = warp::test::request()
        .method("POST")
        .path("/api/v1/transcribe")
        .header("content-type", "audio/wav");
    if let Some(delivery) = delivery {
        request = request.header(DELIVERY_HEADER, delivery);
    }
    if let Some(key) = key {
        request = request.header(AUTH_HEADER, key);
    }
    request
}

#[tokio::test]
async fn default_without_header_never_pastes_and_omits_delivered() {
    let ctx = Arc::new(PasteContext::new(Some("secret"), true));
    let routes = paste_routes(ctx.clone(), test_transcription_guard());

    let response = request_with_delivery(None, Some("secret"))
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    let value: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(value["text"], "hello from the phone");
    assert!(value.get("delivered").is_none());
    assert!(ctx.calls().is_empty());
}

#[tokio::test]
async fn return_text_is_case_insensitive_and_never_pastes() {
    let ctx = Arc::new(PasteContext::new(Some("secret"), true));
    let routes = paste_routes(ctx.clone(), test_transcription_guard());

    let response = request_with_delivery(Some("  ReTuRn_TeXt  "), Some("secret"))
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    let value: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
    assert!(value.get("delivered").is_none());
    assert!(ctx.calls().is_empty());
}

#[tokio::test]
async fn paste_at_cursor_rejected_before_permit_when_opt_in_disabled() {
    let ctx = Arc::new(PasteContext::new(Some("secret"), false));
    // Zero permits: a request that reached the main route would hang here.
    let routes = paste_routes(ctx.clone(), Arc::new(Semaphore::new(0)));

    let response = tokio::time::timeout(
        Duration::from_secs(5),
        request_with_delivery(Some("paste_at_cursor"), Some("secret"))
            .body(b"audio")
            .reply(&routes),
    )
    .await
    .expect("delivery preflight must not wait for a transcription permit");

    assert_eq!(response.status(), 403);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "remote_paste_disabled");
    assert_eq!(ctx.transcribe_calls.load(Ordering::SeqCst), 0);
    assert!(ctx.calls().is_empty());
}

#[tokio::test]
async fn paste_at_cursor_rejected_when_passwordless_even_if_opted_in() {
    let ctx = Arc::new(PasteContext::new(None, true));
    let routes = paste_routes(ctx.clone(), Arc::new(Semaphore::new(0)));

    let response = tokio::time::timeout(
        Duration::from_secs(5),
        request_with_delivery(Some("paste_at_cursor"), None)
            .body(b"audio")
            .reply(&routes),
    )
    .await
    .expect("delivery preflight must not wait for a transcription permit");

    assert_eq!(response.status(), 403);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "remote_paste_disabled");
    assert_eq!(ctx.transcribe_calls.load(Ordering::SeqCst), 0);
    assert!(ctx.calls().is_empty());
}

#[tokio::test]
async fn paste_at_cursor_rejected_when_configured_password_is_empty() {
    let ctx = Arc::new(PasteContext::new(Some(""), true));
    let routes = paste_routes(ctx.clone(), Arc::new(Semaphore::new(0)));

    let response = request_with_delivery(Some("paste_at_cursor"), None)
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 401);
    assert_eq!(ctx.transcribe_calls.load(Ordering::SeqCst), 0);
    assert!(ctx.calls().is_empty());
}

#[tokio::test]
async fn paste_at_cursor_rejected_with_wrong_password() {
    let ctx = Arc::new(PasteContext::new(Some("secret"), true));
    let routes = paste_routes(ctx.clone(), Arc::new(Semaphore::new(0)));

    let response = tokio::time::timeout(
        Duration::from_secs(5),
        request_with_delivery(Some("paste_at_cursor"), Some("wrong"))
            .body(b"audio")
            .reply(&routes),
    )
    .await
    .expect("auth preflight must not wait for a transcription permit");

    assert_eq!(response.status(), 401);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "unauthorized");
    assert_eq!(ctx.transcribe_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn invalid_delivery_mode_rejected_before_permit() {
    let ctx = Arc::new(PasteContext::new(None, true));
    let routes = paste_routes(ctx.clone(), Arc::new(Semaphore::new(0)));

    let response = tokio::time::timeout(
        Duration::from_secs(5),
        request_with_delivery(Some("type_somewhere_else"), None)
            .body(b"audio")
            .reply(&routes),
    )
    .await
    .expect("delivery preflight must not wait for a transcription permit");

    assert_eq!(response.status(), 400);
    let body: ErrorResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.error, "invalid_delivery_mode");
    assert_eq!(ctx.transcribe_calls.load(Ordering::SeqCst), 0);
    assert!(ctx.calls().is_empty());
}

#[tokio::test]
async fn paste_at_cursor_pastes_and_reports_delivered_true() {
    let ctx = Arc::new(PasteContext::new(Some("secret"), true));
    let routes = paste_routes(ctx.clone(), test_transcription_guard());

    let response = request_with_delivery(Some("paste_at_cursor"), Some("secret"))
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    let body: TranscribeResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.text, "hello from the phone");
    assert_eq!(body.delivered, Some(true));
    assert_eq!(ctx.calls(), vec!["Hello from the phone".to_string()]);
}

#[tokio::test]
async fn paste_at_cursor_failure_keeps_text_and_reports_delivered_false() {
    let ctx = Arc::new(
        PasteContext::new(Some("secret"), true)
            .with_delivery(Err("remote_paste_unavailable".to_string())),
    );
    let routes = paste_routes(ctx.clone(), test_transcription_guard());

    let response = request_with_delivery(Some(" PASTE_AT_CURSOR "), Some("secret"))
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    let body: TranscribeResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.text, "hello from the phone");
    assert_eq!(body.delivered, Some(false));
    assert_eq!(ctx.calls(), vec!["Hello from the phone".to_string()]);
}

#[tokio::test]
async fn paste_at_cursor_reports_false_when_host_leaves_text_on_clipboard() {
    let ctx = Arc::new(PasteContext::new(Some("secret"), true).with_delivery(Ok(false)));
    let routes = paste_routes(ctx.clone(), test_transcription_guard());

    let response = request_with_delivery(Some("paste_at_cursor"), Some("secret"))
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    let body: TranscribeResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.text, "hello from the phone");
    assert_eq!(body.delivered, Some(false));
}

#[tokio::test]
async fn paste_at_cursor_skips_paste_for_whitespace_transcript() {
    let ctx = Arc::new(PasteContext::new(Some("secret"), true).with_transcript("   \n\t "));
    let routes = paste_routes(ctx.clone(), test_transcription_guard());

    let response = request_with_delivery(Some("paste_at_cursor"), Some("secret"))
        .body(b"audio")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), 200);
    let body: TranscribeResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.text, "   \n\t ");
    assert_eq!(body.delivered, Some(false));
    assert!(ctx.calls().is_empty());
}

async fn status_capability(ctx: Arc<PasteContext>, key: Option<&str>) -> bool {
    let routes = paste_routes(ctx, test_transcription_guard());
    let mut request = warp::test::request().method("GET").path("/api/v1/status");
    if let Some(key) = key {
        request = request.header(AUTH_HEADER, key);
    }
    let response = request.reply(&routes).await;
    assert_eq!(response.status(), 200);
    let body: StatusResponse = serde_json::from_slice(response.body()).unwrap();
    body.capabilities
        .expect("capabilities")
        .supports_paste_at_cursor
}

#[tokio::test]
async fn status_advertises_paste_only_with_password_and_opt_in() {
    assert!(
        status_capability(
            Arc::new(PasteContext::new(Some("secret"), true)),
            Some("secret")
        )
        .await
    );
    assert!(
        !status_capability(
            Arc::new(PasteContext::new(Some("secret"), false)),
            Some("secret")
        )
        .await
    );
    assert!(
        !status_capability(Arc::new(PasteContext::new(None, true)), None).await,
        "passwordless host must never advertise paste"
    );
}

struct GatedPasteContext {
    shutdown: tokio_util::sync::CancellationToken,
    allow_paste: std::sync::atomic::AtomicBool,
    started: Arc<Notify>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    delivered_calls: Mutex<Vec<String>>,
}

impl GatedPasteContext {
    fn new() -> (Self, std::sync::mpsc::Sender<()>) {
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        (
            Self {
                shutdown: tokio_util::sync::CancellationToken::new(),
                allow_paste: std::sync::atomic::AtomicBool::new(true),
                started: Arc::new(Notify::new()),
                release: std::sync::Mutex::new(release_rx),
                delivered_calls: Mutex::new(Vec::new()),
            },
            release_tx,
        )
    }

    fn calls(&self) -> Vec<String> {
        self.delivered_calls.lock().unwrap().clone()
    }
}

impl ServerContext for GatedPasteContext {
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        licensed_host_cache()
    }

    fn get_model_name(&self) -> String {
        "base.en".to_string()
    }

    fn get_server_name(&self) -> String {
        "gated-paste-host".to_string()
    }

    fn get_password(&self) -> Option<String> {
        Some("secret".to_string())
    }

    fn allow_remote_paste(&self) -> bool {
        self.allow_paste.load(Ordering::SeqCst)
    }

    fn stream_shutdown(&self) -> tokio_util::sync::CancellationToken {
        self.shutdown.clone()
    }

    fn transcribe(
        &self,
        _audio_data: &[u8],
        _spoken_language: Option<&str>,
        _transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        self.started.notify_one();
        match self
            .release
            .lock()
            .expect("release gate mutex poisoned")
            .recv_timeout(Duration::from_secs(10))
        {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                panic!("the test did not release its transcription gate");
            }
        }
        let job = crate::transcription::TranscriptionJob::from_legacy_settings(
            crate::transcription::TranscriptionSource::RemoteServer,
            "remote",
            "base.en",
            None,
            false,
        );
        Ok(crate::transcription::TranscriptionResult::new(
            &job,
            "gated paste text",
        ))
    }

    fn deliver_to_cursor(&self, text: &str) -> Result<bool, String> {
        self.delivered_calls.lock().unwrap().push(text.to_string());
        Ok(true)
    }
}

async fn assert_midflight_paste_skipped(
    ctx: Arc<GatedPasteContext>,
    release: std::sync::mpsc::Sender<()>,
    stop: impl FnOnce(&GatedPasteContext),
) {
    let routes = create_routes(
        ctx.clone(),
        test_transcription_guard(),
        test_client_activity(),
    );
    let request = tokio::spawn(async move {
        request_with_delivery(Some("paste_at_cursor"), Some("secret"))
            .body(b"audio")
            .reply(&routes)
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), ctx.started.notified())
        .await
        .expect("transcription should start");
    stop(&ctx);
    drop(release);
    let response = tokio::time::timeout(Duration::from_secs(5), request)
        .await
        .expect("request should finish")
        .expect("request task panicked");
    assert_eq!(response.status(), 200);
    let body: TranscribeResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.text, "gated paste text");
    assert_eq!(body.delivered, Some(false));
    assert!(ctx.calls().is_empty(), "cursor must not be touched");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_during_transcription_skips_paste_and_keeps_text() {
    let (ctx, release) = GatedPasteContext::new();
    let ctx = Arc::new(ctx);
    assert_midflight_paste_skipped(ctx.clone(), release, |ctx| {
        ctx.shutdown.cancel();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabling_paste_during_transcription_skips_paste_and_keeps_text() {
    let (ctx, release) = GatedPasteContext::new();
    let ctx = Arc::new(ctx);
    assert_midflight_paste_skipped(ctx.clone(), release, |ctx| {
        ctx.allow_paste.store(false, Ordering::SeqCst);
    })
    .await;
}

#[tokio::test]
async fn writing_is_applied_only_to_the_cursor_copy() {
    let raw = "i um use voice typer period";
    let ctx = Arc::new(PasteContext::new(Some("secret"), true).with_transcript(raw));
    let routes = paste_routes(ctx.clone(), test_transcription_guard());
    let response = request_with_delivery(Some("paste_at_cursor"), Some("secret"))
        .body(b"audio")
        .reply(&routes)
        .await;
    let body: TranscribeResponse = serde_json::from_slice(response.body()).unwrap();
    assert_eq!(body.text, raw);
    assert_eq!(ctx.calls(), ["I use VoiceTypr."]);
}

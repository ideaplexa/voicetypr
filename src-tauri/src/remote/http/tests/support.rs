pub(super) use base64::engine::general_purpose::STANDARD as BASE64;
pub(super) use base64::Engine;
pub(super) use std::sync::atomic::{AtomicU32, Ordering};
pub(super) use std::sync::{Arc, Mutex};
pub(super) use std::time::Duration;
pub(super) use tokio::sync::{Notify, RwLock, Semaphore};
pub(super) use tokio::time::sleep;

pub(super) use crate::commands::license::RuntimeLicenseCache;
pub(super) use crate::remote::http::auth::auth_matches;
pub(super) use crate::remote::http::control::remote_capabilities_for_engine;
pub(super) use crate::remote::http::transcribe::{handle_transcribe, TranscribeRequestParts};
pub(super) use crate::remote::http::{
    create_routes, create_routes_with_limits, licensed_host_cache, ClientActivityMap,
    ServerContext, AUTH_HEADER, CONTEXT_HEADER, MAX_AUDIO_BODY_BYTES, MAX_CONTEXT_HEADER_BYTES,
    MAX_CONTROL_BODY_BYTES, REMOTE_TRANSCRIBE_TIMEOUT,
};
pub(super) use crate::remote::server::{
    ErrorResponse, RemoteModelControlSnapshot, ShareableRemoteModelInfo, StatusResponse,
    TranscribeResponse, REMOTE_PROTOCOL_VERSION,
};
pub(super) use crate::remote::upload::UploadLimits;
pub(super) use crate::transcription::TranscriptionResult;

pub(super) fn mock_model_control_snapshot(model_name: &str) -> RemoteModelControlSnapshot {
    RemoteModelControlSnapshot {
        current: ShareableRemoteModelInfo {
            id: model_name.to_string(),
            display_name: format!("{model_name} display"),
            engine: "whisper".to_string(),
            recommended: Some(true),
            speed_score: Some(8),
            accuracy_score: Some(7),
        },
        available: vec![ShareableRemoteModelInfo {
            id: model_name.to_string(),
            display_name: format!("{model_name} display"),
            engine: "whisper".to_string(),
            recommended: Some(true),
            speed_score: Some(8),
            accuracy_score: Some(7),
        }],
    }
}
pub(super) fn test_transcription_guard() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(1))
}

pub(super) fn test_client_activity() -> ClientActivityMap {
    Arc::new(Mutex::new(std::collections::HashMap::new()))
}

pub(super) struct MockContext;

impl ServerContext for MockContext {
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        licensed_host_cache()
    }

    fn get_model_name(&self) -> String {
        "mock-model".to_string()
    }
    fn get_server_name(&self) -> String {
        "mock-server".to_string()
    }
    fn get_password(&self) -> Option<String> {
        None
    }
    fn transcribe(
        &self,
        _audio_data: &[u8],
        _spoken_language: Option<&str>,
        _transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        let job = crate::transcription::TranscriptionJob::from_legacy_settings(
            crate::transcription::TranscriptionSource::RemoteServer,
            "remote",
            "mock-model",
            None,
            false,
        );
        Ok(
            crate::transcription::TranscriptionResult::new(&job, "mock transcription")
                .with_processing_duration_ms(Some(100)),
        )
    }

    fn get_model_control_snapshot(&self) -> Result<RemoteModelControlSnapshot, String> {
        Ok(mock_model_control_snapshot("mock-model"))
    }
    fn update_shared_model(
        &self,
        model_id: &str,
        engine: &str,
    ) -> Result<RemoteModelControlSnapshot, String> {
        if engine != "whisper" && engine != "parakeet" {
            return Err(format!("Unsupported sharing engine '{engine}'"));
        }
        Ok(mock_model_control_snapshot(model_id))
    }
}

/// Mock context with configurable delay to simulate transcription time
pub(super) struct DelayedMockContext {
    delay_ms: u64,
    pub(super) request_counter: AtomicU32,
    active_transcriptions: AtomicU32,
    max_concurrent: AtomicU32,
}

impl DelayedMockContext {
    pub(super) fn new(delay_ms: u64) -> Self {
        Self {
            delay_ms,
            request_counter: AtomicU32::new(0),
            active_transcriptions: AtomicU32::new(0),
            max_concurrent: AtomicU32::new(0),
        }
    }

    pub(super) fn max_concurrent_transcriptions(&self) -> u32 {
        self.max_concurrent.load(Ordering::SeqCst)
    }
}

impl ServerContext for DelayedMockContext {
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        licensed_host_cache()
    }

    fn get_model_name(&self) -> String {
        "delayed-mock-model".to_string()
    }
    fn get_server_name(&self) -> String {
        "delayed-mock-server".to_string()
    }
    fn get_password(&self) -> Option<String> {
        None
    }
    fn transcribe(
        &self,
        audio_data: &[u8],
        _spoken_language: Option<&str>,
        _transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        // Increment request counter
        let request_num = self.request_counter.fetch_add(1, Ordering::SeqCst) + 1;

        let current = self.active_transcriptions.fetch_add(1, Ordering::SeqCst) + 1;
        let mut max = self.max_concurrent.load(Ordering::SeqCst);
        while current > max {
            match self.max_concurrent.compare_exchange(
                max,
                current,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(actual) => max = actual,
            }
        }

        // Simulate transcription delay (blocking, as real transcription would be)
        std::thread::sleep(std::time::Duration::from_millis(self.delay_ms));

        self.active_transcriptions.fetch_sub(1, Ordering::SeqCst);

        let job = crate::transcription::TranscriptionJob::from_legacy_settings(
            crate::transcription::TranscriptionSource::RemoteServer,
            "remote",
            "delayed-mock-model",
            None,
            false,
        );

        Ok(crate::transcription::TranscriptionResult::new(
            &job,
            format!("transcription-{}-len-{}", request_num, audio_data.len()),
        )
        .with_processing_duration_ms(Some(self.delay_ms)))
    }

    fn get_model_control_snapshot(&self) -> Result<RemoteModelControlSnapshot, String> {
        Ok(mock_model_control_snapshot("delayed-mock-model"))
    }
    fn update_shared_model(
        &self,
        model_id: &str,
        engine: &str,
    ) -> Result<RemoteModelControlSnapshot, String> {
        if engine != "whisper" && engine != "parakeet" {
            return Err(format!("Unsupported sharing engine '{engine}'"));
        }
        Ok(mock_model_control_snapshot(model_id))
    }
}

/// Signals entry to `transcribe` and parks with the engine and permit in flight.
pub(super) struct GatedMockContext {
    pub(super) protected: bool,
    started: Arc<Notify>,
    /// Blocking release gate: `transcribe` parks on `recv()`. The test
    /// holds the matching `Sender` and drops it to open the gate. Wrapped
    /// in a `Mutex` because `mpsc::Receiver` is `Send` but not `Sync`;
    /// only the single transcribe consumer ever locks it (no contention).
    release: Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
}

impl GatedMockContext {
    /// Returns the context plus the entry notification and the
    /// release `Sender` (drop to unblock transcription).
    pub(super) fn new() -> (Self, Arc<Notify>, std::sync::mpsc::Sender<()>) {
        let started = Arc::new(Notify::new());
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let ctx = Self {
            protected: false,
            started: started.clone(),
            release: Arc::new(std::sync::Mutex::new(release_rx)),
        };
        (ctx, started, release_tx)
    }
}

impl ServerContext for GatedMockContext {
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        licensed_host_cache()
    }

    fn get_model_name(&self) -> String {
        "gated-mock-model".to_string()
    }
    fn get_server_name(&self) -> String {
        "gated-mock-server".to_string()
    }
    fn get_password(&self) -> Option<String> {
        self.protected.then(|| "secret".into())
    }
    fn allow_model_control(&self) -> bool {
        true
    }
    fn transcribe(
        &self,
        audio_data: &[u8],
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
            "gated-mock-model",
            None,
            false,
        );
        Ok(crate::transcription::TranscriptionResult::new(
            &job,
            format!("gated-transcription-len-{}", audio_data.len()),
        ))
    }
    fn get_model_control_snapshot(&self) -> Result<RemoteModelControlSnapshot, String> {
        Ok(mock_model_control_snapshot("gated-mock-model"))
    }
    fn update_shared_model(
        &self,
        model_id: &str,
        engine: &str,
    ) -> Result<RemoteModelControlSnapshot, String> {
        if engine != "whisper" && engine != "parakeet" {
            return Err(format!("Unsupported sharing engine '{engine}'"));
        }
        Ok(mock_model_control_snapshot(model_id))
    }
}

/// Mock context that fails on specific request numbers
pub(super) struct FailingMockContext {
    fail_on_requests: Vec<u32>,
    request_counter: AtomicU32,
}

impl FailingMockContext {
    pub(super) fn new(fail_on_requests: Vec<u32>) -> Self {
        Self {
            fail_on_requests,
            request_counter: AtomicU32::new(0),
        }
    }
}

impl ServerContext for FailingMockContext {
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        licensed_host_cache()
    }

    fn get_model_name(&self) -> String {
        "failing-mock-model".to_string()
    }
    fn get_server_name(&self) -> String {
        "failing-mock-server".to_string()
    }
    fn get_password(&self) -> Option<String> {
        None
    }
    fn transcribe(
        &self,
        _audio_data: &[u8],
        _spoken_language: Option<&str>,
        _transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        let request_num = self.request_counter.fetch_add(1, Ordering::SeqCst) + 1;

        if self.fail_on_requests.contains(&request_num) {
            return Err(format!("Simulated failure on request {}", request_num));
        }

        let job = crate::transcription::TranscriptionJob::from_legacy_settings(
            crate::transcription::TranscriptionSource::RemoteServer,
            "remote",
            "failing-mock-model",
            None,
            false,
        );

        Ok(
            crate::transcription::TranscriptionResult::new(
                &job,
                format!("success-{}", request_num),
            )
            .with_processing_duration_ms(Some(10)),
        )
    }

    fn get_model_control_snapshot(&self) -> Result<RemoteModelControlSnapshot, String> {
        Ok(mock_model_control_snapshot("failing-mock-model"))
    }
    fn update_shared_model(
        &self,
        model_id: &str,
        engine: &str,
    ) -> Result<RemoteModelControlSnapshot, String> {
        if engine != "whisper" && engine != "parakeet" {
            return Err(format!("Unsupported sharing engine '{engine}'"));
        }
        Ok(mock_model_control_snapshot(model_id))
    }
}

#[test]
fn test_mock_context() {
    let ctx = MockContext;
    assert_eq!(ctx.get_model_name(), "mock-model");
    assert_eq!(ctx.get_server_name(), "mock-server");
    assert!(ctx.get_password().is_none());
}

pub(super) struct PasswordedControlContext {
    pub(super) password: String,
    pub(super) model_name: String,
    pub(super) allow_model_control: bool,
}

impl ServerContext for PasswordedControlContext {
    fn license_cache(&self) -> Arc<RwLock<RuntimeLicenseCache>> {
        licensed_host_cache()
    }

    fn get_model_name(&self) -> String {
        self.model_name.clone()
    }
    fn get_server_name(&self) -> String {
        "passworded-server".to_string()
    }
    fn get_password(&self) -> Option<String> {
        Some(self.password.clone())
    }
    fn allow_model_control(&self) -> bool {
        self.allow_model_control
    }
    fn transcribe(
        &self,
        _audio_data: &[u8],
        _spoken_language: Option<&str>,
        _transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        let job = crate::transcription::TranscriptionJob::from_legacy_settings(
            crate::transcription::TranscriptionSource::RemoteServer,
            "remote",
            self.model_name.clone(),
            None,
            false,
        );
        Ok(crate::transcription::TranscriptionResult::new(&job, "ok"))
    }
    fn get_model_control_snapshot(&self) -> Result<RemoteModelControlSnapshot, String> {
        Ok(mock_model_control_snapshot(&self.model_name))
    }
    fn update_shared_model(
        &self,
        model_id: &str,
        engine: &str,
    ) -> Result<RemoteModelControlSnapshot, String> {
        if engine != "whisper" && engine != "parakeet" {
            return Err(format!("Unsupported sharing engine '{engine}'"));
        }
        if model_id == "missing" {
            return Err(format!("Model '{model_id}' not found or not downloaded"));
        }
        Ok(mock_model_control_snapshot(model_id))
    }
}

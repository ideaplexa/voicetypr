//! Real transcription context for the remote HTTP server
//!
//! Implements ServerContext using actual Whisper or Parakeet transcription.

use std::path::PathBuf;

use crate::transcription::engine_priority::EngineUse;
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use tauri::AppHandle;

use super::http::ServerContext;
use super::server::RemoteModelControlSnapshot;
use crate::transcription::TranscriptionResult;
use crate::whisper::cache::TranscriberCache;

mod engines;
mod lan_audio;

/// Configuration for the transcription server
#[derive(Clone)]
pub struct TranscriptionServerConfig {
    /// Server's display name (e.g., "Desktop-PC")
    pub server_name: String,
    /// Password for authentication (None = no auth required)
    pub password: Option<String>,
    /// Path to the currently selected model
    pub model_path: PathBuf,
    /// Name of the current model (e.g., "large-v3-turbo")
    pub model_name: String,
}

/// Current model configuration served by the remote server.
#[derive(Clone)]
pub struct SharedModelState {
    /// Current model name.
    pub model_name: String,
    /// Current model path, only used by Whisper.
    pub model_path: PathBuf,
    /// Current engine type (whisper, parakeet, etc.).
    pub engine: String,
}

/// Shared state that can be updated while the server is running
#[derive(Clone)]
pub struct SharedServerState {
    state: Arc<RwLock<SharedModelState>>,
}

impl SharedServerState {
    /// Create new shared state from initial values
    pub fn new(model_name: String, model_path: PathBuf, engine: String) -> Self {
        Self {
            state: Arc::new(RwLock::new(SharedModelState {
                model_name,
                model_path,
                engine,
            })),
        }
    }

    /// Update the model atomically.
    pub fn update_model(&self, model_name: String, model_path: PathBuf, engine: String) {
        if let Ok(mut state) = self.state.write() {
            *state = SharedModelState {
                model_name,
                model_path,
                engine,
            };
        }
    }

    /// Snapshot the current model state atomically.
    pub fn snapshot(&self) -> SharedModelState {
        self.state
            .read()
            .map(|state| state.clone())
            .unwrap_or_else(|_| SharedModelState {
                model_name: String::new(),
                model_path: PathBuf::new(),
                engine: "whisper".to_string(),
            })
    }

    /// Get the current model name
    pub fn get_model_name(&self) -> String {
        self.snapshot().model_name
    }

    /// Get the current model path (test-only accessor)
    #[cfg(test)]
    pub fn get_model_path(&self) -> PathBuf {
        self.snapshot().model_path
    }

    /// Get the current engine
    pub fn get_engine(&self) -> String {
        self.snapshot().engine
    }
}

/// Real transcription context that uses Whisper or Parakeet
///
/// Uses std::sync::Mutex for the cache because transcription is inherently
/// blocking/CPU-bound and we want to serialize requests (as per design).
pub struct RealTranscriptionContext {
    pub(super) stream_shutdown: tokio_util::sync::CancellationToken,
    pub(super) tls_fingerprint: Option<String>,
    /// Server name (static)
    server_name: String,
    /// Password for authentication
    password: Option<String>,
    /// Shared state for dynamic model updates
    shared_state: SharedServerState,
    /// Cache for loaded transcriber models - uses std Mutex for blocking access
    cache: Arc<StdMutex<TranscriberCache>>,
    /// AppHandle for accessing Parakeet manager (optional, needed for parakeet engine)
    app_handle: Option<AppHandle>,
    /// The hotkey's license cache; a context without the app refuses transcription.
    license_cache: LicenseCacheHandle,
}

type LicenseCacheHandle = Arc<tokio::sync::RwLock<crate::commands::license::RuntimeLicenseCache>>;

fn license_cache_for(app_handle: Option<&AppHandle>) -> LicenseCacheHandle {
    use tauri::Manager;
    app_handle
        .and_then(|app| app.try_state::<crate::AppState>())
        .map(|state| state.license_cache.clone())
        .unwrap_or_else(|| {
            Arc::new(tokio::sync::RwLock::new(
                crate::commands::license::RuntimeLicenseCache::Failed,
            ))
        })
}

impl RealTranscriptionContext {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(crate) fn whisper_cache_handle(&self) -> Arc<StdMutex<TranscriberCache>> {
        Arc::clone(&self.cache)
    }

    /// Create a new transcription context with shared state and AppHandle
    pub fn new_with_shared_state(
        server_name: String,
        password: Option<String>,
        shared_state: SharedServerState,
        app_handle: Option<AppHandle>,
    ) -> Self {
        Self {
            server_name,
            password,
            shared_state,
            stream_shutdown: Default::default(),
            tls_fingerprint: None,
            cache: Arc::new(StdMutex::new(TranscriberCache::new())),
            license_cache: license_cache_for(app_handle.as_ref()),
            app_handle,
        }
    }

    /// Create a new transcription context (legacy, creates its own shared state)
    #[cfg(test)]
    pub fn new(config: TranscriptionServerConfig) -> Self {
        // Default to whisper engine for legacy compatibility
        let shared_state =
            SharedServerState::new(config.model_name, config.model_path, "whisper".to_string());
        Self {
            server_name: config.server_name,
            password: config.password,
            shared_state,
            stream_shutdown: Default::default(),
            tls_fingerprint: None,
            cache: Arc::new(StdMutex::new(TranscriberCache::new())),
            app_handle: None,
            license_cache: license_cache_for(None),
        }
    }

    /// Serve as a licensed host in tests that exercise the real engines.
    #[cfg(test)]
    pub fn licensed_for_tests(mut self) -> Self {
        self.license_cache = crate::remote::http::licensed_host_cache();
        self
    }

    /// Update the model being served
    #[cfg(test)]
    pub fn update_model(&mut self, model_path: PathBuf, model_name: String, engine: String) {
        self.shared_state
            .update_model(model_name, model_path, engine);
    }

    /// Update the password
    #[cfg(test)]
    pub fn update_password(&mut self, password: Option<String>) {
        self.password = password;
    }

    /// Get the current model path
    #[cfg(test)]
    pub fn get_model_path(&self) -> PathBuf {
        self.shared_state.get_model_path()
    }

    async fn model_control_snapshot(&self) -> Result<RemoteModelControlSnapshot, String> {
        let app = self
            .app_handle
            .as_ref()
            .ok_or_else(|| "Remote control requires app context".to_string())?;

        crate::remote::model_control::build_remote_model_control_snapshot(app, &self.shared_state)
            .await
    }

    async fn set_shared_model(
        &self,
        model_id: String,
        engine: String,
    ) -> Result<RemoteModelControlSnapshot, String> {
        let app = self
            .app_handle
            .as_ref()
            .ok_or_else(|| "Remote control requires app context".to_string())?;

        crate::remote::model_control::update_remote_shared_model(
            app,
            &self.shared_state,
            &model_id,
            &engine,
        )
        .await
    }
}

impl ServerContext for RealTranscriptionContext {
    fn tls_fingerprint(&self) -> Option<String> {
        self.tls_fingerprint.clone()
    }
    fn get_model_name(&self) -> String {
        // Read current model name from shared state (dynamic)
        self.shared_state.get_model_name()
    }

    fn get_server_name(&self) -> String {
        self.server_name.clone()
    }

    fn get_password(&self) -> Option<String> {
        self.password.clone()
    }

    fn license_cache(&self) -> LicenseCacheHandle {
        self.license_cache.clone()
    }

    fn trial_clock_observer(&self) -> Option<Box<dyn FnOnce() + Send + 'static>> {
        let app = self.app_handle.clone()?;
        Some(Box::new(move || crate::license::trial_clock::observe(&app)))
    }

    fn get_engine(&self) -> String {
        self.shared_state.get_engine()
    }

    fn model_status_snapshot(&self) -> (String, String) {
        let snap = self.shared_state.snapshot();
        (snap.engine, snap.model_name)
    }

    fn stream_shutdown(&self) -> tokio_util::sync::CancellationToken {
        self.stream_shutdown.clone()
    }
    fn preview_window(
        &self,
        wav: &[u8],
        language: Option<&str>,
        context: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        self.transcribe_inner(
            wav,
            language,
            Some("transcribe"),
            context,
            EngineUse::Preview,
            None,
        )
    }
    fn preview_window_cancellable(
        &self,
        wav: &[u8],
        language: Option<&str>,
        context: Option<&str>,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<TranscriptionResult, String> {
        self.transcribe_inner(
            wav,
            language,
            Some("transcribe"),
            context,
            EngineUse::Preview,
            Some(cancelled),
        )
    }
    fn transcribe(
        &self,
        audio_data: &[u8],
        spoken_language: Option<&str>,
        transcription_task: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        self.transcribe_inner(
            audio_data,
            spoken_language,
            transcription_task,
            None,
            EngineUse::Dictation,
            None,
        )
    }

    fn transcribe_with_context(
        &self,
        audio_data: &[u8],
        spoken_language: Option<&str>,
        transcription_task: Option<&str>,
        context: Option<&str>,
    ) -> Result<TranscriptionResult, String> {
        self.transcribe_inner(
            audio_data,
            spoken_language,
            transcription_task,
            context,
            EngineUse::Dictation,
            None,
        )
    }

    fn transcribe_with_context_cancellable(
        &self,
        audio_data: &[u8],
        spoken_language: Option<&str>,
        transcription_task: Option<&str>,
        context: Option<&str>,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<TranscriptionResult, String> {
        self.transcribe_inner(
            audio_data,
            spoken_language,
            transcription_task,
            context,
            EngineUse::Dictation,
            Some(cancelled),
        )
    }

    fn get_model_control_snapshot(&self) -> Result<RemoteModelControlSnapshot, String> {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(self.model_control_snapshot())
        })
    }

    fn update_shared_model(
        &self,
        model_id: &str,
        engine: &str,
    ) -> Result<RemoteModelControlSnapshot, String> {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current()
                .block_on(self.set_shared_model(model_id.to_string(), engine.to_string()))
        })
    }

    async fn sync_profile(
        &self,
        request: crate::account::sync::lan::Request,
    ) -> Result<serde_json::Value, crate::account::sync::lan::Failure> {
        use crate::account::sync::lan;
        let app = self.app_handle.as_ref().ok_or(lan::Failure::Unavailable)?;
        lan::exchange(app, request, self.stream_shutdown()).await
    }

    fn prepare_paste(&self, take: &TranscriptionResult) -> Result<String, String> {
        use crate::commands::settings::{
            read_transcript_paragraphs, read_transcript_remove_fillers,
        };
        let app = self.app_handle.as_ref().ok_or("Missing app context")?;
        let settings = crate::writing::vocabulary_scope::load(app, None)?;
        Ok(super::paste::prepare(
            take,
            &settings,
            crate::writing::FormatStageSettings {
                paragraphs: read_transcript_paragraphs(app),
                remove_fillers: take.remove_fillers_locally(read_transcript_remove_fillers(app)),
            },
        ))
    }

    fn deliver_to_cursor(&self, text: &str) -> Result<bool, String> {
        let app = self
            .app_handle
            .clone()
            .ok_or_else(|| "Remote paste requires app context".to_string())?;
        let text = text.to_string();
        // The HTTP handler calls this from `spawn_blocking`, so awaiting the
        // existing desktop insertion path here does not block a runtime worker.
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| "Remote paste requires a Tokio runtime".to_string())?;
        match runtime.block_on(crate::commands::text::insert_text_posted(app, text)) {
            Ok(pasted) => Ok(pasted),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests;

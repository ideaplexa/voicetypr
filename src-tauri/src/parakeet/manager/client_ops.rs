use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use log::warn;
use tauri::{AppHandle, Emitter};

use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};

use super::{ParakeetManager, ParakeetVocabularyStatus, PARAKEET_UNAVAILABLE_EVENT};

impl ParakeetManager {
    pub fn vocabulary_status_from_response(
        response: &ParakeetResponse,
    ) -> Option<ParakeetVocabularyStatus> {
        match response {
            ParakeetResponse::Status {
                custom_vocabulary_supported,
                custom_vocabulary_ready,
                ..
            } => Some(ParakeetVocabularyStatus {
                supported: *custom_vocabulary_supported,
                ready: *custom_vocabulary_ready,
            }),
            _ => None,
        }
    }

    pub async fn status(&self, app: &AppHandle) -> Result<ParakeetResponse, ParakeetError> {
        self.send_command(app, &ParakeetCommand::Status {}).await
    }

    // Windows returns early from a cfg block; other platforms fall through.
    #[cfg_attr(
        all(target_os = "windows", target_arch = "x86_64"),
        allow(clippy::needless_return)
    )]
    pub async fn download_ctc_models(
        &self,
        app: &AppHandle,
    ) -> Result<ParakeetResponse, ParakeetError> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let _ = app;
            return Err(ParakeetError::Unavailable(
                "Parakeet CTC vocabulary is unavailable on Windows.".into(),
            ));
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        self.send_command(app, &ParakeetCommand::DownloadCtcModels {})
            .await
    }

    /// Check if the Parakeet sidecar is healthy and can respond to commands
    #[allow(dead_code)]
    pub async fn health_check(&self, app: &AppHandle) -> Result<bool, ParakeetError> {
        match self.send_command(app, &ParakeetCommand::Status {}).await {
            Ok(ParakeetResponse::Status { .. }) => Ok(true),
            Ok(_) => Ok(true), // Any successful response is good
            Err(e) => {
                warn!("Parakeet sidecar health check failed: {:?}", e);
                Err(e)
            }
        }
    }

    #[cfg_attr(
        all(target_os = "windows", target_arch = "x86_64"),
        allow(clippy::needless_return)
    )]
    fn friendly_spawn_message(details: &str) -> String {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let _ = details;
            return "Parakeet is unavailable on this Windows system. Try downloading the model again or choose another engine.".to_string();
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            let lower = details.to_ascii_lowercase();
            let blocked_by_os = [
                "quarantine",
                "gatekeeper",
                "code sign",
                "codesign",
                "notariz",
                "killed",
                "permission denied",
                "operation not permitted",
            ]
            .iter()
            .any(|needle| lower.contains(needle));
            if blocked_by_os {
                warn!("Parakeet speech engine spawn failed: category=os_blocked");
                "macOS blocked a speech component. Reinstall Voicetypr or try another model."
                    .to_string()
            } else {
                warn!("Parakeet speech engine spawn failed: category=spawn_failed");
                "The speech engine couldn't start. Try again or choose another model.".to_string()
            }
        }
    }

    fn emit_unavailable(app: &AppHandle, message: &str) {
        if let Err(err) = app.emit(PARAKEET_UNAVAILABLE_EVENT, message.to_string()) {
            warn!("Failed to emit Parakeet unavailable event: {err:?}");
        }
    }

    pub(super) fn map_spawn_error(
        app: &AppHandle,
        result: Result<ParakeetResponse, ParakeetError>,
    ) -> Result<ParakeetResponse, ParakeetError> {
        match result {
            Ok(response) => Ok(response),
            Err(ParakeetError::SpawnError(details)) => {
                let message = Self::friendly_spawn_message(&details);
                Self::emit_unavailable(app, &message);
                Err(ParakeetError::Unavailable(message))
            }
            Err(err) => Err(err),
        }
    }

    pub(super) async fn send_command(
        &self,
        app: &AppHandle,
        command: &ParakeetCommand,
    ) -> Result<ParakeetResponse, ParakeetError> {
        Self::map_spawn_error(app, self.client.send(app, command).await)
    }

    pub(super) async fn send_command_with_progress_and_cancel<F>(
        &self,
        app: &AppHandle,
        command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        progress_callback: F,
    ) -> Result<ParakeetResponse, ParakeetError>
    where
        F: FnMut(f32, Option<&str>),
    {
        Self::map_spawn_error(
            app,
            self.client
                .send_with_progress_and_cancel(app, command, cancel_flag, progress_callback)
                .await,
        )
    }
}

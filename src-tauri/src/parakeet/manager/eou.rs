use tauri::AppHandle;

use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};

use super::{ParakeetEouModelStatus, ParakeetManager, EOU_MODEL_SIZE_BYTES};

impl ParakeetManager {
    pub async fn eou_model_status(
        &self,
        app: &AppHandle,
        chunk_ms: u16,
    ) -> Result<ParakeetEouModelStatus, ParakeetError> {
        match self
            .send_command(app, &ParakeetCommand::EouModelStatus { chunk_ms })
            .await?
        {
            ParakeetResponse::EouModelStatus {
                chunk_ms,
                downloaded,
                path,
            } => Ok(ParakeetEouModelStatus {
                chunk_ms,
                downloaded,
                path,
            }),
            ParakeetResponse::Error { code, message, .. } => {
                Err(ParakeetError::SidecarError { code, message })
            }
            other => Err(ParakeetError::SidecarError {
                code: "unexpected_response".to_string(),
                message: format!("Unexpected EOU status response: {:?}", other),
            }),
        }
    }

    pub async fn download_eou_model(
        &self,
        app: &AppHandle,
        chunk_ms: u16,
        mut progress_callback: impl FnMut(u64, u64, Option<String>) + Send + 'static,
    ) -> Result<(), String> {
        let mut last_downloaded = 0;
        match self
            .send_command_with_progress_and_cancel(
                app,
                &ParakeetCommand::DownloadEouModel { chunk_ms },
                None,
                |progress, phase| {
                    let progress = progress.clamp(0.0, 1.0) as f64;
                    let downloaded = (EOU_MODEL_SIZE_BYTES as f64 * progress).round() as u64;
                    last_downloaded = downloaded;
                    progress_callback(downloaded, EOU_MODEL_SIZE_BYTES, phase.map(str::to_string));
                },
            )
            .await
        {
            Ok(ParakeetResponse::Ok { .. }) => {
                if last_downloaded < EOU_MODEL_SIZE_BYTES {
                    progress_callback(
                        EOU_MODEL_SIZE_BYTES,
                        EOU_MODEL_SIZE_BYTES,
                        Some("complete".to_string()),
                    );
                }
                Ok(())
            }
            Ok(ParakeetResponse::Error { code, message, .. }) => {
                Err(format!("Failed to download EOU model: {code}: {message}"))
            }
            Ok(other) => Err(format!("Unexpected EOU download response: {other:?}")),
            Err(error) => Err(format!("Failed to communicate with sidecar: {error}")),
        }
    }

    // Unused since decode-ahead replaced EOU for live preview (plan 051); returns
    // with the EOU activation path when upstream FluidAudio fixes empty transcripts.
    #[allow(dead_code)]
    pub async fn warmup_eou(&self, app: &AppHandle, chunk_ms: u16) -> Result<(), ParakeetError> {
        match self
            .send_command(app, &ParakeetCommand::WarmupEou { chunk_ms })
            .await?
        {
            ParakeetResponse::Warmed { warmed: true, .. } => Ok(()),
            ParakeetResponse::Warmed { error, .. } => Err(ParakeetError::SidecarError {
                code: "eou_warmup_failed".to_string(),
                message: error.unwrap_or_else(|| "EOU warmup failed".to_string()),
            }),
            ParakeetResponse::Error { code, message, .. } => {
                Err(ParakeetError::SidecarError { code, message })
            }
            other => Err(ParakeetError::SidecarError {
                code: "unexpected_response".to_string(),
                message: format!("Unexpected EOU warmup response: {:?}", other),
            }),
        }
    }
}

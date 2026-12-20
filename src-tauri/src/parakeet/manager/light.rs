use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use tauri::AppHandle;

use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};

use super::ParakeetManager;

impl ParakeetManager {
    /// Best-effort Local Light unload for delivery. It never spawns the
    /// sidecar and never unloads the transcription model; a busy sidecar is
    /// left to its ordinary idle unload rather than blocking transcription.
    #[cfg(target_os = "macos")]
    pub async fn unload_light(&self) -> bool {
        match self
            .client
            .send_when_free(
                &ParakeetCommand::LightUnload {},
                std::time::Duration::from_secs(2),
                || true,
            )
            .await
        {
            crate::parakeet::sidecar::SlotRun::NoChild => true,
            crate::parakeet::sidecar::SlotRun::Ran(Ok(ParakeetResponse::Ok { .. })) => true,
            crate::parakeet::sidecar::SlotRun::Ran(Err(error)) => {
                !matches!(error, ParakeetError::SidecarError { .. })
            }
            crate::parakeet::sidecar::SlotRun::Ran(Ok(_))
            | crate::parakeet::sidecar::SlotRun::Busy
            | crate::parakeet::sidecar::SlotRun::Closed => false,
        }
    }

    /// Local Light's tagger probabilities as `(punct, case)`, row-major per
    /// token, or `None` while the sidecar loads the model in the background.
    /// Starts the sidecar whatever the selected engine, never raises the
    /// Parakeet unavailable notice, and skips a request whose take gave up
    /// while it waited for the sidecar.
    #[cfg(target_os = "macos")]
    pub async fn light_probs(
        &self,
        app: &AppHandle,
        model_path: PathBuf,
        input_ids: Vec<u32>,
        idle_seconds: u64,
        abandoned: &AtomicBool,
    ) -> Result<Option<(Vec<f32>, Vec<f32>)>, ParakeetError> {
        use base64::{engine::general_purpose, Engine as _};
        let tokens = input_ids.len();
        let command = ParakeetCommand::LightTag {
            model_path: model_path.to_string_lossy().into_owned(),
            input_ids,
            idle_seconds,
        };
        let floats = |encoded: &str| -> Result<Vec<f32>, ParakeetError> {
            let bytes = general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| ParakeetError::InvalidResponse)?;
            Ok(bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect())
        };
        match self
            .client
            .send_unless_abandoned(app, &command, abandoned)
            .await?
        {
            ParakeetResponse::LightProbs {
                tokens: replied,
                punct_b64,
                case_b64,
            } if replied == tokens => Ok(Some((floats(&punct_b64)?, floats(&case_b64)?))),
            ParakeetResponse::LightWarming {} => Ok(None),
            _ => Err(ParakeetError::InvalidResponse),
        }
    }
}

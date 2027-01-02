use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use log::trace;
use tauri::AppHandle;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse, ParakeetStreamEngine};
#[cfg(target_os = "macos")]
use crate::parakeet::models::get_available_models;
use crate::parakeet::models::ParakeetModelDefinition;
use crate::parakeet::sidecar::{
    ParakeetStreamHandle, ParakeetStreamOpenRequest, ParakeetStreamPartial,
};

#[cfg(target_os = "macos")]
use super::cache::{cohere_installed_size_for_install, cohere_update_size_for_install};
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use super::cache::{
    cohere_pin_install, fluid_audio_model_dir, model_files_complete, CoherePinInstall,
};
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use super::recovery::{begin_cohere_download, recover_before_admission};
use super::{ParakeetManager, ParakeetModelStatus, ParakeetStreamRequest};

impl ParakeetManager {
    /// Returns available Parakeet models for the current architecture.
    ///
    /// Platform-filtered catalog: CoreML on Apple Silicon, ONNX on Windows x64.
    ///
    /// # Platform Behavior
    /// - **macOS (Apple Silicon)**: Includes legacy V2 only when installed
    /// - **macOS (Intel)**: Returns an empty list (Parakeet requires Apple Silicon)
    /// - **Windows x64**: Returns the ONNX models (V3, Ultra) after CPU admission
    /// - **Windows ARM64/Linux**: Returns empty vector
    pub fn list_models(&self) -> Vec<ParakeetModelStatus> {
        self.list_models_for_selection("")
    }

    #[allow(clippy::needless_return)]
    pub(crate) fn list_models_for_selection(&self, _selected: &str) -> Vec<ParakeetModelStatus> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            use crate::parakeet::onnx::download::Installed;

            let root = self.onnx_root();
            return crate::parakeet::models::catalog_for_platform("windows", "x86_64")
                .into_iter()
                .filter_map(|definition| {
                    let onnx = crate::parakeet::onnx::download::model(definition.id);
                    let installed = onnx.map(|model| model.installed(&root));
                    let downloaded =
                        installed.is_some_and(|installed| installed != Installed::Missing);
                    if !definition.lifecycle.listed(downloaded) {
                        return None;
                    }
                    let size = match (onnx, installed) {
                        (Some(model), Some(installed)) => model.size_for_install(installed),
                        _ => definition.estimated_size,
                    };
                    let update_size = match (onnx, installed) {
                        (Some(model), Some(Installed::Earlier)) => Some(model.size()),
                        _ => None,
                    };
                    Some(ParakeetModelStatus {
                        name: definition.id.to_string(),
                        display_name: definition.display_name.to_string(),
                        size,
                        url: onnx.and_then(|model| model.page_url()).unwrap_or_default(),
                        sha256: String::new(),
                        downloaded,
                        update_size,
                        speed_score: definition.speed_score,
                        accuracy_score: definition.accuracy_score,
                        recommended: definition.recommended,
                        engine: "parakeet".to_string(),
                        supported_languages: definition
                            .languages
                            .iter()
                            .map(|s| (*s).to_string())
                            .collect(),
                        runtime: "onnx".to_string(),
                        lifecycle: definition.lifecycle,
                        successor: definition.successor,
                    })
                })
                .chain(self.nano_cpu_status())
                .collect();
        }
        #[cfg(not(any(
            target_os = "macos",
            all(target_os = "windows", target_arch = "x86_64")
        )))]
        {
            return vec![];
        }

        #[cfg(target_os = "macos")]
        {
            // Use get_available_models() which filters out Apple Silicon-only models on Intel
            get_available_models()
                .into_iter()
                .filter_map(|definition| {
                    let (downloaded, update_size, size) =
                        self.model_catalog_install_state(definition);
                    // Active rows are listed for everyone; retiring rows only
                    // when complete files are installed, never for a leftover
                    // folder. The definition stays resolvable for saved
                    // selections, History, CLI and LAN sharing.
                    if !definition.lifecycle.listed(downloaded) {
                        return None;
                    }
                    Some(ParakeetModelStatus {
                        name: definition.id.to_string(),
                        display_name: definition.display_name.to_string(),
                        size,
                        url: format!("https://huggingface.co/{}", definition.repo_id),
                        sha256: String::new(),
                        downloaded,
                        speed_score: definition.speed_score,
                        accuracy_score: definition.accuracy_score,
                        recommended: definition.recommended,
                        engine: "parakeet".to_string(),
                        supported_languages: definition
                            .languages
                            .iter()
                            .map(|language| (*language).to_string())
                            .collect(),
                        runtime: "coreml".to_string(),
                        update_size,
                        lifecycle: definition.lifecycle,
                        successor: definition.successor,
                    })
                })
                .collect()
        }
    }

    pub fn get_model_definition(
        &self,
        model_name: &str,
    ) -> Option<&'static ParakeetModelDefinition> {
        crate::parakeet::models::catalog_for_platform(std::env::consts::OS, std::env::consts::ARCH)
            .into_iter()
            .find(|model| model.id == model_name)
            .or_else(|| self.nano_cpu_definition(model_name))
    }

    pub async fn open_stream(
        &self,
        request: ParakeetStreamRequest<'_>,
        partial_callback: impl FnMut(ParakeetStreamPartial) + Send + 'static,
    ) -> Result<ParakeetStreamHandle, String> {
        self.open_stream_for_take(request, None, partial_callback)
            .await
    }

    pub(crate) async fn open_stream_for_take(
        &self,
        request: ParakeetStreamRequest<'_>,
        generation: Option<u64>,
        partial_callback: impl FnMut(ParakeetStreamPartial) + Send + 'static,
    ) -> Result<ParakeetStreamHandle, String> {
        let ParakeetStreamRequest {
            app,
            model_name,
            language,
            sample_rate,
            channels,
            engine,
            chunk_ms,
            config,
        } = request;
        let Some(definition) = self.get_model_definition(model_name) else {
            return Err(format!("Unknown Parakeet model: {model_name}"));
        };
        if !self.is_model_downloaded(definition) {
            return Err(format!("Parakeet model is not downloaded: {model_name}"));
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        let warm = generation.is_none()
            && matches!(engine, ParakeetStreamEngine::DecodeAhead)
            && self.keep_warm.start_warm_due();
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let warm = false;

        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        let active = generation.map(|generation| Self::warm_permission(app.clone(), generation));
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let active: Option<crate::parakeet::sidecar::StreamActive> = {
            let _ = generation;
            None
        };
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        let app_for_rewarm = app.clone();
        let stream = self
            .client
            .open_stream(
                ParakeetStreamOpenRequest {
                    app,
                    model_id: definition.id.to_string(),
                    model_version: Some(Self::model_version_for(definition).to_string()),
                    language,
                    sample_rate,
                    channels,
                    engine,
                    chunk_ms,
                    config,
                    warm,
                    active: active.clone(),
                },
                partial_callback,
            )
            .await
            .map_err(|error| error.to_string())?;
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        if let (ParakeetStreamEngine::DecodeAhead, Some(active)) = (engine, active) {
            self.spawn_stream_rewarm(&app_for_rewarm, stream.warmer(), active);
        }
        Ok(stream)
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    pub fn model_dir(&self, model_name: &str) -> PathBuf {
        self.root_dir.join(model_name)
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(super) fn onnx_root(&self) -> PathBuf {
        self.root_dir
            .parent()
            .unwrap_or(&self.root_dir)
            .join("parakeet-onnx")
    }

    /// A folder verified at the current revision or at an earlier one both count.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub fn is_onnx_downloaded(&self, model_name: &str) -> bool {
        crate::parakeet::onnx::download::model(model_name).is_some_and(|model| {
            model.installed(&self.onnx_root())
                != crate::parakeet::onnx::download::Installed::Missing
        })
    }

    /// Whether the installed Cohere bytes are the declared earlier generation.
    /// Legacy Nano installs stay dictation-capable but must decline live preview.
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    pub(crate) fn cohere_install_is_legacy(&self, model_name: &str) -> bool {
        let Some(definition) = self.get_model_definition(model_name) else {
            return false;
        };
        if !definition.kind.is_cohere() {
            return false;
        }
        let Some(home) = dirs::home_dir() else {
            return false;
        };
        cohere_pin_install(&fluid_audio_model_dir(&home, definition), definition)
            == CoherePinInstall::Earlier
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(crate) fn cohere_install_is_legacy(&self, _model_name: &str) -> bool {
        false
    }

    /// Inspection must not recover or remove an interrupted download.
    pub(crate) fn has_installed_model_read_only(&self) -> bool {
        crate::parakeet::models::catalog_for_platform(std::env::consts::OS, std::env::consts::ARCH)
            .into_iter()
            .any(|definition| {
                #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
                {
                    self.is_onnx_downloaded(definition.id)
                }
                #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
                {
                    dirs::home_dir().is_some_and(|home| {
                        model_files_complete(&fluid_audio_model_dir(&home, definition), definition)
                    })
                }
            })
    }

    /// Compute both download completeness and Cohere update availability in one
    /// filesystem pass so `list_models()` never verifies pinned Cohere files twice.
    #[cfg(target_os = "macos")]
    fn model_catalog_install_state(
        &self,
        definition: &ParakeetModelDefinition,
    ) -> (bool, Option<u64>, u64) {
        let Some(home) = dirs::home_dir() else {
            return (false, None, definition.estimated_size);
        };
        let fluid_audio_model_path = fluid_audio_model_dir(&home, definition);
        if definition.kind.is_cohere() {
            if !self.client.is_loading_model() {
                if let Err(error) = recover_before_admission(definition) {
                    log::warn!(
                        "Cohere transaction recovery failed for {}: {}",
                        definition.id,
                        error
                    );
                }
            }
            if definition.pin.is_some() {
                let install = cohere_pin_install(&fluid_audio_model_path, definition);
                let downloaded = install != CoherePinInstall::Missing;
                if downloaded {
                    trace!("Found complete FluidAudio model for {}", definition.id);
                }
                let update_size = cohere_update_size_for_install(install, definition);
                let size = cohere_installed_size_for_install(install, definition);
                return (downloaded, update_size, size);
            }
        }
        let downloaded = model_files_complete(&fluid_audio_model_path, definition);
        if downloaded {
            trace!("Found complete FluidAudio model for {}", definition.id);
        }
        (downloaded, None, definition.estimated_size)
    }

    /// Check if a Parakeet model is available.
    /// FluidAudio stores models in ~/Library/Application Support/FluidAudio/Models/<repo-folder>/.
    #[cfg_attr(
        all(target_os = "windows", target_arch = "x86_64"),
        allow(clippy::needless_return)
    )]
    pub fn is_model_downloaded(&self, definition: &ParakeetModelDefinition) -> bool {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            return self.is_onnx_downloaded(definition.id)
                || self.nano_cpu_definition(definition.id).is_some();
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            let Some(home) = dirs::home_dir() else {
                return false;
            };

            let fluid_audio_model_path = fluid_audio_model_dir(&home, definition);
            // Catalog rendering and every load/stream admission share this
            // check. A killed update can leave the previous install only in
            // `.old-*`; recover it here, before the sidecar is asked to load.
            // While a load/download owns the sidecar, staging may still be
            // written to, so admission-time recovery stays conservative.
            if definition.kind.is_cohere() && !self.client.is_loading_model() {
                if let Err(error) = recover_before_admission(definition) {
                    log::warn!(
                        "Cohere transaction recovery failed for {}: {}",
                        definition.id,
                        error
                    );
                }
            }
            let complete = model_files_complete(&fluid_audio_model_path, definition);

            if complete {
                trace!("Found complete FluidAudio model for {}", definition.id);
            }

            complete
        }
    }

    pub async fn download_model(
        &self,
        app: &AppHandle,
        model_name: &str,
        cancel_flag: Option<Arc<AtomicBool>>,
        mut progress_callback: impl FnMut(u64, u64, Option<String>) + Send + 'static,
    ) -> Result<(), String> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let _ = app;
            let Some(model) = crate::parakeet::onnx::download::model(model_name) else {
                return Err("This Parakeet model is not available on Windows.".into());
            };
            let cancel = cancel_flag.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
            let root = self.onnx_root();
            let directory = model.directory(&root);
            let unload_cancel = Arc::clone(&cancel);
            return crate::parakeet::onnx::download::download_published(
                model,
                &self.http,
                &root,
                &crate::parakeet::onnx::MODEL_OPERATION_LOCK,
                &crate::parakeet::onnx::LOCAL_MODEL_GATE,
                self.onnx.unload_if_holding(&directory, &unload_cancel),
                cancel,
                move |downloaded, total| progress_callback(downloaded, total, None),
            )
            .await;
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            let Some(definition) = self.get_model_definition(model_name) else {
                return Err(format!("Unknown Parakeet model: {model_name}"));
            };

            // For Swift sidecar, delegate download to FluidAudio
            // Send load_model command which triggers download in Swift
            let version = Self::model_version_for(definition);

            let command = ParakeetCommand::LoadModel {
                model_id: definition.id.to_string(),
                model_version: Some(version.to_string()),
                force_download: Some(true),
                local_path: None,
                cache_dir: None,
                precision: "bf16".to_string(),
                attention: "full".to_string(),
                local_attention_context: 256,
                chunk_duration: Some(120.0),
                overlap_duration: Some(15.0),
                eager_unload: Some(false),
            };

            // Send to sidecar and let it handle the download. Pinned Cohere
            // generations know their exact byte total; catalog estimates cover
            // the unpinned models.
            let estimated_size = definition
                .pin
                .map(|pin| pin.files.iter().map(|file| file.size).sum())
                .unwrap_or(definition.estimated_size);
            let mut last_downloaded = 0;
            // Keep admission-time recovery closed while this download waits
            // for the sidecar slot as well as while the child writes. Its
            // cancel path performs recovery itself after reaping that child.
            let _download_in_flight = if definition.kind.is_cohere() && definition.pin.is_some() {
                Some(begin_cohere_download().await)
            } else {
                None
            };
            match self
                .send_command_with_progress_and_cancel(
                    app,
                    &command,
                    cancel_flag.clone(),
                    |progress, phase| {
                        let progress = progress.clamp(0.0, 1.0) as f64;
                        let downloaded = (estimated_size as f64 * progress).round() as u64;
                        last_downloaded = downloaded;
                        progress_callback(downloaded, estimated_size, phase.map(str::to_string));
                    },
                )
                .await
            {
                Ok(ParakeetResponse::Status {
                    loaded_model: Some(id),
                    ..
                }) if id == definition.id => {
                    if cancel_flag
                        .as_ref()
                        .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
                    {
                        // A cancelled update must never remove the model that
                        // was already working; the sidecar owns transactional
                        // staging cleanup, and a completed swap is valid too.
                        return Err("Cancelled by user".to_string());
                    }

                    // Download/load completed for the requested version
                    if last_downloaded < estimated_size {
                        progress_callback(
                            estimated_size,
                            estimated_size,
                            Some("complete".to_string()),
                        );
                    }
                    Ok(())
                }
                Ok(ParakeetResponse::Status {
                    loaded_model: Some(other_id),
                    ..
                }) => Err(format!(
                    "Sidecar loaded '{}' but '{}' was requested",
                    other_id, definition.id
                )),
                Ok(ParakeetResponse::Ok { .. }) => {
                    Err("Unexpected OK without status payload".to_string())
                }
                Ok(ParakeetResponse::Error { code, message, .. }) => {
                    Err(format!("Failed to download model: {}: {}", code, message))
                }
                Err(e) => Err(format!("Failed to communicate with sidecar: {}", e)),
                _ => Err("Unexpected response from sidecar".to_string()),
            }
        }
    }

    pub async fn delete_model(&self, app: &AppHandle, model_name: &str) -> Result<(), String> {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            let _ = app;
            let Some(model) = crate::parakeet::onnx::download::model(model_name) else {
                return Err("This Parakeet model is not available on Windows.".into());
            };
            let root = self.onnx_root();
            let directory = model.directory(&root);
            return crate::parakeet::onnx::download::delete(
                &crate::parakeet::onnx::MODEL_OPERATION_LOCK,
                &crate::parakeet::onnx::LOCAL_MODEL_GATE,
                &root,
                model,
                self.onnx
                    .unload_if_holding(&directory, &AtomicBool::new(false)),
            )
            .await;
        }
        #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
        {
            let Some(definition) = self.get_model_definition(model_name) else {
                return Err(format!("Unknown Parakeet model: {model_name}"));
            };

            let version = Self::model_version_for(definition);

            // Send delete_model command to Swift sidecar to remove FluidAudio cached files
            let command = ParakeetCommand::DeleteModel {
                model_id: Some(definition.id.to_string()),
                model_version: Some(version.to_string()),
            };

            match self.send_command(app, &command).await {
                Ok(ParakeetResponse::Ok { .. }) | Ok(ParakeetResponse::Status { .. }) => {
                    // Successfully deleted
                }
                Ok(ParakeetResponse::Error { code, message, .. }) => {
                    return Err(format!("Failed to delete model: {}: {}", code, message));
                }
                Err(e) => {
                    return Err(format!("Failed to communicate with sidecar: {}", e));
                }
                _ => {
                    // Unexpected response but continue
                }
            }

            // Remove our tracking directory if it exists (from old Python implementation)
            let model_dir = self.model_dir(definition.id);
            if model_dir.exists() {
                std::fs::remove_dir_all(&model_dir)
                    .map_err(|e| format!("Failed to delete old model directory: {}", e.kind()))?;
            }

            Ok(())
        }
    }
}

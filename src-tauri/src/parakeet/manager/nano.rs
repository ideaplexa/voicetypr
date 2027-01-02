#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use crate::parakeet::messages::ParakeetCommand;

use super::ParakeetManager;

/// The one Nano row the CPU pilot lists; both ids run the same side-loaded file.
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "windows", target_arch = "x86_64")
))]
const NANO_CPU_MODEL: &str = "cohere-transcribe-2-nano-8bit";

impl ParakeetManager {
    #[cfg(target_os = "macos")]
    pub(crate) async fn evict_idle_models(&self, app: &tauri::AppHandle) -> usize {
        use crate::parakeet::{messages::ParakeetCommand, sidecar::SlotRun};

        if self.real_transcription_busy(app) {
            return 0;
        }
        #[cfg(target_arch = "aarch64")]
        {
            if self.nano_metal.evict_if_idle().await {
                // Nano and Core ML are mutually exclusive.
                return 1;
            }
        }
        #[cfg(target_arch = "aarch64")]
        let Some(_session) = self.nano_metal.try_lock_session() else {
            return 0;
        };
        if !self.client.has_idle_model() {
            return 0;
        }
        let result = self
            .client
            .send_when_free(
                &ParakeetCommand::UnloadModel {},
                std::time::Duration::ZERO,
                || !self.real_transcription_busy(app),
            )
            .await;
        if matches!(result, SlotRun::Ran(Ok(_))) {
            self.keep_warm.model_unloaded();
            return 1;
        }
        0
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(crate) async fn evict_idle_models(&self, _: &tauri::AppHandle) -> usize {
        let Ok(_gate) = crate::parakeet::onnx::LOCAL_MODEL_GATE.try_lock() else {
            return 0;
        };
        // A Whisper handoff may have already emptied the ONNX slot.
        self.onnx.restore().forget();
        if self.nano_metal.evict_if_idle().await {
            return 1;
        }
        if !self.onnx.holds_model() {
            return 0;
        }
        usize::from(self.release_idle_onnx().await)
    }

    /// Caller holds LOCAL_MODEL_GATE. A set stop flag declines immediately
    /// if any admitted take remains, including native work past its timeout.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(crate) async fn release_idle_onnx(&self) -> bool {
        self.onnx
            .unload_after_takes(&std::sync::atomic::AtomicBool::new(true))
            .await;
        !self.onnx.holds_model()
    }

    #[cfg(not(any(
        target_os = "macos",
        all(target_os = "windows", target_arch = "x86_64")
    )))]
    pub(crate) async fn evict_idle_models(&self, _: &tauri::AppHandle) -> usize {
        0
    }

    /// The Nano Metal pilot's worker serves this model under the current
    /// settings: Core ML is not loaded for it ahead of time, only on the
    /// pilot's first fallback. The language is the one a desktop take sends.
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    ))]
    pub(crate) fn nano_metal_serves<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        model_name: &str,
    ) -> bool {
        use tauri_plugin_store::StoreExt;
        let Ok(store) = app.store("settings") else {
            return false;
        };
        let stored = store
            .get("speech_language")
            .or_else(|| store.get("language"))
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_else(|| "en".to_owned());
        // An empty choice sends no language (Core ML detects it).
        let language = (!stored.is_empty()).then(|| {
            crate::commands::speech_language::language_for_source(
                app, "parakeet", model_name, &stored,
            )
        });
        self.nano_metal.serves(
            crate::commands::settings::load_own_nano_metal(&store),
            model_name,
            language.as_deref(),
        )
    }

    /// Stops the pilot's worker on the bounded exit path; a model or setting
    /// change is not a fallback, so the worker starts again once it serves.
    /// Returns `true` if a resident worker was stopped.
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    ))]
    pub(crate) async fn release_nano_metal(&self) -> bool {
        self.nano_metal.release().await
    }

    /// Unloads any resident Core ML model while `nano_metal.session` is already
    /// held, waiting for an in-flight Core ML operation to release the sidecar
    /// slot rather than skipping when busy (lock order: session -> sidecar).
    /// Returns `Ok(true)` if Core ML was unloaded or its sidecar retired,
    /// `Ok(false)` if no Core ML sidecar was running, or `Err(())` if cancelled
    /// or still busy past the wait budget.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(super) async fn unload_coreml_before_nano_metal(
        &self,
        cancel: Option<&AtomicBool>,
    ) -> Result<bool, ()> {
        let active = || !cancel.is_some_and(|flag| flag.load(Ordering::SeqCst));
        match self
            .client
            .send_when_free(
                &ParakeetCommand::UnloadModel {},
                std::time::Duration::from_secs(30),
                active,
            )
            .await
        {
            crate::parakeet::sidecar::SlotRun::NoChild => Ok(false),
            crate::parakeet::sidecar::SlotRun::Ran(Ok(_))
            | crate::parakeet::sidecar::SlotRun::Ran(Err(_)) => {
                self.keep_warm.model_unloaded();
                Ok(true)
            }
            crate::parakeet::sidecar::SlotRun::Busy | crate::parakeet::sidecar::SlotRun::Closed => {
                Err(())
            }
        }
    }

    /// One model resident: a Core ML model the sidecar still holds (a download,
    /// another model's preload) goes. Never spawns the sidecar or waits on it.
    /// Acquires `nano_metal.session` non-blockingly first so an idle unload
    /// never races between a Core ML take's load check and its sidecar slot.
    /// Returns `true` if a Core ML model was actually unloaded.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) async fn unload_coreml_if_idle(&self) -> bool {
        let Some(_session) = self.nano_metal.try_lock_session() else {
            return false;
        };
        let unloaded = self
            .client
            .send_when_free(
                &ParakeetCommand::UnloadModel {},
                std::time::Duration::ZERO,
                || true,
            )
            .await;
        match unloaded {
            crate::parakeet::sidecar::SlotRun::NoChild => false,
            crate::parakeet::sidecar::SlotRun::Ran(Ok(_))
            | crate::parakeet::sidecar::SlotRun::Ran(Err(_)) => {
                self.keep_warm.model_unloaded();
                true
            }
            crate::parakeet::sidecar::SlotRun::Busy | crate::parakeet::sidecar::SlotRun::Closed => {
                false
            }
        }
    }

    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    )))]
    pub(crate) fn nano_metal_serves<R: tauri::Runtime>(
        &self,
        _app: &tauri::AppHandle<R>,
        _model_name: &str,
    ) -> bool {
        false
    }

    /// Exit teardown for the Nano pilot's worker; runs beside the in-process
    /// model cache clear, before analytics shut down.
    pub async fn shutdown_nano_metal(&self) {
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "windows", target_arch = "x86_64")
        ))]
        self.nano_metal.shutdown().await;
    }

    /// The pilot's counterpart of an idle Core ML unload on Windows: an idle
    /// ONNX model goes, so one model is resident. A busy one is left for the
    /// next Nano take to unload, never cancelled.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(crate) async fn unload_coreml_if_idle(&self) {
        let Ok(_gate) = crate::parakeet::onnx::LOCAL_MODEL_GATE.try_lock() else {
            return;
        };
        let do_not_wait = std::sync::atomic::AtomicBool::new(true);
        self.onnx.unload_after_takes(&do_not_wait).await;
    }

    /// Reads the store's opt-in at startup, before the catalog is consulted.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(crate) fn arm_nano_pilot(&self, app: &tauri::AppHandle) {
        use tauri_plugin_store::StoreExt;
        if let Ok(store) = app.store("settings") {
            self.nano_metal
                .arm(crate::commands::settings::load_own_nano_metal(&store));
        }
    }

    /// The Windows CPU pilot's catalog row, hidden unless the store opted in
    /// and the CPU, the worker and the model file are all there.
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    ))]
    pub(super) fn nano_cpu_definition(
        &self,
        model_name: &str,
    ) -> Option<&'static crate::parakeet::models::ParakeetModelDefinition> {
        (model_name == NANO_CPU_MODEL && self.nano_metal.listed())
            .then(|| {
                crate::parakeet::models::AVAILABLE_MODELS
                    .iter()
                    .find(|model| model.id == NANO_CPU_MODEL)
            })
            .flatten()
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(super) fn nano_cpu_status(&self) -> Option<super::ParakeetModelStatus> {
        let definition = self.nano_cpu_definition(NANO_CPU_MODEL)?;
        Some(super::ParakeetModelStatus {
            name: definition.id.to_string(),
            display_name: definition.display_name.to_string(),
            size: crate::parakeet::nano_metal::MODEL_BYTES,
            url: String::new(),
            sha256: String::new(),
            downloaded: true,
            speed_score: definition.speed_score,
            accuracy_score: definition.accuracy_score,
            recommended: false,
            engine: "parakeet".to_string(),
            supported_languages: definition
                .languages
                .iter()
                .map(|language| (*language).to_string())
                .collect(),
            runtime: "cpu".to_string(),
            update_size: None,
            lifecycle: crate::model_lifecycle::ModelLifecycle::Active,
            successor: None,
        })
    }

    /// Cohere Nano on the CPU pilot: no other engine can take it over.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub(super) async fn transcribe_nano_cpu(
        &self,
        app: &tauri::AppHandle,
        model_name: &str,
        audio_path: std::path::PathBuf,
        options: super::ParakeetTranscriptionOptions,
    ) -> Result<crate::parakeet::messages::ParakeetResponse, crate::parakeet::error::ParakeetError>
    {
        use crate::commands::dictation_telemetry::{stage_since, Stage};
        let cancel = options.cancel_flag.clone().unwrap_or_default();
        // Held for the whole take: no ONNX or Whisper load can slip in between
        // the unload and the worker, or beside it while it runs.
        let _gate = Self::lock_local_model_gate_with_cancel(
            &crate::parakeet::onnx::LOCAL_MODEL_GATE,
            &cancel,
        )
        .await?;
        let started = std::time::Instant::now();
        let result = self
            .nano_metal
            .take_without_fallback(
                self.nano_metal_serves(app, model_name),
                model_name,
                &audio_path,
                options.language.as_deref(),
                Some(&*cancel),
                || self.onnx.unload_after_takes(&cancel),
            )
            .await;
        if let Some(generation) = options.take_generation {
            stage_since(generation, Stage::Inference, started);
        }
        if result.is_ok() {
            self.last_inference_ms.store(
                started.elapsed().as_millis() as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        result
    }

    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    )))]
    pub(super) fn nano_cpu_definition(
        &self,
        _model_name: &str,
    ) -> Option<&'static crate::parakeet::models::ParakeetModelDefinition> {
        None
    }
}

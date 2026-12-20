#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use crate::parakeet::messages::ParakeetCommand;

use super::ParakeetManager;

impl ParakeetManager {
    /// The Nano Metal pilot's worker serves this model under the current
    /// settings: Core ML is not loaded for it ahead of time, only on the
    /// pilot's first fallback. The language is the one a desktop take sends.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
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
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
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

    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    pub(crate) fn nano_metal_serves<R: tauri::Runtime>(
        &self,
        _app: &tauri::AppHandle<R>,
        _model_name: &str,
    ) -> bool {
        false
    }

    /// Exit teardown for the Nano Metal pilot's worker; runs beside the
    /// in-process model cache clear, before analytics shut down.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub async fn shutdown_nano_metal(&self) {
        self.nano_metal.shutdown().await;
    }
}

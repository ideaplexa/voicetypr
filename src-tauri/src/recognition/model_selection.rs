use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{Emitter, Manager};
use tauri_plugin_store::StoreExt;

use crate::parakeet;
use crate::remote::settings::{ConnectionStatus, RemoteSettings};
use crate::whisper;

/// Snapshot of recognition engine availability
#[derive(Debug, Clone, serde::Serialize)]
pub struct RecognitionAvailabilitySnapshot {
    pub tinyasr_available: bool,
    pub whisper_available: bool,
    pub parakeet_available: bool,
    pub cloud_selected: bool,
    pub cloud_ready: bool,
    pub remote_selected: bool,
    pub remote_status: ConnectionStatus,
    pub remote_last_checked: u64,
    pub remote_available: bool,
}

impl RecognitionAvailabilitySnapshot {
    pub fn any_available(&self) -> bool {
        self.tinyasr_available
            || self.whisper_available
            || self.parakeet_available
            || (self.cloud_selected && self.cloud_ready)
            || self.remote_available
    }
}

fn selection_error(
    engine: &str,
    model: &str,
    downloaded: bool,
    availability: &RecognitionAvailabilitySnapshot,
) -> Option<&'static str> {
    if availability.remote_selected {
        return None;
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    if engine == "parakeet" {
        if let Err(reason) = crate::onnx_runtime::require_cpu() {
            return Some(reason);
        }
    }
    if engine == "parakeet" && !model.is_empty() && !downloaded {
        Some("The selected Parakeet model is missing or incomplete. Download it in Transcription before recording.")
    } else {
        None
    }
}

/// Guard a missing Parakeet model or TinyASR language pack before capture.
/// Other engines retain their existing stop-time selection and fallback paths.
pub async fn selected_model_error(
    app: &tauri::AppHandle,
    availability: &RecognitionAvailabilitySnapshot,
) -> Option<&'static str> {
    if availability.remote_selected {
        return None;
    }
    let store = app.store("settings").ok()?;
    let engine = store
        .get("current_model_engine")
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "whisper".to_string());
    let model = store
        .get("current_model")
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    if engine == "tinyasr" {
        let language = store
            .get("speech_language")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "en".into());
        return (!crate::tinyasr::manager::ready(app, &language)).then_some(
            "Download a matching TinyASR language pack in Transcription before recording.",
        );
    }
    if engine != "parakeet" || model.is_empty() {
        return None;
    }
    let downloaded = app
        .try_state::<parakeet::ParakeetManager>()
        .is_some_and(|manager| {
            manager
                .list_models()
                .iter()
                .any(|status| status.name == model && status.downloaded)
        });
    selection_error(&engine, &model, downloaded, availability)
}

/// Preserve the current island/focus contract when the selected local model is missing.
pub async fn validate_selected_model(
    app: &tauri::AppHandle,
    availability: &RecognitionAvailabilitySnapshot,
) -> Result<(), crate::outcome::Told> {
    if let Some(message) = selected_model_error(app, availability).await {
        return Err(crate::outcome::fail_now(
            app,
            crate::outcome::Outcome::Refused(crate::outcome::Refusal::SelectedModel(message)),
            message,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod selected_model_tests {
    use super::{selection_error, RecognitionAvailabilitySnapshot};
    use crate::remote::settings::ConnectionStatus;

    #[test]
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    fn unsupported_cpu_reports_parakeet_unavailable_but_preserves_other_engines() {
        crate::onnx_runtime::without_cpu(|| {
            let mut availability = available_whisper();
            assert_eq!(
                selection_error("parakeet", "parakeet-tdt-0.6b-v3", true, &availability),
                Some(crate::onnx_runtime::CPU_UNSUPPORTED)
            );
            assert!(selection_error("whisper", "base", true, &availability).is_none());
            availability.remote_selected = true;
            assert!(
                selection_error("parakeet", "parakeet-tdt-0.6b-v3", true, &availability).is_none()
            );
        });
    }

    #[test]
    fn missing_selected_parakeet_fails_even_with_whisper_available() {
        let availability = RecognitionAvailabilitySnapshot {
            tinyasr_available: false,
            whisper_available: true,
            parakeet_available: false,
            cloud_selected: false,
            cloud_ready: false,
            remote_selected: false,
            remote_status: ConnectionStatus::Unknown,
            remote_last_checked: 0,
            remote_available: false,
        };
        assert!(availability.any_available());
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if let Err(reason) = crate::onnx_runtime::require_cpu() {
            assert_eq!(
                selection_error("parakeet", "parakeet-tdt-0.6b-v3", true, &availability),
                Some(reason)
            );
            return;
        }
        assert!(
            selection_error("parakeet", "parakeet-tdt-0.6b-v3", false, &availability)
                .unwrap()
                .contains("Download it in Transcription")
        );
        assert!(selection_error("parakeet", "parakeet-tdt-0.6b-v3", true, &availability).is_none());
    }

    #[test]
    fn missing_selected_whisper_allows_capture_for_stop_time_fallback() {
        let availability = available_whisper();
        assert!(availability.any_available());
        assert!(selection_error("whisper", "missing-whisper", false, &availability).is_none());
    }

    #[test]
    fn empty_whisper_selection_allows_capture_for_stop_time_auto_selection() {
        let availability = available_whisper();
        assert!(availability.any_available());
        assert!(selection_error("whisper", "", false, &availability).is_none());
    }

    fn available_whisper() -> RecognitionAvailabilitySnapshot {
        RecognitionAvailabilitySnapshot {
            tinyasr_available: false,
            whisper_available: true,
            parakeet_available: false,
            cloud_selected: false,
            cloud_ready: false,
            remote_selected: false,
            remote_status: ConnectionStatus::Unknown,
            remote_last_checked: 0,
            remote_available: false,
        }
    }
}

pub(crate) fn remote_availability_from_settings(
    remote_settings: Option<&RemoteSettings>,
) -> (bool, ConnectionStatus, u64, bool) {
    let Some(remote_settings) = remote_settings else {
        return (false, ConnectionStatus::Unknown, 0, false);
    };

    let Some(connection) = remote_settings.get_active_connection() else {
        return (false, ConnectionStatus::Unknown, 0, false);
    };

    let remote_status = connection.status.clone();
    let remote_last_checked = connection.last_checked;
    let remote_available = matches!(remote_status, ConnectionStatus::Online);

    (true, remote_status, remote_last_checked, remote_available)
}

pub async fn emit_recognition_availability(
    app: &tauri::AppHandle,
) -> RecognitionAvailabilitySnapshot {
    let availability = recognition_availability_snapshot(app).await;

    if let Err(err) = app.emit("recognition-availability", availability.clone()) {
        log::warn!("Failed to emit recognition availability event: {}", err);
    }

    availability
}

/// Get a snapshot of which recognition engines are available
pub async fn recognition_availability_snapshot(
    app: &tauri::AppHandle,
) -> RecognitionAvailabilitySnapshot {
    let whisper_available =
        if let Some(manager) = app.try_state::<AsyncRwLock<whisper::manager::WhisperManager>>() {
            whisper::cpu_supported() && manager.read().await.has_downloaded_models()
        } else {
            false
        };

    let parakeet_available =
        if let Some(parakeet_manager) = app.try_state::<parakeet::ParakeetManager>() {
            parakeet_manager
                .list_models()
                .into_iter()
                .any(|model| model.downloaded)
        } else {
            false
        };
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    let parakeet_available = parakeet_available && crate::onnx_runtime::require_cpu().is_ok();

    let (cloud_selected, cloud_ready) = match app.store("settings") {
        Ok(store) => {
            let engine = store
                .get("current_model_engine")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "whisper".to_string());
            if let Some(provider) = crate::cloud_stt::CloudProvider::from_id(&engine) {
                let has_key =
                    crate::secure_store::secure_has(app, provider.key_name()).unwrap_or(false);
                (true, has_key)
            } else {
                (false, false)
            }
        }
        Err(_) => (false, false),
    };

    let (remote_selected, remote_status, remote_last_checked, remote_available) =
        if let Some(remote_settings) = app.try_state::<AsyncMutex<RemoteSettings>>() {
            let settings = remote_settings.lock().await;
            remote_availability_from_settings(Some(&settings))
        } else {
            remote_availability_from_settings(None)
        };

    RecognitionAvailabilitySnapshot {
        tinyasr_available: crate::tinyasr::manager::ready(app, "auto"),
        whisper_available,
        parakeet_available,
        cloud_selected,
        cloud_ready,
        remote_selected,
        remote_status,
        remote_last_checked,
        remote_available,
    }
}

#[tauri::command]
pub async fn get_recognition_availability_snapshot(
    app: tauri::AppHandle,
) -> Result<RecognitionAvailabilitySnapshot, String> {
    Ok(recognition_availability_snapshot(&app).await)
}

/// Downloaded Parakeet models ordered by (recommended, accuracy, speed,
/// smaller), the same order `router::catalog::todays_order` uses.
fn ranked_parakeet_models(models: Vec<parakeet::ParakeetModelStatus>) -> Vec<String> {
    let mut downloaded: Vec<_> = models.into_iter().filter(|m| m.downloaded).collect();
    downloaded.sort_by_key(|m| {
        let best_first = (m.recommended, m.accuracy_score, m.speed_score);
        (std::cmp::Reverse(best_first), m.size)
    });
    downloaded.into_iter().map(|m| m.name).collect()
}

/// The first downloaded model in catalog order, before hardware filtering.
#[cfg(test)]
pub(super) fn pick_best_parakeet_model(
    models: Vec<parakeet::ParakeetModelStatus>,
) -> Option<String> {
    ranked_parakeet_models(models).into_iter().next()
}

async fn should_prefer_cpu_whisper_models(app: &tauri::AppHandle) -> bool {
    #[cfg(not(target_os = "windows"))]
    let _ = app;
    #[cfg(target_os = "windows")]
    {
        let mode = app
            .store("settings")
            .ok()
            .and_then(|store| {
                store
                    .get("transcription_acceleration")
                    .and_then(|value| value.as_str().map(str::to_owned))
            })
            .unwrap_or_else(|| "auto".to_string());
        if mode == "cpu" {
            true
        } else if mode == "gpu" {
            app.try_state::<whisper::gpu_sidecar::GpuSidecarClient>()
                .is_some_and(|client| client.is_permanently_refused())
        } else if let Some(client) = app.try_state::<whisper::gpu_sidecar::GpuSidecarClient>() {
            client.status().await.gpu_available == Some(false)
        } else {
            false
        }
    }

    #[cfg(target_os = "macos")]
    {
        std::env::consts::ARCH != "aarch64"
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

async fn ranked_whisper_models(
    app: &tauri::AppHandle,
    manager: &AsyncRwLock<whisper::manager::WhisperManager>,
    route: &super::router::Route,
) -> Vec<String> {
    let manager = manager.read().await;
    let mut downloaded: Vec<_> = manager
        .get_models_status()
        .into_iter()
        .filter(|(name, info)| {
            info.downloaded
                && !(name == whisper::manager::MULTILINGUAL_SMALL
                    && route.others.iter().any(|choice| {
                        choice.model == name && !choice.reason.allows_automatic_choice()
                    }))
        })
        .collect();
    if should_prefer_cpu_whisper_models(app).await {
        downloaded.sort_by(|a, b| {
            b.1.recommended
                .cmp(&a.1.recommended)
                .then(b.1.speed_score.cmp(&a.1.speed_score))
                .then(b.1.accuracy_score.cmp(&a.1.accuracy_score))
                .then(a.1.size.cmp(&b.1.size))
        });
    } else {
        downloaded.sort_by(|a, b| {
            b.1.recommended
                .cmp(&a.1.recommended)
                .then(b.1.accuracy_score.cmp(&a.1.accuracy_score))
                .then(a.1.size.cmp(&b.1.size))
        });
    }
    downloaded.into_iter().map(|(name, _)| name).collect()
}

/// Pure fallback selection for `auto_select_model_if_needed`.
///
/// Precedence:
/// 1. `route_ready` (already language- and machine-qualified by the router).
/// 2. Downloaded local model that actually covers `speech_language`
///    (Parakeet -> installed TinyASR pack -> Whisper), so a language-unaware
///    Parakeet or Whisper model never hijacks selection ahead of an installed
///    TinyASR pack covering the user's language.
/// 3. Language-unaware last-resort fallback (Parakeet -> Whisper -> TinyASR for
///    `auto` -> selected Cloud).
pub(super) fn choose_auto_selected_model(
    speech_language: &str,
    route_ready: Option<(&str, &str)>,
    downloaded_parakeet: &[String],
    downloaded_whisper: &[String],
    installed_tinyasr_packs: &[&'static crate::tinyasr::catalog::Asset],
    cloud_fallback: Option<&str>,
) -> Option<(String, String)> {
    if let Some((engine, model)) = route_ready {
        return Some((engine.to_string(), model.to_string()));
    }

    if speech_language != "auto" {
        if let Some(model) = downloaded_parakeet.iter().find(|model| {
            crate::menu::languages::supports_language_exact("parakeet", model, speech_language)
        }) {
            return Some(("parakeet".to_string(), model.clone()));
        }
        if crate::menu::languages::tinyasr_installed_covers(
            installed_tinyasr_packs,
            speech_language,
        ) {
            return Some(("tinyasr".to_string(), "tinyasr".to_string()));
        }
        if let Some(model) = downloaded_whisper.iter().find(|model| {
            crate::menu::languages::supports_language_exact("whisper", model, speech_language)
        }) {
            return Some(("whisper".to_string(), model.clone()));
        }
    }

    if let Some(model) = downloaded_parakeet.first() {
        return Some(("parakeet".to_string(), model.clone()));
    }
    if let Some(model) = downloaded_whisper.first() {
        return Some(("whisper".to_string(), model.clone()));
    }
    if speech_language == "auto" && !installed_tinyasr_packs.is_empty() {
        return Some(("tinyasr".to_string(), "tinyasr".to_string()));
    }
    cloud_fallback.map(|engine| (engine.to_string(), engine.to_string()))
}

/// This machine, for the router.
/// The GPU sidecar has run Whisper on this PC and acceleration is not set to CPU.
/// Until then Whisper counts as running on the CPU, where Turbo can't keep up.
async fn gpu_proven(app: &tauri::AppHandle) -> bool {
    #[cfg(target_os = "windows")]
    {
        if crate::transcription::engines::transcription_acceleration_mode(app).await == "cpu" {
            return false;
        }
        match app.try_state::<whisper::gpu_sidecar::GpuSidecarClient>() {
            Some(client) => client.status().await.gpu_available == Some(true),
            None => false,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        false
    }
}

pub(crate) async fn current_machine(app: &tauri::AppHandle) -> super::router::Machine {
    use super::router::{Gpu, Machine};
    let gpu = if gpu_proven(app).await {
        Gpu::Usable
    } else {
        Gpu::None
    };
    Machine::for_host(std::env::consts::OS, std::env::consts::ARCH, gpu)
}

pub(crate) async fn filter_whisper_dictation_candidates(
    app: &tauri::AppHandle,
    downloaded: &mut Vec<String>,
    selected: &str,
    language: &str,
) {
    let small = whisper::manager::MULTILINGUAL_SMALL;
    if !whisper::cpu_supported()
        || (selected != small && downloaded.iter().any(|name| name == small))
    {
        let machine = current_machine(app).await;
        super::router::retain_whisper_candidates(machine, downloaded, selected, language);
    }
}

/// Local models whose files are verified, by id.
pub(crate) async fn downloaded_local_models(
    app: &tauri::AppHandle,
    parakeet_available: bool,
    whisper_available: bool,
) -> std::collections::BTreeSet<String> {
    let mut downloaded = std::collections::BTreeSet::new();
    if parakeet_available {
        if let Some(manager) = app.try_state::<parakeet::ParakeetManager>() {
            downloaded.extend(
                manager
                    .list_models()
                    .into_iter()
                    .filter(|m| m.downloaded)
                    .map(|m| m.name),
            );
        }
    }
    if whisper_available {
        if let Some(manager) = app.try_state::<AsyncRwLock<whisper::manager::WhisperManager>>() {
            let manager = manager.read().await;
            downloaded.extend(
                manager
                    .get_models_status()
                    .into_keys()
                    .filter(|name| manager.get_model_path(name).is_some_and(|p| p.exists())),
            );
        }
    }
    downloaded
}

/// Whether a local model's files are verified now.
pub(crate) async fn is_downloaded(app: &tauri::AppHandle, model: &str) -> bool {
    if let Some(installed) = crate::tinyasr::manager::is_downloaded(app, model) {
        return installed;
    }
    downloaded_local_models(app, true, true)
        .await
        .contains(model)
}

/// The router's answer for this machine and what is downloaded now. Cloud is
/// left out: the router never makes it the default.
pub(crate) async fn route_now(
    app: &tauri::AppHandle,
    language: &str,
    spoken: &[String],
) -> super::router::Route {
    let downloaded = downloaded_local_models(app, true, true).await;
    route_with(current_machine(app).await, language, spoken, &downloaded)
}

pub(crate) async fn recommend_for_settings(
    app: &tauri::AppHandle,
    language: &str,
    spoken: &[String],
) -> Option<super::router::Recommendation> {
    let spoken: Vec<&str> = spoken.iter().map(String::as_str).collect();
    super::router::recommendation(&super::router::Facts {
        machine: current_machine(app).await,
        language,
        spoken: &spoken,
        downloaded: &Default::default(),
        cloud_keys: &[],
        cloud_models: &[],
        cloud_allowed: false,
    })
}

fn route_with(
    machine: super::router::Machine,
    language: &str,
    spoken: &[String],
    downloaded: &std::collections::BTreeSet<String>,
) -> super::router::Route {
    let spoken: Vec<&str> = spoken.iter().map(String::as_str).collect();
    super::router::route(&super::router::Facts {
        machine,
        language,
        spoken: &spoken,
        downloaded,
        cloud_keys: &[],
        cloud_models: &[],
        cloud_allowed: false,
    })
}

/// Auto-select the best available model if none is currently selected.
///
/// This must not mark onboarding complete: reset/re-run onboarding should still
/// require the user to confirm setup instead of being closed by startup checks.
pub async fn auto_select_model_if_needed(
    app: &tauri::AppHandle,
    availability: &RecognitionAvailabilitySnapshot,
) -> Result<(), String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let initial_engine = store.get("current_model_engine");
    let current_model = store
        .get("current_model")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();

    if !current_model.is_empty() {
        return Ok(());
    }

    let settings = crate::commands::settings::get_settings(app.clone()).await?;
    let downloaded = downloaded_local_models(
        app,
        availability.parakeet_available,
        availability.whisper_available,
    )
    .await;
    let spoken = crate::commands::settings::normalize_spoken_languages(
        settings.spoken_languages.clone(),
        &settings.speech_language,
    );
    let machine = current_machine(app).await;
    let route = route_with(machine, &settings.speech_language, &spoken, &downloaded);
    let route_ready = route.ready.map(|choice| (choice.engine, choice.model));
    let mut downloaded_parakeet =
        if availability.parakeet_available && machine.allows_automatic_engine("parakeet") {
            app.try_state::<parakeet::ParakeetManager>()
                .map(|manager| ranked_parakeet_models(manager.list_models()))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
    downloaded_parakeet.retain(|model| machine.allows_automatic_model("parakeet", model));
    let downloaded_whisper =
        if availability.whisper_available && machine.allows_automatic_engine("whisper") {
            match app.try_state::<AsyncRwLock<whisper::manager::WhisperManager>>() {
                Some(whisper_state) => ranked_whisper_models(app, &whisper_state, &route).await,
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };
    let installed_tinyasr_packs = if availability.tinyasr_available {
        crate::tinyasr::manager::root(app)
            .map(|dir| crate::tinyasr::manager::installed(&dir))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let cloud_fallback = if availability.cloud_selected && availability.cloud_ready {
        initial_engine
            .as_ref()
            .and_then(|v| v.as_str())
            .filter(|engine| crate::cloud_stt::CloudProvider::from_id(engine).is_some())
    } else {
        None
    };

    let selection = choose_auto_selected_model(
        &settings.speech_language,
        route_ready,
        &downloaded_parakeet,
        &downloaded_whisper,
        &installed_tinyasr_packs,
        cloud_fallback,
    );

    let Some((engine, model)) = selection else {
        return Ok(());
    };

    let remote = app.state::<AsyncMutex<RemoteSettings>>();
    let mut remote = remote.lock().await;
    let selected = crate::trigger::policy::with_recording_keys_lock(|| {
        if store.get("current_model_engine") != initial_engine
            || store
                .get("current_model")
                .is_some_and(|m| m.as_str().is_some_and(|id| !id.is_empty()))
        {
            return Ok::<_, String>(false);
        }
        store
            .save_changes(vec![
                (
                    "current_model",
                    Some(serde_json::Value::String(model.clone())),
                ),
                (
                    "current_model_engine",
                    Some(serde_json::Value::String(engine.clone())),
                ),
            ])
            .map_err(|e| e.to_string())?;
        remote.direct_provider = crate::cloud_stt::CloudProvider::from_id(&engine);
        Ok(true)
    })?;
    if !selected {
        return Ok(());
    }
    drop(remote);
    crate::commands::audio::invalidate_recording_config_cache(app).await;
    if let Err(e) = app.emit("settings-changed", ()) {
        log::warn!(
            "Failed to emit settings-changed after auto-selection: {}",
            e
        );
    }

    log::info!(
        "Auto-selected {} model '{}' based on availability snapshot",
        engine,
        model
    );

    if let Err(e) = app.emit(
        "model-auto-selected",
        serde_json::json!({ "engine": engine, "model": model }),
    ) {
        log::warn!("Failed to emit model auto-selection event: {}", e);
    }

    let app_for_tray = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = crate::commands::settings::update_tray_menu(app_for_tray.clone()).await {
            log::warn!("Failed to refresh tray menu after auto-selection: {}", e);
        }
    });

    Ok(())
}

#[cfg(test)]
#[path = "model_selection_tests.rs"]
mod tests;

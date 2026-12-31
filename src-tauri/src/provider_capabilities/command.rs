//! IPC view of the resolver: the static answer plus what the saved settings (or
//! the caller's overrides) make of it for the next take. Platform and runtime
//! are decided here, never by the caller.

use super::{
    resolve, DeliveryMode, LiveOptIns, ParakeetBackend, ProviderEngine, ResolvedCapability,
};
use crate::cloud_stt::CloudProvider;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ProviderCapabilityReport {
    #[serde(flatten)]
    pub capability: ResolvedCapability,
    /// `capability.delivery` narrowed by Real-time words and this install.
    pub effective_delivery: DeliveryMode,
    /// The paragraph option is on, but the take streams, so Deepgram's
    /// upload-only paragraphs are not applied.
    pub paragraphs_dropped: bool,
}

#[derive(Default)]
struct Request<'a> {
    engine: &'a str,
    model: Option<&'a str>,
    language: Option<&'a str>,
    paragraphs: Option<bool>,
    live_preview: Option<bool>,
}

struct Saved<'a> {
    engine: &'a str,
    model: &'a str,
    language: &'a str,
    paragraphs: bool,
    live_preview: bool,
    opt_ins: LiveOptIns,
}

/// What only this install can tell about the chosen model.
#[derive(Default)]
struct Install {
    parakeet_backend: Option<ParakeetBackend>,
    preview_blocked: bool,
}

/// `selected_cloud_model` answers for a cloud provider named without a model.
fn describe(
    request: Request<'_>,
    saved: Saved<'_>,
    os: &str,
    selected_cloud_model: impl FnOnce(CloudProvider) -> &'static str,
    install: impl FnOnce(ProviderEngine, &str) -> Install,
) -> Result<ProviderCapabilityReport, String> {
    let engine = ProviderEngine::from_engine_str(request.engine)
        .ok_or_else(|| "Unknown transcription engine".to_string())?;
    let named = request
        .model
        .map(str::trim)
        .filter(|model| !model.is_empty());
    let model = match CloudProvider::from_id(engine.as_str()) {
        // Settings store the provider id as the current model of a cloud engine.
        Some(provider) => {
            match named.filter(|model| !model.eq_ignore_ascii_case(engine.as_str())) {
                Some(model) => provider
                    .model_by_id(model)
                    .map(|m| m.id)
                    .ok_or_else(|| "Unknown model for this provider".to_string())?,
                None => selected_cloud_model(provider),
            }
        }
        None => named.unwrap_or(if saved.engine == engine.as_str() {
            saved.model
        } else {
            ""
        }),
    };
    let normalized_language = match request.language {
        Some(raw) => {
            let trimmed = raw.trim().to_ascii_lowercase();
            if trimmed == "auto"
                || (engine == ProviderEngine::TinyAsr
                    && crate::tinyasr::catalog::matching(&trimmed, |_| true).is_some())
                || crate::whisper::languages::is_language_supported(&trimmed)
            {
                Some(trimmed)
            } else if let Some((base, _)) = trimmed.split_once(['-', '_']) {
                if crate::whisper::languages::is_language_supported(base) {
                    Some(base.to_string())
                } else {
                    return Err("Unsupported language".to_string());
                }
            } else {
                return Err("Unsupported language".to_string());
            }
        }
        None => None,
    };
    let language = normalized_language.as_deref().unwrap_or(saved.language);

    let install = install(engine, model);
    let capability = resolve(engine, model, Some(language), os, install.parakeet_backend);
    let live_preview = request.live_preview.unwrap_or(saved.live_preview);
    let opted_in = live_preview && saved.opt_ins.allows(engine);
    let effective_delivery = if opted_in {
        DeliveryMode::LiveWords
    } else if live_preview && !install.preview_blocked {
        capability.delivery
    } else {
        DeliveryMode::AfterYouStop
    };
    Ok(ProviderCapabilityReport {
        capability,
        effective_delivery,
        paragraphs_dropped: engine == ProviderEngine::Deepgram
            && request.paragraphs.unwrap_or(saved.paragraphs)
            && effective_delivery != DeliveryMode::AfterYouStop,
    })
}

fn install(app: &tauri::AppHandle, engine: ProviderEngine, model: &str) -> Install {
    use tauri::Manager;
    match engine {
        ProviderEngine::Parakeet => Install {
            parakeet_backend: parakeet_backend(app, model),
            preview_blocked: !super::parakeet_preview_admitted(
                std::env::consts::OS,
                std::env::consts::ARCH,
                crate::onnx_runtime::require_cpu,
            ) || cfg!(target_os = "macos")
                && crate::parakeet::models::is_cohere_nano_model(model)
                && app
                    .try_state::<crate::parakeet::ParakeetManager>()
                    .is_none_or(|manager| {
                        manager.cohere_install_is_legacy(model)
                            || manager.nano_metal_serves(app, model)
                    }),
        },
        ProviderEngine::Remote => Install {
            parakeet_backend: None,
            preview_blocked: !app
                .try_state::<tauri::async_runtime::Mutex<crate::remote::settings::RemoteSettings>>()
                .is_some_and(|remote| {
                    remote.try_lock().is_ok_and(|remote| {
                        remote
                            .get_active_connection()
                            .is_some_and(crate::remote::stream_client::eligible)
                    })
                }),
        },
        _ => Install::default(),
    }
}

/// The own runtime counts only while its vocabulary bias is opted into, since
/// that is the one thing the backend changes in the answer.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn parakeet_backend(app: &tauri::AppHandle, model: &str) -> Option<ParakeetBackend> {
    use crate::parakeet::onnx::own_v3;
    let own = own_v3::candidate(app, model) == own_v3::Pilot::TryOwn && own_v3::bias_enabled(app);
    Some(if own {
        ParakeetBackend::Own
    } else {
        ParakeetBackend::Ort
    })
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn parakeet_backend(_app: &tauri::AppHandle, _model: &str) -> Option<ParakeetBackend> {
    cfg!(target_os = "macos").then_some(ParakeetBackend::Sidecar)
}

#[tauri::command]
pub fn resolve_provider_capability(
    app: tauri::AppHandle,
    engine: String,
    model: Option<String>,
    language: Option<String>,
    paragraphs: Option<bool>,
    live_preview: Option<bool>,
) -> Result<ProviderCapabilityReport, String> {
    let settings = crate::commands::settings::read_settings_snapshot(&app)?;
    describe(
        Request {
            engine: &engine,
            model: model.as_deref(),
            language: language.as_deref(),
            paragraphs,
            live_preview,
        },
        Saved {
            engine: &settings.current_model_engine,
            model: &settings.current_model,
            language: &settings.speech_language,
            paragraphs: settings.transcript_paragraphs,
            live_preview: settings.transcription_mode
                == crate::commands::settings::TRANSCRIPTION_MODE_LIVE_PREVIEW,
            opt_ins: crate::provider_capabilities::LiveOptIns {
                openai: settings.openai_realtime_streaming,
                gemini: settings.gemini_live_streaming,
            },
        },
        std::env::consts::OS,
        |provider| provider.selected_model(&app).id,
        |engine, model| install(&app, engine, model),
    )
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;

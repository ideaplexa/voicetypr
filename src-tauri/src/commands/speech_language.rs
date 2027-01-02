//! Normalize the user's language against the active source, not an inactive
//! local model while a remote Voicetypr is selected.
use crate::remote::settings::RemoteSettings;
use tauri::{async_runtime::Mutex, AppHandle, Manager, Runtime};

pub(crate) async fn normalize_for_active_source<R: Runtime>(
    app: &AppHandle<R>,
    engine: &str,
    model: &str,
    language: &str,
) -> String {
    let resolution = resolve_for_active_source(app, engine, model, language).await;
    resolution
        .used()
        .map(str::to_string)
        .unwrap_or_else(|| crate::whisper::languages::validate_language(Some(language)).to_string())
}

/// Languages supported by the given source. For TinyASR, only languages
/// covered by actually installed packs are returned so menus never advertise
/// uninstalled catalog packs.
pub(crate) fn supported_for_source<R: Runtime>(
    app: &AppHandle<R>,
    engine: &str,
    model: &str,
) -> Vec<(String, String)> {
    if engine == "tinyasr" && model == "tinyasr" {
        let installed = crate::tinyasr::manager::root(app)
            .map(|dir| crate::tinyasr::manager::installed(&dir))
            .unwrap_or_default();
        return crate::menu::languages::supported_tinyasr_installed(&installed);
    }
    let cloud_model = crate::cloud_stt::CloudProvider::from_id(engine)
        .map(|provider| provider.selected_model(app).id);
    crate::menu::languages::supported(model, engine, cloud_model)
}

/// What a local or cloud source will do with the user's language. A cloud
/// provider's languages depend on its selected model (Deepgram Nova 2 vs 3).
pub(crate) fn resolve_for_source<R: Runtime>(
    app: &AppHandle<R>,
    engine: &str,
    model: &str,
    language: &str,
) -> crate::menu::languages::LanguageResolution {
    if engine == "tinyasr" && model == "tinyasr" {
        let installed = crate::tinyasr::manager::root(app)
            .map(|dir| crate::tinyasr::manager::installed(&dir))
            .unwrap_or_default();
        return crate::menu::languages::resolve_tinyasr_installed(&installed, language);
    }
    let cloud_model = crate::cloud_stt::CloudProvider::from_id(engine)
        .map(|provider| provider.selected_model(app).id);
    crate::menu::languages::resolve(engine, model, cloud_model, language)
}

/// The language code a source is sent for the user's choice.
pub(crate) fn language_for_source<R: Runtime>(
    app: &AppHandle<R>,
    engine: &str,
    model: &str,
    language: &str,
) -> String {
    resolve_for_source(app, engine, model, language)
        .used()
        .map(str::to_string)
        .unwrap_or_else(|| crate::whisper::languages::validate_language(Some(language)).to_string())
}

pub(crate) async fn is_remote<R: Runtime>(app: &AppHandle<R>) -> bool {
    match app.try_state::<Mutex<RemoteSettings>>() {
        Some(state) => state.lock().await.get_active_connection().is_some(),
        None => false,
    }
}

/// What the active source will do with the user's language.
pub(crate) async fn resolve_for_active_source<R: Runtime>(
    app: &AppHandle<R>,
    engine: &str,
    model: &str,
    language: &str,
) -> crate::menu::languages::LanguageResolution {
    if is_remote(app).await {
        return crate::menu::languages::resolve("remote", model, None, language);
    }
    resolve_for_source(app, engine, model, language)
}

/// A source the user already has that speaks the requested language.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct LanguageAlternative {
    pub engine: String,
    pub model: String,
    pub label: String,
    /// TinyASR packs needed for the spoken languages; empty for other engines.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<String>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct LanguageStatus {
    pub resolution: crate::menu::languages::LanguageResolution,
    /// The best ready source that honours the choice, when the current one does not.
    pub alternative: Option<LanguageAlternative>,
    /// The languages the selected source can be asked for, from the one support
    /// table; `None` for a remote Voicetypr, which applies its own.
    pub supported: Option<Vec<String>>,
    /// The selected source's name, as the Transcription page lists it.
    pub source_label: String,
    /// On this device with nothing ready that honours the choice: the model the
    /// router picks for the language, to download.
    pub download: Option<LanguageAlternative>,
    /// On this device with nothing ready that honours the choice, and no model
    /// the router would pick for the language here either.
    pub no_local_model: bool,
    /// Downloaded on-device models that can transcribe the language, best first.
    pub local_compatible: Vec<String>,
}

fn compatible_local_for_machine(
    language: &str,
    local: &[(String, String, String, u8, bool)],
    machine: crate::recognition::router::Machine,
    selected_engine: &str,
    selected_model: &str,
) -> Vec<String> {
    let eligible: Vec<_> = local
        .iter()
        .filter(|(engine, model, ..)| {
            (engine == selected_engine && model == selected_model)
                || machine.allows_automatic_model(engine, model)
        })
        .cloned()
        .collect();
    compatible_local(language, &eligible)
}

fn compatible_local(language: &str, local: &[(String, String, String, u8, bool)]) -> Vec<String> {
    let mut ready: Vec<_> = local
        .iter()
        .filter(|(engine, model, _, _, downloaded)| {
            *downloaded && crate::menu::languages::can_transcribe(engine, model, language)
        })
        .collect();
    ready.sort_by_key(|(engine, model, _, accuracy, _)| {
        (
            !crate::menu::languages::resolve(engine, model, None, language).honoured(),
            std::cmp::Reverse(*accuracy),
            model.clone(),
        )
    });
    ready
        .into_iter()
        .map(|(_, model, ..)| model.clone())
        .collect()
}

/// Picks among ready sources in the order of measured accuracy on real speech
/// (reports/VOIC-25: Soniox, then Whisper by accuracy, then Parakeet, then the
/// other cloud engines). Only sources that would honour `language` qualify.
/// A user on an on-device model stays on the device: a ready local model comes
/// first, and the cloud is offered only when none speaks the language.
pub(crate) fn best_alternative(
    language: &str,
    on_device: bool,
    cloud_with_key: &[(String, String, String)],
    local: &[(String, String, String, u8)],
) -> Option<LanguageAlternative> {
    // A source the policy refuses is never suggested.
    let cloud_with_key = if crate::enterprise_policy::current().blocks_cloud_stt() {
        &[]
    } else {
        cloud_with_key
    };
    let honours = |engine: &str, model: &str, cloud_model: Option<&str>| {
        crate::menu::languages::resolve(engine, model, cloud_model, language).honoured()
    };
    let cloud = |id: &str| {
        cloud_with_key
            .iter()
            .find(|(engine, _, cloud_model)| {
                engine == id && honours(engine, engine, Some(cloud_model))
            })
            .map(|(engine, label, _)| LanguageAlternative {
                engine: engine.clone(),
                model: engine.clone(),
                label: label.clone(),
                packs: Vec::new(),
            })
    };
    let mut ready: Vec<_> = local
        .iter()
        .filter(|(engine, model, _, _)| honours(engine, model, None))
        .collect();
    ready.sort_by_key(|(engine, model, _, accuracy)| {
        (
            engine != "whisper",
            std::cmp::Reverse(*accuracy),
            model.clone(),
        )
    });
    let best_local = || {
        ready
            .first()
            .map(|(engine, model, label, _)| LanguageAlternative {
                engine: engine.clone(),
                model: model.clone(),
                label: label.clone(),
                packs: Vec::new(),
            })
    };
    let first = if on_device {
        best_local().or_else(|| cloud("soniox"))
    } else {
        cloud("soniox").or_else(best_local)
    };
    first.or_else(|| {
        cloud_with_key
            .iter()
            .find(|(engine, _, cloud_model)| honours(engine, engine, Some(cloud_model)))
            .map(|(engine, label, _)| LanguageAlternative {
                engine: engine.clone(),
                model: engine.clone(),
                label: label.clone(),
                packs: Vec::new(),
            })
    })
}

/// The user's language against the selected source, with a ready source that
/// honours it when this one does not. The Models section and Home read it.
#[tauri::command]
pub async fn get_language_status(app: AppHandle) -> Result<LanguageStatus, String> {
    let settings = super::settings::get_settings(app.clone()).await?;
    let engine = settings.current_model_engine.as_str();
    let resolution = resolve_for_active_source(
        &app,
        engine,
        &settings.current_model,
        &settings.speech_language,
    )
    .await;
    let remote = is_remote(&app).await;
    let cloud = crate::cloud_stt::CloudProvider::from_id(engine);
    let supported = (!remote).then(|| {
        supported_for_source(&app, engine, &settings.current_model)
            .into_iter()
            .map(|(code, _)| code)
            .collect()
    });
    // (engine, model, label, accuracy, downloaded), as the Transcription page lists them.
    let mut local = Vec::new();
    if let Some(whisper) =
        app.try_state::<tauri::async_runtime::RwLock<crate::whisper::manager::WhisperManager>>()
    {
        for model in whisper.read().await.get_models_status().into_values() {
            local.push((
                "whisper".to_string(),
                model.name,
                model.display_name,
                model.accuracy_score,
                model.downloaded,
            ));
        }
    }
    if let Some(parakeet) = app.try_state::<crate::parakeet::ParakeetManager>() {
        for model in parakeet.list_models() {
            local.push((
                "parakeet".to_string(),
                model.name,
                model.display_name,
                model.accuracy_score,
                model.downloaded,
            ));
        }
    }
    local.push((
        "tinyasr".into(),
        "tinyasr".into(),
        "TinyASR".into(),
        0,
        crate::tinyasr::manager::ready(&app, &settings.speech_language),
    ));
    let source_label = match cloud {
        Some(provider) => provider.display_name().to_string(),
        None if engine == "parakeet" => {
            crate::parakeet::models::display_label(&settings.current_model).to_owned()
        }
        None => local
            .iter()
            .find(|(e, model, ..)| e == engine && *model == settings.current_model)
            .map_or_else(
                || settings.current_model.clone(),
                |(_, _, label, ..)| label.clone(),
            ),
    };
    // Keep an explicit selection's label and local compatibility, while never
    // offering an ineligible model as an automatic alternative.
    let machine = crate::recognition::current_machine(&app).await;
    let local_compatible = compatible_local_for_machine(
        &settings.speech_language,
        &local,
        machine,
        engine,
        &settings.current_model,
    );
    local.retain(|(e, model, ..)| machine.allows_automatic_model(e, model));
    if resolution.honoured() {
        return Ok(LanguageStatus {
            resolution,
            alternative: None,
            supported,
            source_label,
            download: None,
            no_local_model: false,
            local_compatible,
        });
    }
    let ready: Vec<(String, String, String, u8)> = local
        .into_iter()
        .filter(|(.., downloaded)| *downloaded)
        .map(|(engine, model, label, accuracy, _)| (engine, model, label, accuracy))
        .collect();
    let cloud_with_key: Vec<(String, String, String)> = crate::cloud_stt::CloudProvider::ALL
        .iter()
        .filter(|provider| {
            crate::secure_store::secure_has(&app, provider.key_name()).unwrap_or(false)
        })
        .map(|provider| {
            (
                provider.id().to_string(),
                provider.display_name().to_string(),
                provider.selected_model(&app).id.to_string(),
            )
        })
        .collect();
    let on_device = !remote && matches!(engine, "whisper" | "parakeet" | "tinyasr");
    let alternative = best_alternative(resolution.requested(), on_device, &cloud_with_key, &ready);
    let (offer, route) = if on_device && alternative.is_none() {
        let requested = resolution.requested();
        let spoken = super::settings::normalize_spoken_languages(
            settings.spoken_languages.clone(),
            requested,
        );
        let route = crate::recognition::route_now(&app, requested, &spoken).await;
        let offer = crate::recognition::router::language_download_choice(&route, requested);
        (Some(offer), Some(route))
    } else {
        (None, None)
    };
    let no_local_model = matches!(
        offer,
        Some(
            crate::recognition::router::LanguageDownload::Cloud
                | crate::recognition::router::LanguageDownload::None
        )
    );
    // Only a model that is not here yet, and never the selected one.
    let to_download = match offer {
        Some(crate::recognition::router::LanguageDownload::Model(choice))
            if (choice.engine, choice.model) != (engine, settings.current_model.as_str()) =>
        {
            let mut downloaded = crate::recognition::is_downloaded(&app, choice.model).await;
            if downloaded {
                if let Some(route) = route.as_ref() {
                    for pack in route.packs_for(choice) {
                        if !crate::recognition::is_downloaded(&app, pack).await {
                            downloaded = false;
                            break;
                        }
                    }
                }
            }
            (!downloaded).then_some(choice)
        }
        _ => None,
    };
    let download = match to_download {
        Some(choice) => Some(LanguageAlternative {
            engine: choice.engine.to_string(),
            model: choice.model.to_string(),
            label: super::engine_switch::label(&app, choice.engine, choice.model).await,
            packs: route
                .as_ref()
                .map(|route| route.packs_for(choice))
                .unwrap_or_default()
                .into_iter()
                .map(str::to_owned)
                .collect(),
        }),
        None => None,
    };
    Ok(LanguageStatus {
        resolution,
        alternative,
        supported,
        source_label,
        download,
        no_local_model,
        local_compatible,
    })
}

#[cfg(test)]
#[path = "speech_language_tests.rs"]
mod tests;

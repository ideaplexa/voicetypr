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

/// What the active source will do with the user's language.
pub(crate) async fn resolve_for_active_source<R: Runtime>(
    app: &AppHandle<R>,
    engine: &str,
    model: &str,
    language: &str,
) -> crate::menu::languages::LanguageResolution {
    let remote = if let Some(state) = app.try_state::<Mutex<RemoteSettings>>() {
        let settings = state.lock().await;
        settings.get_active_connection().is_some()
    } else {
        false
    };
    crate::menu::languages::resolve(
        if remote { "remote" } else { engine },
        model,
        None,
        language,
    )
}

/// A source the user already has that speaks the requested language.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct LanguageAlternative {
    pub engine: String,
    pub model: String,
    pub label: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct LanguageStatus {
    pub resolution: crate::menu::languages::LanguageResolution,
    /// The best ready source that honours the choice, when the current one does not.
    pub alternative: Option<LanguageAlternative>,
}

/// Picks among ready sources in the order of measured accuracy on real speech
/// (reports/VOIC-25: Soniox, then Whisper by accuracy, then Parakeet, then the
/// other cloud engines). Only sources that would honour `language` qualify.
pub(crate) fn best_alternative(
    language: &str,
    cloud_with_key: &[(String, String)],
    local: &[(String, String, String, u8)],
) -> Option<LanguageAlternative> {
    let honours = |engine: &str, model: &str| {
        crate::menu::languages::resolve(engine, model, None, language).honoured()
    };
    let cloud = |id: &str| {
        cloud_with_key
            .iter()
            .find(|(engine, _)| engine == id && honours(engine, engine))
            .map(|(engine, label)| LanguageAlternative {
                engine: engine.clone(),
                model: engine.clone(),
                label: label.clone(),
            })
    };
    let mut ready: Vec<_> = local
        .iter()
        .filter(|(engine, model, _, _)| honours(engine, model))
        .collect();
    ready.sort_by_key(|(engine, _, _, accuracy)| {
        (engine != "whisper", std::cmp::Reverse(*accuracy))
    });
    cloud("soniox")
        .or_else(|| {
            ready
                .first()
                .map(|(engine, model, label, _)| LanguageAlternative {
                    engine: engine.clone(),
                    model: model.clone(),
                    label: label.clone(),
                })
        })
        .or_else(|| {
            cloud_with_key
                .iter()
                .find(|(engine, _)| honours(engine, engine))
                .map(|(engine, label)| LanguageAlternative {
                    engine: engine.clone(),
                    model: engine.clone(),
                    label: label.clone(),
                })
        })
}

/// The user's language against the selected source, with a ready source that
/// honours it when this one does not. The Models section and Home read it.
#[tauri::command]
pub async fn get_language_status(app: AppHandle) -> Result<LanguageStatus, String> {
    let settings = super::settings::get_settings(app.clone()).await?;
    let resolution = resolve_for_active_source(
        &app,
        &settings.current_model_engine,
        &settings.current_model,
        &settings.speech_language,
    )
    .await;
    if resolution.honoured() {
        return Ok(LanguageStatus {
            resolution,
            alternative: None,
        });
    }
    let mut local = Vec::new();
    if let Some(whisper) =
        app.try_state::<tauri::async_runtime::RwLock<crate::whisper::manager::WhisperManager>>()
    {
        for model in whisper.read().await.get_models_status().into_values() {
            if model.downloaded {
                local.push((
                    "whisper".to_string(),
                    model.name,
                    model.display_name,
                    model.accuracy_score,
                ));
            }
        }
    }
    if let Some(parakeet) = app.try_state::<crate::parakeet::ParakeetManager>() {
        for model in parakeet.list_models() {
            if model.downloaded {
                local.push((
                    "parakeet".to_string(),
                    model.name,
                    model.display_name,
                    model.accuracy_score,
                ));
            }
        }
    }
    let cloud_with_key: Vec<(String, String)> = crate::cloud_stt::CloudProvider::ALL
        .iter()
        .filter(|provider| {
            crate::secure_store::secure_has(&app, &provider.key_name()).unwrap_or(false)
        })
        .map(|provider| {
            (
                provider.id().to_string(),
                provider.display_name().to_string(),
            )
        })
        .collect();
    let alternative = best_alternative(resolution.requested(), &cloud_with_key, &local);
    Ok(LanguageStatus {
        resolution,
        alternative,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_suggested_source_honours_the_language_and_is_the_most_accurate_ready_one() {
        let local = vec![
            (
                "parakeet".to_string(),
                "parakeet-tdt-0.6b-v3".to_string(),
                "Parakeet V3".to_string(),
                9,
            ),
            (
                "whisper".to_string(),
                "base.en".to_string(),
                "Base (English)".to_string(),
                10,
            ),
            (
                "whisper".to_string(),
                "large-v3-turbo".to_string(),
                "Large v3 Turbo".to_string(),
                8,
            ),
            (
                "whisper".to_string(),
                "large-v3".to_string(),
                "Large v3".to_string(),
                9,
            ),
        ];
        let pick = super::best_alternative("de", &[], &local).unwrap();
        assert_eq!(
            pick.model, "large-v3",
            "an English-only Whisper never qualifies"
        );
        let soniox = vec![("soniox".to_string(), "Soniox v6".to_string())];
        assert_eq!(
            super::best_alternative("de", &soniox, &local)
                .unwrap()
                .engine,
            "soniox"
        );
        let only_cohere = vec![("cohere".to_string(), "Cohere".to_string())];
        assert_eq!(
            super::best_alternative("hi", &only_cohere, &[]),
            None,
            "Cohere has no Hindi"
        );
    }

    use super::*;

    #[tokio::test]
    async fn remote_language_is_not_restricted_by_the_inactive_local_model() {
        let app = tauri::test::mock_app();
        app.manage(Mutex::new(RemoteSettings::default()));
        assert_eq!(
            normalize_for_active_source(app.handle(), "whisper", "small.en", "ja").await,
            "en"
        );
        {
            let state = app.state::<Mutex<RemoteSettings>>();
            let mut settings = state.lock().await;
            let connection = settings.add_connection(
                "127.0.0.1".into(),
                47842,
                None,
                None,
                Some("large-v3".into()),
            );
            settings.set_active_connection(Some(connection.id)).unwrap();
        }
        for (engine, model) in [
            ("whisper", "small.en"),
            ("parakeet", "parakeet-tdt-0.6b-v2"),
            ("parakeet", "parakeet-tdt-0.6b-v3"),
        ] {
            assert_eq!(
                normalize_for_active_source(app.handle(), engine, model, "ja").await,
                "ja"
            );
        }
        assert_eq!(
            normalize_for_active_source(app.handle(), "whisper", "small.en", "invalid").await,
            "en",
            "remote selection must not bypass language validation"
        );
    }
}

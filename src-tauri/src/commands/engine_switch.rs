//! Choosing a dictation language the selected local model can't do switches to
//! the router's choice among downloaded models, says what and why, and can be
//! undone. Only this user action switches: nothing changes a selection on its
//! own, on upgrade or at startup.
use crate::recognition::router::{Choice, Reason, Route};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Source {
    pub engine: String,
    pub model: String,
    pub label: String,
}

/// One switch the user has not dismissed yet; the Models section shows it until then.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EngineSwitch {
    pub language: String,
    pub from: Source,
    pub to: Source,
    pub reason: Reason,
}

static LAST_SWITCH: std::sync::Mutex<Option<EngineSwitch>> = std::sync::Mutex::new(None);

fn last_switch() -> std::sync::MutexGuard<'static, Option<EngineSwitch>> {
    LAST_SWITCH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The model to switch to, if any: only away from a local model that can't do
/// the language, only to a downloaded one, never to the same model.
fn switch_target(
    current: (&str, &str),
    on_device: bool,
    honoured: bool,
    route: &Route,
) -> Option<Choice> {
    if !on_device || honoured || !matches!(current.0, "whisper" | "parakeet") {
        return None;
    }
    route
        .ready
        .filter(|choice| (choice.engine, choice.model) != current)
}

async fn label(app: &AppHandle, engine: &str, model: &str) -> String {
    let found = match engine {
        "whisper" => match app
            .try_state::<tauri::async_runtime::RwLock<crate::whisper::manager::WhisperManager>>()
        {
            Some(manager) => manager
                .read()
                .await
                .get_models_status()
                .get(model)
                .map(|info| info.display_name.clone()),
            None => None,
        },
        "parakeet" => app
            .try_state::<crate::parakeet::ParakeetManager>()
            .and_then(|manager| {
                manager
                    .list_models()
                    .into_iter()
                    .find(|m| m.name == model)
                    .map(|m| m.display_name)
            }),
        _ => None,
    };
    found.unwrap_or_else(|| model.to_string())
}

async fn source(app: &AppHandle, engine: &str, model: &str) -> Source {
    Source {
        engine: engine.to_string(),
        model: model.to_string(),
        label: label(app, engine, model).await,
    }
}

/// Saves the dictation language. When the selected local model can't do it and a
/// downloaded one can, selects that one and returns what changed and why.
#[tauri::command]
pub async fn set_speech_language(
    app: AppHandle,
    language: String,
) -> Result<Option<EngineSwitch>, String> {
    let mut settings = super::settings::get_settings(app.clone()).await?;
    settings.speech_language = language;
    super::settings::save_settings(app.clone(), settings, None, None).await?;
    let settings = super::settings::get_settings(app.clone()).await?;
    *last_switch() = None;

    let engine = settings.current_model_engine.as_str();
    let model = settings.current_model.as_str();
    let resolution = super::speech_language::resolve_for_active_source(
        &app,
        engine,
        model,
        &settings.speech_language,
    )
    .await;
    let on_device = !super::speech_language::is_remote(&app).await;
    let route =
        crate::recognition::route_now(&app, &settings.speech_language, &settings.spoken_languages)
            .await;
    let Some(target) = switch_target((engine, model), on_device, resolution.honoured(), &route)
    else {
        return Ok(None);
    };

    let from = source(&app, engine, model).await;
    super::settings::set_model_from_tray(app.clone(), target.model.to_string()).await?;
    let switch = EngineSwitch {
        language: settings.speech_language.clone(),
        from,
        to: source(&app, target.engine, target.model).await,
        reason: target.reason,
    };
    *last_switch() = Some(switch.clone());
    let _ = app.emit("engine-switched", &switch);
    Ok(Some(switch))
}

/// The switch the user has not dismissed yet.
#[tauri::command]
pub fn get_engine_switch() -> Option<EngineSwitch> {
    last_switch().clone()
}

#[tauri::command]
pub fn dismiss_engine_switch() {
    *last_switch() = None;
}

/// Puts back the model the last switch replaced. The language stays, so the
/// Models section then says again that this model can't do it.
#[tauri::command]
pub async fn undo_engine_switch(app: AppHandle) -> Result<(), String> {
    let Some(switch) = last_switch().clone() else {
        return Err("There is no model switch to undo.".to_string());
    };
    let settings = super::settings::get_settings(app.clone()).await?;
    if settings.current_model != switch.to.model {
        *last_switch() = None;
        return Err(format!(
            "The model changed since. Pick {} in the list to go back.",
            switch.from.label
        ));
    }
    super::settings::set_model_from_tray(app.clone(), switch.from.model.clone()).await?;
    *last_switch() = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recognition::router::Evidence;

    fn route(ready: Option<(&'static str, &'static str)>) -> Route {
        Route {
            best: None,
            ready: ready.map(|(engine, model)| Choice {
                engine,
                model,
                reason: Reason::AlreadyDownloaded,
                evidence: Evidence::Unproven,
            }),
            others: Vec::new(),
        }
    }

    const V2: (&str, &str) = ("parakeet", "parakeet-tdt-0.6b-v2");
    const V3: (&str, &str) = ("parakeet", "parakeet-tdt-0.6b-v3");

    #[test]
    fn a_local_model_that_cannot_do_the_language_switches_to_the_ready_one() {
        let target = switch_target(V2, true, false, &route(Some(V3))).unwrap();
        assert_eq!((target.engine, target.model), V3);
    }

    #[test]
    fn nothing_switches_when_the_language_is_honoured_or_nothing_downloaded_can_do_it() {
        assert!(switch_target(V2, true, true, &route(Some(V3))).is_none());
        assert!(switch_target(V2, true, false, &route(None)).is_none());
        assert!(switch_target(V3, true, false, &route(Some(V3))).is_none());
    }

    #[test]
    fn a_cloud_or_remote_source_the_user_chose_is_never_switched() {
        assert!(switch_target(("soniox", "soniox"), true, false, &route(Some(V3))).is_none());
        assert!(switch_target(V2, false, false, &route(Some(V3))).is_none());
    }
}

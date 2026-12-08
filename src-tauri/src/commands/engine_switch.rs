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

/// Forgets the last switch: any later model or source change makes its notice and Undo stale.
pub(crate) fn forget() {
    remember(None);
}

/// Called by the settings save once a model change is stored, under its lock.
pub(crate) fn remember(switch: Option<EngineSwitch>) {
    *last_switch() = switch;
}

/// Saves the dictation language. When the selected local model can't do it and a
/// downloaded one can, selects that one in the same save and returns what changed
/// and why. A model or source the user selects meanwhile is never overwritten.
#[tauri::command]
pub async fn set_speech_language(
    app: AppHandle,
    language: String,
) -> Result<Option<EngineSwitch>, String> {
    let language = crate::whisper::languages::validate_language(Some(&language)).to_string();
    let settings = super::settings::get_settings(app.clone()).await?;
    let expected = (
        settings.current_model_engine.clone(),
        settings.current_model.clone(),
    );
    let (engine, model) = (expected.0.as_str(), expected.1.as_str());
    let spoken =
        super::settings::normalize_spoken_languages(settings.spoken_languages.clone(), &language);
    let resolution =
        super::speech_language::resolve_for_active_source(&app, engine, model, &language).await;
    let on_device = !super::speech_language::is_remote(&app).await;
    let route = crate::recognition::route_now(&app, &language, &spoken).await;
    let target = switch_target((engine, model), on_device, resolution.honoured(), &route);
    let switch = match target {
        Some(target) => Some(EngineSwitch {
            language: language.clone(),
            from: source(&app, engine, model).await,
            to: source(&app, target.engine, target.model).await,
            reason: target.reason,
        }),
        None => None,
    };

    let mut next = settings.clone();
    next.speech_language = language.clone();
    if let Some(switch) = &switch {
        next.current_model = switch.to.model.clone();
        next.current_model_engine = switch.to.engine.clone();
    }
    let change = super::settings::GuardedModelChange {
        expected: expected.clone(),
        remember: switch.clone(),
    };
    match super::settings::save_settings_guarded(app.clone(), next, change).await {
        Ok(true) => {}
        Ok(false) => {
            // Another model or source was chosen meanwhile: keep it, save the language alone.
            let mut fresh = super::settings::get_settings(app.clone()).await?;
            fresh.speech_language = language;
            super::settings::save_settings(app.clone(), fresh, None, None).await?;
            return Ok(None);
        }
        Err(error) => {
            // The model is stored before save_settings' follow-up steps; once it is
            // the new one, the switch happened and is remembered for Undo.
            let Some(switch) = &switch else {
                return Err(error);
            };
            if !is_selected(&app, &switch.to).await? {
                return Err(error);
            }
            log::warn!(
                "Model switched, but a step after saving failed: {}",
                crate::utils::ring_log::redact_all_paths(&error)
            );
        }
    }
    let Some(switch) = switch else {
        return Ok(None);
    };
    let _ = app.emit("engine-switched", &switch);
    if let Err(error) = super::settings::update_tray_menu(app.clone()).await {
        log::warn!("Tray menu not refreshed after a model switch: {error}");
    }
    Ok(Some(switch))
}

async fn is_selected(app: &AppHandle, source: &Source) -> Result<bool, String> {
    let now = super::settings::get_settings(app.clone()).await?;
    Ok(now.current_model_engine == source.engine && now.current_model == source.model)
}

/// The switch the user has not dismissed yet.
#[tauri::command]
pub fn get_engine_switch() -> Option<EngineSwitch> {
    last_switch().clone()
}

#[tauri::command]
pub fn dismiss_engine_switch() {
    forget();
}

/// Puts back the model the last switch replaced. The language stays, so the
/// Models section then says again that this model can't do it.
#[tauri::command]
pub async fn undo_engine_switch(app: AppHandle) -> Result<EngineSwitch, String> {
    let Some(switch) = last_switch().clone() else {
        return Err("This model switch can no longer be undone.".to_string());
    };
    let changed_since = || {
        format!(
            "You picked another model or source since. Pick {} in the list to go back.",
            switch.from.label
        )
    };
    if !is_selected(&app, &switch.to).await? {
        forget();
        return Err(changed_since());
    }
    if !crate::recognition::is_downloaded(&app, &switch.from.model).await {
        forget();
        return Err(format!(
            "{} is no longer downloaded. Download it in the list to go back.",
            switch.from.label
        ));
    }
    let mut next = super::settings::get_settings(app.clone()).await?;
    next.current_model = switch.from.model.clone();
    next.current_model_engine = switch.from.engine.clone();
    let change = super::settings::GuardedModelChange {
        expected: (switch.to.engine.clone(), switch.to.model.clone()),
        remember: None,
    };
    match super::settings::save_settings_guarded(app.clone(), next, change).await {
        Ok(true) => {}
        Ok(false) => {
            forget();
            return Err(changed_since());
        }
        Err(error) => {
            if !is_selected(&app, &switch.from).await? {
                return Err(error);
            }
            log::warn!(
                "Model switched back, but a step after saving failed: {}",
                crate::utils::ring_log::redact_all_paths(&error)
            );
        }
    }
    forget();
    if let Err(error) = super::settings::update_tray_menu(app.clone()).await {
        log::warn!("Tray menu not refreshed after undoing a model switch: {error}");
    }
    Ok(switch)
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

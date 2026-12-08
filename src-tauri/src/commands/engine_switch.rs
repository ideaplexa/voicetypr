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
    /// The language before the user picked `language`; Undo puts it back too.
    pub from_language: String,
    pub from: Source,
    pub to: Source,
    pub reason: Reason,
}

static LAST_SWITCH: std::sync::Mutex<Option<EngineSwitch>> = std::sync::Mutex::new(None);

/// The last language the user picked here and the one it replaced, so a switch
/// made later for it (after a download) can put both back.
static LANGUAGE_BEFORE: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

fn language_before() -> std::sync::MutexGuard<'static, Option<(String, String)>> {
    LANGUAGE_BEFORE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What `language` replaced when the user picked it, or itself when unknown.
fn replaced_language(language: &str) -> String {
    match &*language_before() {
        Some((picked, before)) if picked == language => before.clone(),
        _ => language.to_string(),
    }
}

fn last_switch() -> std::sync::MutexGuard<'static, Option<EngineSwitch>> {
    LAST_SWITCH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A download the user started from the "can't transcribe" notice: once it
/// finishes, it takes over if the same language and model are still selected.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AwaitedDownload {
    language: String,
    language_before: String,
    selected: (String, String),
    target: (String, String),
}

static AWAITED: std::sync::Mutex<Option<AwaitedDownload>> = std::sync::Mutex::new(None);

fn awaited() -> std::sync::MutexGuard<'static, Option<AwaitedDownload>> {
    AWAITED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The awaited download for `model`, taken so it can act only once.
fn take_awaited(model: &str) -> Option<AwaitedDownload> {
    take_matching(&mut awaited(), model)
}

fn take_matching(slot: &mut Option<AwaitedDownload>, model: &str) -> Option<AwaitedDownload> {
    if slot
        .as_ref()
        .is_some_and(|awaited| awaited.target.1 == model)
    {
        slot.take()
    } else {
        None
    }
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

pub(crate) async fn label(app: &AppHandle, engine: &str, model: &str) -> String {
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
/// A download awaited from the notice no longer takes over: the model changed.
pub(crate) fn remember(switch: Option<EngineSwitch>) {
    *last_switch() = switch;
    *awaited() = None;
}

/// Saves under the selection guard. `Ok(false)`: another model or source was
/// chosen meanwhile and nothing was saved. Once the switched-to model is stored,
/// a failing step after it still counts as saved.
async fn save_guarded(
    app: &AppHandle,
    next: super::settings::Settings,
    change: super::settings::GuardedModelChange,
) -> Result<bool, String> {
    let to = change.remember.as_ref().map(|switch| switch.to.clone());
    match super::settings::save_settings_guarded(app.clone(), next, change).await {
        Ok(stored) => Ok(stored),
        Err(error) => {
            let Some(to) = to else {
                return Err(error);
            };
            if !is_selected(app, &to).await? {
                return Err(error);
            }
            log::warn!(
                "Model switched, but a step after saving failed: {}",
                crate::utils::ring_log::redact_all_paths(&error)
            );
            Ok(true)
        }
    }
}

async fn announce(app: &AppHandle, switch: &EngineSwitch) {
    let _ = app.emit("engine-switched", switch);
    if let Err(error) = super::settings::update_tray_menu(app.clone()).await {
        log::warn!("Tray menu not refreshed after a model switch: {error}");
    }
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
    if language != settings.speech_language {
        *language_before() = Some((language.clone(), settings.speech_language.clone()));
    }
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
            from_language: settings.speech_language.clone(),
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
        language: Some(settings.speech_language.clone()),
        remember: switch.clone(),
    };
    if !save_guarded(&app, next, change).await? {
        let mut fresh = super::settings::get_settings(app.clone()).await?;
        if fresh.speech_language != settings.speech_language {
            // A newer language choice landed meanwhile (the tray): it stands.
            return Ok(None);
        }
        // Another model or source was chosen meanwhile: keep it, save the language alone.
        fresh.speech_language = language;
        super::settings::save_settings(app.clone(), fresh, None, None).await?;
        return Ok(None);
    }
    let Some(switch) = switch else {
        return Ok(None);
    };
    announce(&app, &switch).await;
    Ok(Some(switch))
}

/// The user started downloading `model` from the notice that the selected model
/// can't do their language: when it finishes, it takes over, unless they chose
/// another language, model or source meanwhile.
#[tauri::command]
pub async fn switch_when_downloaded(
    app: AppHandle,
    engine: String,
    model: String,
) -> Result<(), String> {
    let settings = super::settings::get_settings(app.clone()).await?;
    *awaited() = Some(AwaitedDownload {
        language_before: replaced_language(&settings.speech_language),
        language: settings.speech_language,
        selected: (settings.current_model_engine, settings.current_model),
        target: (engine, model),
    });
    Ok(())
}

/// A download that failed or was cancelled never takes over later.
pub(crate) fn download_stopped(model: &str) {
    take_awaited(model);
}

/// Called once a model download is verified: switches to it when the user asked
/// for that and nothing changed since, with the same notice and Undo.
pub(crate) async fn model_downloaded(app: &AppHandle, model: &str) {
    let Some(awaited) = take_awaited(model) else {
        return;
    };
    if let Err(error) = switch_to_downloaded(app, awaited).await {
        log::warn!(
            "Downloaded model not switched to: {}",
            crate::utils::ring_log::redact_all_paths(&error)
        );
    }
}

/// Whether the selection is still the one the download was asked from.
fn still_awaited(
    awaited: &AwaitedDownload,
    language: &str,
    selected: (&str, &str),
    on_device: bool,
) -> bool {
    on_device
        && awaited.language == language
        && (awaited.selected.0.as_str(), awaited.selected.1.as_str()) == selected
}

async fn switch_to_downloaded(
    app: &AppHandle,
    awaited: AwaitedDownload,
) -> Result<Option<EngineSwitch>, String> {
    let settings = super::settings::get_settings(app.clone()).await?;
    let selected = (
        settings.current_model_engine.clone(),
        settings.current_model.clone(),
    );
    let on_device = !super::speech_language::is_remote(app).await;
    if !still_awaited(
        &awaited,
        &settings.speech_language,
        (&selected.0, &selected.1),
        on_device,
    ) {
        return Ok(None);
    }
    let language = settings.speech_language.clone();
    let resolution =
        super::speech_language::resolve_for_active_source(app, &selected.0, &selected.1, &language)
            .await;
    let spoken =
        super::settings::normalize_spoken_languages(settings.spoken_languages.clone(), &language);
    let route = crate::recognition::route_now(app, &language, &spoken).await;
    let Some(target) = switch_target(
        (&selected.0, &selected.1),
        on_device,
        resolution.honoured(),
        &route,
    )
    .filter(|choice| {
        (choice.engine, choice.model) == (awaited.target.0.as_str(), awaited.target.1.as_str())
    }) else {
        return Ok(None);
    };
    let switch = EngineSwitch {
        language,
        from_language: awaited.language_before.clone(),
        from: source(app, &selected.0, &selected.1).await,
        to: source(app, target.engine, target.model).await,
        reason: target.reason,
    };
    let mut next = settings;
    next.current_model = switch.to.model.clone();
    next.current_model_engine = switch.to.engine.clone();
    let change = super::settings::GuardedModelChange {
        expected: selected,
        language: Some(awaited.language),
        remember: Some(switch.clone()),
    };
    if !save_guarded(app, next, change).await? {
        return Ok(None);
    }
    announce(app, &switch).await;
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
    *last_switch() = None;
}

/// Puts back the model the last switch replaced and the language picked before it.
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
    next.speech_language = switch.from_language.clone();
    let change = super::settings::GuardedModelChange {
        expected: (switch.to.engine.clone(), switch.to.model.clone()),
        language: Some(switch.language.clone()),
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

    fn awaiting_turbo() -> AwaitedDownload {
        AwaitedDownload {
            language: "ja".into(),
            language_before: "en".into(),
            selected: (V3.0.into(), V3.1.into()),
            target: ("whisper".into(), "large-v3-turbo".into()),
        }
    }

    #[test]
    fn a_finished_download_takes_over_only_while_language_model_and_device_are_unchanged() {
        let awaited = awaiting_turbo();
        assert!(still_awaited(&awaited, "ja", V3, true));
        assert!(!still_awaited(&awaited, "de", V3, true));
        assert!(!still_awaited(&awaited, "ja", V2, true));
        assert!(!still_awaited(&awaited, "ja", V3, false));
    }

    #[test]
    fn an_awaited_download_acts_once_and_only_for_its_own_model() {
        let mut slot = Some(awaiting_turbo());
        assert!(take_matching(&mut slot, "large-v3").is_none());
        assert_eq!(
            take_matching(&mut slot, "large-v3-turbo"),
            Some(awaiting_turbo())
        );
        assert!(take_matching(&mut slot, "large-v3-turbo").is_none());
    }

    #[test]
    fn a_cloud_or_remote_source_the_user_chose_is_never_switched() {
        assert!(switch_target(("soniox", "soniox"), true, false, &route(Some(V3))).is_none());
        assert!(switch_target(V2, false, false, &route(Some(V3))).is_none());
    }
}

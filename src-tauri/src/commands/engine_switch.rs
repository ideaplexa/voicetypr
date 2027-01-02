//! Choosing a dictation language the selected local model can't do switches to
//! the router's choice among downloaded models, says what and why, and can be
//! undone. Only this user action switches: nothing changes a selection on its
//! own, on upgrade or at startup.
mod pending;
#[cfg(test)]
mod tests;

use super::settings::GuardedModelChange;
#[cfg(test)]
use super::settings::Settings;
use crate::recognition::router::{language_download_choice, LanguageDownload, Reason};
#[cfg(test)]
use crate::recognition::router::{Choice, Route};
use pending::{
    announce, choice_is_current, clear_pending, decide_language, is_selected, last_switch, pending,
    pending_changed, save_guarded, source, LanguageDecision, CHOICE_REVISION,
};
pub(crate) use pending::{
    clear_pending_language, download_progress, download_stopped, forget, label, model_downloaded,
    remember, while_choice_is_current,
};
#[cfg(test)]
use pending::{resolve_downloaded_choice, switch_target, take_pending};
use serde::Serialize;
use std::sync::atomic::Ordering;
use tauri::AppHandle;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Source {
    pub engine: String,
    pub model: String,
    pub label: String,
    /// TinyASR packs needed for the spoken languages; empty for other engines.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<String>,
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
    pub after_download: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PendingLanguage {
    pub language: String,
    from_language: String,
    from: Source,
    download: Option<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    guidance: Option<LanguageGuidance>,
    downloading: bool,
    progress: u8,
    id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum LanguageGuidance {
    Slow,
    Cloud,
}

#[tauri::command]
pub fn get_pending_language() -> Option<PendingLanguage> {
    pending().clone()
}

#[derive(Clone, Copy)]
pub(crate) enum ChoiceGuard {
    Immediate(u64),
    Pending(u64),
}

impl ChoiceGuard {
    fn holds(self, revision: u64, pending: Option<&PendingLanguage>) -> bool {
        match self {
            Self::Immediate(id) => id == revision,
            Self::Pending(id) => pending.is_some_and(|request| request.id == id),
        }
    }
}

#[tauri::command]
pub fn dismiss_pending_language(app: AppHandle, id: u64) {
    clear_pending(&app, |request| {
        request.id == id && request.guidance == Some(LanguageGuidance::Cloud)
    });
}

#[tauri::command]
pub async fn get_model_recommendation(app: AppHandle) -> Result<Option<Source>, String> {
    let settings = super::settings::get_settings(app.clone()).await?;
    let spoken = super::settings::normalize_spoken_languages(
        settings.spoken_languages,
        &settings.speech_language,
    );
    let choice =
        crate::recognition::recommend_for_settings(&app, &settings.speech_language, &spoken).await;
    Ok(match choice {
        Some(choice) => {
            let mut source = source(&app, choice.engine, choice.model).await;
            source.packs = choice.packs.iter().map(|pack| (*pack).to_owned()).collect();
            Some(source)
        }
        None => None,
    })
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum LanguageChoice {
    Saved {
        language: String,
        change: Option<EngineSwitch>,
    },
    Held {
        pending: PendingLanguage,
    },
    Superseded,
}

#[tauri::command]
pub async fn set_speech_language(
    app: AppHandle,
    language: String,
) -> Result<LanguageChoice, String> {
    if let Some(pending) = get_pending_language().filter(|pending| pending.language == language) {
        return Ok(LanguageChoice::Held { pending });
    }
    let choice_revision = clear_pending_language(&app);
    let settings = super::settings::get_settings(app.clone()).await?;
    let expected = (
        settings.current_model_engine.clone(),
        settings.current_model.clone(),
    );
    let (engine, model) = (expected.0.as_str(), expected.1.as_str());
    let language = crate::tinyasr::catalog::speech_code(engine, &language).to_owned();
    let spoken =
        super::settings::normalize_spoken_languages(settings.spoken_languages.clone(), &language);
    let resolution =
        super::speech_language::resolve_for_active_source(&app, engine, model, &language).await;
    let on_device = !super::speech_language::is_remote(&app).await;
    let route = crate::recognition::route_now(&app, &language, &spoken).await;
    let (next, target) = match decide_language(
        &settings,
        &language,
        on_device,
        resolution.honoured(),
        matches!(
            resolution,
            crate::menu::languages::LanguageResolution::Unsupported { .. }
        ),
        &route,
    ) {
        LanguageDecision::Save { settings, target } => (*settings, target),
        LanguageDecision::Hold(offer) => {
            let (download, guidance) = match offer {
                LanguageDownload::Model(choice) => {
                    let mut download = source(&app, choice.engine, choice.model).await;
                    download.packs = route
                        .packs_for(choice)
                        .into_iter()
                        .map(str::to_owned)
                        .collect();
                    (
                        Some(download),
                        (choice.reason == Reason::TooSlowHere).then_some(LanguageGuidance::Slow),
                    )
                }
                LanguageDownload::Cloud => (
                    None,
                    (!crate::enterprise_policy::current().blocks_cloud_stt())
                        .then_some(LanguageGuidance::Cloud),
                ),
                LanguageDownload::None => (None, None),
            };
            let request = PendingLanguage {
                language,
                from_language: settings.speech_language.clone(),
                from: source(&app, engine, model).await,
                download,
                guidance,
                downloading: false,
                progress: 0,
                id: choice_revision,
            };
            if !super::settings::when_local_selection_is(&app, &settings, || {
                let mut slot = pending();
                if !choice_is_current(choice_revision) {
                    return false;
                }
                *slot = Some(request.clone());
                true
            })
            .await?
            {
                return Ok(LanguageChoice::Superseded);
            }
            pending_changed(&app);
            return Ok(LanguageChoice::Held { pending: request });
        }
    };
    let switch = match target {
        Some(target) => Some(EngineSwitch {
            language: language.clone(),
            from_language: settings.speech_language.clone(),
            from: source(&app, engine, model).await,
            to: source(&app, target.engine, target.model).await,
            reason: target.reason,
            after_download: false,
        }),
        None => None,
    };

    let change = GuardedModelChange {
        expected,
        language: Some(settings.speech_language.clone()),
        remember: switch.clone(),
        language_choice: Some(ChoiceGuard::Immediate(choice_revision)),
    };
    if !save_guarded(&app, next, change).await? {
        return Ok(LanguageChoice::Superseded);
    }
    if let Some(switch) = &switch {
        announce(&app, switch).await;
    }
    Ok(LanguageChoice::Saved {
        language,
        change: switch,
    })
}

/// The user started downloading `model` from the notice that the selected model
/// can't do their language: when it finishes, it takes over, unless they chose
/// another language, model or source meanwhile.
#[tauri::command]
pub async fn switch_when_downloaded(
    app: AppHandle,
    engine: String,
    model: String,
    id: Option<u64>,
) -> Result<bool, String> {
    if let Some(id) = id {
        let download = {
            let mut slot = pending();
            let Some(request) = slot.as_mut().filter(|request| {
                request.id == id
                    && !request.downloading
                    && request
                        .download
                        .as_ref()
                        .is_some_and(|target| target.engine == engine && target.model == model)
            }) else {
                return Ok(false);
            };
            request.downloading = true;
            request.download.clone()
        };
        pending_changed(&app);
        if let Some(download) = download {
            if all_downloaded(&app, &download).await
                && !super::model::is_model_operation_active(&app, &model)
            {
                model_downloaded(&app, &model).await;
                return Ok(false);
            }
        }
        return Ok(true);
    }

    let revision = CHOICE_REVISION.load(Ordering::SeqCst);
    let settings = super::settings::get_settings(app.clone()).await?;
    let language = &settings.speech_language;
    let engine_in_use = &settings.current_model_engine;
    let model_in_use = &settings.current_model;
    if super::speech_language::resolve_for_active_source(
        &app,
        engine_in_use,
        model_in_use,
        language,
    )
    .await
    .honoured()
    {
        return Ok(false);
    }
    let spoken =
        super::settings::normalize_spoken_languages(settings.spoken_languages.clone(), language);
    let route = crate::recognition::route_now(&app, language, &spoken).await;
    let LanguageDownload::Model(choice) = language_download_choice(&route, language) else {
        return Ok(false);
    };
    if choice.engine != engine || choice.model != model {
        return Ok(false);
    }
    let from = source(&app, engine_in_use, model_in_use).await;
    let mut download = source(&app, &engine, &model).await;
    download.packs = route
        .packs_for(choice)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let armed = super::settings::when_local_selection_is(&app, &settings, || {
        let mut slot = pending();
        if slot.is_some() || !choice_is_current(revision) {
            return false;
        }
        *slot = Some(PendingLanguage {
            language: language.clone(),
            from_language: language.clone(),
            from,
            download: Some(download),
            guidance: (choice.reason == Reason::TooSlowHere).then_some(LanguageGuidance::Slow),
            downloading: true,
            progress: 0,
            id: CHOICE_REVISION.fetch_add(1, Ordering::SeqCst) + 1,
        });
        true
    })
    .await?;
    if armed {
        pending_changed(&app);
        let download = get_pending_language().and_then(|request| request.download);
        if let Some(download) = download {
            if all_downloaded(&app, &download).await
                && !super::model::is_model_operation_active(&app, &model)
            {
                model_downloaded(&app, &model).await;
                return Ok(false);
            }
        }
    }
    Ok(armed)
}

async fn all_downloaded(app: &AppHandle, download: &Source) -> bool {
    if !crate::recognition::is_downloaded(app, &download.model).await {
        return false;
    }
    for pack in &download.packs {
        if !crate::recognition::is_downloaded(app, pack).await {
            return false;
        }
    }
    true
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
pub async fn undo_engine_switch(app: AppHandle) -> Result<UndoOutcome, String> {
    let Some(switch) = last_switch().clone() else {
        return Ok(UndoOutcome::Changed);
    };
    if !is_selected(&app, &switch.to).await? {
        forget(&app);
        return Ok(UndoOutcome::Changed);
    }
    if !crate::recognition::is_downloaded(&app, &switch.from.model).await {
        forget(&app);
        return Ok(UndoOutcome::Removed);
    }
    let mut next = super::settings::get_settings(app.clone()).await?;
    next.current_model = switch.from.model.clone();
    next.current_model_engine = switch.from.engine.clone();
    next.speech_language = switch.from_language.clone();
    let change = GuardedModelChange {
        expected: (switch.to.engine.clone(), switch.to.model.clone()),
        language: Some(switch.language.clone()),
        remember: None,
        language_choice: None,
    };
    match super::settings::save_settings_guarded(app.clone(), next, change).await {
        Ok(true) => {}
        Ok(false) => {
            return Ok(UndoOutcome::Changed);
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
    if let Err(error) = super::settings::update_tray_menu(app.clone()).await {
        log::warn!("Tray menu not refreshed after undoing a model switch: {error}");
    }
    Ok(UndoOutcome::Restored {
        change: Box::new(switch),
    })
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UndoOutcome {
    Restored { change: Box<EngineSwitch> },
    Removed,
    Changed,
}

//! Choosing a dictation language the selected local model can't do switches to
//! the router's choice among downloaded models, says what and why, and can be
//! undone. Only this user action switches: nothing changes a selection on its
//! own, on upgrade or at startup.
use super::settings::{GuardedModelChange, Settings};
use crate::recognition::router::{
    language_download_choice, Choice, LanguageDownload, Reason, Route,
};
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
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
    pub after_download: bool,
}

static LAST_SWITCH: std::sync::Mutex<Option<EngineSwitch>> = std::sync::Mutex::new(None);

fn last_switch() -> std::sync::MutexGuard<'static, Option<EngineSwitch>> {
    LAST_SWITCH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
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

static PENDING: std::sync::Mutex<Option<PendingLanguage>> = std::sync::Mutex::new(None);
static CHOICE_REVISION: AtomicU64 = AtomicU64::new(0);

fn pending() -> std::sync::MutexGuard<'static, Option<PendingLanguage>> {
    PENDING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[tauri::command]
pub fn get_pending_language() -> Option<PendingLanguage> {
    pending().clone()
}

pub(crate) fn while_choice_is_current<T>(
    choice: Option<ChoiceGuard>,
    work: impl FnOnce() -> T,
) -> Option<T> {
    let Some(choice) = choice else {
        return Some(work());
    };
    let slot = pending();
    choice
        .holds(CHOICE_REVISION.load(Ordering::SeqCst), slot.as_ref())
        .then(work)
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

fn choice_is_current(revision: u64) -> bool {
    CHOICE_REVISION.load(Ordering::SeqCst) == revision
}

fn pending_changed(app: &AppHandle) {
    let _ = app.emit("pending-language-changed", ());
}

fn clear_pending(app: &AppHandle, matches: impl FnOnce(&PendingLanguage) -> bool) -> bool {
    let mut slot = pending();
    if take_pending(&mut slot, matches).is_some() {
        drop(slot);
        pending_changed(app);
        return true;
    }
    false
}

#[tauri::command]
pub fn dismiss_pending_language(app: AppHandle, id: u64) {
    clear_pending(&app, |request| {
        request.id == id && request.guidance == Some(LanguageGuidance::Cloud)
    });
}

fn take_pending(
    slot: &mut Option<PendingLanguage>,
    matches: impl FnOnce(&PendingLanguage) -> bool,
) -> Option<PendingLanguage> {
    if slot.as_ref().is_some_and(matches) {
        slot.take()
    } else {
        None
    }
}

pub(crate) fn clear_pending_language(app: &AppHandle) -> u64 {
    let mut slot = pending();
    let revision = CHOICE_REVISION.fetch_add(1, Ordering::SeqCst) + 1;
    let cleared = slot.take().is_some();
    drop(slot);
    if cleared {
        pending_changed(app);
    }
    revision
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
        label: match model {
            "parakeet-tdt-0.6b-v2" => "Parakeet V2".into(),
            _ => label(app, engine, model).await,
        },
    }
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
        Some(choice) => Some(source(&app, choice.engine, choice.model).await),
        None => None,
    })
}

/// Forgets the last switch: any later model or source change makes its notice and Undo stale.
pub(crate) fn forget(app: &AppHandle) {
    remember(app, None);
}

/// Called by the settings save once a model change is stored, under its lock.
/// A download awaited from the notice no longer takes over: the model changed.
pub(crate) fn remember(app: &AppHandle, switch: Option<EngineSwitch>) {
    *last_switch() = switch;
    clear_pending_language(app);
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

enum LanguageDecision {
    Save {
        settings: Box<Settings>,
        target: Option<Choice>,
    },
    Hold(LanguageDownload),
}

fn decide_language(
    settings: &Settings,
    language: &str,
    on_device: bool,
    honoured: bool,
    unsupported: bool,
    route: &Route,
) -> LanguageDecision {
    let current = (
        settings.current_model_engine.as_str(),
        settings.current_model.as_str(),
    );
    let save = |target| LanguageDecision::Save {
        settings: Box::new(next_settings(settings.clone(), language, target)),
        target,
    };
    if on_device && !honoured && matches!(current.0, "whisper" | "parakeet") {
        let unsupported = unsupported
            || (current.0 == "parakeet"
                && route
                    .others
                    .iter()
                    .any(|choice| choice.reason == Reason::TooSlowHere)
                && !crate::menu::languages::supported(current.1, current.0, None)
                    .iter()
                    .any(|(code, _)| code == language));
        return match switch_target(current, on_device, honoured, route) {
            Some(target) => save(Some(target)),
            None if unsupported => {
                LanguageDecision::Hold(match language_download_choice(route, language) {
                    LanguageDownload::Model(choice) if (choice.engine, choice.model) == current => {
                        LanguageDownload::None
                    }
                    offer => offer,
                })
            }
            None => save(None),
        };
    }
    save(None)
}

#[tauri::command]
pub async fn set_speech_language(
    app: AppHandle,
    language: String,
) -> Result<LanguageChoice, String> {
    let language = crate::whisper::languages::validate_language(Some(&language)).to_string();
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
                LanguageDownload::Model(choice) => (
                    Some(source(&app, choice.engine, choice.model).await),
                    (choice.reason == Reason::TooSlowHere).then_some(LanguageGuidance::Slow),
                ),
                LanguageDownload::Cloud => (None, Some(LanguageGuidance::Cloud)),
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

fn next_settings(mut settings: Settings, language: &str, target: Option<Choice>) -> Settings {
    settings.speech_language = language.into();
    if let Some(target) = target {
        settings.current_model = target.model.into();
        settings.current_model_engine = target.engine.into();
    }
    settings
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
        {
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
        }
        pending_changed(&app);
        if crate::recognition::is_downloaded(&app, &model).await
            && !super::model::is_model_operation_active(&app, &model)
        {
            model_downloaded(&app, &model).await;
            return Ok(false);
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
    let download = source(&app, &engine, &model).await;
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
        if crate::recognition::is_downloaded(&app, &model).await
            && !super::model::is_model_operation_active(&app, &model)
        {
            model_downloaded(&app, &model).await;
            return Ok(false);
        }
    }
    Ok(armed)
}

pub(crate) fn download_stopped(app: &AppHandle, model: &str) {
    clear_pending(app, |request| request.waits_for(model));
}

pub(crate) fn download_progress(app: &AppHandle, model: &str, percent: f64) {
    let percent = percent.clamp(0.0, 100.0).round() as u8;
    let updated = {
        let mut slot = pending();
        if let Some(request) = slot
            .as_mut()
            .filter(|request| request.waits_for(model) && request.progress != percent)
        {
            request.progress = percent;
            true
        } else {
            false
        }
    };
    if updated {
        pending_changed(app);
    }
}

/// Called once a model download is verified: switches to it when the user asked
/// for that and nothing changed since, with the same notice and Undo.
pub(crate) async fn model_downloaded(app: &AppHandle, model: &str) {
    let Some(request) = get_pending_language().filter(|request| request.waits_for(model)) else {
        return;
    };
    let result = switch_to_downloaded(app, &request).await;
    let current = clear_pending(app, |pending| pending.id == request.id);
    if let Err(reason) = result {
        if current {
            let _ = app.emit(
                "engine-switch-save-failed",
                serde_json::json!({
                    "model": model,
                    "reason": crate::utils::ring_log::redact_all_paths(&reason),
                }),
            );
        }
    }
}

impl PendingLanguage {
    fn waits_for(&self, model: &str) -> bool {
        self.downloading
            && self
                .download
                .as_ref()
                .is_some_and(|target| target.model == model)
    }

    fn matches_selection(&self, settings: &Settings, on_device: bool) -> bool {
        on_device
            && self.from_language == settings.speech_language
            && self.from.engine == settings.current_model_engine
            && self.from.model == settings.current_model
    }

    fn verified_change(
        &self,
        settings: Settings,
        on_device: bool,
        target: Choice,
    ) -> Option<(Settings, GuardedModelChange, EngineSwitch)> {
        let download = self.download.as_ref()?;
        if !self.waits_for(target.model)
            || download.engine != target.engine
            || !self.matches_selection(&settings, on_device)
        {
            return None;
        }
        let switch = EngineSwitch {
            language: self.language.clone(),
            from_language: self.from_language.clone(),
            from: self.from.clone(),
            to: download.clone(),
            reason: target.reason,
            after_download: true,
        };
        let guard = GuardedModelChange {
            expected: (
                settings.current_model_engine.clone(),
                settings.current_model.clone(),
            ),
            language: Some(settings.speech_language.clone()),
            remember: Some(switch.clone()),
            language_choice: Some(ChoiceGuard::Pending(self.id)),
        };
        let next = next_settings(settings, &switch.language, Some(target));
        Some((next, guard, switch))
    }
}

async fn switch_to_downloaded(app: &AppHandle, request: &PendingLanguage) -> Result<(), String> {
    let settings = super::settings::get_settings(app.clone()).await?;
    let selected = (
        settings.current_model_engine.clone(),
        settings.current_model.clone(),
    );
    let on_device = !super::speech_language::is_remote(app).await;
    if !request.matches_selection(&settings, on_device) {
        return Ok(());
    }
    let language = &request.language;
    let resolution =
        super::speech_language::resolve_for_active_source(app, &selected.0, &selected.1, language)
            .await;
    let spoken =
        super::settings::normalize_spoken_languages(settings.spoken_languages.clone(), language);
    let route = crate::recognition::route_now(app, language, &spoken).await;
    let Some(download) = request.download.as_ref() else {
        return Ok(());
    };
    if resolution.honoured() || !crate::recognition::is_downloaded(app, &download.model).await {
        return Ok(());
    }
    let Some(target) = route
        .best
        .into_iter()
        .chain(route.others)
        .find(|choice| choice.engine == download.engine && choice.model == download.model)
    else {
        return Ok(());
    };
    let Some((next, change, switch)) = request.verified_change(settings, on_device, target) else {
        return Ok(());
    };
    if save_guarded(app, next, change).await? {
        announce(app, &switch).await;
    }
    Ok(())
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
    Ok(UndoOutcome::Restored { change: switch })
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UndoOutcome {
    Restored { change: EngineSwitch },
    Removed,
    Changed,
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

    fn awaiting_turbo() -> PendingLanguage {
        PendingLanguage {
            language: "ja".into(),
            from_language: "en".into(),
            from: Source {
                engine: V3.0.into(),
                model: V3.1.into(),
                label: "Parakeet V3".into(),
            },
            download: Some(Source {
                engine: "whisper".into(),
                model: "large-v3-turbo".into(),
                label: "Large v3 Turbo".into(),
            }),
            guidance: None,
            downloading: true,
            progress: 0,
            id: 1,
        }
    }

    #[test]
    fn a_finished_download_takes_over_only_while_language_model_and_device_are_unchanged() {
        let awaited = awaiting_turbo();
        assert!(awaited.matches_selection(&selected_settings(), true));
        assert!(!awaited.matches_selection(
            &Settings {
                speech_language: "de".into(),
                ..selected_settings()
            },
            true
        ));
        assert!(!awaited.matches_selection(
            &Settings {
                current_model: V2.1.into(),
                ..selected_settings()
            },
            true
        ));
        assert!(!awaited.matches_selection(&selected_settings(), false));
    }

    #[test]
    fn an_awaited_download_acts_once_and_only_for_its_own_model() {
        let request = awaiting_turbo();
        assert!(!request.waits_for("large-v3"));
        assert!(request.waits_for("large-v3-turbo"));
        assert!(!PendingLanguage {
            downloading: false,
            ..request
        }
        .waits_for("large-v3-turbo"));
    }

    fn selected_settings() -> Settings {
        Settings {
            current_model_engine: V3.0.into(),
            current_model: V3.1.into(),
            speech_language: "en".into(),
            ..Settings::default()
        }
    }

    #[test]
    fn t10_holds_an_unsupported_language_without_a_settings_write() {
        let settings = selected_settings();
        let target = Choice {
            engine: "whisper",
            model: "large-v3-turbo",
            reason: Reason::OnlyOption,
            evidence: Evidence::OnlyOption,
        };
        let route = Route {
            best: Some(target),
            ready: None,
            others: vec![],
        };
        let decision = decide_language(&settings, "ja", true, false, true, &route);
        match decision {
            LanguageDecision::Hold(download) => {
                assert_eq!(download, LanguageDownload::Model(target))
            }
            LanguageDecision::Save { settings, .. } => panic!(
                "would save {} instead of holding the requested language",
                settings.speech_language
            ),
        }
        assert_eq!(settings.speech_language, "en");
        assert_eq!(settings.current_model, V3.1);
    }

    #[test]
    fn moi_1533_t10_t11_hold_unsupported_languages_even_when_v3_auto_detects() {
        use crate::recognition::router::{route, Facts, Gpu, Machine};

        let settings = selected_settings();
        let downloaded = std::collections::BTreeSet::new();
        for language in ["ar", "hi", "bn", "de"] {
            let route = route(&Facts {
                machine: Machine::WindowsX64 {
                    gpu: Gpu::None,
                    parakeet_cpu: true,
                },
                language,
                spoken: &[language],
                downloaded: &downloaded,
                cloud_keys: &[],
                cloud_models: &[],
                cloud_allowed: false,
            });
            let decision = decide_language(&settings, language, true, false, false, &route);
            match (language, decision) {
                (
                    "ar" | "hi",
                    LanguageDecision::Hold(LanguageDownload::Model(Choice {
                        model: "large-v3-turbo",
                        reason: Reason::TooSlowHere,
                        ..
                    })),
                )
                | ("bn", LanguageDecision::Hold(LanguageDownload::Cloud))
                | ("de", LanguageDecision::Save { target: None, .. }) => {}
                _ => panic!("unexpected V3 language choice for {language}"),
            }
        }
    }

    #[test]
    fn t11_verification_stages_language_and_model_together_only_for_the_original_selection() {
        let request = awaiting_turbo();
        let target = Choice {
            engine: "whisper",
            model: "large-v3-turbo",
            reason: Reason::OnlyOption,
            evidence: Evidence::OnlyOption,
        };
        let (next, guard, change) = request
            .verified_change(selected_settings(), true, target)
            .unwrap();
        let staged = guard.applied(next, selected_settings());
        assert_eq!(staged.speech_language, "ja");
        assert_eq!(staged.current_model, "large-v3-turbo");
        assert_eq!(staged.current_model_engine, "whisper");
        assert_eq!(change.from_language, "en");
        let mut slot = Some(request.clone());
        let guard = guard.language_choice.unwrap();
        assert!(guard.holds(1, slot.as_ref()));
        assert!(take_pending(&mut slot, |pending| pending.waits_for("large-v3-turbo")).is_some());
        assert!(slot.is_none());
        assert!(!guard.holds(1, slot.as_ref()));
        let newer = PendingLanguage {
            id: 2,
            ..request.clone()
        };
        assert!(!guard.holds(2, Some(&newer)));
        assert!(!ChoiceGuard::Immediate(1).holds(2, Some(&newer)));
        assert!(request
            .verified_change(
                Settings {
                    speech_language: "de".into(),
                    ..selected_settings()
                },
                true,
                target
            )
            .is_none());
        assert!(request
            .verified_change(
                Settings {
                    current_model: V2.1.into(),
                    ..selected_settings()
                },
                true,
                target
            )
            .is_none());
        assert!(request
            .verified_change(selected_settings(), false, target)
            .is_none());
        assert!(PendingLanguage {
            downloading: false,
            ..request
        }
        .verified_change(selected_settings(), true, target)
        .is_none());
    }

    #[test]
    fn a_cloud_or_remote_source_the_user_chose_is_never_switched() {
        assert!(switch_target(("soniox", "soniox"), true, false, &route(Some(V3))).is_none());
        assert!(switch_target(V2, false, false, &route(Some(V3))).is_none());
    }
}

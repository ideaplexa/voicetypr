//! The selection state behind the commands: the last switch, the language held
//! for a download, the choice revision, and the download hooks that act on them.
use super::{get_pending_language, ChoiceGuard, EngineSwitch, PendingLanguage, Source};
use crate::commands::settings::{GuardedModelChange, Settings};
use crate::recognition::router::{
    language_download_choice, Choice, Evidence, LanguageDownload, Reason, Route,
};
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{AppHandle, Emitter, Manager};

static LAST_SWITCH: std::sync::Mutex<Option<EngineSwitch>> = std::sync::Mutex::new(None);

pub(super) fn last_switch() -> std::sync::MutexGuard<'static, Option<EngineSwitch>> {
    LAST_SWITCH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

static PENDING: std::sync::Mutex<Option<PendingLanguage>> = std::sync::Mutex::new(None);
pub(super) static CHOICE_REVISION: AtomicU64 = AtomicU64::new(0);

pub(super) fn pending() -> std::sync::MutexGuard<'static, Option<PendingLanguage>> {
    PENDING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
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

pub(super) fn choice_is_current(revision: u64) -> bool {
    CHOICE_REVISION.load(Ordering::SeqCst) == revision
}

pub(super) fn pending_changed(app: &AppHandle) {
    let _ = app.emit("pending-language-changed", ());
}

pub(super) fn clear_pending(
    app: &AppHandle,
    matches: impl FnOnce(&PendingLanguage) -> bool,
) -> bool {
    let mut slot = pending();
    if take_pending(&mut slot, matches).is_some() {
        drop(slot);
        pending_changed(app);
        return true;
    }
    false
}

pub(super) fn take_pending(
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
pub(super) fn switch_target(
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
        "tinyasr" => Some(if model == "tinyasr" {
            "TinyASR".to_string()
        } else {
            format!("TinyASR ({model})")
        }),
        _ => None,
    };
    found.unwrap_or_else(|| model.to_string())
}

pub(super) async fn source(app: &AppHandle, engine: &str, model: &str) -> Source {
    Source {
        engine: engine.to_string(),
        model: model.to_string(),
        label: match model {
            "parakeet-tdt-0.6b-v2" => "Parakeet V2".into(),
            _ => label(app, engine, model).await,
        },
    }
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
pub(super) async fn save_guarded(
    app: &AppHandle,
    next: crate::commands::settings::Settings,
    change: crate::commands::settings::GuardedModelChange,
) -> Result<bool, String> {
    let to = change.remember.as_ref().map(|switch| switch.to.clone());
    match crate::commands::settings::save_settings_guarded(app.clone(), next, change).await {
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

pub(super) async fn announce(app: &AppHandle, switch: &EngineSwitch) {
    let _ = app.emit("engine-switched", switch);
    if let Err(error) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!("Tray menu not refreshed after a model switch: {error}");
    }
}

pub(super) enum LanguageDecision {
    Save {
        settings: Box<Settings>,
        target: Option<Choice>,
    },
    Hold(LanguageDownload),
}

pub(super) fn decide_language(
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

fn next_settings(mut settings: Settings, language: &str, target: Option<Choice>) -> Settings {
    settings.speech_language = language.into();
    if let Some(target) = target {
        settings.current_model = if target.engine == "tinyasr" {
            "tinyasr".into()
        } else {
            target.model.into()
        };
        settings.current_model_engine = target.engine.into();
    }
    settings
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
    pub(super) fn waits_for(&self, model: &str) -> bool {
        self.downloading
            && self
                .download
                .as_ref()
                .is_some_and(|target| target.model == model)
    }

    pub(super) fn matches_selection(&self, settings: &Settings, on_device: bool) -> bool {
        on_device
            && self.from_language == settings.speech_language
            && self.from.engine == settings.current_model_engine
            && self.from.model == settings.current_model
    }

    pub(super) fn verified_change(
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
        let to = if target.engine == "tinyasr" {
            Source {
                engine: download.engine.clone(),
                model: "tinyasr".into(),
                label: download.label.clone(),
            }
        } else {
            download.clone()
        };
        let switch = EngineSwitch {
            language: self.language.clone(),
            from_language: self.from_language.clone(),
            from: self.from.clone(),
            to,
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

pub(super) fn resolve_downloaded_choice(
    route: &Route,
    language: &str,
    engine: &str,
    model: &str,
) -> Option<Choice> {
    if let Some(choice) = route
        .best
        .into_iter()
        .chain(route.others.iter().copied())
        .find(|choice| choice.engine == engine && choice.model == model)
    {
        return Some(choice);
    }
    if engine == "tinyasr" {
        if let LanguageDownload::Model(choice) = language_download_choice(route, language) {
            if choice.engine == "tinyasr" && choice.model == model {
                return Some(choice);
            }
        }
        if let Ok(pack) = crate::tinyasr::catalog::pack(model) {
            if language == "auto" || pack.languages.iter().any(|l| l == language) {
                return Some(Choice {
                    engine: "tinyasr",
                    model: pack.id.as_str(),
                    reason: Reason::OnlyOption,
                    evidence: Evidence::OnlyOption,
                });
            }
        }
    }
    None
}

async fn switch_to_downloaded(app: &AppHandle, request: &PendingLanguage) -> Result<(), String> {
    let settings = crate::commands::settings::get_settings(app.clone()).await?;
    let selected = (
        settings.current_model_engine.clone(),
        settings.current_model.clone(),
    );
    let on_device = !crate::commands::speech_language::is_remote(app).await;
    if !request.matches_selection(&settings, on_device) {
        return Ok(());
    }
    let language = &request.language;
    let resolution = crate::commands::speech_language::resolve_for_active_source(
        app,
        &selected.0,
        &selected.1,
        language,
    )
    .await;
    let spoken = crate::commands::settings::normalize_spoken_languages(
        settings.spoken_languages.clone(),
        language,
    );
    let route = crate::recognition::route_now(app, language, &spoken).await;
    let Some(download) = request.download.as_ref() else {
        return Ok(());
    };
    if resolution.honoured() || !crate::recognition::is_downloaded(app, &download.model).await {
        return Ok(());
    }
    let Some(target) =
        resolve_downloaded_choice(&route, language, &download.engine, &download.model)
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

pub(super) async fn is_selected(app: &AppHandle, source: &Source) -> Result<bool, String> {
    let now = crate::commands::settings::get_settings(app.clone()).await?;
    Ok(now.current_model_engine == source.engine && now.current_model == source.model)
}

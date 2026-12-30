use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;

use super::super::normalize_language_scope;
use super::types::{
    AppFormattingRule, CustomWord, Snippet, TermScope, TextReplacementRule, WritingSettings,
};

pub(super) const WRITING_SETTINGS_KEY: &str = "writing_settings";

impl WritingSettings {
    /// Trim, normalize and drop invalid entries without changing runtime-only state.
    pub fn sanitize(self) -> Self {
        sanitize_writing_settings(self)
    }
}

pub fn sanitize_writing_settings(settings: WritingSettings) -> WritingSettings {
    let sanitize_scope_name = |raw: &str| {
        let name = raw.trim();
        (!name.is_empty() && !name.chars().any(char::is_control)).then(|| name.to_owned())
    };
    WritingSettings {
        vocabulary: settings.vocabulary,
        replacements: settings
            .replacements
            .into_iter()
            .filter_map(|rule| {
                let from = rule.from.trim();
                let to_trimmed = rule.to.trim();
                // Trim surrounding whitespace from the replacement target, but when
                // it is intentionally whitespace-only (e.g. de-hyphenation "-" ->
                // " ") preserve it verbatim instead of dropping the rule.
                let to = if to_trimmed.is_empty() {
                    rule.to.as_str()
                } else {
                    to_trimmed
                };
                if from.is_empty() || to.is_empty() {
                    return None;
                }
                Some(TextReplacementRule {
                    from: from.to_string(),
                    to: to.to_string(),
                    language: normalize_language_scope(rule.language.as_deref()),
                    enabled: rule.enabled,
                })
            })
            .collect(),
        custom_words: settings
            .custom_words
            .into_iter()
            .filter_map(|word| {
                let phrase = word.phrase.trim();
                if phrase.is_empty() {
                    return None;
                }
                let spoken_form = word.spoken_form.and_then(|value| {
                    let trimmed = value.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                });
                let scope = match word.scope {
                    TermScope::Global => TermScope::Global,
                    TermScope::App { app_name } => TermScope::App {
                        app_name: sanitize_scope_name(&app_name)?,
                    },
                    TermScope::Project { project_name } => TermScope::Project {
                        project_name: sanitize_scope_name(&project_name)?,
                    },
                };
                Some(CustomWord {
                    scope,
                    source: word.source,
                    phrase: phrase.to_string(),
                    spoken_form,
                    language: normalize_language_scope(word.language.as_deref()),
                    enabled: word.enabled,
                })
            })
            .collect(),
        enabled_dictionary_packs: transcript_text::packs::sanitize_dictionary_pack_ids(
            &settings.enabled_dictionary_packs,
        ),
        snippets: settings
            .snippets
            .into_iter()
            .filter_map(|snippet| {
                let trigger = snippet.trigger.trim();
                let body = snippet.body.trim_end();
                if trigger.is_empty() || body.is_empty() {
                    return None;
                }
                Some(Snippet {
                    trigger: trigger.to_string(),
                    body: body.to_string(),
                    language: normalize_language_scope(snippet.language.as_deref()),
                    enabled: snippet.enabled,
                    preserve_literal: snippet.preserve_literal,
                })
            })
            .collect(),
        app_formatting_rules: settings
            .app_formatting_rules
            .into_iter()
            .filter_map(|rule| {
                let app_name = rule.app_name.trim();
                if app_name.is_empty() {
                    return None;
                }
                let domain = super::super::browser_site::normalize_domain_target(app_name);
                if domain.is_none() && super::super::app_rules::looks_like_url(app_name) {
                    return None;
                }
                let clean_name = domain.clone().unwrap_or_else(|| app_name.to_string());
                Some(AppFormattingRule {
                    app_name: clean_name,
                    preset: rule.preset,
                    style_mode: rule.style_mode,
                    enabled: rule.enabled,
                    press_enter: rule.press_enter,
                    delivery_mode: if domain.is_some() {
                        super::types::AppDeliveryMode::Text
                    } else {
                        rule.delivery_mode
                    },
                })
            })
            .collect(),
        indic_output: settings.indic_output,
        spoken_punctuation: settings.spoken_punctuation,
        editing_commands: settings.editing_commands,
        agent_note: settings.agent_note.sanitized(),
    }
}

fn validate_entry_languages<T>(
    entries: &[T],
    previous: &[T],
    identity: fn(&T) -> (&str, Option<&str>),
) -> Result<(), String> {
    // Consume each stored identity/scope once: copying a legacy invalid row is
    // still a new invalid entry. Other fields may change without altering scope.
    let mut legacy = previous.iter().map(identity).collect::<Vec<_>>();
    for entry in entries {
        let (key, scope) = identity(entry);
        let Some(scope) = scope.filter(|scope| !scope.trim().is_empty()) else {
            continue;
        };
        if super::super::pipeline::supported_language_base(scope).is_some() {
            continue;
        }
        let Some(index) = legacy.iter().position(|(old_key, old_scope)| {
            old_key.trim() == key.trim() && *old_scope == Some(scope)
        }) else {
            return Err("Unsupported dictionary language code. Use a supported code such as en, de or de-AT, or leave it empty for all languages.".to_string());
        };
        legacy.remove(index);
    }
    Ok(())
}

pub(super) fn validate_dictionary_languages(
    settings: &WritingSettings,
    previous: &WritingSettings,
) -> Result<(), String> {
    validate_entry_languages(&settings.replacements, &previous.replacements, |entry| {
        (&entry.from, entry.language.as_deref())
    })?;
    validate_entry_languages(&settings.custom_words, &previous.custom_words, |entry| {
        (&entry.phrase, entry.language.as_deref())
    })?;
    validate_entry_languages(&settings.snippets, &previous.snippets, |entry| {
        (&entry.trigger, entry.language.as_deref())
    })
}

fn read_writing_settings_from_store<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<WritingSettings, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    if let Some(value) = store.get(WRITING_SETTINGS_KEY) {
        let settings: WritingSettings = serde_json::from_value(value.clone())
            .map_err(|e| format!("Failed to parse writing settings: {}", e))?;
        if validate_dictionary_languages(&settings, &WritingSettings::default()).is_err() {
            log::warn!("Stored dictionary contains an unsupported language scope; preserving it");
        }
        Ok(sanitize_writing_settings(settings))
    } else {
        Ok(WritingSettings::default())
    }
}

/// Load `WritingSettings` as a shared `Arc`, serving from `AppState`'s cache
/// when managed and populated to avoid repeated JSON deserialization and
/// sanitization on hot dictation paths.
pub fn load_writing_settings_arc<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<Arc<WritingSettings>, String> {
    let Some(app_state) = app.try_state::<crate::AppState>() else {
        return read_writing_settings_from_store(app).map(Arc::new);
    };

    let revision = app_state.writing_settings_revision.load(Ordering::Acquire);
    {
        let cache = app_state
            .writing_settings_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = cache.as_ref() {
            return Ok(Arc::clone(cached));
        }
    }

    let loaded = Arc::new(read_writing_settings_from_store(app)?);
    {
        let mut cache = app_state
            .writing_settings_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if revision == app_state.writing_settings_revision.load(Ordering::Acquire) {
            *cache = Some(Arc::clone(&loaded));
        }
    }
    Ok(loaded)
}

pub fn load_writing_settings<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<WritingSettings, String> {
    load_writing_settings_arc(app).map(|settings| (*settings).clone())
}

pub fn save_writing_settings<R: tauri::Runtime>(
    app: &AppHandle<R>,
    settings: &WritingSettings,
) -> Result<(), String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let previous = store
        .get(WRITING_SETTINGS_KEY)
        .map(serde_json::from_value::<WritingSettings>)
        .transpose()
        .map_err(|e| format!("Failed to parse stored writing settings: {}", e))?
        .unwrap_or_default();
    validate_dictionary_languages(settings, &previous)?;
    let sanitized = sanitize_writing_settings(settings.clone());
    store.set(
        WRITING_SETTINGS_KEY,
        serde_json::to_value(&sanitized)
            .map_err(|e| format!("Failed to serialize writing settings: {}", e))?,
    );
    store
        .save()
        .map_err(|e| format!("Failed to save writing settings: {}", e))?;
    if let Some(app_state) = app.try_state::<crate::AppState>() {
        let mut cache = app_state
            .writing_settings_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        app_state
            .writing_settings_revision
            .fetch_add(1, Ordering::Release);
        *cache = Some(Arc::new(sanitized));
    }
    Ok(())
}

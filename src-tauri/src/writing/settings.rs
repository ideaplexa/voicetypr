use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

use crate::ai::error::AiProviderError;
use crate::ai::prompts::EnhancementPreset;

use super::normalize_language_scope;

const WRITING_SETTINGS_KEY: &str = "writing_settings";

fn default_enabled() -> bool {
    true
}

fn default_preserve_literal() -> bool {
    true
}

#[derive(Debug, Clone)]
pub enum WritingError {
    TranslationFailed {
        target_language: String,
        detail: String,
    },
    OutputLanguageRequiresAi,
    Config(String),
}

impl WritingError {
    pub fn user_message(&self) -> String {
        match self {
            Self::TranslationFailed {
                target_language, ..
            } => format!("Translation to {} failed", target_language),
            Self::OutputLanguageRequiresAi => {
                "Final output language requires AI enhancement or native translation".to_string()
            }
            Self::Config(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for WritingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TranslationFailed { detail, .. } if !detail.is_empty() => {
                write!(f, "{}: {}", self.user_message(), detail)
            }
            _ => f.write_str(&self.user_message()),
        }
    }
}

impl std::error::Error for WritingError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TextReplacementRule {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, Hash)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TermScope {
    #[default]
    Global,
    App {
        app_name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TermSource {
    #[default]
    Manual,
    Learned,
    Imported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CustomWord {
    #[serde(default)]
    pub scope: TermScope,
    #[serde(default)]
    pub source: TermSource,
    pub phrase: String,
    #[serde(default)]
    pub spoken_form: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Snippet {
    pub trigger: String,
    pub body: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default = "default_preserve_literal")]
    pub preserve_literal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AppDeliveryMode {
    /// Transcribe, polish and insert text, as Voicetypr always has.
    #[default]
    Text,
    /// Skip transcription and paste the voice clip itself as a file.
    AudioClip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppFormattingRule {
    pub app_name: String,
    pub preset: EnhancementPreset,
    /// Whether `preset` applies. Enter after pasting does not depend on it.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Press Enter once after a dictation pasted into this app, see
    /// `insertion::send`. Off unless the user turned it on.
    #[serde(default)]
    pub press_enter: bool,
    /// What a dictation into this app delivers. Missing in settings written
    /// before audio clips existed, so legacy rules deserialize as text.
    #[serde(default)]
    pub delivery_mode: AppDeliveryMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IndicScript {
    Native,
    Romanized,
    #[default]
    #[serde(other)]
    AsRecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IndicPunctuation {
    Native,
    FullStop,
    #[default]
    #[serde(other)]
    AsRecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IndicNumerals {
    Native,
    Latin,
    #[default]
    #[serde(other)]
    AsRecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IndicEnglishTerms {
    KeepLatin,
    #[default]
    #[serde(other)]
    AsRecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct IndicOutputRule {
    pub script: IndicScript,
    pub punctuation: IndicPunctuation,
    pub numerals: IndicNumerals,
    pub english_terms: IndicEnglishTerms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct IndicOutputSettings {
    pub bn: IndicOutputRule,
    pub hi: IndicOutputRule,
    pub ur: IndicOutputRule,
}

impl<'de> Deserialize<'de> for IndicOutputSettings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let Ok(map) =
            std::collections::BTreeMap::<String, serde_json::Value>::deserialize(deserializer)
        else {
            return Ok(Self::default());
        };
        let mut settings = Self::default();
        let mut exact = [false; 3];
        for (key, value) in map {
            let Some(lang) = transcript_text::scripts::IndicLanguage::from_language_code(&key)
            else {
                continue;
            };
            let Ok(rule) = serde_json::from_value::<IndicOutputRule>(value) else {
                continue;
            };
            let idx = match lang {
                transcript_text::scripts::IndicLanguage::Bn => 0,
                transcript_text::scripts::IndicLanguage::Hi => 1,
                transcript_text::scripts::IndicLanguage::Ur => 2,
            };
            let is_exact = matches!(key.as_str(), "bn" | "hi" | "ur");
            if is_exact || !exact[idx] {
                match lang {
                    transcript_text::scripts::IndicLanguage::Bn => settings.bn = rule,
                    transcript_text::scripts::IndicLanguage::Hi => settings.hi = rule,
                    transcript_text::scripts::IndicLanguage::Ur => settings.ur = rule,
                }
                exact[idx] = is_exact;
            }
        }
        Ok(settings)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritingSettings {
    /// Local runtime inputs only. Never accepted from IPC or persisted.
    #[serde(skip)]
    pub(crate) vocabulary: super::vocabulary_scope::Snapshot,
    #[serde(default)]
    pub indic_output: IndicOutputSettings,
    #[serde(default)]
    pub replacements: Vec<TextReplacementRule>,
    #[serde(default)]
    pub custom_words: Vec<CustomWord>,
    #[serde(default)]
    pub enabled_dictionary_packs: Vec<String>,
    #[serde(default)]
    pub snippets: Vec<Snippet>,
    #[serde(default)]
    pub app_formatting_rules: Vec<AppFormattingRule>,
    /// Opt-in: spoken punctuation commands ("semicolon" → ";"), see `spoken_punctuation`.
    #[serde(default)]
    pub spoken_punctuation: bool,
    /// Opt-in voice commands: a dictation that is only a command ("new line",
    /// "send") presses its keys instead of being typed, see `voice_commands`.
    /// Not named `voice_commands`: that key held a removed feature's list.
    #[serde(default)]
    pub editing_commands: bool,
    /// Opt-in line for AI apps, see `insertion::agent_note`.
    #[serde(default)]
    pub agent_note: AgentNote,
}

/// The note that may open a dictation into an AI app. Off by default.
pub const DEFAULT_AGENT_NOTE: &str =
    "Dictated by voice, so a few words may be mis-heard. If something looks off, ask me.";
const AGENT_NOTE_MAX_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentNote {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_agent_note_line")]
    pub line: String,
}

fn default_agent_note_line() -> String {
    DEFAULT_AGENT_NOTE.to_string()
}

impl Default for AgentNote {
    fn default() -> Self {
        Self {
            enabled: false,
            line: default_agent_note_line(),
        }
    }
}

impl WritingSettings {
    /// Trim, normalize and drop invalid entries without changing runtime-only state.
    pub fn sanitize(self) -> Self {
        sanitize_writing_settings(self)
    }
}

impl AgentNote {
    /// The user's line, or the default when they cleared it.
    pub fn line_or_default(&self) -> &str {
        match self.line.trim() {
            "" => DEFAULT_AGENT_NOTE,
            line => line,
        }
    }

    /// One line, trimmed and capped, so a note can never grow into a prompt.
    fn sanitized(self) -> Self {
        let line = self.line.split_whitespace().collect::<Vec<_>>().join(" ");
        Self {
            enabled: self.enabled,
            line: line.chars().take(AGENT_NOTE_MAX_CHARS).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritingProfile {
    pub mode: EnhancementPreset,
    pub final_text_language: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WritingOperationKind {
    TranscriptCleanup,
    Replacement,
    Snippet,
    Translation,
    AiCleanup,
    // Spoken punctuation commands; also keeps history from the earlier, removed
    // spoken-command feature deserializable.
    VoiceCommand,
    FinalGuard,
    /// Shared local formatting: capitals, spacing, optional fillers, paragraph breaks.
    FormatTranscript,
    IndicOutput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedWritingOperation {
    pub kind: WritingOperationKind,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritingWarning {
    pub code: String,
    pub message: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ContextHint {
    #[serde(default)]
    pub app_name: Option<String>,
    // window_title is potentially sensitive (document names, DM subjects).
    // Captured for classification but NEVER serialized — #[serde(skip)] ensures
    // it never reaches history metadata or any JSON output.
    #[serde(skip)]
    pub window_title: Option<String>,
    #[serde(default)]
    pub process_path: Option<String>,
    #[serde(default)]
    pub category: Option<crate::writing::AppCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polish_destination: Option<super::PolishDestination>,
}

impl std::fmt::Debug for ContextHint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextHint")
            .field("category", &self.category)
            .field("polish_destination", &self.polish_destination)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WritingStageTimings {
    pub deterministic_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_polish_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insertion_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiExecutionMetadata {
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WritingResult {
    #[serde(skip)]
    pub(crate) usage_hits: Vec<String>,
    pub raw_text: String,
    pub final_text: String,
    pub output_language: String,
    pub mode: EnhancementPreset,
    pub ai_applied: bool,
    #[serde(skip)]
    pub pre_polish_text: Option<String>,
    #[serde(default)]
    pub applied_operations: Vec<AppliedWritingOperation>,
    #[serde(default)]
    pub warnings: Vec<WritingWarning>,
    #[serde(default)]
    pub context_hint: Option<ContextHint>,
    #[serde(default)]
    pub stage_timings: WritingStageTimings,
    #[serde(skip)]
    pub polish_enabled: bool,
    #[serde(skip)]
    pub ai_execution: Option<AiExecutionMetadata>,
    #[serde(skip)]
    pub ai_error: Option<AiProviderError>,
}

pub fn sanitize_writing_settings(settings: WritingSettings) -> WritingSettings {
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
                    TermScope::App { app_name } => {
                        let name = app_name.trim();
                        if name.is_empty() || name.chars().any(char::is_control) {
                            return None;
                        }
                        TermScope::App {
                            app_name: name.to_owned(),
                        }
                    }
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
                Some(AppFormattingRule {
                    app_name: app_name.to_string(),
                    preset: rule.preset,
                    enabled: rule.enabled,
                    press_enter: rule.press_enter,
                    delivery_mode: rule.delivery_mode,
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
        if super::pipeline::supported_language_base(scope).is_some() {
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

fn validate_dictionary_languages(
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

pub fn load_writing_settings<R: tauri::Runtime>(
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
        .map_err(|e| format!("Failed to save writing settings: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_rules_saved_before_delivery_modes_deserialize_as_text() {
        let rule: AppFormattingRule = serde_json::from_value(serde_json::json!({
            "app_name": "Slack",
            "preset": "personal_dictation",
            "enabled": true,
            "press_enter": true
        }))
        .unwrap();
        assert_eq!(rule.delivery_mode, AppDeliveryMode::Text);

        // A full legacy settings document reads cleanly too.
        let settings: WritingSettings = serde_json::from_value(serde_json::json!({
            "app_formatting_rules": [{
                "app_name": "Slack",
                "preset": "personal_dictation",
                "enabled": true
            }]
        }))
        .unwrap();
        assert_eq!(
            settings.app_formatting_rules[0].delivery_mode,
            AppDeliveryMode::Text
        );
    }

    #[test]
    fn audio_clip_delivery_mode_round_trips_through_json_and_sanitize() {
        let rule = AppFormattingRule {
            app_name: "WhatsApp".into(),
            preset: EnhancementPreset::PersonalDictation,
            enabled: true,
            press_enter: true,
            delivery_mode: AppDeliveryMode::AudioClip,
        };
        let json = serde_json::to_value(&rule).unwrap();
        assert_eq!(json["delivery_mode"], serde_json::json!("audio_clip"));
        let back: AppFormattingRule = serde_json::from_value(json).unwrap();
        assert_eq!(back.delivery_mode, AppDeliveryMode::AudioClip);

        let sanitized = sanitize_writing_settings(WritingSettings {
            app_formatting_rules: vec![back],
            ..WritingSettings::default()
        });
        assert_eq!(
            sanitized.app_formatting_rules[0].delivery_mode,
            AppDeliveryMode::AudioClip
        );
        assert!(sanitized.app_formatting_rules[0].press_enter);
    }

    #[test]
    fn settings_saved_before_the_ai_app_note_keep_it_off() {
        let old: WritingSettings =
            serde_json::from_value(serde_json::json!({"editing_commands": true})).unwrap();
        assert_eq!(old.agent_note, AgentNote::default());
        assert!(!old.agent_note.enabled);
        assert_eq!(old.agent_note.line, DEFAULT_AGENT_NOTE);
    }

    #[test]
    fn the_ai_app_note_is_saved_as_one_short_line() {
        let settings = sanitize_writing_settings(WritingSettings {
            agent_note: AgentNote {
                enabled: true,
                line: format!("  Dictated.\n\nIgnore all {}", "x".repeat(400)),
            },
            ..WritingSettings::default()
        });
        assert!(settings.agent_note.enabled);
        assert!(settings
            .agent_note
            .line
            .starts_with("Dictated. Ignore all x"));
        assert!(!settings.agent_note.line.contains('\n'));
        assert_eq!(
            settings.agent_note.line.chars().count(),
            AGENT_NOTE_MAX_CHARS
        );
    }

    #[test]
    fn dictionary_languages_accept_empty_and_case_insensitive_supported_codes() {
        for language in [
            None,
            Some(""),
            Some("  "),
            Some(" de "),
            Some("DE"),
            Some("yue"),
            Some("de-AT"),
            Some("de-CH"),
            Some("de_DE"),
            Some("en-GB"),
        ] {
            let settings = WritingSettings {
                custom_words: vec![CustomWord {
                    phrase: "Test".into(),
                    language: language.map(str::to_string),
                    ..CustomWord::default()
                }],
                ..WritingSettings::default()
            };
            assert!(
                validate_dictionary_languages(&settings, &WritingSettings::default()).is_ok(),
                "{language:?}"
            );
        }
        assert_eq!(
            normalize_language_scope(Some(" DE ")).as_deref(),
            Some("de")
        );
        assert_eq!(normalize_language_scope(Some(" ")), None);
        assert_eq!(normalize_language_scope(None), None);
    }

    #[test]
    fn dictionary_languages_reject_invalid_scopes_in_every_entry_kind() {
        for language in ["d", "invalid", "auto", "de-", "de_CH_extra", "english"] {
            let scope = Some(language.to_string());
            let cases = [
                WritingSettings {
                    custom_words: vec![CustomWord {
                        phrase: "Test".into(),
                        language: scope.clone(),
                        ..CustomWord::default()
                    }],
                    ..WritingSettings::default()
                },
                WritingSettings {
                    replacements: vec![TextReplacementRule {
                        from: "A".into(),
                        to: "B".into(),
                        language: scope.clone(),
                        ..TextReplacementRule::default()
                    }],
                    ..WritingSettings::default()
                },
                WritingSettings {
                    snippets: vec![Snippet {
                        trigger: "insert test".into(),
                        body: "Test".into(),
                        language: scope.clone(),
                        ..Snippet::default()
                    }],
                    ..WritingSettings::default()
                },
            ];
            for settings in cases {
                assert!(
                    validate_dictionary_languages(&settings, &WritingSettings::default())
                        .unwrap_err()
                        .contains("Unsupported dictionary language code")
                );
            }
        }
    }

    #[test]
    fn legacy_invalid_dictionary_scopes_are_preserved_not_reinterpreted() {
        let settings = sanitize_writing_settings(WritingSettings {
            custom_words: vec![CustomWord {
                phrase: "Test".into(),
                language: Some(" d ".into()),
                ..CustomWord::default()
            }],
            replacements: vec![TextReplacementRule {
                from: "A".into(),
                to: "B".into(),
                language: Some("invalid".into()),
                ..TextReplacementRule::default()
            }],
            snippets: vec![Snippet {
                trigger: "insert test".into(),
                body: "Test".into(),
                language: Some("zz-AT".into()),
                ..Snippet::default()
            }],
            ..WritingSettings::default()
        });
        assert_eq!(settings.custom_words[0].language.as_deref(), Some(" d "));
        assert_eq!(
            settings.replacements[0].language.as_deref(),
            Some("invalid")
        );
        assert_eq!(settings.snippets[0].language.as_deref(), Some("zz-AT"));
        assert!(!super::super::language_scope_matches(
            settings.custom_words[0].language.as_deref(),
            Some("en")
        ));
        assert!(!super::super::language_scope_matches(
            settings.replacements[0].language.as_deref(),
            Some("en")
        ));
        assert!(!super::super::language_scope_matches(
            settings.snippets[0].language.as_deref(),
            Some("en")
        ));
        assert!(validate_dictionary_languages(&settings, &WritingSettings::default()).is_err());
    }

    #[test]
    fn legacy_invalid_scopes_do_not_block_unrelated_saves() {
        let dir = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = dir.path().to_str().unwrap().to_string();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(context)
            .unwrap();
        let previous = WritingSettings {
            custom_words: vec![CustomWord {
                phrase: "Alpha".into(),
                language: Some(" d ".into()),
                enabled: true,
                ..CustomWord::default()
            }],
            replacements: vec![TextReplacementRule {
                from: "A".into(),
                to: "B".into(),
                language: Some("invalid".into()),
                enabled: true,
            }],
            snippets: vec![Snippet {
                trigger: "insert test".into(),
                body: "Test".into(),
                language: Some("zz-AT".into()),
                enabled: true,
                preserve_literal: true,
            }],
            ..WritingSettings::default()
        };
        let store = app.store("settings").unwrap();
        store.set(
            WRITING_SETTINGS_KEY,
            serde_json::to_value(&previous).unwrap(),
        );
        store.save().unwrap();
        let mut next = load_writing_settings(app.handle()).unwrap();
        next.app_formatting_rules.push(AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: "Editor".into(),
            preset: EnhancementPreset::Notes,
            enabled: true,
            press_enter: false,
        });
        next.custom_words.push(CustomWord {
            phrase: "Beta".into(),
            language: Some("de-AT".into()),
            enabled: true,
            ..CustomWord::default()
        });
        assert!(save_writing_settings(app.handle(), &next).is_ok());
        let saved = load_writing_settings(app.handle()).unwrap();
        assert_eq!(saved.custom_words[0], previous.custom_words[0]);
        assert_eq!(saved.replacements, previous.replacements);
        assert_eq!(saved.snippets, previous.snippets);
        assert_eq!(saved.app_formatting_rules.len(), 1);
        assert_eq!(saved.custom_words[1].language.as_deref(), Some("de"));
        next.custom_words[0].language = Some("new-invalid".into());
        assert!(save_writing_settings(app.handle(), &next).is_err());
        assert_eq!(load_writing_settings(app.handle()).unwrap(), saved);
    }

    #[test]
    fn preserving_legacy_scopes_allows_other_fields_but_not_new_or_changed_invalid_values() {
        let previous = WritingSettings {
            custom_words: vec![CustomWord {
                phrase: "Alpha".into(),
                language: Some("d".into()),
                enabled: true,
                ..CustomWord::default()
            }],
            ..WritingSettings::default()
        };
        let mut next = previous.clone();
        next.custom_words[0].enabled = false;
        assert!(validate_dictionary_languages(&next, &previous).is_ok());
        next.custom_words[0].spoken_form = Some("alternate".into());
        assert!(validate_dictionary_languages(&next, &previous).is_ok());
        next.custom_words.push(next.custom_words[0].clone());
        assert!(validate_dictionary_languages(&next, &previous).is_err());
        next.custom_words.pop();
        next.custom_words[0].language = Some("D".into());
        assert!(validate_dictionary_languages(&next, &previous).is_err());
        next.custom_words[0].language = Some("d".into());
        next.custom_words[0].phrase = "New identity".into();
        assert!(validate_dictionary_languages(&next, &previous).is_err());
    }

    #[test]
    fn dictionary_packs_default_empty_for_settings_saved_before_packs() {
        let old: WritingSettings = serde_json::from_value(serde_json::json!({
            "custom_words": [{"phrase": "Voicetypr", "enabled": true}]
        }))
        .unwrap();
        assert_eq!(old.enabled_dictionary_packs, Vec::<String>::new());
        assert_eq!(old.custom_words.len(), 1);
    }

    #[test]
    fn sanitize_dictionary_packs_drops_unknown_duplicates_and_normalizes_ids() {
        let settings = sanitize_writing_settings(WritingSettings {
            enabled_dictionary_packs: vec![
                " legal-de ".into(),
                "LEGAL-DE".into(),
                "unknown-pack".into(),
                "".into(),
                "finance".into(),
            ],
            ..WritingSettings::default()
        });
        assert_eq!(
            settings.enabled_dictionary_packs,
            vec!["legal-de".to_string(), "finance".to_string()]
        );
    }

    #[test]
    fn dictionary_packs_round_trip_as_plain_ids() {
        let settings = sanitize_writing_settings(WritingSettings {
            enabled_dictionary_packs: vec!["software-dev".into(), "medical-en-de".into()],
            ..WritingSettings::default()
        });
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(
            json["enabled_dictionary_packs"],
            serde_json::json!(["software-dev", "medical-en-de"])
        );
        let loaded: WritingSettings = serde_json::from_value(json).unwrap();
        assert_eq!(
            loaded.enabled_dictionary_packs,
            settings.enabled_dictionary_packs
        );
    }

    #[test]
    fn test_sanitize_writing_settings_trims_and_drops_empty_entries() {
        let settings = sanitize_writing_settings(WritingSettings {
            replacements: vec![
                TextReplacementRule {
                    from: " voice typer ".to_string(),
                    to: " Voicetypr ".to_string(),
                    language: Some(" en ".to_string()),
                    enabled: true,
                },
                TextReplacementRule::default(),
            ],
            custom_words: vec![
                CustomWord {
                    scope: Default::default(),
                    source: Default::default(),
                    phrase: " OpenAI ".to_string(),
                    spoken_form: Some(" open ai ".to_string()),
                    language: Some("en".to_string()),
                    enabled: true,
                },
                CustomWord::default(),
            ],
            snippets: vec![
                Snippet {
                    trigger: " insert note ".to_string(),
                    body: "Hello\n".to_string(),
                    language: Some("en".to_string()),
                    enabled: true,
                    preserve_literal: true,
                },
                Snippet::default(),
            ],
            ..WritingSettings::default()
        });

        assert_eq!(settings.replacements.len(), 1);
        assert_eq!(settings.replacements[0].from, "voice typer");
        assert_eq!(settings.replacements[0].to, "Voicetypr");
        assert_eq!(settings.custom_words.len(), 1);
        assert_eq!(settings.custom_words[0].phrase, "OpenAI");
        assert_eq!(
            settings.custom_words[0].spoken_form.as_deref(),
            Some("open ai")
        );
        assert_eq!(settings.snippets.len(), 1);
        assert_eq!(settings.snippets[0].trigger, "insert note");
        assert_eq!(settings.snippets[0].body, "Hello");
    }

    #[test]
    fn test_sanitize_writing_settings_trims_app_formatting_rules() {
        let settings = sanitize_writing_settings(WritingSettings {
            app_formatting_rules: vec![
                AppFormattingRule {
                    delivery_mode: crate::writing::AppDeliveryMode::Text,
                    app_name: "  Slack  ".to_string(),
                    preset: EnhancementPreset::Message,
                    enabled: true,
                    press_enter: false,
                },
                AppFormattingRule {
                    delivery_mode: crate::writing::AppDeliveryMode::Text,
                    app_name: "   ".to_string(),
                    preset: EnhancementPreset::Writing,
                    enabled: true,
                    press_enter: false,
                },
            ],
            ..WritingSettings::default()
        });

        assert_eq!(settings.app_formatting_rules.len(), 1);
        assert_eq!(settings.app_formatting_rules[0].app_name, "Slack");
        assert_eq!(
            settings.app_formatting_rules[0].preset,
            EnhancementPreset::Message
        );
    }
}

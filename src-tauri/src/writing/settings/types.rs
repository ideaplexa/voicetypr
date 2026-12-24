use serde::{Deserialize, Serialize};

use crate::ai::prompts::EnhancementPreset;

use super::indic::IndicOutputSettings;

fn default_enabled() -> bool {
    true
}

fn default_preserve_literal() -> bool {
    true
}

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
    Project {
        project_name: String,
    },
}

impl TermScope {
    /// Canonical lowercase scope identity used for opaque usage keys and deduplication.
    /// Keeps existing `Global` (`""`) and `App` (`"app:..."`) keys unchanged.
    pub(crate) fn normalized_key(&self) -> String {
        match self {
            Self::Global => String::new(),
            Self::App { app_name } => format!("app:{}", app_name.trim().to_lowercase()),
            Self::Project { project_name } => {
                format!("project:{}", project_name.trim().to_lowercase())
            }
        }
    }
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

impl CustomWord {
    /// Per-scope identity for additive merge/deduplication (`(scope_key, normalized_phrase)`).
    pub(crate) fn dedup_key(&self) -> (String, String) {
        (
            self.scope.normalized_key(),
            self.phrase.trim().to_lowercase(),
        )
    }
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

/// Whether an app rule chooses a style. Absent on rules saved before it existed,
/// which keep their old meaning (see `pipeline::destination_profile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppRuleStyleMode {
    /// The global style and the automatic guidance for the app.
    Automatic,
    /// The rule's `preset`, replacing that guidance.
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppFormattingRule {
    pub app_name: String,
    pub preset: EnhancementPreset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_mode: Option<AppRuleStyleMode>,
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritingSettings {
    /// Local runtime inputs only. Never accepted from IPC or persisted.
    #[serde(skip)]
    pub(crate) vocabulary: super::super::vocabulary_scope::Snapshot,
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
pub(super) const AGENT_NOTE_MAX_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentNoteFrequency {
    /// First dictation after 30 quiet minutes in each matching destination.
    #[default]
    OncePerSession,
    /// Every dictation in a matching destination.
    EveryDictation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentNote {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_agent_note_line")]
    pub line: String,
    #[serde(default)]
    pub frequency: AgentNoteFrequency,
    #[serde(default = "default_use_default_ai_apps")]
    pub use_default_ai_apps: bool,
    #[serde(default)]
    pub targets: Vec<String>,
}

fn default_agent_note_line() -> String {
    DEFAULT_AGENT_NOTE.to_string()
}

fn default_use_default_ai_apps() -> bool {
    true
}

impl Default for AgentNote {
    fn default() -> Self {
        Self {
            enabled: false,
            line: default_agent_note_line(),
            frequency: AgentNoteFrequency::default(),
            use_default_ai_apps: true,
            targets: Vec::new(),
        }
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
    /// Targets are clean app names or normalized domains, deduplicated and bounded.
    pub(super) fn sanitized(self) -> Self {
        let line = self.line.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut seen = std::collections::HashSet::new();
        let targets = self
            .targets
            .into_iter()
            .filter_map(|target| {
                let trimmed = target.trim();
                if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                    return None;
                }
                if super::super::browser_site::normalize_domain_target(trimmed).is_none()
                    && super::super::app_rules::looks_like_url(trimmed)
                {
                    return None;
                }
                let clean = super::super::browser_site::normalize_domain_target(trimmed)
                    .unwrap_or_else(|| trimmed.chars().take(160).collect());
                let key = clean.to_lowercase();
                seen.insert(key).then_some(clean)
            })
            .take(50)
            .collect();
        Self {
            enabled: self.enabled,
            line: line.chars().take(AGENT_NOTE_MAX_CHARS).collect(),
            frequency: self.frequency,
            use_default_ai_apps: self.use_default_ai_apps,
            targets,
        }
    }
}

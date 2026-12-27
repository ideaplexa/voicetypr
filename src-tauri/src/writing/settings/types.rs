use serde::{Deserialize, Serialize};

use super::indic::IndicOutputSettings;

pub use voicetypr_core::app_rules::{AppDeliveryMode, AppFormattingRule, AppRuleStyleMode};
pub use voicetypr_core::library_terms::{CustomWord, TermScope, TermSource, TextReplacementRule};
pub use voicetypr_core::snippets::Snippet;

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

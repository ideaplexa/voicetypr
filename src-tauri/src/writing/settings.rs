mod cache;
mod indic;
mod result;
mod store;
#[cfg(test)]
mod tests;
mod types;

pub(crate) use cache::WritingSettingsCache;

#[allow(unused_imports)]
pub use indic::{
    IndicEnglishTerms, IndicNumerals, IndicOutputRule, IndicOutputSettings, IndicPunctuation,
    IndicScript,
};
pub use result::{
    AiExecutionMetadata, AppliedWritingOperation, ContextHint, WritingError, WritingOperationKind,
    WritingProfile, WritingResult, WritingStageTimings, WritingWarning,
};
pub use store::{
    load_writing_settings, load_writing_settings_arc, sanitize_writing_settings,
    save_writing_settings,
};
pub use types::{
    AgentNote, AgentNoteFrequency, AppDeliveryMode, AppFormattingRule, AppRuleStyleMode,
    CustomWord, Snippet, TermScope, TermSource, TextReplacementRule, WritingSettings,
    DEFAULT_AGENT_NOTE,
};

#[cfg(test)]
use super::normalize_language_scope;
#[cfg(test)]
use crate::ai::prompts::EnhancementPreset;
#[cfg(test)]
use store::{validate_dictionary_languages, WRITING_SETTINGS_KEY};
#[cfg(test)]
use tauri_plugin_store::StoreExt;
#[cfg(test)]
use types::AGENT_NOTE_MAX_CHARS;

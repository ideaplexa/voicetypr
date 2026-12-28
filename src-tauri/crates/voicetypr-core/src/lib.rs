//! Platform-neutral dictation policy shared by every Voicetypr front end.
//! No Tauri and no OS APIs: callers capture context and pass it in.

pub mod abbreviations;
pub mod app_category;
pub mod app_rules;
pub mod browser_site;
pub mod context_hint;
pub mod corrections;
pub mod deterministic;
pub mod format;
pub mod indic;
pub mod languages;
pub mod library_rules;
pub mod library_terms;
pub mod preset;
pub mod remote_protocol;
pub mod repair_cues;
pub mod skip;
pub mod snippets;
pub mod spoken_punctuation;
#[cfg(test)]
mod spoken_punctuation_controls_tests;
pub mod sync_profile;
pub mod terminal_agents;
pub mod voice_commands;
pub mod writing_record;

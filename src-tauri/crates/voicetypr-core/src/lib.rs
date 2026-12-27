//! Platform-neutral dictation policy shared by every Voicetypr front end.
//! No Tauri and no OS APIs: callers capture context and pass it in.

pub mod app_category;
pub mod context_hint;
pub mod preset;
pub mod repair_cues;
pub mod skip;
pub mod terminal_agents;

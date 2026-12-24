pub mod agent_cli;
mod anthropic_current;
pub(crate) mod builtin;
pub mod catalog;
#[cfg(test)]
mod catalog_fast_tests;
pub(crate) mod command;
pub mod context_reference;
pub mod contract;
pub mod error;
pub mod executor;
pub mod genai_runtime;
pub mod native_settings;
pub mod openai_compatible;
pub mod prompts;
pub mod providers;
pub(crate) mod repair_cues;

pub use prompts::EnhancementOptions;

#[cfg(test)]
mod prompt_cache_tests;
#[cfg(test)]
mod runtime_tests;
#[cfg(test)]
mod tests;

pub mod polish;
pub mod polish_cli;
pub mod polish_eval;
pub(crate) mod sentence_polish;

pub mod polish_score;

#[cfg(test)]
mod guard_fixture_tests;
pub mod output_guard;
#[cfg(test)]
mod real_speech_guard_tests;
pub mod skip;

#[cfg(test)]
mod catalog_migration_tests;

pub(crate) mod keep_words;
pub(crate) mod language_intent;
#[cfg(test)]
pub(crate) mod translation_fixtures;

#[cfg(test)]
mod fix_round_tests;
pub(crate) mod settings_migration;

mod fallback_reason;

pub(crate) mod settings_selection;
pub(crate) mod starting_style;

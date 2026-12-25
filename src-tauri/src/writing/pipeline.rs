mod config;
mod destination_profile;
mod deterministic;
mod orchestration;
mod polish;
mod telemetry;
#[cfg(test)]
mod tests_core;
#[cfg(test)]
mod tests_effective_config;
#[cfg(test)]
mod tests_language;
#[cfg(test)]
mod tests_shared;
#[cfg(test)]
mod tests_take;
#[cfg(test)]
mod tests_undo;

pub use config::{
    capture_active_app_context, job_pipeline_config, resolve_pipeline_config, EffectiveConfig,
    PipelineAiState, WritingPipelineOverrides,
};
pub use orchestration::{
    process_transcription, process_transcription_at, process_transcription_with_overrides,
};

#[cfg_attr(target_os = "macos", allow(unused_imports))]
pub(crate) use config::capture_app_with_pid;
pub(crate) use config::{
    effective_transcript_language, has_matching_app_formatting_rule,
    job_pipeline_config_with_overrides, language_scope_matches, matching_app_formatting_rule,
    normalize_language_scope, polish_enabled, take_app,
};
pub(crate) use destination_profile::DestinationProfile;
#[cfg(test)]
pub(crate) use destination_profile::RuleGuidance;
#[cfg(test)]
pub(crate) use deterministic::run_deterministic_stages_with_pre_edit;
pub(crate) use deterministic::{apply_live_editing_stages, run_deterministic_stages};
pub(crate) use orchestration::{
    process_diarized_transcription_at, process_upload_transcription_at,
};
pub(crate) use polish::smart_formatting_ai_context;

pub(super) use config::supported_language_base;
#[cfg_attr(not(test), allow(unused_imports))]
pub(super) use config::{app_and_config, config_for_job, PipelineConfigInputs};

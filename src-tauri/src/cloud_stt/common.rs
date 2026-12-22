//! Shared HTTP helpers for cloud STT providers.

mod audio;
mod client;
mod error;
mod openai;
mod submission;

use super::CloudTranscript;

pub(super) use self::audio::samples_to_le_bytes;
pub(super) use self::client::{
    get_validate, http_client, validation_client, warm_origin, with_retry, AuthScheme,
};
#[allow(unused_imports)]
pub(super) use self::error::classify_status;
pub(super) use self::error::{
    classify_reqwest_err, log_http_body, log_soniox_http_body, parse_text_response,
};
pub(crate) use self::error::{is_transient, SttError};
pub(crate) use self::openai::TRANSCRIPTION_PROMPT_MAX_BYTES;
pub(super) use self::openai::{
    openai_compatible_transcribe, openai_compatible_transcribe_with_keywords,
};
pub(super) use self::submission::check_submission;
pub(crate) use self::submission::guard_submissions;

#[cfg(test)]
use self::client::{set_validate_timeout_override, REQUEST_TIMEOUT};
#[cfg(test)]
use self::error::{http_failure_log, soniox_limit_is_file_storage};
#[cfg(test)]
use self::openai::cap_transcription_prompt;

#[cfg(test)]
mod client_tests;
#[cfg(test)]
mod error_tests;
#[cfg(test)]
mod openai_tests;

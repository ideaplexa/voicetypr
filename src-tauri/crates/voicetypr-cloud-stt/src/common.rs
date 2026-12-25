//! Shared HTTP helpers for cloud STT providers.

mod audio;
mod client;
mod error;
mod openai;
mod submission;

use super::CloudTranscript;

pub(crate) use self::audio::samples_to_le_bytes;
pub(crate) use self::client::{
    get_validate, http_client, validation_client, with_retry, AuthScheme,
};
pub use self::client::{warm_origin, REQUEST_TIMEOUT};
#[allow(unused_imports)]
pub(crate) use self::error::classify_status;
pub(crate) use self::error::{
    classify_reqwest_err, log_http_body, log_soniox_http_body, parse_text_response,
};
pub use self::error::{is_transient, SttError};
pub use self::openai::TRANSCRIPTION_PROMPT_MAX_BYTES;
pub(crate) use self::openai::{
    openai_compatible_transcribe, openai_compatible_transcribe_with_keywords,
};
pub use self::submission::{check_submission, guard_submissions};

#[cfg(test)]
use self::client::set_validate_timeout_override;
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

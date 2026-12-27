use super::format;
use super::vocabulary_scope;

mod assemblyai;
mod deepgram;
mod openai;
mod parakeet;
mod prompts;
mod soniox;
mod terms;

pub use assemblyai::{compile_assemblyai_rest_keyterms, compile_assemblyai_ws_keyterms};
pub use deepgram::compile_deepgram_keyterms;
pub use openai::compile_openai_keywords;
pub use parakeet::{
    compile_parakeet_custom_vocabulary, parakeet_vocabulary_for_model,
    parakeet_vocabulary_for_request,
};
pub(crate) use prompts::cloud_prompt;
#[cfg(test)]
pub use prompts::strip_whisper_style_hint;
pub(crate) use prompts::SPOKEN_FORM;
pub use prompts::{
    compile_context_for_target, compile_whisper_initial_prompt_for_settings,
    with_whisper_style_hint, ProviderContextCapabilities, ProviderContextTarget,
    WHISPER_STYLE_HINT,
};
pub use soniox::{compile_soniox_context, SonioxContext, SonioxContextField};
pub(crate) use terms::{case_protected_vocabulary_terms, effective_vocabulary_terms};

#[cfg(test)]
mod assemblyai_tests;
#[cfg(test)]
mod context_tests;
#[cfg(test)]
mod deepgram_tests;
#[cfg(test)]
mod openai_tests;
#[cfg(test)]
mod pack_priority_tests;
#[cfg(test)]
mod parakeet_tests;
#[cfg(test)]
mod soniox_tests;
#[cfg(test)]
mod test_support;

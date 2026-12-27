//! The Polish skip decider lives in `voicetypr-core`.
pub use voicetypr_core::skip::should_skip;
#[cfg(test)]
pub(crate) use voicetypr_core::skip::DEFAULT_MAX_WORDS;
pub(crate) use voicetypr_core::skip::{
    has_adjacent_repeat, skip_blockers_with_word_limit, SkipBlocker,
};

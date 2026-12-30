mod audio;
mod backend;
mod decode;
mod gaps;
mod init;
mod payload;
mod support;
#[cfg(test)]
mod tests;

use std::sync::Mutex;

use whisper_rs::{WhisperContext, WhisperState};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use super::eager_final::native as eager_native;
use super::languages;
#[cfg(not(all(target_os = "windows", target_arch = "aarch64")))]
use super::threads;

pub(crate) use backend::{attempt_backend, record_attempt_backend, ATTEMPT_BACKEND};
pub(crate) use gaps::MIN_AUDIO_SAMPLES;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) use gaps::{cs_to_sample, GAP_GUARD_MAX_NO_SPEECH_PROB};
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
pub(super) use gaps::{speech_gaps, splice_recovered, DecodedSpan};
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
pub(super) use support::whisper_abort_callback;

#[cfg(test)]
use audio::convert_multichannel_to_mono;
#[cfg(test)]
use gaps::GAP_GUARD_MAX_GAPS;
#[cfg(test)]
use std::path::Path;
#[cfg(test)]
use support::{apply_audio_ctx_override, full_with_cancel, whisper_centiseconds_to_ms};
#[cfg(test)]
use voicetypr_speech::AudioPayload;
#[cfg(test)]
use whisper_rs::{FullParams, SamplingStrategy, WhisperContextParameters};

pub struct Transcriber {
    /// Reusable batch decode state; declared before `context` so it drops
    /// before the underlying `WhisperContext` is torn down.
    pub(super) reusable_state: Mutex<Option<WhisperState>>,
    pub(super) context: WhisperContext,
    cpu_profile: bool,
    /// Acceleration this loaded instance serves ("cpu" | "metal"); the
    /// attempt records it when the instance is used (plan 060.1).
    backend: &'static str,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) eager_model: eager_native::ModelLease,
}

impl Transcriber {
    pub(super) fn take_or_create_state(&self) -> Result<WhisperState, whisper_rs::WhisperError> {
        let cached = match self.reusable_state.lock() {
            Ok(mut slot) => slot.take(),
            Err(poisoned) => {
                // Discard any state left behind by a panicked holder.
                let mut slot = poisoned.into_inner();
                slot.take();
                self.reusable_state.clear_poison();
                None
            }
        };
        match cached {
            Some(state) => Ok(state),
            None => self.context.create_state(),
        }
    }

    pub(super) fn return_reusable_state(&self, state: WhisperState) {
        if let Ok(mut slot) = self.reusable_state.lock() {
            *slot = Some(state);
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct WhisperTranscriptionOutput {
    pub raw_text: String,
    pub transcript_language: Option<String>,
    pub segments: Vec<crate::transcription::TranscriptionSegment>,
    pub audio_duration_ms: u64,
    pub processing_duration_ms: u64,
    pub timings: WhisperTranscriptionTimings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WhisperTranscriptionTimings {
    pub preprocessing_ms: u64,
    pub inference_ms: u64,
    pub extraction_ms: u64,
    pub total_ms: u64,
}

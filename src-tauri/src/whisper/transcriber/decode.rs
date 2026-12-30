use std::path::Path;

use voicetypr_speech::AudioPayload;
use whisper_rs::{FullParams, SamplingStrategy, WhisperState};

use super::support::full_with_cancel;
use super::{Transcriber, WhisperTranscriptionOutput};

impl Transcriber {
    /// Decode a 16 kHz mono f32 window for LIVE PREVIEW (plan 032 decode-ahead).
    ///
    /// Uses fast greedy sampling (preview prioritizes latency over the batch path's
    /// beam-search accuracy) and no cross-window context. Returns each segment's text
    /// plus its END timestamp in centiseconds (window-relative) — exactly what
    /// `decode_ahead::DecodeAheadBuffer::ingest` consumes. Reuses a caller-owned
    /// session-scoped `WhisperState` so repeated 1 s preview windows do not reallocate
    /// a 50–250 MB state buffer, while staying isolated from the batch decode's state.
    pub(crate) fn decode_window_with_state(
        &self,
        state_slot: &mut Option<WhisperState>,
        samples_16k: &[f32],
        language: Option<&str>,
        should_cancel: impl Fn() -> bool + 'static,
    ) -> Result<Vec<crate::whisper::decode_ahead::DecodedSegment>, String> {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let _model = self.eager_model.preview();
        if should_cancel() {
            return Err("Transcription cancelled".into());
        }
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_no_context(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        // English default everywhere; auto-detect is intentionally not offered.
        let final_lang = match language {
            Some("auto") | None => "en",
            Some(lang) => super::languages::validate_language(Some(lang)),
        };
        params.set_language(Some(final_lang));

        let mut state = match state_slot.take() {
            Some(state) => state,
            None => self
                .context
                .create_state()
                .map_err(|e| format!("preview state create failed: {e}"))?,
        };
        // On error or cancellation, `state` is dropped without being put back so
        // an aborted or corrupted state is never reused on the next window.
        full_with_cancel(&mut state, params, samples_16k, should_cancel)
            .map_err(|e| format!("preview decode failed: {e}"))?;

        let mut segments = Vec::new();
        for segment in state.as_iter() {
            segments.push(crate::whisper::decode_ahead::DecodedSegment {
                text: segment.to_string(),
                end_cs: segment.end_timestamp(),
            });
        }
        *state_slot = Some(state);
        Ok(segments)
    }

    /// Convenience wrapper for single-shot preview window decodes in macOS arm64 tests.
    #[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
    pub(crate) fn decode_window(
        &self,
        samples_16k: &[f32],
        language: Option<&str>,
        should_cancel: impl Fn() -> bool + 'static,
    ) -> Result<Vec<crate::whisper::decode_ahead::DecodedSegment>, String> {
        let mut state = None;
        self.decode_window_with_state(&mut state, samples_16k, language, should_cancel)
    }

    #[allow(dead_code)]
    pub fn transcribe_with_translation(
        &self,
        audio_path: &Path,
        language: Option<&str>,
        translate: bool,
    ) -> Result<String, String> {
        self.transcribe_with_metadata(audio_path, language, translate, || false)
            .map(|result| result.raw_text)
    }

    #[allow(dead_code)]
    pub fn transcribe_with_cancellation<F>(
        &self,
        audio_path: &Path,
        language: Option<&str>,
        translate: bool,
        should_cancel: F,
    ) -> Result<String, String>
    where
        F: Fn() -> bool + Clone + 'static,
    {
        self.transcribe_with_metadata(audio_path, language, translate, should_cancel)
            .map(|result| result.raw_text)
    }

    pub fn transcribe_with_metadata<F>(
        &self,
        audio_path: &Path,
        language: Option<&str>,
        translate: bool,
        should_cancel: F,
    ) -> Result<WhisperTranscriptionOutput, String>
    where
        F: Fn() -> bool + Clone + 'static,
    {
        self.transcribe_with_metadata_with_prompt(
            audio_path,
            language,
            translate,
            None,
            None,
            should_cancel,
        )
    }

    pub fn transcribe_with_metadata_with_prompt<F>(
        &self,
        audio_path: &Path,
        language: Option<&str>,
        translate: bool,
        initial_prompt: Option<&str>,
        audio_ctx: Option<i32>,
        should_cancel: F,
    ) -> Result<WhisperTranscriptionOutput, String>
    where
        F: Fn() -> bool + Clone + 'static,
    {
        self.transcribe_payload(
            &AudioPayload::File(audio_path.to_owned()),
            language,
            translate,
            initial_prompt,
            audio_ctx,
            should_cancel,
        )
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) fn transcribe_canon<F>(
        &self,
        samples: &[i16],
        language: Option<&str>,
        initial_prompt: Option<&str>,
        should_cancel: F,
    ) -> Result<WhisperTranscriptionOutput, String>
    where
        F: Fn() -> bool + Clone + 'static,
    {
        self.transcribe_payload(
            &AudioPayload::Pcm16kMono(samples.into()),
            language,
            false,
            initial_prompt,
            None,
            should_cancel,
        )
    }
}

use super::{ConfigFingerprint, ConfigFingerprintInput};
use crate::ai::contract::{AiPolishError, AiPolishResult};
use crate::ai::polish::{PolishRuntime, PolishTimings};
use crate::ai::prompts::{AssembledPrompt, EnhancementPreset};

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_stop_polish(
    app: &tauri::AppHandle,
    generation: u64,
    text: &str,
    runtime: &PolishRuntime,
    preset: EnhancementPreset,
    output_language: Option<&str>,
    transcript_language: Option<&str>,
    spoken_punctuation: bool,
    keep_words: bool,
    prompt: AssembledPrompt,
    needs_output_language_transform: bool,
    indic: Option<transcript_text::scripts::IndicPolishIntent>,
    timings: &mut PolishTimings,
) -> Result<AiPolishResult, AiPolishError> {
    let reference = crate::ai::polish::desktop_reference(app).await;
    let fingerprint = ConfigFingerprint::new(ConfigFingerprintInput {
        provider: &runtime.provider,
        model: &runtime.model,
        reasoning_level: runtime.reasoning_level.as_deref(),
        fast_mode: runtime.fast_mode,
        preset,
        output_language,
        transcript_language,
        spoken_punctuation,
        keep_words,
        prompt: &prompt.prompt,
        indic: indic.as_ref(),
        reference: reference.as_ref(),
    });
    let prewarm_exists = crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
        !lifecycle.sentence_cache.chunks.is_empty()
            || lifecycle.sentence_cache.in_flight
            || lifecycle.sentence_cache.attempted
            || lifecycle.sentence_cache.disabled
            || lifecycle.sentence_cache.covered_bytes > 0
    })
    .unwrap_or(false);
    let cached = super::take_cached_prefix_outcome(
        generation,
        text,
        &fingerprint,
        &runtime.provider,
        preset,
        needs_output_language_transform,
        indic.as_ref(),
        reference.as_ref(),
    );
    match &cached {
        super::CacheLookupOutcome::Hit(hit) => {
            log::info!(
                "sentence_polish_cache outcome=hit chunks={} cached_chars={} tail_chars={}",
                hit.chunks_hit,
                hit.cached_source_chars,
                hit.tail.chars().count()
            );
        }
        super::CacheLookupOutcome::Miss(super::CacheMissReason::NoSession) => {
            log::debug!("sentence_polish_cache outcome=miss reason=no_session");
        }
        super::CacheLookupOutcome::Miss(reason) if prewarm_exists => {
            log::info!(
                "sentence_polish_cache outcome=miss reason={}",
                reason.as_str()
            );
        }
        super::CacheLookupOutcome::Miss(reason) => {
            log::debug!(
                "sentence_polish_cache outcome=miss reason={}",
                reason.as_str()
            );
        }
    }
    let (polish_input, polish_reference, polished_prefix, separator) = match cached {
        super::CacheLookupOutcome::Hit(hit) if hit.tail.is_empty() => {
            return Ok(hit
                .empty_tail_result(runtime.provider.clone(), runtime.model.clone())
                .expect("empty-tail cache hit"));
        }
        super::CacheLookupOutcome::Hit(hit) => (
            hit.tail,
            reference.as_ref().map(|_| {
                crate::ai::context_reference::ContextReference::bounded(
                    &hit.polished_prefix,
                    "",
                    false,
                )
            }),
            Some(hit.polished_prefix),
            hit.separator_before_tail,
        ),
        super::CacheLookupOutcome::Miss(_) => (text, reference, None, ""),
    };
    let mut result = crate::ai::polish::execute_with_rules(
        runtime,
        polish_input,
        prompt,
        polish_reference,
        timings,
        needs_output_language_transform,
        indic,
    )
    .await?;
    if let Some(prefix) = polished_prefix {
        result.output_text = format!("{prefix}{separator}{}", result.output_text);
    }
    Ok(result)
}

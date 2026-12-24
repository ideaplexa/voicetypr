use tokio_util::sync::CancellationToken;

use super::{
    extract_closed_prefix, has_back_reference_cue, leading_whitespace_len, CachedChunk,
    ConfigFingerprint, ConfigFingerprintInput, MAX_CHUNKS_PER_TAKE, MIN_CHUNK_CHARS,
    MIN_COMMITTED_BYTES, MIN_TRAILING_CHARS,
};
use crate::ai::context_reference::ContextReference;
use crate::ai::prompts::{AssembledPrompt, EnhancementPreset};

pub(super) struct InFlightGuard(u64);

impl InFlightGuard {
    pub(super) fn new(generation: u64) -> Self {
        Self(generation)
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        crate::commands::ai_lifecycle::with_lifecycle(self.0, |lifecycle| {
            lifecycle.sentence_cache.finish_in_flight();
        });
    }
}

/// Fast live-preview hook. This only claims the per-take slot and clones the
/// committed text; every settings read, transform and network request happens
/// in the spawned worker.
pub(crate) fn on_committed_preview(app: &tauri::AppHandle, generation: u64, committed: &str) {
    if generation == 0 || committed.len() < MIN_COMMITTED_BYTES {
        return;
    }
    let Some((cancellation, covered_bytes, epoch)) =
        crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
            if !lifecycle.sentence_cache.claim() {
                return None;
            }
            Some((
                lifecycle.prefetch_cancellation().child_token(),
                lifecycle.sentence_cache.covered_bytes,
                lifecycle.sentence_cache.epoch,
            ))
        })
        .flatten()
    else {
        return;
    };
    let guard = InFlightGuard::new(generation);
    let app = app.clone();
    let committed = committed.to_string();
    tauri::async_runtime::spawn(async move {
        let _guard = guard;
        let outcome = speculative_worker(
            app,
            generation,
            committed,
            covered_bytes,
            epoch,
            cancellation,
        )
        .await;
        record_speculative_outcome(generation, outcome);
    });
}

pub(super) enum SpeculativeOutcome {
    NoChunk,
    Disabled,
    Completed {
        chunk: CachedChunk,
        covered_bytes: usize,
        /// The cache epoch when this request claimed its slot.
        epoch: u64,
    },
}

pub(super) fn record_speculative_outcome(generation: u64, outcome: SpeculativeOutcome) {
    match outcome {
        SpeculativeOutcome::NoChunk => {}
        SpeculativeOutcome::Disabled => {
            crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
                lifecycle.sentence_cache.disable();
            });
        }
        SpeculativeOutcome::Completed {
            chunk,
            covered_bytes,
            epoch,
        } => {
            crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
                if lifecycle.sentence_cache.epoch == epoch
                    && lifecycle.sentence_cache.chunks.len() < MAX_CHUNKS_PER_TAKE
                {
                    lifecycle.sentence_cache.covered_bytes = covered_bytes;
                    lifecycle.sentence_cache.chunks.push(chunk);
                }
            });
        }
    }
}

struct SpeculativeWork {
    runtime: crate::ai::polish::PolishRuntime,
    prompt: AssembledPrompt,
    reference: Option<ContextReference>,
    fingerprint: ConfigFingerprint,
    source: String,
    covered_bytes: usize,
}

fn advance_covered(text: &str, end: usize) -> usize {
    end + leading_whitespace_len(&text[end..])
}

async fn prepare_speculation(
    app: &tauri::AppHandle,
    generation: u64,
    committed: &str,
    covered_bytes: usize,
) -> Result<Option<SpeculativeWork>, ()> {
    if generation == 0
        || crate::recording::headless::is(generation)
        || crate::recording::queue::is_command(generation)
    {
        return Err(());
    }
    let ai = crate::commands::ai::get_ai_settings(app.clone())
        .await
        .map_err(|_| ())?;
    if !ai.enabled || crate::ai::catalog::runtime_kind(&ai.provider) == Some("agent_cli") {
        return Err(());
    }
    let settings_snapshot = crate::commands::settings::get_settings(app.clone())
        .await
        .map_err(|_| ())?;
    let config = crate::writing::job_pipeline_config(
        app,
        Some(crate::recording::take::TakeId::new(generation)),
    )
    .map_err(|_| ())?;
    if config.preset != EnhancementPreset::CleanDictation || !config.ai_effective {
        return Err(());
    }

    let spoken = crate::commands::speech_language::normalize_for_active_source(
        app,
        &settings_snapshot.current_model_engine,
        &settings_snapshot.current_model,
        &settings_snapshot.speech_language,
    )
    .await;
    let requested = settings_snapshot.speech_language.trim();
    let engine_language = (!requested.is_empty() && !requested.eq_ignore_ascii_case("auto"))
        .then_some(spoken.as_str());
    let task_translates = crate::commands::settings::task_uses_translate_to_english(
        &settings_snapshot.transcription_task,
    );
    let transcript_language = if task_translates {
        Some("en".to_string())
    } else {
        engine_language.map(str::to_string)
    };
    let translation = crate::ai::language_intent::TranslationIntent::resolve(
        transcript_language.as_deref(),
        Some(config.final_text_language.as_str()),
    );
    let needs_output_language_transform = translation.target().is_some();
    if needs_output_language_transform {
        return Err(());
    }
    let output_language =
        crate::ai::language_intent::present_language(Some(config.final_text_language.as_str()))
            .map(str::to_string)
            .or_else(|| transcript_language.clone())
            .unwrap_or_else(|| {
                crate::commands::settings::FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.to_string()
            });
    if transcript_text::scripts::IndicLanguage::from_language_code(&output_language).is_some() {
        return Err(());
    }

    let writing = crate::writing::vocabulary_scope::load(app, Some(generation)).map_err(|_| ())?;
    let keep_words = crate::ai::keep_words::read(app);
    if crate::local_polish::labs::local_selected(crate::local_polish::labs::Selection {
        flag: crate::local_polish::labs::flag_on(app),
        desktop: true,
        byok: config.ai_effective,
        installed: config.local_light_ready,
        preset: config.preset,
        translate: task_translates || needs_output_language_transform,
        keep_words,
    }) {
        return Err(());
    }

    let whisper_style_hint_sent = settings_snapshot.current_model_engine == "whisper"
        && crate::writing::compile_whisper_initial_prompt_for_settings(&writing, engine_language)
            .is_some_and(|prompt| prompt.starts_with(crate::writing::WHISPER_STYLE_HINT));
    let library = crate::writing::run_deterministic_stages(
        committed,
        whisper_style_hint_sent,
        transcript_language.as_deref(),
        &writing,
        &mut Vec::new(),
    );
    let continuous = crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
        lifecycle.sentence_cache.retain_if_continuous(&library.text)
    });
    if continuous != Some(true)
        || library.literal_locked
        || covered_bytes > library.text.len()
        || !library.text.is_char_boundary(covered_bytes)
    {
        return Err(());
    }
    let Some(source) = extract_closed_prefix(
        &library.text,
        covered_bytes,
        MIN_CHUNK_CHARS,
        MIN_TRAILING_CHARS,
    ) else {
        return Ok(None);
    };
    if has_back_reference_cue(source) {
        return Err(());
    }
    let end = covered_bytes + source.len();
    let next_covered = advance_covered(&library.text, end);
    let source = source.to_string();

    let reference = settings_snapshot
        .polish_context_enabled
        .then(|| crate::context_capture::peek_reference_for_speculative(generation))
        .flatten();
    if reference
        .as_ref()
        .is_some_and(|reference| !reference.selection.is_empty())
    {
        return Err(());
    }
    let runtime = crate::commands::ai::prepare_polish_runtime(app, &ai.provider, &ai.model)
        .map_err(|_| ())?;
    let context =
        crate::writing::smart_formatting_ai_context(&writing, transcript_language.as_deref());
    let tone_app_name = crate::recording::queue::hint(generation)
        .and_then(|hint| hint.app_name)
        .filter(|_| !crate::recording::headless::is(generation));
    let destination =
        config
            .destination_profile()
            .with_learned_tone(crate::writing::tone::prompt_guidance(
                app,
                tone_app_name.as_deref(),
                keep_words,
            ));
    let prompt = crate::ai::polish::assemble_prompt_parts(
        &crate::ai::EnhancementOptions {
            preset: config.preset,
        },
        translation.target(),
        transcript_language.as_deref(),
        context.as_deref(),
        destination.destination_guidance().as_deref(),
        keep_words,
    )
    .with_spoken_punctuation(writing.spoken_punctuation)
    .with_disfluency_policy(crate::ai::polish::disfluency_policy(app))
    .with_learned_register(destination.learned_tone.as_deref(), !keep_words);
    let fingerprint = ConfigFingerprint::new(ConfigFingerprintInput {
        provider: &runtime.provider,
        model: &runtime.model,
        reasoning_level: runtime.reasoning_level.as_deref(),
        fast_mode: runtime.fast_mode,
        preset: config.preset,
        output_language: translation.target(),
        transcript_language: transcript_language.as_deref(),
        spoken_punctuation: writing.spoken_punctuation,
        keep_words,
        prompt: &prompt.prompt,
        indic: None,
        reference: reference.as_ref(),
    });
    Ok(Some(SpeculativeWork {
        runtime,
        prompt,
        reference,
        fingerprint,
        source,
        covered_bytes: next_covered,
    }))
}

async fn speculative_worker(
    app: tauri::AppHandle,
    generation: u64,
    committed: String,
    covered_bytes: usize,
    epoch: u64,
    cancellation: CancellationToken,
) -> SpeculativeOutcome {
    if cancellation.is_cancelled() {
        return SpeculativeOutcome::Disabled;
    }
    let work = match prepare_speculation(&app, generation, &committed, covered_bytes).await {
        Ok(Some(work)) => work,
        Ok(None) => return SpeculativeOutcome::NoChunk,
        Err(()) => return SpeculativeOutcome::Disabled,
    };
    if cancellation.is_cancelled() {
        return SpeculativeOutcome::Disabled;
    }
    let mut timings = crate::ai::polish::PolishTimings::default();
    let result = crate::ai::polish::execute_with_rules_cancellation(
        &work.runtime,
        &work.source,
        work.prompt,
        work.reference,
        &mut timings,
        false,
        None,
        cancellation.clone(),
    )
    .await;
    if cancellation.is_cancelled() {
        return SpeculativeOutcome::Disabled;
    }
    match result {
        Ok(result) if !result.output_text.trim().is_empty() => SpeculativeOutcome::Completed {
            chunk: CachedChunk {
                source: work.source,
                polished: result.output_text,
                fingerprint: work.fingerprint,
            },
            covered_bytes: work.covered_bytes,
            epoch,
        },
        _ => SpeculativeOutcome::Disabled,
    }
}

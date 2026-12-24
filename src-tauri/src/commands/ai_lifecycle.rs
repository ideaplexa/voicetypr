//! Recording-owned CLI warmup. No transcript is retained or sent during warmup.
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};

use tauri::AppHandle;
use tauri_plugin_store::StoreExt;
use tokio_util::sync::CancellationToken;

use crate::ai::agent_cli::{hot_spare_generation, invalidate_hot_spare, warm_hot_spare_if_current};
use crate::ai::contract::AiPolishRequest;
use crate::ai::providers::PROVIDER_CLAUDE_CODE;

/// One take's Polish lifecycle, kept on that take's record in the dictation
/// queue: a newer take never cancels an older take's Polish.
pub(crate) struct PolishLifecycle {
    cancellation: CancellationToken,
    prefetch_cancellation: CancellationToken,
    last_request: Option<(u64, AiPolishRequest)>,
    pub(crate) sentence_cache: crate::ai::sentence_polish::TakeSentenceCache,
}

impl PolishLifecycle {
    pub(crate) fn prefetch_cancellation(&self) -> CancellationToken {
        self.prefetch_cancellation.clone()
    }
}

impl Drop for PolishLifecycle {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.prefetch_cancellation.cancel();
    }
}

/// The most recently begun lifecycle, which settings changes invalidate.
static LATEST: AtomicU64 = AtomicU64::new(0);

pub(crate) fn with_lifecycle<T>(
    generation: u64,
    work: impl FnOnce(&mut PolishLifecycle) -> T,
) -> Option<T> {
    crate::recording::queue::with_record(generation, |record| record.polish.as_mut().map(work))
        .flatten()
}
tokio::task_local! {
    static POLISH_GENERATION: (u64, u64);
    static FILE_POLISH: CancellationToken;
}

/// The take begins with its own lifecycle. Takes that never stopped leave the
/// queue here, and their Polish with them.
pub(crate) fn begin_recording(generation: u64) {
    crate::recording::queue::begin(generation);
    crate::recording::queue::with_record(generation, |record| {
        record.polish = Some(PolishLifecycle {
            cancellation: CancellationToken::new(),
            prefetch_cancellation: CancellationToken::new(),
            last_request: None,
            sentence_cache: Default::default(),
        });
    });
    LATEST.store(generation, Ordering::SeqCst);
}

/// Cancel the newest take's Polish (the ordinary cancel).
pub(crate) fn cancel_recording() {
    cancel_take(LATEST.load(Ordering::SeqCst));
}

/// Cancel one take's Polish and context, never another take's.
pub(crate) fn cancel_take(generation: u64) {
    crate::context_capture::cancel(generation);
    let lifecycle =
        crate::recording::queue::with_record(generation, |record| record.polish.take()).flatten();
    drop(lifecycle);
    if crate::recording::queue::is_command(generation) {
        crate::recording::queue::with_record(generation, crate::command_mode::discard);
        return;
    }
    invalidate_hot_spare();
}

pub(crate) fn invalidate() {
    let generation = LATEST.load(Ordering::SeqCst);
    crate::context_capture::cancel(generation);
    crate::recording::queue::with_record(generation, crate::command_mode::discard);
    // Serialize against remembering a request and queuing replacement warmup.
    invalidate_hot_spare();
    with_lifecycle(generation, |recording| {
        recording.last_request = None;
        recording.prefetch_cancellation.cancel();
    });
}

pub(crate) async fn recording_polish<F: Future>(generation: u64, future: F) -> F::Output {
    // CLI and file uploads use generation zero and have no recording lifecycle.
    if generation == 0 {
        return future.await;
    }
    // Once formatting starts, initial warmup must not compete with polish or
    // delivery. A spare already installed remains available for consumption.
    with_lifecycle(generation, |recording| {
        recording.prefetch_cancellation.cancel()
    });
    POLISH_GENERATION
        .scope(
            (generation, hot_spare_generation()),
            crate::context_capture::scope(generation, future),
        )
        .await
}

/// Polish for a Transcribe-a-file job: `cancellation` stops its request.
pub(crate) async fn file_polish<F: Future>(
    cancellation: CancellationToken,
    future: F,
) -> F::Output {
    FILE_POLISH.scope(cancellation, future).await
}

pub(crate) fn polish_cancellation() -> CancellationToken {
    if let Ok(file_job) = FILE_POLISH.try_with(CancellationToken::clone) {
        return file_job;
    }
    let Ok(generation) = POLISH_GENERATION.try_with(|scope| scope.0) else {
        return CancellationToken::new();
    };
    with_lifecycle(generation, |recording| recording.cancellation.clone()).unwrap_or_else(|| {
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        cancelled
    })
}

pub(crate) fn remember_request(request: &AiPolishRequest) {
    if request.provider_id != PROVIDER_CLAUDE_CODE {
        return;
    }
    let Ok((generation, epoch)) = POLISH_GENERATION.try_with(|scope| *scope) else {
        return;
    };
    with_lifecycle(generation, |recording| {
        {
            if warm_is_current(
                recording.cancellation.is_cancelled(),
                epoch,
                hot_spare_generation(),
            ) {
                // Retain only invocation configuration, never dictated text.
                recording.last_request = Some((
                    epoch,
                    AiPolishRequest {
                        kind: Default::default(),
                        max_output_tokens: None,
                        provider_id: request.provider_id.clone(),
                        model_id: request.model_id.clone(),
                        reasoning_level: request.reasoning_level.clone(),
                        fast_mode: request.fast_mode,
                        input_text: String::new(),
                        reference: None,
                        indic: None,
                        needs_output_language_transform: request.needs_output_language_transform,
                        prompt: request.prompt.clone(),
                        prompt_cache_prefix_len: request.prompt_cache_prefix_len,
                        timeout_ms: request.timeout_ms,
                    },
                ));
            }
        }
    });
}

fn eligible(enabled: bool, provider: &str, ready: bool) -> bool {
    enabled && provider == PROVIDER_CLAUDE_CODE && ready
}

fn warm_is_current(cancelled: bool, captured_epoch: u64, current_epoch: u64) -> bool {
    !cancelled && captured_epoch == current_epoch
}

fn current_configuration(app: &AppHandle, request: &AiPolishRequest) -> bool {
    let Ok(store) = app.store("settings") else {
        return false;
    };
    let enabled = store
        .get("ai_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let provider = store
        .get("ai_provider")
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    enabled && provider == request.provider_id && provider == PROVIDER_CLAUDE_CODE
}

async fn warm(
    app: AppHandle,
    request: AiPolishRequest,
    epoch: u64,
    cancellation: CancellationToken,
) {
    if !warm_is_current(cancellation.is_cancelled(), epoch, hot_spare_generation())
        || !current_configuration(&app, &request)
    {
        return;
    }
    // The runtime resolves a safe executable and validates its streaming flags
    // before spawning. An unavailable CLI is a best-effort no-op.
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => {},
        _ = warm_hot_spare_if_current(&request, epoch) => {},
    }
}

pub(crate) fn delivered_if_successful(app: &AppHandle, generation: u64, succeeded: Option<bool>) {
    if let Some((epoch, request, cancellation)) = take_replenishment(
        generation,
        succeeded,
        super::audio::recording_generation_is_stale(generation),
    ) {
        tokio::spawn(warm(app.clone(), request, epoch, cancellation));
    }
}

fn take_replenishment(
    generation: u64,
    succeeded: Option<bool>,
    stale: bool,
) -> Option<(u64, AiPolishRequest, CancellationToken)> {
    // Clipboard-only delivery is a success too; no paste is required.
    if succeeded != Some(true) || stale {
        return None;
    }
    with_lifecycle(generation, |recording| {
        if recording.cancellation.is_cancelled() {
            return None;
        }
        let (epoch, request) = recording.last_request.take()?;
        Some((epoch, request, recording.cancellation.clone()))
    })
    .flatten()
}

fn ready_to_warm(config: &crate::writing::EffectiveConfig) -> bool {
    !config.site_pending
}

async fn await_site_capture_if_pending(generation: u64, cancellation: &CancellationToken) {
    let deadline = tokio::time::Instant::now()
        + crate::context_capture::BUDGET
        + std::time::Duration::from_millis(20);
    let notifier = crate::recording::queue::site_capture_notifier();
    loop {
        if cancellation.is_cancelled()
            || super::audio::recording_generation_is_stale(generation)
            || !crate::recording::queue::browser_destination_state(generation).site_pending
        {
            return;
        }
        let notified = notifier.notified();
        // Recheck after registering the waiter so a notify right before `notified()` is not missed.
        if !crate::recording::queue::browser_destination_state(generation).site_pending {
            return;
        }
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => return,
            _ = tokio::time::sleep_until(deadline) => return,
            _ = notified => {},
        }
    }
}

pub(crate) async fn prefetch(app: AppHandle, expected_generation: u64) {
    // Snapshot the runtime barrier before reading settings or awaiting anything.
    let epoch = hot_spare_generation();
    let Some((generation, cancellation)) = with_lifecycle(expected_generation, |recording| {
        (expected_generation, recording.prefetch_cancellation.clone())
    }) else {
        return;
    };
    let Ok(ai) = super::ai::get_ai_settings(app.clone()).await else {
        return;
    };
    if !ai.enabled || ai.provider != PROVIDER_CLAUDE_CODE {
        return;
    }
    let ready = crate::ai::agent_cli::probe(&ai.provider, false).await.state
        == crate::ai::agent_cli::AgentCliProbeState::Ready;
    if !eligible(ai.enabled, &ai.provider, ready) {
        return;
    }
    let Ok(settings) = super::settings::get_settings(app.clone()).await else {
        return;
    };
    // The language the transcript will be in, which differs from the saved
    // choice when the source cannot honour it.
    let spoken = super::speech_language::normalize_for_active_source(
        &app,
        &settings.current_model_engine,
        &settings.current_model,
        &settings.speech_language,
    )
    .await;
    await_site_capture_if_pending(generation, &cancellation).await;
    if cancellation.is_cancelled() || super::audio::recording_generation_is_stale(generation) {
        return;
    }
    let Ok(config) = crate::writing::job_pipeline_config(
        &app,
        Some(crate::recording::take::TakeId::new(generation)),
    ) else {
        return;
    };
    if !ready_to_warm(&config) {
        return;
    }
    let Ok(writing) = crate::writing::vocabulary_scope::load(&app, Some(generation)) else {
        return;
    };
    let transcript_language = if settings.transcription_task
        == super::settings::TRANSCRIPTION_TASK_TRANSLATE_TO_ENGLISH
    {
        Some("en")
    } else if settings.speech_language == "auto" {
        None
    } else {
        Some(spoken.as_str())
    };
    let output_language =
        if config.final_text_language == super::settings::FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT {
            transcript_language.unwrap_or(super::settings::FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT)
        } else {
            config.final_text_language.as_str()
        };
    let context = crate::writing::smart_formatting_ai_context(&writing, transcript_language);
    let category = config.prompt_guidance();
    let assembled = crate::ai::polish::assemble_prompt_parts(
        &crate::ai::EnhancementOptions {
            preset: config.preset,
        },
        Some(output_language),
        transcript_language,
        context.as_deref(),
        category.as_deref(),
        crate::ai::keep_words::read(&app),
    )
    .with_spoken_punctuation(writing.spoken_punctuation)
    .with_disfluency_policy(crate::ai::polish::disfluency_policy(&app));
    let Ok(runtime) = super::ai::prepare_polish_runtime(&app, &ai.provider, &ai.model) else {
        return;
    };
    let request = AiPolishRequest {
        kind: Default::default(),
        max_output_tokens: None,
        provider_id: runtime.provider,
        model_id: runtime.model,
        reasoning_level: runtime.reasoning_level,
        fast_mode: runtime.fast_mode,
        input_text: String::new(),
        reference: None,
        indic: None,
        needs_output_language_transform: false,
        prompt: assembled.prompt,
        prompt_cache_prefix_len: Some(assembled.cache_prefix_len),
        timeout_ms: runtime.timeout_ms,
    };
    if super::audio::recording_generation_is_stale(generation) {
        return;
    }
    warm(app, request, epoch, cancellation).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> AiPolishRequest {
        AiPolishRequest {
            kind: Default::default(),
            max_output_tokens: None,
            provider_id: PROVIDER_CLAUDE_CODE.to_string(),
            model_id: "sonnet".to_string(),
            reasoning_level: None,
            fast_mode: false,
            input_text: "must not be retained".to_string(),
            reference: Some(crate::ai::context_reference::ContextReference::bounded(
                "private preceding text",
                "private selection",
                false,
            )),
            indic: None,
            needs_output_language_transform: false,
            prompt: "polish".to_string(),
            prompt_cache_prefix_len: None,
            timeout_ms: 1000,
        }
    }

    fn with_recording_lifecycle(future: impl Future<Output = ()>) {
        let _guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future);
    }

    fn child(name: &str) -> bool {
        const CHILD: &str = "VOICETYPR_AI_LIFECYCLE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "--exact",
                &format!("commands::ai_lifecycle::tests::{name}"),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("running 1 test"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    #[test]
    #[serial_test::serial]
    fn clipboard_success_replenishes_once_but_failures_and_stale_takes_do_not() {
        with_recording_lifecycle(async {
            let gen_id = crate::commands::audio::begin_recording_generation();
            recording_polish(gen_id, async { remember_request(&request()) }).await;
            assert!(take_replenishment(gen_id, None, false).is_none());
            assert!(take_replenishment(gen_id, Some(false), false).is_none());
            assert!(take_replenishment(gen_id, Some(true), true).is_none());
            assert!(take_replenishment(gen_id - 1, Some(true), false).is_none());
            let (_, remembered, _) = take_replenishment(gen_id, Some(true), false).unwrap();
            assert!(remembered.input_text.is_empty());
            assert!(remembered.reference.is_none());
            assert_eq!(remembered.prompt, "polish");
            assert!(take_replenishment(gen_id, Some(true), false).is_none());
            cancel_recording();
        });
    }

    #[test]
    #[serial_test::serial]
    fn cancelled_or_replaced_generation_cannot_polish_or_replenish() {
        with_recording_lifecycle(async {
            let first = crate::commands::audio::begin_recording_generation();
            let token = recording_polish(first, async {
                remember_request(&request());
                polish_cancellation()
            })
            .await;
            let second = crate::commands::audio::begin_recording_generation();
            assert!(token.is_cancelled());
            recording_polish(first, async {
                assert!(polish_cancellation().is_cancelled());
                remember_request(&request());
            })
            .await;
            assert!(take_replenishment(second, Some(true), false).is_none());
            recording_polish(second, async { remember_request(&request()) }).await;
            invalidate();
            assert!(take_replenishment(second, Some(true), false).is_none());
            cancel_recording();
            recording_polish(second, async {
                assert!(polish_cancellation().is_cancelled());
            })
            .await;
        });
    }
    #[test]
    fn warm_eligibility_requires_enabled_selected_ready_claude() {
        assert!(eligible(true, PROVIDER_CLAUDE_CODE, true));
        assert!(!eligible(false, PROVIDER_CLAUDE_CODE, true));
        assert!(!eligible(true, PROVIDER_CLAUDE_CODE, false));
        for provider in ["", "openai", "codex", "pi"] {
            assert!(!eligible(true, provider, true));
        }
    }

    #[test]
    fn cancellation_and_settings_barrier_reject_pending_warm() {
        assert!(warm_is_current(false, 7, 7));
        assert!(!warm_is_current(true, 7, 7));
        assert!(!warm_is_current(false, 7, 8));
        assert!(!warm_is_current(true, 7, 8));
    }

    #[test]
    fn warm_up_skips_when_site_capture_is_pending_and_wakes_on_completion() {
        if !child("warm_up_skips_when_site_capture_is_pending_and_wakes_on_completion") {
            return;
        }
        let pending_cfg = crate::writing::EffectiveConfig {
            preset: crate::ai::prompts::EnhancementPreset::CleanDictation,
            final_text_language: "same_as_transcript".into(),
            ai_effective: true,
            builtin_polish: false,
            local_light_ready: false,
            category_hint: Some(crate::writing::AppCategory::Browser),
            polish_destination: None,
            physical_category_hint: Some(crate::writing::AppCategory::Browser),
            site_pending: true,
            rule_guidance: crate::writing::RuleGuidance::Automatic,
        };
        assert!(
            !ready_to_warm(&pending_cfg),
            "warm-up must skip rather than warm an incompatible prompt while site capture is pending"
        );

        let ready_cfg = crate::writing::EffectiveConfig {
            site_pending: false,
            category_hint: Some(crate::writing::AppCategory::Email),
            ..pending_cfg
        };
        assert!(ready_to_warm(&ready_cfg));

        with_recording_lifecycle(async {
            let take = crate::recording::queue::test_take();
            let generation = take.generation();
            crate::recording::queue::set_hint(
                generation,
                crate::writing::ContextHint {
                    app_name: Some("Google Chrome".into()),
                    ..Default::default()
                },
            );
            crate::recording::queue::set_browser_destination(generation, true, true);
            assert!(crate::recording::queue::browser_destination_state(generation).site_pending);

            let token = CancellationToken::new();
            let waiter = tokio::spawn({
                let token = token.clone();
                async move { await_site_capture_if_pending(generation, &token).await }
            });

            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            assert!(!waiter.is_finished());

            crate::recording::queue::set_site_category(
                generation,
                Some(crate::writing::AppCategory::Email),
            );
            tokio::time::timeout(std::time::Duration::from_millis(200), waiter)
                .await
                .expect("waiter must wake immediately after site capture completes")
                .unwrap();

            let state = crate::recording::queue::browser_destination_state(generation);
            assert!(!state.site_pending);
            assert_eq!(
                state.site_category,
                Some(crate::writing::AppCategory::Email)
            );
            let resolved = crate::writing::browser_site::resolve_polish_category(
                false,
                crate::recording::queue::hint(generation).as_ref(),
                state,
            );
            assert_eq!(resolved, Some(crate::writing::AppCategory::Email));
        });
    }
}

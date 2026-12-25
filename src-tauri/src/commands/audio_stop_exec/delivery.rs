//! Writing, delivery, and history for a successful transcription.
use super::super::*;

pub(super) struct SuccessfulTranscriptionInput {
    pub saved_copy: UnrecordedCopy,
    pub app_for_process: AppHandle,
    pub transcription_for_process: TranscriptionResult,
    pub task_generation: u64,
    pub text_for_process: String,
    pub model_for_process: String,
    pub should_emit_enhancing_for_task: bool,
    pub recording_file_for_task: Option<String>,
    pub dictation_telemetry: DictationCompletionGuard,
    pub stop_requested: Instant,
}

pub(super) async fn process_successful_transcription(input: SuccessfulTranscriptionInput) {
    let SuccessfulTranscriptionInput {
        mut dictation_telemetry,
        mut saved_copy,
        app_for_process,
        transcription_for_process,
        task_generation,
        text_for_process,
        model_for_process,
        should_emit_enhancing_for_task,
        recording_file_for_task,
        stop_requested,
    } = input;
    let formatting_started = Instant::now();

    let mut usage_hits = Vec::new();
    // 1. Process the transcription and enhancement
    let mut pre_polish_text = None;
    let (final_text, mut writing_metadata, should_deliver, writing_succeeded) =
        match crate::commands::ai_lifecycle::recording_polish(
            task_generation,
            crate::writing::process_transcription_at(
                app_for_process.clone(),
                transcription_for_process.clone(),
                task_generation,
                crate::recording::queue::desktop_dictation(task_generation),
            ),
        )
        .await
        {
            Ok(writing_result) => {
                let writing_succeeded = writing_result.ai_error.is_none();
                if writing_succeeded && polish_was_guarded(&writing_result) {
                    crate::outcome::present(
                        &app_for_process,
                        crate::outcome::Scope::take(task_generation),
                        crate::outcome::Outcome::Note(Note::PolishSkipped {
                            reason: PolishReason::Guard,
                        }),
                    );
                }
                if let Some(error) = writing_result.ai_error.as_ref() {
                    crate::outcome::present(
                        &app_for_process,
                        crate::outcome::Scope::take(task_generation),
                        crate::outcome::Outcome::Note(island::polish_note(error)),
                    );
                    log::warn!(
                        "AI polish failed with {}; delivering deterministic text",
                        ai_failure_category(error)
                    );
                    if should_emit_enhancing_for_task {
                        emit_enhancing_failed(&app_for_process, error);
                    }

                    if is_ai_auth_error(error) && !crate::recording::headless::is(task_generation) {
                        let _ = emit_to_window(
                            &app_for_process,
                            "main",
                            "ai-enhancement-auth-error",
                            ai_auth_error_message(error),
                        );
                    }
                } else if should_emit_enhancing_for_task {
                    let _ = app_for_process.emit("enhancing-completed", ());
                }

                if writing_result.ai_applied {
                    log::info!("AI enhancement applied successfully");
                } else if !writing_result.polish_enabled {
                    log::debug!("AI enhancement is disabled, using original text");
                }
                let polish_outcome = classify_polish_outcome(
                    writing_result.polish_enabled,
                    // Long unpunctuated text is kept before any provider call.
                    writing_result.ai_error.as_ref().is_some_and(|error| {
                        !matches!(
                            error,
                            crate::ai::error::AiProviderError::OutputGuard(
                                crate::ai::output_guard::OutputGuardReason::LongUnpunctuated
                            )
                        )
                    }),
                    writing_result.ai_applied,
                    writing_result.mode,
                    writing_result.ai_execution.is_some(),
                );
                dictation_telemetry.facts.polish = polish_outcome;
                dictation_telemetry.writing(&writing_result.stage_timings);
                dictation_telemetry.facts.app_category = writing_result
                    .context_hint
                    .as_ref()
                    .map(crate::writing::classify)
                    .unwrap_or(dictation_telemetry.facts.app_category);
                let (provider_id, model_id) = writing_result
                    .ai_execution
                    .as_ref()
                    .map(|execution| (execution.provider_id.clone(), execution.model_id.clone()))
                    .unwrap_or_default();
                crate::product_analytics::capture_at(
                    crate::product_analytics::ProductEvent::PolishFinished {
                        outcome: polish_outcome,
                        preset: writing_result.mode.into(),
                        provider_id,
                        model_id,
                    },
                    task_generation,
                );
                let plan =
                    plan_desktop_writing_success(&transcription_for_process, &writing_result);
                let undo = writing_result.undo.as_ref();
                pre_polish_text = undo.and_then(|u| u.polish_text()).map(str::to_owned);
                usage_hits = writing_result.usage_hits;
                debug_assert_eq!(plan.save_history_entries, 1);
                (
                    plan.final_text,
                    plan.writing_metadata,
                    plan.should_deliver,
                    writing_succeeded,
                )
            }
            Err(crate::writing::WritingError::TranslationFailed {
                target_language, ..
            }) => {
                crate::outcome::present(
                    &app_for_process,
                    crate::outcome::Scope::take(task_generation),
                    crate::outcome::Outcome::Note(Note::TranslateFailed),
                );
                if should_emit_enhancing_for_task {
                    let _ = app_for_process.emit("enhancing-failed", ());
                }
                let plan = plan_translation_failure(&transcription_for_process, &target_language);
                (
                    plan.final_text,
                    plan.writing_metadata,
                    plan.should_deliver,
                    false,
                )
            }
            Err(crate::writing::WritingError::OutputLanguageRequiresAi) => {
                log::warn!("Formatting failed: Final output language requires AI enhancement or native translation");
                if should_emit_enhancing_for_task {
                    let _ = app_for_process.emit("enhancing-failed", ());
                }

                {
                    crate::outcome::present(
                        &app_for_process,
                        crate::outcome::Scope::take(task_generation),
                        crate::outcome::Outcome::Note(Note::PolishSkipped {
                            reason: PolishReason::Guard,
                        }),
                    );
                    (text_for_process.clone(), None, true, false)
                }
            }
            Err(crate::writing::WritingError::Config(e)) => {
                log::warn!("Formatting failed: {}", e);
                if should_emit_enhancing_for_task {
                    let _ = app_for_process.emit("enhancing-failed", ());
                }

                {
                    crate::outcome::present(
                        &app_for_process,
                        crate::outcome::Scope::take(task_generation),
                        crate::outcome::Outcome::Note(Note::PolishSkipped {
                            reason: PolishReason::Guard,
                        }),
                    );
                    (text_for_process.clone(), None, true, false)
                }
            }
        };
    dictation_telemetry.text_ready(&final_text);
    crate::recording::headless::since(task_generation, "formatting_ms", formatting_started);
    // PostHog formatting journey (telemetry funnel removed, plan 047).
    crate::product_analytics::capture_at(
        crate::product_analytics::ProductEvent::StageFinished {
            stage: crate::product_analytics::JourneyStage::Formatting,
            outcome: if writing_succeeded {
                crate::product_analytics::JourneyOutcome::Succeeded
            } else {
                crate::product_analytics::JourneyOutcome::Failed
            },
            duration_ms: formatting_started.elapsed().as_millis() as u64,
            engine: None,
        },
        task_generation,
    );

    // 2. Hide pill window first, then insert text with reduced delay
    let app_state = app_for_process.state::<AppState>();
    // Recheck (Race 3) after process_transcription: a cancel /
    // newer-generation arriving during the (long) AI-polish
    // await is invisible to the outer task's pre-delivery gate,
    // which already passed. Abort before ANY side effect: no
    // island feedback, no text insertion, no history; revoke audio.
    if delivery_aborted(
        app_state.is_take_cancelled(task_generation),
        task_generation,
    ) {
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
        log::info!(
            "Delivery discarded after enhancement (cancelled/stale gen={})",
            task_generation
        );
        if let Some(ref saved) = recording_file_for_task {
            revoke_saved_recording(&app_for_process, saved).await;
        }
        if crate::recording::queue::owns_pill(task_generation)
            && should_hide_pill(&app_for_process).await
        {
            if let Err(e) = crate::commands::window::hide_pill_widget(app_for_process.clone()).await
            {
                log::error!("Failed to hide pill window on discarded delivery: {}", e);
            }
        }
        update_recording_state_for(
            &app_for_process,
            Some(TakeId::new(task_generation)),
            RecordingState::Idle,
            None,
        );
        return;
    }

    // Text lands strictly in start order, and never while a newer take is on the mic.
    if !crate::recording::queue::wait_to_land(
        &app_for_process,
        task_generation,
        crate::recording::queue::Landing::Text,
    )
    .await
    {
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
        if let Some(ref saved) = recording_file_for_task {
            revoke_saved_recording(&app_for_process, saved).await;
        }
        update_recording_state_for(
            &app_for_process,
            Some(TakeId::new(task_generation)),
            RecordingState::Idle,
            None,
        );
        return;
    }
    dictation_telemetry.landing_permitted();
    // Now handle text insertion or clipboard copy based on auto_paste_transcription.
    // Missing setting keys default inside get_settings; actual settings-read failures fail closed
    // to avoid surprising paste into the wrong app.
    let auto_paste = match get_settings(app_for_process.clone()).await {
        Ok(settings) => settings.auto_paste_transcription,
        Err(error) => {
            log::error!("Failed to read auto-paste setting: {}", error);
            false
        }
    };
    // Nothing is pasted into a place this take did not start in.
    let held = crate::recording::queue::held_reason(task_generation, auto_paste && should_deliver);

    // Preserve focus-safe insertion ordering unless the native
    // pill is proven non-activating. Never show it for feedback.
    let mut pill_hidden = false;
    if held.is_none()
        && !crate::recording::headless::is(task_generation)
        && should_hide_pill(&app_for_process).await
        && !(should_deliver
            && crate::commands::pill_feedback::keep_visible_for_terminal(&app_for_process))
    {
        if let Some(window_manager) = app_state.get_window_manager() {
            match window_manager.hide_pill_window().await {
                Ok(hidden) => pill_hidden = hidden,
                Err(e) => log::error!("Failed to hide pill window: {}", e),
            }
        } else {
            log::error!("WindowManager not initialized");
        }
    }
    if let Some(settle) = focus_settle_after_hide(pill_hidden) {
        tokio::time::sleep(settle).await;
    }

    if !should_deliver {
        dictation_telemetry.fail(crate::commands::dictation_telemetry::FailureReason::NotDelivered);
        update_recording_state_for(
            &app_for_process,
            Some(TakeId::new(task_generation)),
            RecordingState::Idle,
            None,
        );
        return;
    }

    let mut delivery_journey = DeliveryJourneyGuard::new(task_generation);

    // Recheck (Race 3) IMMEDIATELY before text insertion: a
    // cancel arriving during the pill-hide / sleep / settings-
    // read window above must not paste stale/cancelled text.
    if delivery_aborted(
        app_state.is_take_cancelled(task_generation),
        task_generation,
    ) {
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
        log::info!(
            "Delivery discarded before insertion (cancelled/stale gen={})",
            task_generation
        );
        if let Some(ref saved) = recording_file_for_task {
            revoke_saved_recording(&app_for_process, saved).await;
        }
        update_recording_state_for(
            &app_for_process,
            Some(TakeId::new(task_generation)),
            RecordingState::Idle,
            None,
        );
        return;
    }

    if transcript_ready_cue_eligible(writing_succeeded, should_deliver)
        && crate::recording::delivery::has_insertable_text(&final_text)
        && !crate::recording::headless::is(task_generation)
    {
        let cue_committed = persist_if_current(&app_state, task_generation, || {
            crate::commands::audio_feedback::play_audio_feedback(
                &app_for_process,
                crate::commands::audio_feedback::AudioFeedbackCue::TranscriptReady,
            );
        });
        if cue_committed.is_none() {
            dictation_telemetry.facts.outcome =
                crate::product_analytics::DictationOutcome::Cancelled;
            log::info!(
                "Skipped transcript-ready cue for stale/cancelled generation {}",
                task_generation
            );
            if let Some(saved) = &recording_file_for_task {
                revoke_saved_recording(&app_for_process, saved).await;
            }
            update_recording_state_for(
                &app_for_process,
                Some(TakeId::new(task_generation)),
                RecordingState::Idle,
                None,
            );
            return;
        }
    }

    let polished = writing_metadata
        .as_ref()
        .is_some_and(|m| m.get("original_text").is_some());
    saved_copy.history = (cfg!(target_os = "windows") && auto_paste).then(Default::default);
    dictation_telemetry.delivery_started();
    let delivery = crate::recording::delivery::deliver_dictation(
        &app_for_process,
        task_generation,
        &final_text,
        polished,
        pre_polish_text.as_deref(),
        held,
        auto_paste,
        saved_copy.history.clone(),
        &mut dictation_telemetry,
    )
    .await;
    use crate::product_analytics::DictationPaste;
    use crate::recording::delivery::Delivery;
    dictation_telemetry.facts.delivery_outcome = delivery.analytics_outcome();
    let (delivered, paste, timing) = match delivery {
        Delivery::Discarded => {
            dictation_telemetry.facts.outcome =
                crate::product_analytics::DictationOutcome::Cancelled;
            if let Some(ref saved) = recording_file_for_task {
                revoke_saved_recording(&app_for_process, saved).await;
            }
            update_recording_state_for(
                &app_for_process,
                Some(TakeId::new(task_generation)),
                RecordingState::Idle,
                None,
            );
            return;
        }
        Delivery::Held => (true, DictationPaste::Skipped, None),
        Delivery::Written { ms } => (true, DictationPaste::Skipped, Some(("direct_write", ms))),
        Delivery::Pasted { posted, ms } => (
            true,
            if posted {
                DictationPaste::Succeeded
            } else {
                DictationPaste::Failed
            },
            Some(("auto_paste", ms)),
        ),
        Delivery::NoPermission { ms }
        | Delivery::PasteFailed { ms }
        | Delivery::PasteUncertain { ms } => {
            (false, DictationPaste::Failed, Some(("auto_paste", ms)))
        }
        Delivery::Copied { ms } => (true, DictationPaste::Skipped, Some(("clipboard", ms))),
        Delivery::CopyFailed { ms } => (false, DictationPaste::Skipped, Some(("clipboard", ms))),
        Delivery::Returned => (true, DictationPaste::Skipped, None),
        Delivery::NothingToInsert => (false, DictationPaste::Skipped, None),
    };
    crate::recording::headless::since(task_generation, "stop_to_text_ms", stop_requested);
    if delivery == Delivery::NothingToInsert {
        // Nothing was attempted, so the journey neither succeeded nor failed.
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Empty;
    } else if delivered {
        delivery_journey.mark_succeeded();
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Delivered;
    } else {
        delivery_journey.mark_failed();
        dictation_telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
        crate::telemetry::capture_error(
            "paste_failed",
            crate::telemetry::ErrorContext {
                generation: Some(task_generation),
                ..Default::default()
            },
        );
    }
    dictation_telemetry.facts.paste = paste;
    if let Some((method, insertion_ms)) = timing {
        log::info!(
            "transcription_stage_timing stage=insertion method={method} duration_ms={insertion_ms}"
        );
        record_insertion_timing(&mut writing_metadata, insertion_ms);
    }

    // Recheck (Race 3) IMMEDIATELY before history save: a cancel
    // arriving during text insertion must not persist a history
    // row (or reference a recording) for the cancelled/stale
    // dictation. Revoke any saved audio too.
    if !delivery.history_eligible(&app_state, task_generation) {
        if delivery == crate::recording::delivery::Delivery::Held {
            crate::recording::queue::recovery::dismiss_hidden(task_generation);
        }
        let revoked = saved_copy.revoke_unlinked_post();
        log::info!(
            "Delivery discarded before history save (cancelled/stale gen={})",
            task_generation
        );
        if let Some(saved) = recording_file_for_task.as_ref().filter(|_| !revoked) {
            revoke_saved_recording(&app_for_process, saved).await;
        }
        update_recording_state_for(
            &app_for_process,
            Some(TakeId::new(task_generation)),
            RecordingState::Idle,
            None,
        );
        return;
    }

    if delivered && writing_succeeded && !usage_hits.is_empty() {
        let handle = app_for_process.clone();
        tauri::async_runtime::spawn_blocking(move || {
            crate::writing::vocabulary_usage::record(&handle, usage_hits)
        });
    }
    crate::commands::ai_lifecycle::delivered_if_successful(
        &app_for_process,
        task_generation,
        delivery_journey.succeeded,
    );
    // 5. Save to history inside the take, before Idle, so the next
    // take cannot make a delivered dictation's save stale.
    let saved = save_transcription_with_recording_if_current(
        app_for_process.clone(),
        (task_generation, delivery),
        final_text.clone(),
        model_for_process.clone(),
        &mut saved_copy,
        writing_metadata.clone(),
    )
    .await;
    if let Some(saved) = &saved {
        dictation_telemetry.history_saved(saved.is_ok());
        crate::recording::delivery::present_failure(
            &app_for_process,
            task_generation,
            delivery,
            saved.is_ok(),
        );
    }
    match saved {
        Some(Ok(())) => {
            let _ = emit_to_window(&app_for_process, "main", "history-updated", ());
            log::debug!("Transcription saved to history successfully");
        }
        Some(Err(e)) => {
            log::error!("Failed to save transcription to history: {}", e);
            crate::telemetry::capture_error(
                "history_save_failed",
                crate::telemetry::ErrorContext {
                    generation: Some(task_generation),
                    ..Default::default()
                },
            );
        }
        None => {
            if delivery == crate::recording::delivery::Delivery::Held {
                crate::recording::queue::recovery::dismiss_hidden(task_generation);
            }
            log::info!(
                "Skipped history save for stale/cancelled generation {}",
                task_generation
            );
        }
    }

    // 6. Transition to idle state
    update_recording_state_for(
        &app_for_process,
        Some(TakeId::new(task_generation)),
        RecordingState::Idle,
        None,
    );
}

use super::*;

pub(super) async fn wait_with_budget(
    pending: &mut Pending,
    budget: Duration,
) -> Result<Output, Reason> {
    let result = pending.result.take().ok_or(Reason::Native)?;
    tokio::time::timeout(budget, result)
        .await
        .map_err(|_| Reason::Timeout)?
        .map_err(|_| Reason::Native)?
}

pub(super) async fn settle(
    pending: &mut Pending,
    matching: bool,
    cancelled: impl Fn() -> bool,
    budget: Duration,
) -> Result<Output, Reason> {
    if !matching {
        return Err(Reason::Mismatch);
    }
    if cancelled() {
        return Err(Reason::Cancelled);
    }
    if pending.stop.admitted.load(Ordering::Relaxed) == 0 {
        let reported = pending.result.as_mut().and_then(|r| r.try_recv().ok());
        return Err(match reported {
            Some(Err(reason)) => reason,
            _ => Reason::Short,
        });
    }
    let result = wait_with_budget(pending, budget).await;
    if cancelled() {
        Err(Reason::Cancelled)
    } else {
        result
    }
}

pub(crate) async fn finish<R: Runtime>(
    app: &AppHandle<R>,
    request: &TranscriptionRequest,
    active: &ActiveEngineSelection,
    job: &TranscriptionJob,
) -> Option<TranscriptionResult> {
    if request.source != TranscriptionSource::DesktopRecording {
        return None;
    }
    let QueueWait::Take(generation) = request.queue_wait else {
        return None;
    };
    let pending = with_record(generation, |r| {
        let t = r.eager_final.as_mut()?;
        if t.attempted {
            return None;
        }
        t.attempted = true;
        Some((
            t.key.take(),
            t.pending.take(),
            std::mem::take(&mut t.raw),
            t.post_roll_speech,
        ))
    })
    .flatten()?;
    let (Some(key), Some(mut pending), raw, post_roll_speech) = pending else {
        return None;
    };
    let lang = language(request.spoken_language.as_deref());
    let flag = match key.mode {
        Mode::Eager => STORE_FLAG,
        Mode::Overlap => OVERLAP_FLAG,
    };
    let enabled = app
        .store("settings")
        .ok()
        .and_then(|store| store.get(flag))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let matching = enabled
        && request.task == TranscriptionTask::Transcribe
        && match (&key.sidecar, active) {
            (Some(sidecar), ActiveEngineSelection::Parakeet { model_name }) => {
                // Speculation used ordinary gain and allowed blank retries.
                // A low-probability final must run its own unboosted decode.
                !crate::audio::normalizer::TAKE_LOW_SPEECH
                    .try_with(|low| *low)
                    .unwrap_or(false)
                    && sidecar.model == *model_name
                    && sidecar.language == request.spoken_language
                    && sidecar.vocabulary
                        == crate::transcription::executor::parakeet_options(
                            app, model_name, request, false, None,
                        )
                        .custom_vocabulary
            }
            (
                None,
                ActiveEngineSelection::Whisper {
                    model_name,
                    model_path,
                },
            ) => {
                (key.mode == Mode::Overlap || model_name == TURBO)
                    && key.model == *model_path
                    && request.audio_ctx.is_none()
                    && key.speed
                        == request.speed_mode_override.unwrap_or_else(|| {
                            crate::commands::settings::read_whisper_speed_mode(app)
                        })
                    && key.language == lang
                    && key.prompt == request.initial_prompt.as_deref().unwrap_or_default()
            }
            _ => false,
        };
    let output = match key.mode {
        Mode::Eager => {
            settle(
                &mut pending,
                matching,
                || request.cancellation.is_cancelled() || take::abandoned(generation),
                EAGER_WAIT,
            )
            .await
        }
        Mode::Overlap => {
            let stopped = || {
                if request.cancellation.is_cancelled() {
                    Some(Reason::Cancelled)
                } else {
                    take::abandoned(generation).then_some(Reason::Stale)
                }
            };
            let budget =
                crate::transcription::executor::watchdog_budget_for(&raw, &request.timeout);
            let checks = overlap::Checks {
                raw,
                post_roll_speech,
                silero: overlap::silero,
            };
            overlap::settle(&mut pending, matching, stopped, checks, budget).await
        }
    };
    let windows = pending.stop.windows.load(Ordering::Relaxed);
    let stages = pending.stop.stages.read();
    drop(pending);
    with_record(generation, |r| {
        if let Some(t) = r.eager_final.as_mut() {
            t.windows = windows;
            t.stages = stages;
            match &output {
                Ok(o) => {
                    t.reason = Reason::None;
                    t.tail = o.tail;
                }
                Err(e) => t.reason = *e,
            }
        }
    });
    let mut output = output.ok()?;
    if let Some(t) = output.sidecar.take() {
        return Some(crate::transcription::executor::parakeet_transcription(
            job, t.text, t.segments, t.language, t.audio_ms,
        ));
    }
    super::transcriber::record_attempt_backend("metal");
    let (text, segments) = delivered(&output, lang);
    let mut result = TranscriptionResult::new(job, text)
        .with_transcript_language(Some(lang.into()))
        .with_segments(segments)
        .with_audio_duration_ms(Some(output.samples as u64 / 16))
        .with_processing_duration_ms(Some(output.tail.as_millis() as u64));
    result.whisper_style_hint_sent = key.prompt.starts_with(crate::writing::WHISPER_STYLE_HINT);
    Some(result)
}

pub(super) fn delivered(output: &Output, lang: &str) -> (String, Vec<TranscriptionSegment>) {
    let segments = output
        .pieces
        .iter()
        .map(|native::Segment(text, start, end)| TranscriptionSegment {
            text: text.clone(),
            start_ms: u64::try_from(*start).ok().map(|x| x * 10),
            end_ms: u64::try_from(*end).ok().map(|x| x * 10),
            speaker_id: None,
        })
        .collect();
    (join(&output.pieces, lang), segments)
}

pub(super) fn join(pieces: &[native::Segment], language: &str) -> String {
    let joined = pieces
        .iter()
        .map(|native::Segment(text, ..)| text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    transcript_text::normalize_transcript_spacing_for_language(joined.trim(), Some(language))
        .into_owned()
}

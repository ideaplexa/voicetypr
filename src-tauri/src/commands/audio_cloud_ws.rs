//! Shared cloud stream tap. The provider owns protocol completion; this layer
//! wires it to the app. Preview ordering and whether a recording may use the
//! result instead of REST live in [`crate::cloud_stt::ws_handoff`].
use super::{
    emit_stream_event, emit_stream_event_with_display, route, RecordingConfig,
    TRANSCRIPTION_TASK_TRANSCRIBE,
};
use crate::audio::stream_tap::{StreamTapFinal, StreamTapSink, StreamTapSinkFactory};
use crate::cloud_stt::{
    assemblyai::ws as assemblyai_ws,
    deepgram_ws, gemini_ws,
    muse::ws as muse_ws,
    openai_ws, soniox_ws,
    ws_handoff::{stream_sink_eligible, CloudWsFinalRegistry, StreamEligibility, StreamOutcome},
    ws_session, CloudProvider,
};
use crate::commands::audio_preview_display::PreviewDisplayPolicy;
use crate::provider_capabilities::LiveOptIns;
use crate::transcription::stream::{StreamSessionGate, TranscriptionStreamEvent};
use once_cell::sync::Lazy;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use tauri::AppHandle;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// The app's one cloud WS-final handoff. Every [`CloudProvider::realtime`]
/// provider registers here (at most ONE cloud WS factory registers per recording).
pub(super) static CLOUD_WS_FINAL: Lazy<CloudWsFinalRegistry> = Lazy::new(CloudWsFinalRegistry::new);

/// See [`CloudWsFinalRegistry::take`].
pub(super) async fn take_cloud_ws_final(
    generation: u64,
    provider: CloudProvider,
) -> Option<String> {
    CLOUD_WS_FINAL.take(generation, provider).await
}

/// Only a usable final bypasses the executor. Keep the upload job unchanged.
pub(super) async fn resolve_or_upload<E>(
    job: &crate::transcription::TranscriptionJob,
    ws_text: Option<String>,
    upload: impl AsyncFnOnce() -> Result<crate::transcription::TranscriptionResult, E>,
) -> Result<crate::transcription::TranscriptionResult, E> {
    match ws_text {
        Some(text) => Ok(crate::transcription::TranscriptionResult::new(job, text)),
        None => upload().await,
    }
}

pub(crate) fn discard_cloud_final(generation: u64) {
    CLOUD_WS_FINAL.discard(generation);
}

struct CloudStreamSink {
    app: AppHandle,
    handle: Arc<ws_session::StreamHandle>,
    revoked: CancellationToken,
    /// Dropping it ends the revocation watcher.
    _watched: oneshot::Sender<()>,
    gate: Arc<Mutex<StreamSessionGate>>,
    outcome: StreamOutcome,
}

impl StreamTapSink for CloudStreamSink {
    fn send_frame(&mut self, samples: &[i16]) {
        if self.revoked.is_cancelled() {
            return;
        }
        if let Err(error) = self.handle.send_chunk(samples) {
            if self.outcome.show_preview {
                crate::commands::dictation_telemetry::preview_stream_failed(
                    self.outcome.session_id,
                );
            }
            log::warn!("Failed to enqueue cloud stream audio chunk: {error:?}");
        }
    }

    fn finalize(&mut self, dropped_frames: u64) -> Option<StreamTapFinal> {
        let result = tauri::async_runtime::block_on(self.handle.finalize());
        let session_id = self.outcome.session_id;
        self.outcome
            .finalize_result(
                result,
                dropped_frames,
                || crate::commands::dictation_telemetry::preview_stream_failed(session_id),
                |event| emit_stream_event(&self.app, &self.gate, event),
            )
            .map(StreamTapFinal::Text)
    }

    fn cancel(&mut self) {
        self.handle.cancel();
        self.outcome.cancel(|event| {
            emit_stream_event(&self.app, &self.gate, event);
        });
    }
}

/// [`stream_sink_eligible`] for the captured take.
#[allow(clippy::too_many_arguments)]
fn sink_eligible(
    provider: CloudProvider,
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    config: &RecordingConfig,
    has_key: bool,
    live_preview: bool,
    paragraphs: bool,
    opt_ins: LiveOptIns,
) -> bool {
    stream_sink_eligible(StreamEligibility {
        provider,
        streaming_tap_enabled,
        streaming_engine_enabled,
        engine: &config.current_engine,
        transcribing: config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE,
        speech_language: &config.speech_language,
        has_key,
        live_preview,
        paragraphs,
        opt_ins,
    })
}

/// Soniox's gate under the name `audio_tests.rs` exercises.
#[cfg(test)]
pub(super) fn soniox_stream_sink_eligible(
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    config: &RecordingConfig,
    has_key: bool,
) -> bool {
    sink_eligible(
        CloudProvider::Soniox,
        streaming_tap_enabled,
        streaming_engine_enabled,
        config,
        has_key,
        false,
        false,
        LiveOptIns::default(),
    )
}

/// Declared languages, primary first: trimmed, deduped case-insensitively,
/// `auto` omitted. Providers filter their own supported hint formats.
fn declared_languages(language: Option<&str>, spoken: &[String]) -> Vec<String> {
    let mut hints: Vec<String> = Vec::new();
    for code in language
        .into_iter()
        .chain(spoken.iter().map(String::as_str))
    {
        let code = code.trim();
        if !code.is_empty()
            && !code.eq_ignore_ascii_case("auto")
            && !hints.iter().any(|kept| kept.eq_ignore_ascii_case(code))
        {
            hints.push(code.to_string());
        }
    }
    hints
}

fn soniox_stream_config(
    api_key: String,
    sample_rate: u32,
    channels: u16,
    languages: &[String],
    context: Option<crate::writing::SonioxContext>,
) -> soniox_ws::SonioxStreamConfig {
    soniox_ws::SonioxStreamConfig {
        api_key,
        sample_rate,
        channels,
        language_hints: languages.to_vec(),
        context,
    }
}

fn gemini_stream_config(
    api_key: String,
    sample_rate: u32,
    channels: u16,
    languages: &[String],
    settings: Option<&crate::writing::WritingSettings>,
) -> gemini_ws::GeminiStreamConfig {
    // The curated upload model stays untouched for REST fallback.
    let mut stream = gemini_ws::GeminiStreamConfig::new(api_key, sample_rate, channels);
    if let Some(settings) = settings {
        stream.vocabulary = crate::writing::effective_vocabulary_terms(
            settings,
            languages.first().map(String::as_str),
        );
    }
    stream.languages = languages.to_vec();
    stream
}

pub(super) fn factory(
    app: &AppHandle,
    config: &RecordingConfig,
    tap: bool,
    engine: bool,
    display: Option<PreviewDisplayPolicy>,
    opt_ins: LiveOptIns,
    generation: u64,
) -> Option<StreamTapSinkFactory> {
    // `Some` when this take shows live words.
    let preview = display.is_some();
    let provider = CloudProvider::realtime(&config.current_engine, opt_ins, preview)?;
    let api_key = crate::secure_store::secure_get(app, provider.key_name())
        .ok()
        .flatten()?;
    // Only Deepgram's gate reads the paragraph option.
    let paragraphs = provider == CloudProvider::Deepgram
        && crate::commands::settings::read_transcript_paragraphs(app);
    if !sink_eligible(
        provider,
        tap,
        engine,
        config,
        !api_key.is_empty(),
        preview,
        paragraphs,
        opt_ins,
    ) {
        return None;
    }

    let revoked = crate::enterprise_policy::egress_token();
    if crate::enterprise_policy::current().blocks_cloud_stt() {
        return None;
    }
    // The factory is Fn, but only one sink can own this generation's final.
    let final_tx = Mutex::new(Some(CLOUD_WS_FINAL.register(
        generation,
        provider,
        crate::recording::take::abandoned,
    )));
    let app = app.clone();
    let language = config.speech_language.trim();
    let language = (!language.is_empty()).then(|| language.to_owned());
    // Gemini and Soniox accept multiple hints. Keep the resolved language first.
    let multi_language = matches!(provider, CloudProvider::Gemini | CloudProvider::Soniox)
        .then(|| declared_languages(language.as_deref(), &config.spoken_languages));
    Some(Arc::new(move |sample_rate, channels| {
        let gate = Arc::new(Mutex::new(StreamSessionGate::new(generation)));
        let revision = Arc::new(AtomicU64::new(0));
        let callback_app = app.clone();
        let callback_gate = gate.clone();
        let callback_display = display.clone();
        let callback_revision = revision.clone();
        let partial = move |committed, tentative| {
            if let Some(display) = &callback_display {
                emit_stream_event_with_display(
                    &callback_app,
                    &callback_gate,
                    TranscriptionStreamEvent::Partial {
                        session_id: generation,
                        revision: callback_revision.fetch_add(1, AtomicOrdering::SeqCst) + 1,
                        committed,
                        tentative,
                    },
                    display,
                );
            }
        };
        let settings = crate::writing::vocabulary_scope::load(&app, Some(generation)).ok();
        let api_key = api_key.clone();
        let language = language.clone();
        // Recheck the captured take and the live route after reading writing settings.
        let may_open = || {
            !revoked.is_cancelled()
                && !crate::enterprise_policy::current().blocks_cloud_stt()
                && route::may_open_cloud(&app, generation)
                && route::current_cloud(&app, provider)
        };
        let rt = tauri::async_runtime::handle();
        let handle = match provider {
            CloudProvider::Soniox => {
                let context = settings.as_ref().and_then(|settings| {
                    crate::writing::compile_soniox_context(settings, language.as_deref())
                });
                let language_hints = multi_language.clone().unwrap_or_default();
                if !may_open() {
                    return None;
                }
                soniox_ws::open_on(
                    rt.inner(),
                    soniox_stream_config(api_key, sample_rate, channels, &language_hints, context),
                    move |p| partial(p.committed, p.tentative),
                )
            }
            CloudProvider::Deepgram => {
                let keyterms = settings
                    .as_ref()
                    .map(|settings| {
                        crate::writing::compile_deepgram_keyterms(settings, language.as_deref())
                    })
                    .unwrap_or_default();
                if !may_open() {
                    return None;
                }
                deepgram_ws::open_on(
                    rt.inner(),
                    deepgram_ws::DeepgramStreamConfig {
                        api_key,
                        model: provider.selected_model(&app).id.to_string(),
                        sample_rate,
                        channels,
                        language,
                        keyterms,
                    },
                    move |p| partial(p.committed, p.tentative),
                )
            }
            CloudProvider::Muse => {
                let keywords = settings
                    .as_ref()
                    .map(|settings| {
                        crate::writing::effective_vocabulary_terms(settings, language.as_deref())
                    })
                    .unwrap_or_default();
                if !may_open() {
                    return None;
                }
                muse_ws::open_on(
                    rt.inner(),
                    muse_ws::MuseStreamConfig {
                        api_key,
                        endpoint: None,
                        sample_rate,
                        channels,
                        language,
                        keywords,
                    },
                    partial,
                )
            }
            CloudProvider::Gemini => {
                let stream = gemini_stream_config(
                    api_key,
                    sample_rate,
                    channels,
                    multi_language.as_deref()?,
                    settings.as_ref(),
                );
                if !may_open() {
                    return None;
                }
                gemini_ws::open_on(rt.inner(), stream, partial)
            }
            CloudProvider::Openai => {
                let keywords = settings
                    .as_ref()
                    .map(|settings| {
                        crate::writing::compile_openai_keywords(settings, language.as_deref())
                    })
                    .unwrap_or_default();
                if !may_open() {
                    return None;
                }
                let mut stream = openai_ws::OpenAiStreamConfig::new(api_key, sample_rate, channels);
                stream.languages = language.into_iter().collect();
                stream.keywords = keywords;
                openai_ws::open_on(rt.inner(), stream, partial)
            }
            CloudProvider::AssemblyAi => {
                let keyterms = settings
                    .as_ref()
                    .map(|settings| {
                        crate::writing::compile_assemblyai_ws_keyterms(
                            settings,
                            language.as_deref(),
                        )
                    })
                    .unwrap_or_default();
                let stream_language = language
                    .as_deref()
                    .and_then(crate::cloud_stt::assemblyai::normalize_streaming_language);
                if !may_open() {
                    return None;
                }
                assemblyai_ws::open_on(
                    rt.inner(),
                    assemblyai_ws::AssemblyAiStreamConfig {
                        api_key,
                        endpoint: None,
                        model: provider.selected_model(&app).id.to_string(),
                        sample_rate,
                        channels,
                        language: stream_language,
                        keyterms,
                    },
                    partial,
                )
            }
            _ => return None,
        };
        // Turning Local-Only Mode on aborts the socket and its queued audio.
        let handle = Arc::new(handle);
        let (watched, sink_dropped) = oneshot::channel::<()>();
        let (open, stream) = (revoked.clone(), Arc::downgrade(&handle));
        rt.inner().spawn(async move {
            let ended = crate::enterprise_policy::unless_revoked(&open, sink_dropped).await;
            if ended.is_none() {
                if let Some(stream) = stream.upgrade() {
                    stream.cancel();
                }
            }
        });
        crate::commands::dictation_telemetry::stream_opened(generation, provider);
        if preview {
            emit_stream_event(
                &app,
                &gate,
                TranscriptionStreamEvent::Started {
                    session_id: generation,
                    engine: provider.id().to_owned(),
                    revision: 0,
                },
            );
        }
        Some(Box::new(CloudStreamSink {
            app: app.clone(),
            handle,
            revoked: revoked.clone(),
            _watched: watched,
            gate,
            outcome: StreamOutcome {
                session_id: generation,
                revision,
                show_preview: preview,
                final_tx: final_tx.lock().unwrap().take(),
            },
        }) as Box<dyn StreamTapSink>)
    }))
}

#[cfg(test)]
#[path = "audio_cloud_ws_tests.rs"]
mod audio_cloud_ws_tests;

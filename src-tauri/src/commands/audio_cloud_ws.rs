//! Shared cloud stream tap. The provider owns protocol completion; this layer
//! owns preview ordering and whether a recording may use the result instead of REST.
use super::{
    emit_stream_event, emit_stream_event_with_display, route, RecordingConfig,
    TRANSCRIPTION_TASK_TRANSCRIBE,
};
use crate::audio::stream_tap::{StreamTapFinal, StreamTapSink, StreamTapSinkFactory};
use crate::cloud_stt::{
    assemblyai::ws as assemblyai_ws, common::SttError, deepgram_ws, muse::ws as muse_ws, openai_ws,
    soniox_ws, ws_session, CloudProvider,
};
use crate::commands::audio_preview_display::PreviewDisplayPolicy;
use crate::transcription::stream::{StreamSessionGate, TranscriptionStreamEvent};
use once_cell::sync::Lazy;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use tauri::AppHandle;
use tokio::sync::oneshot;

impl CloudProvider {
    /// The one list of cloud providers a recording may stream to. OpenAI's live
    /// model bills far above its upload model, so it streams only when the take
    /// is `openai_live` (see [`openai_live`](Self::openai_live)).
    pub(crate) fn realtime(engine: &str, openai_live: bool) -> Option<Self> {
        let provider = Self::from_id(engine)?;
        let streams = match provider {
            Self::Soniox | Self::Deepgram | Self::Muse | Self::AssemblyAi => true,
            Self::Openai => openai_live,
            Self::Groq | Self::Cohere | Self::Gemini => false,
        };
        streams.then_some(provider)
    }

    /// Both the saved opt-in and Real-time words are needed.
    pub(crate) fn openai_live(opted_in: bool, live_preview: bool) -> bool {
        opted_in && live_preview
    }

    /// Whether a take of this provider can have left a WS final to collect.
    pub(crate) fn can_stream(self) -> bool {
        Self::realtime(self.id(), true).is_some()
    }
}

/// Generation-keyed handoff of the cloud WS-final text from the (detached)
/// stream-tap worker to the transcription task. The tap worker resolves the oneshot
/// when its WS finalize completes; the transcription task awaits it
/// ([`take_cloud_ws_final`]) to take WS authority before falling back to REST-on-WAV.
/// A map, NOT a single slot (Codex 043b finding): a delayed older task must only ever
/// remove ITS OWN generation's entry — never consume-and-discard a newer recording's
/// receiver. Only abandoned older entries can be pruned; queued takes still need theirs.
/// Each entry records the provider that streamed it, so a mid-recording provider
/// switch can never hand one provider's text to another provider's task.
type CloudWsFinalMap =
    std::collections::HashMap<u64, (CloudProvider, oneshot::Receiver<Result<String, SttError>>)>;
pub(super) static CLOUD_WS_FINAL: Lazy<Mutex<CloudWsFinalMap>> =
    Lazy::new(|| Mutex::new(std::collections::HashMap::new()));

fn register(generation: u64, provider: CloudProvider) -> oneshot::Sender<Result<String, SttError>> {
    let (tx, rx) = oneshot::channel();
    let mut map = CLOUD_WS_FINAL.lock().unwrap();
    map.retain(|&older, _| older >= generation || !crate::recording::take::abandoned(older));
    map.insert(generation, (provider, rx));
    tx
}

/// Take the cloud WS-final receiver for `generation` (if one was registered) and
/// await it, bounded by 4s (covers the sink's 3s WS drain + scheduling slack). Returns
/// the authoritative text only when the WS path produced non-empty text; every other
/// outcome (no entry, WS error, empty text, timeout) returns `None` so the caller
/// falls back to REST-on-WAV. Engine-agnostic: every [`CloudProvider::realtime`]
/// provider registers its WS-final here (at most ONE cloud WS factory registers per recording).
///
/// Removes ONLY this generation's entry — a delayed older task can never
/// consume-and-discard a newer recording's receiver (Codex 043b finding); pruning of
/// stale generations happens at registration instead.
pub(super) async fn take_cloud_ws_final(
    generation: u64,
    provider: CloudProvider,
) -> Option<String> {
    let (streamed_by, rx) = CLOUD_WS_FINAL.lock().unwrap().remove(&generation)?;
    if streamed_by != provider {
        log::info!(
            "Cloud WS final came from {streamed_by:?} but {provider:?} is transcribing; falling back to REST-on-WAV"
        );
        return None;
    }
    match tokio::time::timeout(std::time::Duration::from_secs(4), rx).await {
        Ok(Ok(Ok(text))) if !text.trim().is_empty() => Some(text),
        Ok(Ok(Ok(_))) => {
            log::info!("Cloud WS final was empty; falling back to REST-on-WAV");
            None
        }
        Ok(Ok(Err(error))) => {
            log::info!("Cloud WS final errored ({error:?}); falling back to REST-on-WAV");
            None
        }
        Ok(Err(_)) => {
            // Sender dropped (cancel path) — resolves immediately, no 4s wait.
            log::info!("Cloud WS final sender dropped; falling back to REST-on-WAV");
            None
        }
        Err(_) => {
            log::warn!("Cloud WS final timed out (4s); falling back to REST-on-WAV");
            None
        }
    }
}

pub(crate) fn discard_cloud_final(generation: u64) {
    CLOUD_WS_FINAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&generation);
}

struct CloudStreamSink {
    app: AppHandle,
    handle: ws_session::StreamHandle,
    gate: Arc<Mutex<StreamSessionGate>>,
    outcome: StreamOutcome,
}

struct StreamOutcome {
    session_id: u64,
    revision: Arc<AtomicU64>,
    show_preview: bool,
    /// Resolved when the WS finalize completes (on the detached tap worker); the
    /// transcription task awaits it ([`take_cloud_ws_final`]) to take WS authority.
    final_tx: Option<oneshot::Sender<Result<String, SttError>>>,
}

impl StreamOutcome {
    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, AtomicOrdering::SeqCst) + 1
    }

    fn emit(
        &self,
        event: TranscriptionStreamEvent,
        emit: &mut impl FnMut(TranscriptionStreamEvent),
    ) {
        if self.show_preview {
            emit(event);
        }
    }

    fn finalize_result(
        &mut self,
        result: Result<String, SttError>,
        dropped_frames: u64,
        mut emit: impl FnMut(TranscriptionStreamEvent),
    ) -> Option<String> {
        match result {
            Ok(text) => {
                self.emit(
                    TranscriptionStreamEvent::Final {
                        session_id: self.session_id,
                        revision: self.next_revision(),
                        text: text.clone(),
                        model: None,
                        transcript_language: None,
                        duration_ms: None,
                    },
                    &mut emit,
                );
                // Hand WS authority to the transcription task. The receiver is
                // single-use; resolving after it was already consumed is a no-op.
                // Dropped RT frames invalidate authority (Codex 043b finding): the
                // stream saw incomplete audio, so the complete-WAV REST fallback owns
                // the pasted result. The Final above stays — it's cosmetic preview,
                // same stance as Whisper's decode-ahead final vs its batch decode.
                if let Some(tx) = self.final_tx.take() {
                    if dropped_frames > 0 {
                        log::warn!(
                            "Cloud WS authority invalidated: {dropped_frames} RT frames dropped; falling back to REST-on-WAV"
                        );
                        let _ = tx.send(Err(SttError::Network));
                    } else {
                        let _ = tx.send(Ok(text.clone()));
                    }
                }
                Some(text)
            }
            Err(error) => {
                // WS failed: emit Error; the transcription task falls back to REST-on-WAV.
                if self.show_preview {
                    crate::commands::dictation_telemetry::preview_stream_failed(self.session_id);
                }
                self.emit(
                    TranscriptionStreamEvent::Error {
                        session_id: self.session_id,
                        revision: self.next_revision(),
                        error: format!("{error:?}"),
                    },
                    &mut emit,
                );
                log::warn!("Cloud stream finalize failed: {error:?}");
                if let Some(tx) = self.final_tx.take() {
                    let _ = tx.send(Err(error));
                }
                None
            }
        }
    }

    fn cancel(&mut self, mut emit: impl FnMut(TranscriptionStreamEvent)) {
        // Drop the sender so a waiting receiver resolves immediately (oneshot close)
        // instead of waiting for the finalize/timeout path.
        self.final_tx.take();
        self.emit(
            TranscriptionStreamEvent::Cancelled {
                session_id: self.session_id,
                revision: self.next_revision(),
            },
            &mut emit,
        );
    }
}

impl StreamTapSink for CloudStreamSink {
    fn send_frame(&mut self, samples: &[i16]) {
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
        self.outcome
            .finalize_result(result, dropped_frames, |event| {
                emit_stream_event(&self.app, &self.gate, event);
            })
            .map(StreamTapFinal::Text)
    }

    fn cancel(&mut self) {
        self.handle.cancel();
        self.outcome.cancel(|event| {
            emit_stream_event(&self.app, &self.gate, event);
        });
    }
}

/// Pure eligibility gate for Soniox realtime WS, including regular dictation.
pub(super) fn soniox_stream_sink_eligible(
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    config: &RecordingConfig,
    has_key: bool,
) -> bool {
    streaming_tap_enabled
        && streaming_engine_enabled
        && config.current_engine == "soniox"
        && config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE
        && has_key
}

/// Pure eligibility gate for Muse realtime WS, mirroring Soniox: regular
/// dictation and live preview both stream whenever the tap/engine gates are on.
pub(super) fn muse_stream_sink_eligible(
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    config: &RecordingConfig,
    has_key: bool,
) -> bool {
    streaming_tap_enabled
        && streaming_engine_enabled
        && config.current_engine == "muse"
        && config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE
        && has_key
}

/// Pure eligibility gate for Deepgram realtime WS. Paragraphs exist only on
/// Deepgram's upload path, so regular dictation keeps that path while the
/// paragraph option is on. Live preview always streams.
pub(super) fn deepgram_stream_sink_eligible(
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    config: &RecordingConfig,
    has_key: bool,
    live_preview: bool,
    paragraphs: bool,
) -> bool {
    streaming_tap_enabled
        && streaming_engine_enabled
        && config.current_engine == "deepgram"
        && config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE
        && has_key
        && (live_preview || !paragraphs)
}

/// Pure eligibility gate for OpenAI realtime WS. `openai_live` carries the
/// saved opt-in and Real-time words for this take.
pub(super) fn openai_stream_sink_eligible(
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    config: &RecordingConfig,
    has_key: bool,
    openai_live: bool,
) -> bool {
    streaming_tap_enabled
        && streaming_engine_enabled
        && config.current_engine == "openai"
        && config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE
        && has_key
        && openai_live
}

/// Pure eligibility gate for AssemblyAI realtime WS. Its 3.7 realtime models
/// cover 32 languages and natively detect/code-switch when no single language
/// is selected; unsupported languages route through broader REST.
pub(super) fn assemblyai_stream_sink_eligible(
    streaming_tap_enabled: bool,
    streaming_engine_enabled: bool,
    config: &RecordingConfig,
    has_key: bool,
) -> bool {
    streaming_tap_enabled
        && streaming_engine_enabled
        && config.current_engine == "assemblyai"
        && config.transcription_task == TRANSCRIPTION_TASK_TRANSCRIBE
        && has_key
        && (crate::cloud_stt::assemblyai::uses_streaming_language_detection(
            &config.speech_language,
        ) || crate::cloud_stt::assemblyai::supports_streaming_language(&config.speech_language))
}

pub(super) fn factory(
    app: &AppHandle,
    config: &RecordingConfig,
    tap: bool,
    engine: bool,
    display: Option<PreviewDisplayPolicy>,
    openai_live: bool,
    generation: u64,
) -> Option<StreamTapSinkFactory> {
    // `Some` when this take shows live words.
    let preview = display.is_some();
    let provider = CloudProvider::realtime(&config.current_engine, openai_live)?;
    let api_key = crate::secure_store::secure_get(app, provider.key_name())
        .ok()
        .flatten()?;
    if provider == CloudProvider::Soniox
        && !soniox_stream_sink_eligible(tap, engine, config, !api_key.is_empty())
    {
        return None;
    }
    if provider == CloudProvider::Deepgram
        && !deepgram_stream_sink_eligible(
            tap,
            engine,
            config,
            !api_key.is_empty(),
            preview,
            crate::commands::settings::read_transcript_paragraphs(app),
        )
    {
        return None;
    }
    if provider == CloudProvider::Muse
        && !muse_stream_sink_eligible(tap, engine, config, !api_key.is_empty())
    {
        return None;
    }
    if provider == CloudProvider::AssemblyAi
        && !assemblyai_stream_sink_eligible(tap, engine, config, !api_key.is_empty())
    {
        return None;
    }

    if provider == CloudProvider::Openai
        && !openai_stream_sink_eligible(tap, engine, config, !api_key.is_empty(), openai_live)
    {
        return None;
    }

    // The factory is Fn, but only one sink can own this generation's final.
    let final_tx = Mutex::new(Some(register(generation, provider)));
    let app = app.clone();
    let language = config.speech_language.trim();
    let language = (!language.is_empty()).then(|| language.to_owned());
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
        let may_open =
            || route::may_open_cloud(&app, generation) && route::current_cloud(&app, provider);
        let handle = match provider {
            CloudProvider::Soniox => {
                let context = settings.as_ref().and_then(|settings| {
                    crate::writing::compile_soniox_context(settings, language.as_deref())
                });
                let language_hints = language.into_iter().collect();
                if !may_open() {
                    return None;
                }
                soniox_ws::open(
                    soniox_ws::SonioxStreamConfig {
                        api_key,
                        sample_rate,
                        channels,
                        language_hints,
                        context,
                    },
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
                deepgram_ws::open(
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
                muse_ws::open(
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
                openai_ws::open(stream, partial)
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
                assemblyai_ws::open(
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

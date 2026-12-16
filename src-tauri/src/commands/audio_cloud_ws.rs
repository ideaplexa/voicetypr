//! Shared cloud stream tap. The provider owns protocol completion; this layer
//! owns preview ordering and whether a recording may use the result instead of REST.
use super::{emit_stream_event, route, RecordingConfig, TRANSCRIPTION_TASK_TRANSCRIBE};
use crate::audio::stream_tap::{StreamTapFinal, StreamTapSink, StreamTapSinkFactory};
use crate::cloud_stt::{common::SttError, deepgram_ws, soniox_ws, ws_session, CloudProvider};
use crate::transcription::stream::{StreamSessionGate, TranscriptionStreamEvent};
use once_cell::sync::Lazy;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use tauri::AppHandle;
use tokio::sync::oneshot;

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
/// falls back to REST-on-WAV. Engine-agnostic: Soniox and Deepgram both register
/// their WS-final here (at most ONE cloud WS factory registers per recording).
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

pub(super) fn factory(
    app: &AppHandle,
    config: &RecordingConfig,
    tap: bool,
    engine: bool,
    preview: bool,
    generation: u64,
) -> Option<StreamTapSinkFactory> {
    let provider = match config.current_engine.as_str() {
        "soniox" => CloudProvider::Soniox,
        "deepgram" if tap && engine && preview => CloudProvider::Deepgram,
        _ => return None,
    };
    let api_key = crate::secure_store::secure_get(app, provider.key_name())
        .ok()
        .flatten()?;
    if provider == CloudProvider::Soniox
        && !soniox_stream_sink_eligible(tap, engine, config, !api_key.is_empty())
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
        let callback_revision = revision.clone();
        let partial = move |committed, tentative| {
            if preview {
                emit_stream_event(
                    &callback_app,
                    &callback_gate,
                    TranscriptionStreamEvent::Partial {
                        session_id: generation,
                        revision: callback_revision.fetch_add(1, AtomicOrdering::SeqCst) + 1,
                        committed,
                        tentative,
                    },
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
mod tests {
    use super::*;
    // ── Cloud WS-final authority (plans 043b + 044) ──────────────────────
    // All tests below touch the global CLOUD_WS_FINAL map, so they serialize and
    // use disjoint generation keys as belt-and-braces.
    static CLOUD_WS_FINAL_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn insert_ws_final(generation: u64, rx: oneshot::Receiver<Result<String, SttError>>) {
        super::CLOUD_WS_FINAL
            .lock()
            .unwrap()
            .insert(generation, (CloudProvider::Soniox, rx));
    }

    #[tokio::test]
    async fn ws_final_returns_text_on_matching_generation() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(Ok("hello".to_string()));
        insert_ws_final(42, rx);
        let result = super::take_cloud_ws_final(42, CloudProvider::Soniox).await;
        assert_eq!(result.as_deref(), Some("hello"));
        // Entry consumed by take.
        assert!(!super::CLOUD_WS_FINAL.lock().unwrap().contains_key(&42));
    }

    #[tokio::test]
    async fn ws_final_mismatched_take_never_consumes_another_generations_entry() {
        // Codex 043b finding: a delayed OLDER task must not consume-and-discard a
        // NEWER recording's receiver. take(200) leaves generation 100's entry alone.
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = oneshot::channel();
        insert_ws_final(100, rx);
        assert_eq!(
            super::take_cloud_ws_final(200, CloudProvider::Soniox).await,
            None
        );
        assert!(
            super::CLOUD_WS_FINAL.lock().unwrap().contains_key(&100),
            "generation 100's receiver must survive a mismatched take"
        );
        // And generation 100 can still take its own WS final afterwards.
        let _ = tx.send(Ok("still mine".to_string()));
        assert_eq!(
            super::take_cloud_ws_final(100, CloudProvider::Soniox)
                .await
                .as_deref(),
            Some("still mine")
        );
    }

    #[tokio::test]
    async fn ws_final_none_on_error_result() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(Err(SttError::Network));
        insert_ws_final(7, rx);
        assert_eq!(
            super::take_cloud_ws_final(7, CloudProvider::Soniox).await,
            None
        );
    }

    #[tokio::test]
    async fn ws_final_none_on_whitespace_only_text() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(Ok("   ".to_string()));
        insert_ws_final(9, rx);
        assert_eq!(
            super::take_cloud_ws_final(9, CloudProvider::Soniox).await,
            None
        );
    }

    #[tokio::test]
    async fn ws_final_from_another_provider_is_rejected() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(Ok("soniox text".to_string()));
        insert_ws_final(13, rx);
        assert_eq!(
            super::take_cloud_ws_final(13, CloudProvider::Deepgram).await,
            None
        );
        assert!(!super::CLOUD_WS_FINAL.lock().unwrap().contains_key(&13));
    }

    #[tokio::test]
    async fn ws_final_none_quickly_when_sender_dropped() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = oneshot::channel();
        insert_ws_final(11, rx);
        drop(tx);
        let start = std::time::Instant::now();
        let result = super::take_cloud_ws_final(11, CloudProvider::Soniox).await;
        let elapsed = start.elapsed();
        assert_eq!(result, None);
        // oneshot close resolves immediately — must NOT wait the full 4s timeout.
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "ws_final took {elapsed:?} on dropped sender; expected near-instant"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn handoff_timeout_rejects_late_final() {
        let _guard = CLOUD_WS_FINAL_GUARD.lock().await;
        let (tx, rx) = oneshot::channel();
        insert_ws_final(301, rx);
        let start = tokio::time::Instant::now();
        assert_eq!(take_cloud_ws_final(301, CloudProvider::Soniox).await, None);
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(4));
        assert!(tx.send(Ok("late".into())).is_err());
    }

    #[test]
    fn dropped_frames_allow_only_a_cosmetic_final_after_partial_revisions() {
        let (tx, mut rx) = oneshot::channel();
        let mut outcome = StreamOutcome {
            session_id: 17,
            revision: Arc::new(AtomicU64::new(4)),
            show_preview: true,
            final_tx: Some(tx),
        };
        let mut events = Vec::new();
        outcome.finalize_result(Ok("prefix".into()), 1, |event| events.push(event));
        assert!(matches!(
            events.as_slice(),
            [TranscriptionStreamEvent::Final {
                session_id: 17,
                revision: 5,
                ..
            }]
        ));
        assert!(matches!(rx.try_recv(), Ok(Err(SttError::Network))));
    }

    #[test]
    fn cloud_stream_sink_without_preview_resolves_final_without_events() {
        let (tx, mut rx) = oneshot::channel();
        let mut outcome = StreamOutcome {
            session_id: 1,
            revision: Arc::new(AtomicU64::new(0)),
            show_preview: false,
            final_tx: Some(tx),
        };
        let mut events = Vec::new();
        assert_eq!(
            outcome.finalize_result(Ok("hello".to_string()), 0, |event| events.push(event)),
            Some("hello".to_string())
        );
        assert_eq!(rx.try_recv().unwrap().unwrap(), "hello");
        assert!(events.is_empty());

        let (tx, mut rx) = oneshot::channel();
        outcome.final_tx = Some(tx);
        assert_eq!(
            outcome.finalize_result(Ok("incomplete".to_string()), 1, |event| events.push(event)),
            Some("incomplete".to_string())
        );
        assert!(rx.try_recv().unwrap().is_err());
        assert!(events.is_empty());

        let (tx, mut rx) = oneshot::channel();
        outcome.final_tx = Some(tx);
        assert_eq!(
            outcome.finalize_result(Err(SttError::Network), 0, |event| events.push(event),),
            None
        );
        assert!(rx.try_recv().unwrap().is_err());
        assert!(events.is_empty());

        let (tx, mut rx) = oneshot::channel();
        outcome.final_tx = Some(tx);
        outcome.cancel(|event| events.push(event));
        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert!(events.is_empty());
    }

    #[test]
    fn cloud_stream_sink_with_preview_keeps_final_error_cancelled_events() {
        use crate::transcription::stream::TranscriptionStreamEvent;

        let (tx, mut rx) = oneshot::channel();
        let mut outcome = StreamOutcome {
            session_id: 1,
            revision: Arc::new(AtomicU64::new(0)),
            show_preview: true,
            final_tx: Some(tx),
        };
        let mut events = Vec::new();
        outcome.finalize_result(Ok("hello".to_string()), 0, |event| events.push(event));
        assert_eq!(rx.try_recv().unwrap().unwrap(), "hello");
        assert!(matches!(events[0], TranscriptionStreamEvent::Final { .. }));

        let (tx, mut rx) = oneshot::channel();
        outcome.final_tx = Some(tx);
        outcome.finalize_result(Err(SttError::Network), 0, |event| events.push(event));
        assert!(rx.try_recv().unwrap().is_err());
        assert!(matches!(events[1], TranscriptionStreamEvent::Error { .. }));

        outcome.cancel(|event| events.push(event));
        assert!(matches!(
            events[2],
            TranscriptionStreamEvent::Cancelled { .. }
        ));
    }
}

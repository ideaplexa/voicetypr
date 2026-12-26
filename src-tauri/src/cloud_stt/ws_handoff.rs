//! Cloud WS-final handoff: which providers may stream, how a finished stream
//! resolves, and when its text may replace REST-on-WAV. Deliberately free of
//! app handles and global state; `commands/audio_cloud_ws.rs` wires it up.

use super::{common::SttError, CloudProvider};
use crate::provider_capabilities::{effective_stream_capabilities, LiveOptIns, ProviderEngine};
use crate::transcription::stream::TranscriptionStreamEvent;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

/// How long a take waits for its WS final. Covers the sink's 3s WS drain plus
/// scheduling slack.
const FINAL_AWAIT_TIMEOUT: Duration = Duration::from_secs(4);

impl CloudProvider {
    /// Separately billed models require both consent and a live preview.
    pub(crate) fn realtime(engine: &str, opt_ins: LiveOptIns, preview: bool) -> Option<Self> {
        Self::from_id(engine).filter(|provider| provider.streams("auto", opt_ins, preview))
    }

    fn streams(self, language: &str, opt_ins: LiveOptIns, preview: bool) -> bool {
        ProviderEngine::from_engine_str(self.id()).is_some_and(|engine| {
            let os = std::env::consts::OS;
            let consent = if preview {
                opt_ins
            } else {
                LiveOptIns::default()
            };
            effective_stream_capabilities(engine, "", language, os, consent).supports_streaming
        })
    }

    /// Whether a take of this provider can have left a WS final to collect.
    pub(crate) fn can_stream(self) -> bool {
        Self::realtime(
            self.id(),
            LiveOptIns {
                openai: true,
                gemini: true,
            },
            true,
        )
        .is_some()
    }
}

/// What decides whether a take opens a stream sink.
#[derive(Clone, Copy)]
pub(crate) struct StreamEligibility<'a> {
    pub(crate) provider: CloudProvider,
    pub(crate) streaming_tap_enabled: bool,
    pub(crate) streaming_engine_enabled: bool,
    /// The take's engine id; it must be `provider`'s.
    pub(crate) engine: &'a str,
    /// The take transcribes rather than translates.
    pub(crate) transcribing: bool,
    pub(crate) speech_language: &'a str,
    pub(crate) has_key: bool,
    /// This take shows live words.
    pub(crate) live_preview: bool,
    /// Deepgram's paragraph option.
    pub(crate) paragraphs: bool,
    pub(crate) opt_ins: LiveOptIns,
}

/// Pure eligibility gate for a provider's realtime WS. Regular dictation and
/// live preview both stream whenever the tap/engine gates are on, except:
/// - Deepgram: paragraphs exist only on its upload path, so regular dictation
///   keeps that path while the paragraph option is on. Live preview always streams.
/// - OpenAI and Gemini: only with the saved opt-in and Real-time words.
/// - AssemblyAI: its 3.7 realtime models cover 32 languages and natively
///   detect/code-switch when no single language is selected; unsupported
///   languages route through broader REST.
pub(crate) fn stream_sink_eligible(take: StreamEligibility<'_>) -> bool {
    let paragraphs_need_upload =
        take.provider == CloudProvider::Deepgram && !take.live_preview && take.paragraphs;
    let provider_allows =
        take.provider
            .streams(take.speech_language, take.opt_ins, take.live_preview)
            && !paragraphs_need_upload;
    take.streaming_tap_enabled
        && take.streaming_engine_enabled
        && take.engine == take.provider.id()
        && take.transcribing
        && take.has_key
        && provider_allows
}

type FinalResult = Result<String, SttError>;
type FinalMap = HashMap<u64, (CloudProvider, oneshot::Receiver<FinalResult>)>;

/// Generation-keyed handoff of the cloud WS-final text from the (detached)
/// stream-tap worker to the transcription task. The tap worker resolves the oneshot
/// when its WS finalize completes; the transcription task awaits it
/// ([`take`](Self::take)) to take WS authority before falling back to REST-on-WAV.
/// A map, NOT a single slot (Codex 043b finding): a delayed older task must only ever
/// remove ITS OWN generation's entry — never consume-and-discard a newer recording's
/// receiver. Only abandoned older entries can be pruned; queued takes still need theirs.
/// Each entry records the provider that streamed it, so a mid-recording provider
/// switch can never hand one provider's text to another provider's task.
pub(crate) struct CloudWsFinalRegistry {
    entries: Mutex<FinalMap>,
}

impl CloudWsFinalRegistry {
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Open `generation`'s handoff, pruning older entries `abandoned` rejects.
    pub(crate) fn register(
        &self,
        generation: u64,
        provider: CloudProvider,
        abandoned: impl Fn(u64) -> bool,
    ) -> oneshot::Sender<FinalResult> {
        let (tx, rx) = oneshot::channel();
        let mut map = self.entries.lock().unwrap();
        map.retain(|&older, _| older >= generation || !abandoned(older));
        map.insert(generation, (provider, rx));
        tx
    }

    /// Take the receiver for `generation` (if one was registered) and await it,
    /// bounded by [`FINAL_AWAIT_TIMEOUT`]. Returns the authoritative text only when
    /// the WS path produced non-empty text; every other outcome (no entry, WS error,
    /// empty text, timeout) returns `None` so the caller falls back to REST-on-WAV.
    ///
    /// Removes ONLY this generation's entry — a delayed older task can never
    /// consume-and-discard a newer recording's receiver (Codex 043b finding); pruning of
    /// stale generations happens at registration instead.
    pub(crate) async fn take(&self, generation: u64, provider: CloudProvider) -> Option<String> {
        // The guard is a temporary: it is released before any await.
        let (streamed_by, rx) = self.entries.lock().unwrap().remove(&generation)?;
        if streamed_by != provider {
            log::info!(
                "Cloud WS final came from {streamed_by:?} but {provider:?} is transcribing; falling back to REST-on-WAV"
            );
            return None;
        }
        match tokio::time::timeout(FINAL_AWAIT_TIMEOUT, rx).await {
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

    /// Forget `generation`'s handoff without waiting for it.
    pub(crate) fn discard(&self, generation: u64) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&generation);
    }

    /// Seed an entry whose sender the test controls.
    #[cfg(test)]
    pub(crate) fn insert(
        &self,
        generation: u64,
        provider: CloudProvider,
        rx: oneshot::Receiver<FinalResult>,
    ) {
        self.entries
            .lock()
            .unwrap()
            .insert(generation, (provider, rx));
    }

    #[cfg(test)]
    fn contains(&self, generation: u64) -> bool {
        self.entries.lock().unwrap().contains_key(&generation)
    }
}

/// How one take's stream resolves: preview events and the handoff sender.
pub(crate) struct StreamOutcome {
    pub(crate) session_id: u64,
    pub(crate) revision: Arc<AtomicU64>,
    pub(crate) show_preview: bool,
    /// Resolved when the WS finalize completes (on the detached tap worker); the
    /// transcription task awaits it ([`CloudWsFinalRegistry::take`]) to take WS
    /// authority.
    pub(crate) final_tx: Option<oneshot::Sender<FinalResult>>,
}

impl StreamOutcome {
    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::SeqCst) + 1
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

    /// `preview_failed` runs when a stream with live words fails, before the
    /// Error event and before the waiting take is released.
    pub(crate) fn finalize_result(
        &mut self,
        result: FinalResult,
        dropped_frames: u64,
        preview_failed: impl FnOnce(),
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
                    preview_failed();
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

    pub(crate) fn cancel(&mut self, mut emit: impl FnMut(TranscriptionStreamEvent)) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use CloudProvider::{Deepgram, Openai, Soniox};

    fn keep_all(_: u64) -> bool {
        false
    }

    fn outcome(show_preview: bool, final_tx: oneshot::Sender<FinalResult>) -> StreamOutcome {
        StreamOutcome {
            session_id: 17,
            revision: Arc::new(AtomicU64::new(4)),
            show_preview,
            final_tx: Some(final_tx),
        }
    }

    fn eligible_take(provider: CloudProvider) -> StreamEligibility<'static> {
        StreamEligibility {
            provider,
            streaming_tap_enabled: true,
            streaming_engine_enabled: true,
            engine: provider.id(),
            transcribing: true,
            speech_language: "en",
            has_key: true,
            live_preview: true,
            paragraphs: false,
            opt_ins: LiveOptIns {
                openai: true,
                gemini: true,
            },
        }
    }

    #[test]
    fn gemini_needs_its_own_consent_and_preview_even_with_the_tap_on() {
        let mut take = eligible_take(CloudProvider::Gemini);
        take.opt_ins.gemini = false;
        assert!(!stream_sink_eligible(take));
        take.opt_ins.gemini = true;
        take.live_preview = false;
        assert!(!stream_sink_eligible(take));
        take.live_preview = true;
        take.opt_ins.openai = false;
        assert!(stream_sink_eligible(take));
    }

    #[test]
    fn every_streaming_provider_needs_all_the_shared_gates() {
        for &provider in CloudProvider::ALL {
            let take = eligible_take(provider);
            assert_eq!(
                stream_sink_eligible(take),
                provider.can_stream(),
                "{provider:?}"
            );
            let blockers: [fn(&mut StreamEligibility<'static>); 5] = [
                |take| take.streaming_tap_enabled = false,
                |take| take.streaming_engine_enabled = false,
                |take| take.engine = "whisper",
                |take| take.transcribing = false,
                |take| take.has_key = false,
            ];
            for block in blockers {
                let mut blocked = take;
                block(&mut blocked);
                assert!(!stream_sink_eligible(blocked), "{provider:?}");
            }
        }
    }

    #[tokio::test]
    async fn take_removes_only_its_own_generation() {
        // Codex 043b finding: a delayed OLDER task must not consume-and-discard a
        // NEWER recording's receiver.
        let registry = CloudWsFinalRegistry::new();
        let tx = registry.register(100, Soniox, keep_all);
        assert_eq!(registry.take(99, Soniox).await, None);
        assert_eq!(registry.take(200, Soniox).await, None);
        assert!(registry.contains(100));
        tx.send(Ok("still mine".into())).unwrap();
        assert_eq!(
            registry.take(100, Soniox).await.as_deref(),
            Some("still mine")
        );
        assert!(!registry.contains(100));
    }

    #[tokio::test]
    async fn take_does_not_hold_the_lock_while_waiting() {
        let registry = CloudWsFinalRegistry::new();
        let tx = registry.register(1, Soniox, keep_all);
        let (text, ()) = tokio::join!(registry.take(1, Soniox), async {
            // Would deadlock here if the waiting take still held the map.
            assert!(registry.entries.try_lock().is_ok());
            registry.discard(2);
            tx.send(Ok("done".into())).unwrap();
        });
        assert_eq!(text.as_deref(), Some("done"));
    }

    #[test]
    fn register_prunes_only_abandoned_older_entries() {
        let registry = CloudWsFinalRegistry::new();
        for generation in [1, 2, 9] {
            let _ = registry.register(generation, Soniox, keep_all);
        }
        // Everything reads as abandoned except queued take 2.
        let _ = registry.register(5, Soniox, |generation| generation != 2);
        assert!(!registry.contains(1), "abandoned older entry is pruned");
        assert!(registry.contains(2), "queued take keeps its entry");
        assert!(registry.contains(5));
        assert!(registry.contains(9), "newer entry is never pruned");
    }

    #[test]
    fn discard_forgets_only_that_generation() {
        let registry = CloudWsFinalRegistry::new();
        let tx = registry.register(1, Soniox, keep_all);
        let _ = registry.register(2, Soniox, keep_all);
        registry.discard(1);
        assert!(!registry.contains(1));
        assert!(registry.contains(2));
        assert!(tx.send(Ok("late".into())).is_err());
    }

    #[tokio::test]
    async fn only_clean_complete_text_from_the_same_provider_is_authoritative() {
        let cases = [
            (Openai, Ok("live words"), 0, Some("live words")),
            (Deepgram, Ok("live words"), 0, None),
            (Openai, Ok("live words"), 1, None),
            (Openai, Ok("  "), 0, None),
            (Openai, Ok(""), 0, None),
            (Openai, Err(SttError::Network), 0, None),
            (Openai, Err(SttError::Timeout), 0, None),
        ];
        let registry = CloudWsFinalRegistry::new();
        for (index, (taken_by, result, dropped_frames, expected)) in cases.into_iter().enumerate() {
            let generation = index as u64;
            let mut outcome = outcome(false, registry.register(generation, Openai, keep_all));
            outcome.finalize_result(result.map(str::to_owned), dropped_frames, || {}, |_| {});
            assert_eq!(
                registry.take(generation, taken_by).await.as_deref(),
                expected,
                "case {index}"
            );
            assert!(!registry.contains(generation), "case {index}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_releases_a_waiting_take_without_the_timeout() {
        let registry = CloudWsFinalRegistry::new();
        let mut outcome = outcome(false, registry.register(11, Soniox, keep_all));
        let start = tokio::time::Instant::now();
        let (text, ()) = tokio::join!(registry.take(11, Soniox), async {
            outcome.cancel(|_| {});
        });
        assert_eq!(text, None);
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_outlasts_the_ws_drain_and_rejects_a_late_final() {
        let registry = CloudWsFinalRegistry::new();
        let tx = registry.register(301, Soniox, keep_all);
        let start = tokio::time::Instant::now();
        assert_eq!(registry.take(301, Soniox).await, None);
        assert_eq!(start.elapsed(), Duration::from_secs(4));
        assert!(start.elapsed() > Duration::from_secs(3));
        assert!(tx.send(Ok("late".into())).is_err());
    }

    #[test]
    fn final_is_emitted_before_the_take_is_released() {
        let (tx, mut rx) = oneshot::channel();
        let mut outcome = outcome(true, tx);
        let mut events = Vec::new();
        outcome.finalize_result(
            Ok("hello".into()),
            0,
            || panic!("success is not a preview failure"),
            |event| {
                assert!(matches!(
                    rx.try_recv(),
                    Err(oneshot::error::TryRecvError::Empty)
                ));
                events.push(event);
            },
        );
        assert!(matches!(
            events.as_slice(),
            [TranscriptionStreamEvent::Final {
                session_id: 17,
                revision: 5,
                ..
            }]
        ));
        assert_eq!(rx.try_recv().unwrap().unwrap(), "hello");
    }

    #[test]
    fn a_failed_preview_is_reported_then_shown_then_released() {
        let (tx, mut rx) = oneshot::channel();
        let mut outcome = outcome(true, tx);
        let steps = std::cell::RefCell::new(Vec::new());
        outcome.finalize_result(
            Err(SttError::Network),
            0,
            || steps.borrow_mut().push("reported"),
            |event| {
                assert!(matches!(event, TranscriptionStreamEvent::Error { .. }));
                assert!(matches!(
                    rx.try_recv(),
                    Err(oneshot::error::TryRecvError::Empty)
                ));
                steps.borrow_mut().push("shown");
            },
        );
        assert_eq!(*steps.borrow(), ["reported", "shown"]);
        assert!(rx.try_recv().unwrap().is_err());

        let mut events = Vec::new();
        outcome.cancel(|event| events.push(event));
        assert!(matches!(
            events.as_slice(),
            [TranscriptionStreamEvent::Cancelled { .. }]
        ));
    }

    #[test]
    fn a_stream_without_preview_resolves_silently() {
        let silent = |_| panic!("no events without live words");
        let unreported = || panic!("no preview, no preview failure");
        for (result, dropped_frames, returned, sent) in [
            (Ok("hello"), 0, Some("hello"), true),
            (Ok("incomplete"), 1, Some("incomplete"), false),
            (Err(SttError::Network), 0, None, false),
        ] {
            let (tx, mut rx) = oneshot::channel();
            let text = outcome(false, tx).finalize_result(
                result.map(str::to_owned),
                dropped_frames,
                unreported,
                silent,
            );
            assert_eq!(text.as_deref(), returned);
            assert_eq!(rx.try_recv().unwrap().is_ok(), sent);
        }
        let (tx, mut rx) = oneshot::channel();
        outcome(false, tx).cancel(silent);
        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
    }

    /// The seam and the static stream capabilities are two views of one list.
    #[test]
    fn live_opt_ins_are_the_only_difference_from_the_static_capabilities() {
        use crate::transcription::stream::EngineStreamCapabilities;
        for (&provider, os) in CloudProvider::ALL
            .iter()
            .flat_map(|p| ["macos", "windows", "linux"].map(|os| (p, os)))
        {
            let engine = ProviderEngine::from_engine_str(provider.id()).unwrap();
            let streams = EngineStreamCapabilities::for_platform(engine, os).supports_streaming;
            assert_eq!(
                CloudProvider::realtime(provider.id(), LiveOptIns::default(), true).is_some(),
                streams,
                "{provider:?}"
            );
            assert_eq!(
                CloudProvider::realtime(provider.id(), eligible_take(provider).opt_ins, true)
                    .is_some(),
                streams || matches!(provider, Openai | CloudProvider::Gemini),
                "{provider:?}"
            );
            assert_eq!(
                provider.can_stream(),
                CloudProvider::realtime(provider.id(), eligible_take(provider).opt_ins, true)
                    .is_some()
            );
        }
        assert_eq!(
            CloudProvider::realtime("whisper", LiveOptIns::default(), true),
            None
        );
    }
}

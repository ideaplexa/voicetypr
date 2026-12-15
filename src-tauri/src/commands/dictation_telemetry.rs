//! Closed, per-dictation telemetry for the desktop stop flow.

use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::Instant;
use tauri::{AppHandle, Manager};

use crate::state::AppState;
use crate::transcription::engines::ActiveEngineSelection;
use tauri::async_runtime::Mutex as AsyncMutex;

type DictationRoute = (
    crate::product_analytics::EngineKind,
    String,
    crate::product_analytics::DictationTransport,
);

fn recording_route(remote_online: bool, engine: &str, model: String) -> DictationRoute {
    use crate::product_analytics::{DictationTransport, EngineKind};
    if remote_online {
        (
            EngineKind::Remote,
            "other".to_string(),
            DictationTransport::Remote,
        )
    } else {
        let engine = dictation_engine_from_id(engine);
        let transport = if engine == EngineKind::Cloud {
            DictationTransport::Rest
        } else {
            DictationTransport::Local
        };
        (engine, model, transport)
    }
}

/// Owns exactly one completed event from a real stop through every early exit,
/// including an aborted transcription task. It never stores transcript text.
pub(crate) struct DictationCompletionGuard {
    pub(crate) facts: crate::product_analytics::DictationFacts,
    stop_requested: Instant,
    text_ready_at: Option<Instant>,
    landing_permitted_at: Option<Instant>,
    native_posted_at: Option<Instant>,
    generation: u64,
    _trace_lease: Option<crate::observability::TraceLease>,
}

impl DictationCompletionGuard {
    pub(crate) async fn new(
        app: &AppHandle,
        stop_requested: Instant,
        metrics: Option<crate::audio::recorder::CaptureAudioMetrics>,
        generation: u64,
    ) -> Self {
        use tauri_plugin_store::StoreExt;
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        crate::whisper::eager_final::released(generation, stop_requested);
        let trace_lease = crate::observability::pin(generation);
        let app_state = app.state::<AppState>();
        let live_preview = app_state
            .recording_live_preview
            .load(AtomicOrdering::SeqCst);
        let remote_online = {
            let remote_settings =
                app.state::<AsyncMutex<crate::remote::settings::RemoteSettings>>();
            let settings = remote_settings.lock().await;
            settings.get_active_connection().is_some_and(|connection| {
                matches!(
                    connection.status,
                    crate::remote::settings::ConnectionStatus::Online
                )
            })
        };
        let (engine, model, transport) = app
            .store("settings")
            .ok()
            .map(|store| {
                let engine = store
                    .get("current_model_engine")
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_default();
                let model = store
                    .get("current_model")
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_default();
                recording_route(remote_online, &engine, model)
            })
            .unwrap_or_else(|| recording_route(remote_online, "whisper", String::new()));
        let app_category = app_state
            .recording_app_context_for(crate::recording::take::TakeId::new(generation))
            .as_ref()
            .map(crate::writing::classify)
            .unwrap_or(crate::writing::AppCategory::Other);
        let mut guard = Self::from_snapshot(
            stop_requested,
            metrics,
            (engine, model, transport),
            live_preview,
            app_category,
        );
        guard.generation = generation;
        guard._trace_lease = trace_lease;
        guard
    }

    fn from_snapshot(
        stop_requested: Instant,
        metrics: Option<crate::audio::recorder::CaptureAudioMetrics>,
        (engine, model, transport): DictationRoute,
        live_preview: bool,
        app_category: crate::writing::AppCategory,
    ) -> Self {
        Self {
            facts: crate::product_analytics::DictationFacts {
                outcome: crate::product_analytics::DictationOutcome::Cancelled,
                engine,
                model,
                transport,
                live_preview,
                recording_ms: metrics.map(|value| value.duration_ms).unwrap_or(0),
                start_to_first_audio_ms: metrics.and_then(|value| value.start_to_first_audio_ms),
                stop_to_text_ms: 0,
                text_to_landing_ms: None,
                landing_to_posted_ms: None,
                stop_to_posted_ms: None,
                delivery_outcome: crate::product_analytics::DeliveryOutcome::NotAttempted,
                post_roll_speech_detected: metrics
                    .is_some_and(|value| value.post_roll_speech_detected),
                post_roll_interrupted: metrics.is_some_and(|value| value.post_roll_interrupted),
                words: 0,
                polish: crate::product_analytics::PolishOutcome::Disabled,
                paste: crate::product_analytics::DictationPaste::Skipped,
                app_category,
            },
            stop_requested,
            text_ready_at: None,
            landing_permitted_at: None,
            native_posted_at: None,
            generation: 0,
            _trace_lease: None,
        }
    }

    pub(crate) fn text_ready(&mut self, text: &str) {
        if self.text_ready_at.is_none() {
            self.text_ready_at = Some(Instant::now());
            self.refresh_stage_durations();
        }
        self.facts.words = text.split_whitespace().count();
    }

    pub(crate) fn landing_permitted(&mut self) {
        if self.text_ready_at.is_some() && self.landing_permitted_at.is_none() {
            self.landing_permitted_at = Some(Instant::now());
            self.refresh_stage_durations();
        }
    }

    pub(crate) fn native_posted(&mut self) {
        if self.landing_permitted_at.is_some() && self.native_posted_at.is_none() {
            self.native_posted_at = Some(Instant::now());
            self.refresh_stage_durations();
        }
    }

    fn refresh_stage_durations(&mut self) {
        if let Some(text_ready) = self.text_ready_at {
            self.facts.stop_to_text_ms = millis_between(self.stop_requested, text_ready);
        }
        if let (Some(text_ready), Some(landing)) = (self.text_ready_at, self.landing_permitted_at) {
            self.facts.text_to_landing_ms = Some(millis_between(text_ready, landing));
        }
        if let (Some(landing), Some(posted)) = (self.landing_permitted_at, self.native_posted_at) {
            self.facts.landing_to_posted_ms = Some(millis_between(landing, posted));
            self.facts.stop_to_posted_ms = Some(millis_between(self.stop_requested, posted));
        }
    }

    fn settle_delivery_outcome(&mut self) {
        if self.facts.delivery_outcome == crate::product_analytics::DeliveryOutcome::NotAttempted
            && self.facts.outcome == crate::product_analytics::DictationOutcome::Cancelled
        {
            self.facts.delivery_outcome = crate::product_analytics::DeliveryOutcome::Cancelled;
        }
    }
}

fn millis_between(start: Instant, end: Instant) -> u64 {
    end.saturating_duration_since(start)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

impl Drop for DictationCompletionGuard {
    fn drop(&mut self) {
        if self.text_ready_at.is_none() {
            self.facts.stop_to_text_ms = self
                .stop_requested
                .elapsed()
                .as_millis()
                .min(u128::from(u64::MAX)) as u64;
        }
        self.settle_delivery_outcome();
        crate::product_analytics::capture_at(
            crate::product_analytics::build_dictation_completed(self.facts.clone()),
            self.generation,
        );
    }
}

pub(crate) fn dictation_engine_from_id(engine: &str) -> crate::product_analytics::EngineKind {
    match engine {
        "parakeet" => crate::product_analytics::EngineKind::Parakeet,
        "whisper" => crate::product_analytics::EngineKind::Whisper,
        id if crate::cloud_stt::CloudProvider::from_id(id).is_some() => {
            crate::product_analytics::EngineKind::Cloud
        }
        _ => crate::product_analytics::EngineKind::Whisper,
    }
}

pub(crate) fn dictation_transport(
    selection: &ActiveEngineSelection,
    ws_final_supplied_text: Option<bool>,
) -> crate::product_analytics::DictationTransport {
    use crate::product_analytics::DictationTransport;
    match selection {
        ActiveEngineSelection::Whisper { .. } | ActiveEngineSelection::Parakeet { .. } => {
            DictationTransport::Local
        }
        ActiveEngineSelection::Remote { .. } => DictationTransport::Remote,
        ActiveEngineSelection::Cloud { .. } => match ws_final_supplied_text {
            Some(true) => DictationTransport::Ws,
            Some(false) => DictationTransport::RestFallback,
            None => DictationTransport::Rest,
        },
    }
}

#[cfg(test)]
mod dictation_transport_tests {
    use super::{
        dictation_transport, recording_route, ActiveEngineSelection, DictationCompletionGuard,
    };
    use crate::product_analytics::{
        DeliveryOutcome, DictationOutcome, DictationTransport, EngineKind,
    };

    fn guard_for_test(generation: u64) -> DictationCompletionGuard {
        let mut guard = DictationCompletionGuard::from_snapshot(
            std::time::Instant::now(),
            None,
            recording_route(false, "whisper", "tiny".to_string()),
            false,
            crate::writing::AppCategory::Other,
        );
        guard.generation = generation;
        guard
    }

    #[test]
    fn posted_stage_durations_are_monotonic() {
        let mut guard = guard_for_test(910_001);
        std::thread::sleep(std::time::Duration::from_millis(1));
        guard.text_ready("two words");
        std::thread::sleep(std::time::Duration::from_millis(1));
        guard.landing_permitted();
        std::thread::sleep(std::time::Duration::from_millis(1));
        guard.native_posted();

        let facts = guard.facts.clone();
        let text_to_landing = facts.text_to_landing_ms.unwrap();
        let landing_to_posted = facts.landing_to_posted_ms.unwrap();
        let stop_to_posted = facts.stop_to_posted_ms.unwrap();
        assert!(facts.stop_to_text_ms <= stop_to_posted);
        assert!(text_to_landing <= stop_to_posted);
        assert!(landing_to_posted <= stop_to_posted);
        assert!(facts.stop_to_text_ms + text_to_landing + landing_to_posted <= stop_to_posted);
        assert_eq!(facts.words, 2);
    }

    #[test]
    fn delivery_stages_are_causal() {
        let mut guard = guard_for_test(910_002);
        guard.landing_permitted();
        guard.native_posted();
        assert_eq!(guard.facts.text_to_landing_ms, None);
        assert_eq!(guard.facts.landing_to_posted_ms, None);
        assert_eq!(guard.facts.stop_to_posted_ms, None);
    }

    #[derive(Clone, Copy)]
    enum TerminalPath {
        Delivery(crate::recording::delivery::Delivery),
        Cancelled,
        Dropped,
        Error,
    }

    #[test]
    #[serial_test::serial(analytics_runtime)]
    fn every_terminal_path_emits_exactly_one_completion() {
        use crate::product_analytics::{mock_sink, DictationPaste};
        use crate::recording::delivery::Delivery;

        for (index, (path, expected)) in [
            (
                TerminalPath::Delivery(Delivery::Pasted {
                    posted: true,
                    ms: 1,
                }),
                ("pasted", true),
            ),
            (
                TerminalPath::Delivery(Delivery::Copied { ms: 1 }),
                ("copied", false),
            ),
            (
                TerminalPath::Delivery(Delivery::Pasted {
                    posted: false,
                    ms: 1,
                }),
                ("copied", false),
            ),
            (
                TerminalPath::Delivery(Delivery::NoPermission { ms: 1 }),
                ("copied", false),
            ),
            (TerminalPath::Delivery(Delivery::Held), ("held", false)),
            (
                TerminalPath::Delivery(Delivery::Discarded),
                ("discarded", false),
            ),
            (
                TerminalPath::Delivery(Delivery::PasteFailed { ms: 1 }),
                ("failed", false),
            ),
            (TerminalPath::Cancelled, ("cancelled", false)),
            (TerminalPath::Dropped, ("cancelled", false)),
            (TerminalPath::Error, ("not_attempted", false)),
        ]
        .into_iter()
        .enumerate()
        {
            let (expected, posted) = expected;
            let sink = mock_sink::Sink::start();
            sink.opt_in();
            {
                let mut guard = guard_for_test(920_000 + index as u64);
                match path {
                    TerminalPath::Delivery(delivery) => {
                        guard.text_ready("private transcript text that must never be uploaded");
                        guard.landing_permitted();
                        if matches!(delivery, Delivery::Pasted { posted: true, .. }) {
                            guard.native_posted();
                        }
                        guard.facts.delivery_outcome = delivery.analytics_outcome();
                        guard.facts.outcome = match delivery {
                            Delivery::Pasted { .. } | Delivery::Copied { .. } | Delivery::Held => {
                                DictationOutcome::Delivered
                            }
                            Delivery::Discarded => DictationOutcome::Cancelled,
                            _ => DictationOutcome::Failed,
                        };
                        guard.facts.paste = match delivery {
                            Delivery::Pasted { posted: true, .. } => DictationPaste::Succeeded,
                            Delivery::Pasted { posted: false, .. }
                            | Delivery::NoPermission { .. }
                            | Delivery::PasteFailed { .. }
                            | Delivery::PasteUncertain { .. } => DictationPaste::Failed,
                            _ => DictationPaste::Skipped,
                        };
                    }
                    TerminalPath::Cancelled => {
                        guard.facts.outcome = DictationOutcome::Cancelled;
                    }
                    TerminalPath::Dropped => {}
                    TerminalPath::Error => {
                        guard.facts.outcome = DictationOutcome::Failed;
                    }
                }
            }

            let events = sink.drain();
            assert_eq!(events.len(), 1, "terminal path emitted duplicate events");
            let properties = events[0].properties();
            assert_eq!(
                properties["delivery_outcome"],
                serde_json::Value::from(expected)
            );
            assert_eq!(
                properties.contains_key("stop_to_posted_ms"),
                posted,
                "posted stopwatch presence mismatch for {expected}"
            );
            assert_eq!(
                properties.contains_key("landing_to_posted_ms"),
                posted,
                "posting segment presence mismatch for {expected}"
            );
            if posted {
                assert!(properties.contains_key("text_to_landing_ms"));
            }
            assert!(!properties.contains_key("transcript"));
            assert!(!properties.contains_key("text"));
        }
    }

    #[test]
    fn cancelled_drop_settles_delivery_outcome_once() {
        let mut guard = guard_for_test(910_003);
        guard.settle_delivery_outcome();
        assert_eq!(guard.facts.delivery_outcome, DeliveryOutcome::Cancelled);
        guard.facts.delivery_outcome = DeliveryOutcome::Held;
        guard.settle_delivery_outcome();
        assert_eq!(guard.facts.delivery_outcome, DeliveryOutcome::Held);
    }

    #[tokio::test]
    async fn unfinished_task_drops_with_cancelled_outcome() {
        let guard = DictationCompletionGuard::from_snapshot(
            std::time::Instant::now(),
            None,
            recording_route(false, "whisper", "tiny".to_string()),
            false,
            crate::writing::AppCategory::Other,
        );
        let (sent, received) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            sent.send(guard.facts.outcome).unwrap();
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        assert_eq!(received.await.unwrap(), DictationOutcome::Cancelled);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }

    #[test]
    fn remote_route_is_snapshotted_before_early_exit() {
        assert_eq!(
            recording_route(true, "parakeet", "local-model".to_string()),
            (
                EngineKind::Remote,
                "other".to_string(),
                DictationTransport::Remote
            )
        );
        assert_eq!(
            recording_route(false, "parakeet", "local-model".to_string()),
            (
                EngineKind::Parakeet,
                "local-model".to_string(),
                DictationTransport::Local
            )
        );
    }

    #[test]
    fn soniox_transport_follows_whether_ws_final_supplied_text() {
        let soniox = ActiveEngineSelection::Cloud {
            provider: crate::cloud_stt::CloudProvider::Soniox,
            model_name: "stt-async-v6".to_string(),
        };
        assert_eq!(
            dictation_transport(&soniox, Some(true)),
            DictationTransport::Ws
        );
        assert_eq!(
            dictation_transport(&soniox, Some(false)),
            DictationTransport::RestFallback
        );
        assert_eq!(dictation_transport(&soniox, None), DictationTransport::Rest);
    }
}

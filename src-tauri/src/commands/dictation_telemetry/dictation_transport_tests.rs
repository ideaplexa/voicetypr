use super::{
    dictation_transport, recording_route, ActiveEngineSelection, DictationCompletionGuard,
};
use crate::product_analytics::{DeliveryOutcome, DictationOutcome, DictationTransport, EngineKind};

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
            let generation = 920_000 + index as u64;
            crate::observability::begin(generation);
            let mut guard = guard_for_test(generation);
            guard._trace_lease = crate::observability::pin(generation);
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
                    guard.delivery(&delivery);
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

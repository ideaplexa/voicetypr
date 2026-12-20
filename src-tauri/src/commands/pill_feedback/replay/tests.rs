use super::*;
use serde_json::json;
use std::sync::atomic::AtomicBool;

#[test]
fn finalized_readiness_and_remaining_ttl_refresh_without_losing_the_offer() {
    for ready in [true, false] {
        let mut queued = recovery(6, "kept", "cloud_failed");
        queued["retry_ready"] = (!ready).into();
        let mut live = queued.clone();
        live["retry_ready"] = ready.into();
        live["expires_in_ms"] = 8000.into();
        assert_eq!(
            revalidate(
                vec![("dictation-recovery", queued)],
                7,
                RecordingState::Idle,
                None,
                &[live.clone()]
            ),
            vec![("dictation-recovery", live)]
        );
    }
}

fn note(generation: u64, kind: &str) -> Event {
    (
        "dictation-note",
        json!({"generation":generation,"kind":kind}),
    )
}

fn recovery(generation: u64, id: &str, kind: &str) -> Value {
    json!({
        "generation":generation, "id":id, "kind":kind,
        "engine_short":"Whisper", "alt_engine_short":"Parakeet",
        "alt_engine_id":"parakeet-tdt-0.6b-v3", "expires_in_ms":600_000
    })
}

#[test]
fn flush_preserves_a_confirmed_late_loss_but_not_an_old_recording_notice() {
    let loss = (
        "dictation-note",
        json!({"generation":7,"kind":"write_failed","queued_take":true,"captured_ms":0}),
    );
    let stale = (
        "dictation-note",
        json!({"generation":7,"kind":"disk_full","captured_ms":14000}),
    );
    assert_eq!(
        revalidate(
            vec![loss.clone(), stale],
            8,
            RecordingState::Recording,
            None,
            &[]
        ),
        vec![loss]
    );
}

#[test]
fn flush_drops_mic_statuses_from_older_generations() {
    let queued = vec![
        note(7, "mic_silent"),
        note(7, "mic_silent_live"),
        note(7, "mic_dropped"),
        (
            "dictation-blocked",
            json!({"generation":7,"kind":"mic_missing"}),
        ),
    ];
    assert!(revalidate(
        queued,
        8,
        RecordingState::Idle,
        Some(BlockedKind::MicMissing),
        &[]
    )
    .is_empty());
}

#[test]
fn flush_keeps_current_status_and_an_older_retry_bearing_recovery() {
    let queued_recovery = recovery(7, "live", "cloud_failed");
    let mut live = queued_recovery.clone();
    live["expires_in_ms"] = json!(1234);
    let queued = vec![
        ("dictation-recovery", queued_recovery),
        note(8, "mic_silent"),
        (
            "dictation-blocked",
            json!({"generation":8,"kind":"mic_missing"}),
        ),
    ];
    let replay = revalidate(
        queued.clone(),
        8,
        RecordingState::Idle,
        Some(BlockedKind::MicMissing),
        std::slice::from_ref(&live),
    );
    assert_eq!(replay.len(), 3);
    assert_eq!(replay[0], ("dictation-recovery", live));
    assert_eq!(replay[1..], queued[1..]);
}

#[test]
fn flush_drops_live_warning_after_take_ends_but_keeps_it_while_recording() {
    let queued = vec![note(7, "mic_silent_live")];
    for state in [
        RecordingState::Idle,
        RecordingState::Starting,
        RecordingState::Stopping,
        RecordingState::Transcribing,
        RecordingState::Error,
    ] {
        assert!(revalidate(queued.clone(), 7, state, None, &[]).is_empty());
    }
    assert_eq!(
        revalidate(queued.clone(), 7, RecordingState::Recording, None, &[]),
        queued
    );
}

#[test]
fn flush_replays_preparing_only_while_its_take_is_transcribing() {
    let queued = vec![note(7, "parakeet_preparing")];
    for state in [
        RecordingState::Idle,
        RecordingState::Starting,
        RecordingState::Recording,
        RecordingState::Stopping,
        RecordingState::Error,
    ] {
        assert!(revalidate(queued.clone(), 7, state, None, &[]).is_empty());
    }
    assert_eq!(
        revalidate(queued.clone(), 7, RecordingState::Transcribing, None, &[]),
        queued
    );
}

#[test]
fn flush_cannot_replay_a_withdrawn_live_warning() {
    let mut queued = vec![note(7, "mic_silent_live"), note(7, "mic_silent")];
    super::super::withdraw_queued_live_mic_silent(&mut queued, 7, false, &AtomicBool::new(true));
    assert_eq!(
        revalidate(queued, 7, RecordingState::Recording, None, &[]),
        vec![note(7, "mic_silent")],
    );
}

#[test]
fn flush_drops_resolved_or_changed_mic_blockers() {
    let queued = vec![(
        "dictation-blocked",
        json!({"generation":7,"kind":"mic_missing"}),
    )];
    for blocked in [None, Some(BlockedKind::MicBusy)] {
        assert!(revalidate(queued.clone(), 7, RecordingState::Idle, blocked, &[]).is_empty());
    }
}

#[test]
fn flush_drops_recovery_without_a_live_clip_lease() {
    let queued = vec![("dictation-recovery", recovery(7, "gone", "cloud_failed"))];
    assert!(revalidate(queued, 8, RecordingState::Idle, None, &[]).is_empty());
}

#[test]
fn flush_drops_changed_recovery_metadata_instead_of_replaying_old_actions() {
    let queued = recovery(7, "kept", "cloud_failed");
    for (field, value) in [
        ("generation", json!(8)),
        ("kind", json!("integrity")),
        ("engine_short", json!("Network")),
        ("alt_engine_short", Value::Null),
        ("alt_engine_id", Value::Null),
    ] {
        let mut live = queued.clone();
        live[field] = value;
        assert!(
            revalidate(
                vec![("dictation-recovery", queued.clone())],
                8,
                RecordingState::Idle,
                None,
                &[live],
            )
            .is_empty(),
            "{field}"
        );
    }
}

#[test]
fn flush_drops_older_mic_only_recovery_but_not_no_speech_retry() {
    let mic = recovery(7, "mic", "mic_dropped_empty");
    let speech = recovery(7, "speech", "no_speech");
    let replay = revalidate(
        vec![
            ("dictation-recovery", mic.clone()),
            ("dictation-recovery", speech.clone()),
        ],
        8,
        RecordingState::Idle,
        None,
        &[mic.clone(), speech.clone()],
    );
    assert_eq!(replay, vec![("dictation-recovery", speech)]);
    assert_eq!(
        revalidate(
            vec![("dictation-recovery", mic.clone())],
            7,
            RecordingState::Idle,
            None,
            std::slice::from_ref(&mic),
        ),
        vec![("dictation-recovery", mic)],
    );
}

#[test]
fn flush_keeps_only_latest_same_kind_and_same_id_without_losing_other_clips() {
    let old = recovery(6, "a", "cloud_failed");
    let a = recovery(7, "a", "cloud_failed");
    let b = recovery(7, "b", "cloud_failed");
    let first = (
        "dictation-note",
        json!({"generation":7,"kind":"mic_dropped","captured_ms":100}),
    );
    let latest = (
        "dictation-note",
        json!({"generation":7,"kind":"mic_dropped","captured_ms":200}),
    );
    assert_eq!(
        revalidate(
            vec![
                first,
                ("dictation-recovery", old),
                ("dictation-recovery", a.clone()),
                ("dictation-recovery", b.clone()),
                latest.clone(),
            ],
            7,
            RecordingState::Idle,
            None,
            &[a.clone(), b.clone()],
        ),
        vec![("dictation-recovery", a), ("dictation-recovery", b), latest],
    );
}

#[test]
fn late_obsolete_publication_cannot_supersede_current_status() {
    let current = note(8, "mic_silent");
    assert_eq!(
        revalidate(
            vec![current.clone(), note(7, "mic_silent")],
            8,
            RecordingState::Idle,
            None,
            &[],
        ),
        vec![current],
    );
}

#[test]
fn flush_does_not_flash_a_notice_cleared_before_readiness() {
    let clear = ("island-notice-clear", json!({"kind":"long_silence"}));
    assert_eq!(
        revalidate(
            vec![
                ("island-notice", json!({"kind":"long_silence"})),
                clear.clone()
            ],
            7,
            RecordingState::Recording,
            None,
            &[],
        ),
        vec![clear],
    );
}

#[test]
fn clear_only_replay_releases_native_feedback_ownership() {
    let replay = revalidate(
        vec![
            ("island-notice", json!({"kind":"long_silence"})),
            ("island-notice-clear", json!({"kind":"long_silence"})),
        ],
        7,
        RecordingState::Recording,
        None,
        &[],
    );
    assert_eq!(replay.len(), 1);
    let owned = AtomicBool::new(true);
    release_nonvisual_replay(&replay, &owned);
    assert!(!owned.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!produces_ui("island-notice-clear"));
    assert!(!produces_ui("dictation-note-withdraw"));
    assert!(!produces_ui("kept-dictation-expired"));
    assert!(produces_ui("dictation-note"));
}

#[test]
fn a_paste_behind_a_newer_take_only_retires_the_copied_card() {
    let outcome = |generation: u64, outcome: &str| {
        (
            "paste-outcome",
            json!({"generation":generation,"outcome":outcome,"words":3,"polished":false}),
        )
    };
    let queued = vec![
        outcome(5, "copied"),
        outcome(6, "pasted"),
        outcome(7, "pasted"),
    ];
    assert_eq!(
        revalidate(queued, 7, RecordingState::Idle, None, &[]),
        vec![
            ("paste-retire", json!({"generation":6})),
            outcome(7, "pasted"),
        ]
    );
    assert!(!produces_ui("paste-retire"));
}

#[test]
fn every_held_take_replays_its_own_card_until_its_text_is_pasted_or_closed() {
    let first = crate::recording::queue::detached_test_take().generation();
    let second = crate::recording::queue::detached_test_take().generation();
    crate::recording::queue::test_hold(first);
    crate::recording::queue::test_hold(second);
    let held = |generation: u64| {
        (
            "dictation-held",
            json!({"generation": generation, "reason": "window_closed", "app": {"name": "App", "icon_key": null}}),
        )
    };
    let current = second + 100;
    let replayed = revalidate(
        vec![held(first), held(second)],
        current,
        RecordingState::Idle,
        None,
        &[],
    );
    assert_eq!(replayed, vec![held(first), held(second)]);
    // Closed: the card never comes back, even though the take landed.
    crate::recording::queue::take_held(first);
    let replayed = revalidate(
        vec![held(first), held(second)],
        current,
        RecordingState::Idle,
        None,
        &[],
    );
    assert_eq!(replayed, vec![held(second)]);
    crate::recording::queue::take_held(second);
}

/// MOI-1309 (review #10): two queued takes' notes of one kind are two cards.
#[test]
fn older_takes_notes_of_one_kind_each_keep_their_own_card() {
    let older = crate::recording::queue::detached_test_take().generation();
    let newer = crate::recording::queue::detached_test_take().generation();
    let replay = revalidate(
        vec![note(older, "polish_skipped"), note(newer, "polish_skipped")],
        newer + 1,
        RecordingState::Recording,
        None,
        &[],
    );
    assert_eq!(
        replay,
        vec![
            queued(note(older, "polish_skipped")),
            queued(note(newer, "polish_skipped"))
        ]
    );
}

fn queued((event, mut payload): Event) -> Event {
    payload["queued_take"] = true.into();
    (event, payload)
}

/// MOI-1309 (review #12): an older queued take's recovery and notes are tagged
/// as its own, whether it is still in the order or landed, so a recreated
/// renderer keeps them without the queue's snapshot. A take the queue never
/// held, or the current one, is not tagged.
#[test]
fn an_older_queued_takes_cards_replay_tagged_as_its_own() {
    let older = crate::recording::queue::detached_test_take().generation();
    let current = older + 1;
    let kept = recovery(older, "older", "no_speech");
    let replay = revalidate(
        vec![
            ("dictation-recovery", kept.clone()),
            note(older, "polish_skipped"),
            note(current, "polish_skipped"),
        ],
        current,
        RecordingState::Transcribing,
        None,
        std::slice::from_ref(&kept),
    );
    assert_eq!(replay[0].1["queued_take"], true);
    assert_eq!(replay[1].1["queued_take"], true);
    assert!(replay[2].1.get("queued_take").is_none());

    let stranger = u64::MAX - 10;
    let replay = revalidate(
        vec![(
            "dictation-recovery",
            recovery(stranger, "gone", "no_speech"),
        )],
        stranger + 1,
        RecordingState::Idle,
        None,
        &[recovery(stranger, "gone", "no_speech")],
    );
    assert!(replay[0].1.get("queued_take").is_none());
}

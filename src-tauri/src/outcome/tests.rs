use super::wire::pill_events;
use super::*;
use serde_json::{json, Value};

fn name(outcome: &Outcome) -> &'static str {
    // No wildcard: a new variant does not compile until it is listed here,
    // and `every_variant_has_an_example` then demands an example for it.
    match outcome {
        Outcome::Ignored(_) => "ignored",
        Outcome::Refused(_) => "refused",
        Outcome::StartFailed(_) => "start_failed",
        Outcome::TakeEnded(_) => "take_ended",
        Outcome::NothingHeard(_) => "nothing_heard",
        Outcome::TranscribeFailed(_) => "transcribe_failed",
        Outcome::Kept(_) => "kept",
        Outcome::Delivered(_) => "delivered",
        Outcome::Note(_) => "note",
        Outcome::Changed(_) => "changed",
        Outcome::Live(_) => "live",
        Outcome::ActionFailed(_) => "action_failed",
        Outcome::Held(_) => "held",
    }
}
const VARIANTS: [&str; 13] = [
    "ignored",
    "refused",
    "start_failed",
    "take_ended",
    "nothing_heard",
    "transcribe_failed",
    "kept",
    "delivered",
    "note",
    "changed",
    "live",
    "action_failed",
    "held",
];

pub(super) fn recovery() -> crate::recording::kept::Recovery {
    serde_json::from_value(json!({
        "generation": 7, "id": "clip", "kind": "cloud_failed", "engine_short": "Soniox",
        "alt_engine_short": null, "alt_engine_id": null, "expires_in_ms": 600000, "retry_ready": true
    }))
    .unwrap()
}

fn notice(kind: &str) -> Vec<(&'static str, Value)> {
    vec![("island-notice", json!({ "kind": kind }))]
}
fn blocked(kind: &str, action: &str) -> Vec<(&'static str, Value)> {
    vec![(
        "dictation-blocked",
        json!({"generation": 7, "kind": kind, "action": action}),
    )]
}

/// Today's pill payloads, one row per outcome. PR 1 must not change any row.
pub(super) fn golden() -> Vec<(Outcome, Vec<(&'static str, Value)>)> {
    use crate::commands::text::PasteOutcome;
    vec![
        (
            Outcome::Ignored(Ignored::Throttled),
            notice("shortcut_throttled"),
        ),
        (
            Outcome::Ignored(Ignored::StillFinishing),
            notice("finishing"),
        ),
        (
            Outcome::Ignored(Ignored::SecureInput),
            notice("secure_input"),
        ),
        (
            Outcome::Ignored(Ignored::QueueFull { unfinished: 5 }),
            vec![("queue-full", json!({ "unfinished": 5 }))],
        ),
        (
            Outcome::Held(Held {
                reason: crate::recording::queue::HeldReason::WindowClosed,
            }),
            vec![(
                "dictation-held",
                json!({
                    "generation": 7,
                    "reason": "window_closed",
                    "app": { "name": "", "icon_key": null },
                }),
            )],
        ),
        (
            Outcome::Refused(Refusal::LicenseCheckFailed),
            blocked("license_check_failed", "recheck_license"),
        ),
        (
            Outcome::Refused(Refusal::LicenseVerifyRequired),
            blocked("license_verify_required", "recheck_license"),
        ),
        (
            Outcome::Refused(Refusal::TrialNotStarted),
            blocked("trial_not_started", "open_license"),
        ),
        (
            Outcome::Refused(Refusal::TrialEnded),
            blocked("trial_ended", "open_license"),
        ),
        (
            Outcome::Refused(Refusal::LicenseLoading),
            blocked("starting_up", "recheck_license"),
        ),
        (
            Outcome::Refused(Refusal::NoSource {
                remote_unavailable: true,
                cloud_key_missing: false,
            }),
            blocked("no_engine", "open_models"),
        ),
        (
            Outcome::Refused(Refusal::NoSource {
                remote_unavailable: false,
                cloud_key_missing: true,
            }),
            blocked("cloud_key_missing", "open_cloud_keys"),
        ),
        (
            Outcome::Refused(Refusal::SelectedModel("x")),
            blocked("no_engine", "open_models"),
        ),
        (
            Outcome::Refused(Refusal::EngineMissing {
                cloud_key_missing: true,
                message: "x".into(),
            }),
            blocked("cloud_key_missing", "open_cloud_keys"),
        ),
        (
            Outcome::Refused(Refusal::EngineMissing {
                cloud_key_missing: false,
                message: "x".into(),
            }),
            blocked("no_engine", "open_models"),
        ),
        (
            Outcome::Refused(Refusal::CloudKeyRejected),
            blocked("cloud_key_rejected", "open_cloud_keys"),
        ),
        (
            Outcome::Refused(Refusal::SonioxStorageFull),
            blocked("soniox_storage_full", "open_storage"),
        ),
        (
            Outcome::Refused(Refusal::DiskFull),
            blocked("disk_full", "open_settings"),
        ),
        (
            Outcome::Refused(Refusal::AccessibilityOff),
            blocked("accessibility_off", "open_accessibility"),
        ),
        (
            Outcome::Refused(Refusal::StillFinishing),
            notice("finishing"),
        ),
        (
            Outcome::StartFailed(StartFailure::Microphone(MicFailure::PermissionDenied)),
            blocked("mic_permission_denied", "open_mic_settings"),
        ),
        (
            Outcome::StartFailed(StartFailure::Microphone(MicFailure::Busy)),
            blocked("mic_busy", "choose_mic"),
        ),
        (
            Outcome::StartFailed(StartFailure::Microphone(MicFailure::Missing)),
            blocked("mic_missing", "choose_mic"),
        ),
        (
            Outcome::StartFailed(StartFailure::Microphone(MicFailure::Unknown)),
            blocked("mic_failed", "choose_mic"),
        ),
        (
            Outcome::StartFailed(StartFailure::Other),
            notice("recording_failed"),
        ),
        (
            Outcome::TakeEnded(TakeEnded::SilenceStopped),
            notice("silence_stopped"),
        ),
        (
            Outcome::TakeEnded(TakeEnded::SilenceDiscarded),
            notice("silence_discarded"),
        ),
        (
            Outcome::TakeEnded(TakeEnded::MicrophoneChanged),
            notice("recording_failed"),
        ),
        (
            Outcome::TakeEnded(TakeEnded::CancelFailed),
            notice("recording_failed"),
        ),
        (
            Outcome::NothingHeard(NothingHeard::TooShort { hold: true }),
            vec![(
                "recording-too-short",
                json!({"generation": 7, "mode": "hold"}),
            )],
        ),
        (
            Outcome::NothingHeard(NothingHeard::TooShort { hold: false }),
            vec![(
                "recording-too-short",
                json!({"generation": 7, "mode": "toggle"}),
            )],
        ),
        (
            Outcome::NothingHeard(NothingHeard::NoSpeech),
            notice("no_speech"),
        ),
        (
            Outcome::TranscribeFailed(TranscribeFailed {
                retry_from_history: true,
            }),
            notice("history_retry"),
        ),
        (
            Outcome::TranscribeFailed(TranscribeFailed {
                retry_from_history: false,
            }),
            notice("transcription_failed"),
        ),
        (
            Outcome::Kept(Box::new(recovery())),
            vec![(
                "dictation-recovery",
                json!({
                    "generation": 7, "id": "clip", "kind": "cloud_failed", "engine_short": "Soniox",
                    "alt_engine_short": null, "alt_engine_id": null, "expires_in_ms": 600000, "retry_ready": true
                }),
            )],
        ),
        (
            Outcome::Delivered(Delivered::Text {
                paste: PasteOutcome::Pasted,
                words: 3,
                polished: true,
            }),
            vec![(
                "paste-outcome",
                json!({"generation": 7, "outcome": "pasted", "words": 3, "polished": true}),
            )],
        ),
        (
            Outcome::Delivered(Delivered::Text {
                paste: PasteOutcome::LeftInClipboard,
                words: 3,
                polished: false,
            }),
            vec![(
                "paste-outcome",
                json!({"generation": 7, "outcome": "copied", "words": 3, "polished": false}),
            )],
        ),
        (
            Outcome::Delivered(Delivered::Text {
                paste: PasteOutcome::NoPermission,
                words: 3,
                polished: false,
            }),
            vec![(
                "paste-outcome",
                json!({"generation": 7, "outcome": "no_permission", "words": 3, "polished": false}),
            )],
        ),
        (
            Outcome::Delivered(Delivered::CopyFailed { in_history: true }),
            notice("copy_failed"),
        ),
        (
            Outcome::Delivered(Delivered::CopyFailed { in_history: false }),
            notice("text_lost"),
        ),
        (
            Outcome::Delivered(Delivered::PasteFailed { in_history: true }),
            notice("paste_failed"),
        ),
        (
            Outcome::Delivered(Delivered::PasteUncertain { in_history: true }),
            notice("paste_uncertain_history"),
        ),
        (
            Outcome::Delivered(Delivered::PasteUncertain { in_history: false }),
            notice("paste_uncertain_unsaved"),
        ),
        (
            Outcome::Delivered(Delivered::PasteFailed { in_history: false }),
            notice("text_lost"),
        ),
        (
            Outcome::Note(Note::MicDropped { captured_ms: 1200 }),
            vec![(
                "dictation-note",
                json!({"generation": 7, "kind": "mic_dropped", "captured_ms": 1200}),
            )],
        ),
        (
            Outcome::Note(Note::DiskFull {
                captured_ms: Some(14_700),
            }),
            vec![(
                "dictation-note",
                json!({"generation": 7, "kind": "disk_full", "captured_ms": 14_700}),
            )],
        ),
        (
            Outcome::Note(Note::WriteFailed { captured_ms: None }),
            vec![(
                "dictation-note",
                json!({"generation": 7, "kind": "write_failed", "captured_ms": null}),
            )],
        ),
        (
            Outcome::Note(Note::PolishSkipped {
                reason: PolishReason::Guard,
            }),
            vec![(
                "dictation-note",
                json!({"generation": 7, "kind": "polish_skipped", "reason": "guard"}),
            )],
        ),
        (Outcome::Changed(Changed::PolishOn), notice("polish_on")),
        (Outcome::Changed(Changed::PolishOff), notice("polish_off")),
        (
            Outcome::Changed(Changed::PolishNeedsSetup),
            notice("polish_setup"),
        ),
        (
            Outcome::Changed(Changed::ShortcutsRetired),
            notice("shortcuts_retired"),
        ),
        (Outcome::Live(Live::LongSilence), notice("long_silence")),
        (
            Outcome::ActionFailed(ActionFailed::NothingInHistory),
            notice("nothing_in_history"),
        ),
        (
            Outcome::ActionFailed(ActionFailed::CopyLast),
            notice("copy_last_failed"),
        ),
        (
            Outcome::ActionFailed(ActionFailed::PasteLast),
            notice("paste_last_failed"),
        ),
        (
            Outcome::ActionFailed(ActionFailed::PasteLastCopied),
            notice("paste_last_copied"),
        ),
        (
            Outcome::ActionFailed(ActionFailed::Cancel),
            notice("cancel_failed"),
        ),
        (
            Outcome::ActionFailed(ActionFailed::PolishToggle),
            notice("polish_toggle_failed"),
        ),
        (
            Outcome::ActionFailed(ActionFailed::OpenDashboard),
            notice("open_dashboard_failed"),
        ),
    ]
}

#[test]
fn low_disk_preflight_blocks_start_with_reason() {
    use crate::recording::storage::{start_refusal, START_FREE_BYTES};
    // Five minutes of a 48 kHz stereo capture and its 16 kHz engine copy.
    assert_eq!(START_FREE_BYTES, 67_200_000);
    assert_eq!(
        start_refusal(Some(START_FREE_BYTES - 1)),
        Some(Refusal::DiskFull)
    );
    assert_eq!(start_refusal(Some(START_FREE_BYTES)), None);
    // Free space that cannot be read never blocks dictation.
    assert_eq!(start_refusal(None), None);
    // Telemetry carries the free space as a closed bucket, never the number.
    use crate::recording::storage::free_disk_bucket;
    assert_eq!(free_disk_bucket(Some(START_FREE_BYTES - 1)), "32_67mb");
    assert_eq!(free_disk_bucket(Some(START_FREE_BYTES)), "over_67mb");
    assert_eq!(free_disk_bucket(Some(15_999_999)), "under_16mb");
    assert_eq!(free_disk_bucket(None), "unknown");
    for bucket in crate::observability::FREE_DISK {
        let mut event = posthog_rs::Event::new(String::from("disk_full"), String::from("id"));
        event.insert_prop("stage", "start").unwrap();
        event.insert_prop("free_disk", *bucket).unwrap();
        assert!(crate::observability::validated(&event).is_some());
    }
    // The refusal is the pill's fixed blocked notice, not a free-form string.
    assert_eq!(
        pill_events(Scope::take(7), &Outcome::Refused(Refusal::DiskFull)),
        blocked("disk_full", "open_settings")
    );
}

#[test]
fn every_variant_has_an_example() {
    let named: Vec<_> = golden().iter().map(|(outcome, _)| name(outcome)).collect();
    for variant in VARIANTS {
        assert!(named.contains(&variant), "no example for {variant}");
    }
}

#[test]
fn each_outcome_maps_to_todays_pill_payload() {
    for (outcome, expected) in golden() {
        assert_eq!(
            pill_events(Scope::take(7), &outcome),
            expected,
            "{outcome:?}"
        );
    }
}

#[test]
fn every_outcome_shows_something() {
    for (outcome, _) in golden() {
        assert!(
            !pill_events(Scope::take(7), &outcome).is_empty(),
            "{outcome:?}"
        );
    }
}

#[test]
fn pill_payloads_carry_only_closed_keys() {
    let allowed = [
        "generation",
        "kind",
        "action",
        "mode",
        "outcome",
        "words",
        "polished",
        "reason",
        "captured_ms",
        "engine_short",
        "alt_engine_short",
        "alt_engine_id",
        "id",
        "expires_in_ms",
        "retry_ready",
        "retry_failed",
        "unfinished",
        "app",
    ];
    for (outcome, _) in golden() {
        for (_, payload) in pill_events(Scope::take(7), &outcome) {
            for key in payload.as_object().unwrap().keys() {
                assert!(allowed.contains(&key.as_str()), "{key} in {outcome:?}");
            }
        }
    }
}

#[test]
fn session_text_has_no_generation() {
    let events = pill_events(
        Scope::Session,
        &Outcome::Delivered(Delivered::Text {
            paste: crate::commands::text::PasteOutcome::Pasted,
            words: 1,
            polished: false,
        }),
    );
    assert_eq!(
        events,
        vec![(
            "paste-outcome",
            json!({"outcome": "pasted", "words": 1, "polished": false})
        )]
    );
}

#[test]
fn a_stale_take_keeps_its_dashboard_message_but_not_its_pill_feedback() {
    use std::sync::{Arc, Mutex};
    use tauri::Listener;
    let _lifecycle_guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let app = tauri::test::mock_app();
    let _main =
        tauri::WebviewWindowBuilder::new(&app, "main", tauri::WebviewUrl::App("index.html".into()))
            .build()
            .unwrap();
    let seen = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    for event in ["dictation-blocked", "dictation-note", "license-required"] {
        let seen = seen.clone();
        app.listen_any(event, move |_| seen.lock().unwrap().push(event));
    }
    let stale = crate::commands::audio::begin_recording_generation();
    let current = crate::commands::audio::begin_recording_generation();

    present(
        app.handle(),
        Scope::take(stale),
        Outcome::Refused(Refusal::TrialEnded),
    );
    present(
        app.handle(),
        Scope::take(stale),
        Outcome::Note(Note::MicSilent),
    );
    assert_eq!(
        std::mem::take(&mut *seen.lock().unwrap()),
        vec!["license-required"]
    );

    present(
        app.handle(),
        Scope::take(current),
        Outcome::Refused(Refusal::TrialEnded),
    );
    present(
        app.handle(),
        Scope::take(current),
        Outcome::Note(Note::MicSilent),
    );
    assert_eq!(
        std::mem::take(&mut *seen.lock().unwrap()),
        vec!["dictation-blocked", "license-required", "dictation-note"]
    );
}

#[test]
fn a_mic_start_error_is_named_only_when_its_text_names_it() {
    assert_eq!(
        MicFailure::from_start_error("Permission denied"),
        MicFailure::PermissionDenied
    );
    assert_eq!(
        MicFailure::from_start_error("device in use"),
        MicFailure::Busy
    );
    assert_eq!(
        MicFailure::from_start_error("No input device available"),
        MicFailure::Missing
    );
    assert_eq!(
        MicFailure::from_start_error("The requested device is no longer available."),
        MicFailure::Missing
    );
    // A plugged-in microphone that will not start is never called missing.
    for unnamed in [
        "Microphone initialization failed",
        "A backend-specific error has occurred: -10875",
        "Failed to enumerate input devices: unknown",
        "",
    ] {
        assert_eq!(
            MicFailure::from_start_error(unnamed),
            MicFailure::Unknown,
            "{unnamed}"
        );
    }
}

#[test]
fn only_the_outcome_module_sends_pill_feedback() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = vec![];
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let relative = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if relative.starts_with("outcome/") || relative.starts_with("commands/pill_feedback") {
                continue;
            }
            if path.extension().is_some_and(|ext| ext == "rs")
                && std::fs::read_to_string(&path)
                    .unwrap()
                    .contains("pill_feedback::send(")
            {
                offenders.push(relative);
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "send feedback through outcome::present: {offenders:?}"
    );
}

#[test]
fn a_failure_whose_recording_was_kept_has_no_second_notice() {
    use super::wire::already_shown;
    let failed = Outcome::TranscribeFailed(TranscribeFailed {
        retry_from_history: true,
    });
    assert!(already_shown(&failed, Some(7), |take| take == 7));
    assert!(!already_shown(&failed, Some(8), |take| take == 7));
    assert!(!already_shown(&failed, None, |_| true));
    assert!(!already_shown(
        &Outcome::Kept(Box::new(recovery())),
        Some(7),
        |_| true
    ));
}

/// The dictation queue (MOI-1284) at a limit of 1: a refused start
/// presents exactly #270's still-finishing press, with the pill on and off.
#[test]
fn at_the_shipped_limit_a_refused_start_is_exactly_the_still_finishing_press() {
    use crate::recording::queue::refusal;
    for pill_off in [false, true] {
        let ours = super::wire::finishing_press(Outcome::Ignored(refusal(1, 1)), || pill_off);
        let theirs =
            super::wire::finishing_press(Outcome::Ignored(Ignored::StillFinishing), || pill_off);
        assert_eq!(
            format!("{ours:?}"),
            format!("{theirs:?}"),
            "pill off: {pill_off}"
        );
        assert_eq!(
            pill_events(Scope::take(7), &ours)
                .iter()
                .map(|(e, p)| (*e, p.to_string()))
                .collect::<Vec<_>>(),
            pill_events(Scope::take(7), &theirs)
                .iter()
                .map(|(e, p)| (*e, p.to_string()))
                .collect::<Vec<_>>(),
            "pill off: {pill_off}"
        );
    }
    // Only a raised limit shows the queue's own card.
    assert_eq!(refusal(5, 5), Ignored::QueueFull { unfinished: 5 });
}

#[test]
fn a_press_while_finishing_is_quiet_with_the_pill_on_and_refused_with_it_off() {
    let quiet = super::wire::finishing_press(Outcome::Ignored(Ignored::StillFinishing), || false);
    assert!(matches!(quiet, Outcome::Ignored(Ignored::StillFinishing)));
    let refused = super::wire::finishing_press(Outcome::Ignored(Ignored::StillFinishing), || true);
    assert!(matches!(refused, Outcome::Refused(Refusal::StillFinishing)));
    let other = super::wire::finishing_press(Outcome::Ignored(Ignored::Throttled), || {
        panic!("only a still-finishing press reads the pill mode")
    });
    assert!(matches!(other, Outcome::Ignored(Ignored::Throttled)));
}

#[test]
fn swap_notices_keep_only_the_copy_generation() {
    use crate::insertion::swap_back::SwapSkipped::*;
    for (reason, kind) in [
        (NothingToUndo, "swap_nothing_to_undo"),
        (Expired, "swap_expired"),
        (TypedSince, "swap_typed_since"),
        (FocusChanged, "swap_focus_changed"),
        (Terminal, "swap_terminal"),
        (CantVerify, "swap_cant_verify"),
        (SecureInput, "swap_secure_input"),
        (NotWatching, "swap_not_watching"),
        (Busy, "swap_busy"),
        (UncertainWrite, "swap_uncertain_write"),
    ] {
        let outcome = Outcome::ActionFailed(ActionFailed::SwapBack(reason));
        assert_eq!(
            pill_events(Scope::take(42), &outcome),
            vec![("island-notice", json!({"kind":kind,"generation":42}))]
        );
        assert_eq!(
            pill_events(Scope::Session, &outcome),
            vec![("island-notice", json!({"kind":kind}))]
        );
    }
    assert_eq!(
        pill_events(
            Scope::Session,
            &Outcome::Changed(Changed::SwappedToUnpolished)
        ),
        vec![("island-notice", json!({"kind":"swapped_to_unpolished"}))]
    );
    // A success: no `swap_*` kind, so no failure card and no Copy original.
    let undone = Outcome::Changed(Changed::VoiceEditUndone);
    assert_eq!(
        pill_events(Scope::Session, &undone),
        vec![("island-notice", json!({"kind":"voice_edit_undone"}))]
    );
}

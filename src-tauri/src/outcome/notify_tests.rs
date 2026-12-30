use super::super::notify_memory::SAME_CAUSE;
use super::super::tests::{golden, recovery};
use super::*;
use crate::commands::text::PasteOutcome;
use crate::recording::queue::HeldReason;
use serde_json::json;
use std::time::Duration;

/// Outcomes a user with no pill can see or expects. Everything else must be told.
fn quiet(outcome: &Outcome) -> bool {
    matches!(
        outcome,
        Outcome::Ignored(Ignored::Throttled)
            | Outcome::NothingHeard(NothingHeard::TooShort { .. })
            | Outcome::Live(Live::LongSilence)
            | Outcome::Delivered(Delivered::Text {
                paste: PasteOutcome::Pasted,
                ..
            })
            | Outcome::Note(Note::PolishSkipped { .. })
            | Outcome::Changed(Changed::PolishOn | Changed::PolishOff | Changed::ShortcutsRetired)
    )
}

#[test]
fn every_blocked_start_and_undelivered_take_is_told() {
    for (outcome, _) in golden() {
        assert_eq!(notice(&outcome).is_none(), quiet(&outcome), "{outcome:?}");
    }
}

fn title(outcome: Outcome) -> &'static str {
    notice(&outcome)
        .unwrap_or_else(|| panic!("{outcome:?} was silent"))
        .title
}

#[test]
fn each_blocked_start_names_its_own_cause() {
    use Refusal::*;
    for (refusal, expected) in [
        (LicenseCheckFailed, "Couldn't verify your license"),
        (LicenseVerifyRequired, "Couldn't verify your license"),
        (TrialNotStarted, "Start your free trial"),
        (TrialEnded, "Your free trial has ended"),
        (LicenseLoading, "Voicetypr is still starting"),
        (
            NoSource {
                remote_unavailable: true,
                cloud_key_missing: false,
            },
            "Your other computer is offline",
        ),
        (
            NoSource {
                remote_unavailable: false,
                cloud_key_missing: true,
            },
            "Cloud key missing",
        ),
        (
            NoSource {
                remote_unavailable: false,
                cloud_key_missing: false,
            },
            "No voice engine set up",
        ),
        (SelectedModel("x"), "Your voice model isn't ready"),
        (CloudKeyRejected, "Cloud key rejected"),
        (SonioxStorageFull, "Soniox storage is full"),
        (DiskFull, "Disk is full"),
        (AccessibilityOff, "Allow Accessibility to paste"),
        (StillFinishing, "Still transcribing"),
    ] {
        assert_eq!(title(Outcome::Refused(refusal)), expected);
    }
    for (mic, expected) in [
        (MicFailure::PermissionDenied, "Microphone access is off"),
        (MicFailure::Busy, "Another app is using your microphone"),
        (MicFailure::Missing, "No microphone found"),
        (MicFailure::Unknown, "Couldn't start the microphone"),
    ] {
        assert_eq!(
            title(Outcome::StartFailed(StartFailure::Microphone(mic))),
            expected
        );
    }
    assert_eq!(
        title(Outcome::StartFailed(StartFailure::Other)),
        "Recording failed"
    );
    assert_eq!(
        title(Outcome::Ignored(Ignored::QueueFull { unfinished: 5 })),
        "Too many dictations at once"
    );
}

#[test]
fn text_that_did_not_reach_its_field_is_told() {
    let held = |reason| title(Outcome::Held(Held { reason }));
    assert_eq!(
        held(HeldReason::WindowClosed),
        "Not pasted: that window is closed"
    );
    assert_eq!(
        held(HeldReason::NotInFront),
        "Not pasted: you moved to another window"
    );
    let clip = |paste| notice(&Outcome::Delivered(Delivered::AudioClip { paste }));
    assert!(clip(PasteOutcome::Pasted).is_none());
    assert_eq!(
        clip(PasteOutcome::LeftInClipboard).unwrap().title,
        "Copied, but not pasted"
    );
    // The paste outcome and the refusal of one take name the same cause.
    assert_eq!(
        clip(PasteOutcome::NoPermission),
        notice(&Outcome::Refused(Refusal::AccessibilityOff))
    );
    assert_eq!(
        title(Outcome::Delivered(Delivered::PasteFailed {
            in_history: false
        })),
        "Your words were not saved"
    );
}

#[test]
fn takes_that_heard_nothing_say_so() {
    let kept = |kind: &str, retry_failed: bool| {
        let recovery = serde_json::from_value(json!({
            "generation": 7, "id": "clip", "kind": kind, "engine_short": "Soniox",
            "alt_engine_short": null, "alt_engine_id": null, "expires_in_ms": 30000,
            "retry_ready": true, "retry_failed": retry_failed
        }))
        .unwrap();
        notice(&Outcome::Kept(Box::new(recovery))).unwrap()
    };
    assert_eq!(kept("no_speech", false), no_speech());
    assert_eq!(
        notice(&Outcome::NothingHeard(NothingHeard::NoSpeech)),
        Some(no_speech())
    );
    assert_eq!(kept("no_audio", false), mic_silent());
    assert_eq!(
        notice(&Outcome::Note(Note::MicSilentLive)),
        Some(mic_silent())
    );
    assert_eq!(
        kept("mic_dropped_empty", false).title,
        "Your microphone disconnected"
    );
    assert_eq!(kept("no_speech", true).title, "Transcription failed");
    for kind in [
        "unknown",
        "cloud_failed",
        "network_offline",
        "model_missing",
        "remote_offline",
        "integrity",
        "engine_timed_out",
        "engine_failed",
        "key_rejected",
    ] {
        let failed = kept(kind, false);
        assert_eq!(failed.title, "Transcription failed", "{kind}");
        assert_eq!(failed.repeat, Repeat::PerRecording("clip".into(), 7));
    }
    for ended in [TakeEnded::SilenceStopped, TakeEnded::SilenceDiscarded] {
        assert_eq!(
            title(Outcome::TakeEnded(ended)),
            "Stopped after 5 minutes of silence"
        );
    }
}

#[test]
fn a_cut_short_recording_states_only_the_duration_that_survived() {
    assert_eq!(
        cut_short_body(Some(74_991), "Retry."),
        "1:14 of audio survived. Retry."
    );
    assert_eq!(
        cut_short_body(None, "Free up space."),
        "Recording cut short. Free up space."
    );
}

#[test]
fn one_cause_is_told_once_in_a_while_but_a_different_cause_at_once() {
    let mut sent = Sent::new();
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let ended = notice(&Outcome::Refused(Refusal::TrialEnded)).unwrap();
    let busy = notice(&Outcome::StartFailed(StartFailure::Microphone(
        MicFailure::Busy,
    )))
    .unwrap();
    assert!(sent.admit(&ended, 1, start));
    assert!(!sent.admit(&ended, 2, after(1)));
    assert!(sent.admit(&busy, 3, after(2)));
    // Alternating causes do not reset each other.
    assert!(!sent.admit(&ended, 4, after(3)));
    assert!(sent.admit(&ended, 5, start + SAME_CAUSE));
    // Nothing was shown, so the next press may tell it.
    sent.forget(&ended);
    assert!(sent.admit(&ended, 6, start + SAME_CAUSE));
}

#[test]
fn a_still_finishing_take_is_told_once_and_a_lost_take_every_time() {
    let mut sent = Sent::new();
    let now = Instant::now();
    let finishing = notice(&Outcome::Refused(Refusal::StillFinishing)).unwrap();
    assert!(sent.admit(&finishing, 4, now));
    assert!(!sent.admit(&finishing, 4, now + Duration::from_secs(60)));
    assert!(sent.admit(&finishing, 5, now));

    let kept = notice(&Outcome::Kept(Box::new(recovery()))).unwrap();
    assert!(sent.admit(&kept, 7, now));
    assert!(!sent.admit(&kept, 7, now + Duration::from_secs(60)));

    let lost = notice(&Outcome::Delivered(Delivered::CopyFailed {
        in_history: false,
    }))
    .unwrap();
    assert!(sent.admit(&lost, 8, now) && sent.admit(&lost, 9, now));
}

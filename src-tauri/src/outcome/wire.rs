//! Today's wire for each outcome: pill events through the replay-safe outbox,
//! the tray status line, and dashboard events only while the window is visible.
use super::*;
use crate::commands::pill_feedback;
use crate::insertion::swap_back;
use crate::recording::island::RecoveryKind;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tauri::{Emitter, Manager};

pub use crate::commands::island_notice::NoticeKind;

pub(super) fn show<R: tauri::Runtime>(app: &AppHandle<R>, scope: Scope, outcome: Outcome) {
    let take = scope.generation();
    let generation = take.unwrap_or_else(crate::commands::audio::current_recording_generation);
    let outcome = finishing_press(outcome, || pill_feedback::pill_mode(app) == "never");
    if already_shown(&outcome, take, crate::recording::kept::has_generation) {
        log::debug!("Failure already shown by its kept recording");
        return;
    }
    notify_when_pill_is_off(app, generation, &outcome);
    let blocked = blocked_kind(&outcome);
    match &outcome {
        Outcome::StartFailed(StartFailure::Microphone(_)) => crate::telemetry::capture_error(
            "audio_device_failed",
            crate::telemetry::current_context(),
        ),
        Outcome::Note(Note::MicDropped { .. }) => crate::telemetry::capture_error(
            "audio_device_failed",
            crate::telemetry::ErrorContext {
                generation: Some(generation),
                ..Default::default()
            },
        ),
        // Sent from memory: a full disk may have stopped the log writer too.
        Outcome::Note(Note::DiskFull { .. }) | Outcome::Refused(Refusal::DiskFull) => {
            crate::telemetry::capture_error(
                "recording_disk_full",
                crate::telemetry::ErrorContext {
                    generation: Some(generation),
                    ..Default::default()
                },
            )
        }
        Outcome::Note(Note::WriteFailed { .. }) => crate::telemetry::capture_error(
            "recording_write_failed",
            crate::telemetry::ErrorContext {
                generation: Some(generation),
                ..Default::default()
            },
        ),
        _ => {}
    }
    // A stale take loses its pill and tray feedback, never its dashboard message.
    let stale = (blocked.is_some() || matches!(outcome, Outcome::Note(_)))
        && !confirmed_capture_loss(&outcome)
        && take.is_some_and(crate::recording::take::abandoned);
    if !stale {
        show_fresh(app, scope, generation, blocked, &outcome);
    }
    if let Some((event, payload)) = dashboard_event(&outcome) {
        let _ = emit_visible_main(app, event, payload);
    }
}

/// A press while the last take is still transcribing changes nothing. While
/// the pill shows that work it stays quiet; with the pill off nothing on
/// screen says so, so the press is refused with its reason.
pub(super) fn finishing_press(outcome: Outcome, pill_off: impl FnOnce() -> bool) -> Outcome {
    match outcome {
        Outcome::Ignored(Ignored::StillFinishing) if pill_off() => {
            Outcome::Refused(Refusal::StillFinishing)
        }
        outcome => outcome,
    }
}

/// With the pill off, a shortcut that did nothing says why in a notification.
pub(super) fn action_failed_notification(failed: ActionFailed) -> (&'static str, &'static str) {
    match failed {
        ActionFailed::SwapBack(reason) => {
            let body = if reason.offers_copy() && swap_back::copy_fallback_generation().is_some() {
                "Copy original is available in the Voicetypr menu."
            } else {
                "Check your last dictation in the editor."
            };
            (reason.message(), body)
        }
        ActionFailed::NothingInHistory => (
            "No transcription yet",
            "Dictate something first, then the shortcut can copy or paste it.",
        ),
        ActionFailed::CopyLast => (
            "Couldn't copy",
            "Copy your last transcription from History in Voicetypr.",
        ),
        ActionFailed::PasteLast => (
            "Couldn't paste",
            "Copy your last transcription from History in Voicetypr.",
        ),
        ActionFailed::PasteLastCopied => (
            "Couldn't paste",
            "Your last transcription is on the clipboard. Paste it yourself.",
        ),
        ActionFailed::Cancel => (
            "Cancelled, but the mic may still be on",
            "If its light stays on, restart Voicetypr.",
        ),
        ActionFailed::PolishToggle => (
            "Couldn't switch Polish",
            "Turn Polish on or off on the Polish screen.",
        ),
        ActionFailed::OpenDashboard => (
            "Couldn't open Voicetypr",
            "Open it from its icon in the menu bar or system tray.",
        ),
    }
}

/// The take a still-transcribing notification was last sent for: one per
/// take, however often the shortcut is pressed while it finishes.
static FINISHING_NOTIFIED: AtomicU64 = AtomicU64::new(0);

pub(super) fn first_for_take(last: &AtomicU64, generation: u64) -> bool {
    last.swap(generation, Ordering::SeqCst) != generation
}

/// One failure, one card: when a failed take's recording was kept, its card
/// names the failure and offers Retry, so no failure notice repeats it.
pub(super) fn already_shown(
    outcome: &Outcome,
    take: Option<u64>,
    kept: impl Fn(u64) -> bool,
) -> bool {
    matches!(outcome, Outcome::TranscribeFailed(_)) && take.is_some_and(kept)
}

/// The last kept recording a notification was sent for, with whether it was a
/// failed retry: a kept card is republished when its audio finishes or a
/// cancel restores it, and that is not a new failure.
static NOTIFIED: Mutex<Option<(String, u64)>> = Mutex::new(None);
pub(super) fn cut_short_body(captured_ms: Option<u64>, retry: &str) -> String {
    match captured_ms {
        Some(ms) if ms < 1000 => format!("Less than a second of audio survived. {retry}"),
        Some(ms) => format!(
            "{}:{:02} of audio survived. {retry}",
            ms / 60_000,
            ms / 1000 % 60
        ),
        None => format!("Recording cut short. {retry}"),
    }
}

/// With the pill turned off nothing on screen would say a take failed, so the
/// failure becomes a system notification instead, once per failure.
fn notify_when_pill_is_off<R: tauri::Runtime>(
    app: &AppHandle<R>,
    generation: u64,
    outcome: &Outcome,
) {
    let cut_short;
    let (title, body, recovery) = match outcome {
        Outcome::Kept(recovery) if recovery.source_changed => (
            "Original source unavailable",
            "Reconnect it or choose an on-device model in Home.",
            Some((recovery.id().to_owned(), recovery.generation())),
        ),
        Outcome::Kept(recovery) if recovery.delivery_issue().is_some() => {
            use crate::recording::kept::DeliveryIssue;
            let (title, body) = match recovery.delivery_issue() {
                Some(DeliveryIssue::CheckSave | DeliveryIssue::TranscribeForHistory) => (
                    "Check before pasting again",
                    "History couldn't be saved. Open Home to save without pasting again.",
                ),
                Some(DeliveryIssue::Check) => ("Check before pasting again", "Review the text in History."),
                Some(DeliveryIssue::Save) => ("Couldn't save to History", "Retry in Home to save without pasting again."),
                Some(DeliveryIssue::Settings) => ("Couldn't read settings", "Open Home in Voicetypr to try again."),
                _ => ("Couldn't deliver the text", "Open Home in Voicetypr to try again."),
            };
            (title, body, Some((recovery.id().to_owned(), recovery.generation())))
        }
        Outcome::Kept(recovery) if recovery.kind() == RecoveryKind::Incomplete => {
            let disk_full = recovery.partial.is_some_and(|p| p.disk_full);
            let title = if recovery.retry_failed() {
                "Retry failed · Recording incomplete"
            } else if disk_full {
                "Disk full · Recording incomplete"
            } else {
                "Recording incomplete"
            };
            let action = if recovery.unsaved {
                "Only part may be available. It may not survive quitting. Check Home before you quit."
            } else if disk_full {
                "Free up space, then retry from Home."
            } else {
                "Retry the available audio from Home."
            };
            cut_short = cut_short_body(recovery.partial.and_then(|p| p.captured_ms), action);
            (title, cut_short.as_str(), Some((recovery.id().to_owned(), recovery.generation())))
        }
        Outcome::Kept(recovery)
            if recovery.retry_failed()
                || !matches!(
                    recovery.kind(),
                    RecoveryKind::NoSpeech
                        | RecoveryKind::NoAudio
                        | RecoveryKind::MicDroppedEmpty
                        | RecoveryKind::Incomplete
                ) =>
        {
            (
                "Transcription failed",
                "Your recording is kept. Open Voicetypr to retry it.",
                Some((recovery.id().to_owned(), recovery.generation())),
            )
        }
        Outcome::TranscribeFailed(TranscribeFailed {
            retry_from_history: true,
        }) => (
            "Transcription failed",
            "Open History in Voicetypr to retry it.",
            None,
        ),
        Outcome::TranscribeFailed(_) => ("Transcription failed", "Please try again.", None),
        Outcome::StartFailed(StartFailure::Other) => (
            "Recording failed",
            "Voicetypr could not start recording. Please try again.",
            None,
        ),
        Outcome::Delivered(Delivered::CopyFailed { in_history: true }) => (
            "Couldn't copy",
            "Copy your transcription from History in Voicetypr.",
            None,
        ),
        Outcome::Delivered(Delivered::PasteUncertain { in_history }) => (
            "Check the field before pasting again",
            if *in_history {
                "If the text is missing, copy it from History in Voicetypr."
            } else {
                "Not saved to History. If the text is missing, dictate again."
            },
            None,
        ),
        Outcome::Delivered(Delivered::PasteFailed { in_history: true }) => (
            "Couldn't paste",
            "Copy your transcription from History in Voicetypr.",
            None,
        ),
        Outcome::Delivered(
            Delivered::CopyFailed { in_history: false }
            | Delivered::PasteFailed { in_history: false },
        ) => (
            "Your words were not saved",
            "Voicetypr could not paste, copy or save them. Please dictate again.",
            None,
        ),
        Outcome::Note(Note::DiskFull { captured_ms }) => (
            "Disk full",
            match captured_ms {
                Some(0) => "Nothing was recorded. Free up space to keep dictating.",
                _ => {
                    cut_short = cut_short_body(*captured_ms, "Free up space, then retry the audio in Voicetypr.");
                    cut_short.as_str()
                }
            },
            None,
        ),
        Outcome::Note(Note::WriteFailed { captured_ms }) => match captured_ms {
            Some(0) => (
                "Recording failed",
                "Voicetypr couldn't save the audio. Nothing was recorded.",
                None,
            ),
            _ => {
                cut_short = cut_short_body(*captured_ms, "Retry the audio in Voicetypr.");
                ("Couldn't save all the audio", cut_short.as_str(), None)
            }
        },
        Outcome::Note(Note::StorageFailed) => (
            "Couldn't save the recording",
            "Check Home for a retry before you quit. If it's not there, please dictate again.",
            None,
        ),
        Outcome::Refused(Refusal::DiskFull) => (
            "Disk is full",
            "Free up space to dictate.",
            None,
        ),
        Outcome::Refused(Refusal::CloudKeyRejected) => (
            "Cloud key rejected",
            "Your cloud key was rejected. Update it on the Transcription screen.",
            None,
        ),
        Outcome::ActionFailed(failed) => {
            let (title, body) = action_failed_notification(*failed);
            (title, body, None)
        }
        Outcome::Refused(Refusal::AccessibilityOff) => (
            "Allow Accessibility to paste",
            "Your words are on the clipboard. Paste them yourself, or allow Voicetypr in Accessibility settings.",
            None,
        ),
        Outcome::Changed(Changed::PolishNeedsSetup) => (
            "Set up an AI model to use Polish",
            "Choose an AI model on the Polish screen.",
            None,
        ),
        Outcome::Refused(Refusal::StillFinishing) => (
            "Still transcribing",
            "Your last dictation is still being transcribed. Press your shortcut again when it's done.",
            None,
        ),
        _ => return,
    };
    let Some(native) = native(app) else {
        return;
    };
    if pill_feedback::pill_mode(native) != "never" {
        return;
    }
    if matches!(outcome, Outcome::Refused(Refusal::StillFinishing))
        && !first_for_take(&FINISHING_NOTIFIED, generation)
    {
        return;
    }
    if let Some(failure) = recovery {
        let mut notified = NOTIFIED.lock().unwrap_or_else(|e| e.into_inner());
        if notified.as_ref() == Some(&failure) {
            return;
        }
        *notified = Some(failure);
    }
    use tauri_plugin_notification::NotificationExt;
    if let Err(error) = native
        .notification()
        .builder()
        .title(title)
        .body(body)
        .show()
    {
        log::warn!("Failure notification not shown: {error}");
        if matches!(outcome, Outcome::Refused(Refusal::StillFinishing)) {
            // Nothing was shown, so the next press for this take may try again.
            let _ = FINISHING_NOTIFIED.compare_exchange(
                generation,
                0,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
        }
    }
}

fn confirmed_capture_loss(outcome: &Outcome) -> bool {
    matches!(
        outcome,
        Outcome::Note(
            Note::DiskFull {
                captured_ms: Some(0)
            } | Note::WriteFailed {
                captured_ms: Some(0)
            }
        )
    )
}

fn show_fresh<R: tauri::Runtime>(
    app: &AppHandle<R>,
    scope: Scope,
    generation: u64,
    blocked: Option<(BlockedKind, IslandAction)>,
    outcome: &Outcome,
) {
    let take = scope.generation();
    // An older take still finishing never overwrites the tray of the take on the mic.
    let owns_tray = take.is_none_or(|g| !crate::commands::audio::recording_generation_is_stale(g));
    if let Some((kind, action)) = blocked {
        crate::observability::emit(
            "dictation_blocked",
            vec![("kind", serde_json::to_value(kind).unwrap())],
            Some(generation),
        );
        if let Some(native) = native(app).filter(|_| owns_tray) {
            crate::menu::runtime::blocked(native, kind, action);
        }
        pill_feedback::cancel_terminal_hide(generation);
    }
    if let Some(state) = island_state(outcome) {
        crate::observability::emit("island_state", vec![("state", state)], Some(generation));
    }
    if let Outcome::Kept(recovery) = outcome {
        if recovery.kind() == RecoveryKind::KeyRejected {
            if let Some(native) = native(app).filter(|_| owns_tray) {
                crate::menu::runtime::blocked(
                    native,
                    BlockedKind::CloudKeyRejected,
                    IslandAction::OpenCloudKeys,
                );
            }
        }
        crate::observability::update(
            recovery.generation(),
            "recovery_kind",
            serde_json::to_value(recovery.kind()).unwrap(),
        );
        pill_feedback::cancel_terminal_hide(recovery.generation());
    }
    let paste = paste_outcome_for(take, outcome);
    if let Some((_, payload)) = &paste {
        let _ = app.emit_to("main", "paste-outcome", payload.clone());
    }
    for (event, mut payload) in pill_events(scope, outcome) {
        if confirmed_capture_loss(outcome) {
            payload["queued_take"] = true.into();
        }
        if matches!(
            outcome,
            Outcome::TakeEnded(TakeEnded::SilenceStopped | TakeEnded::SilenceDiscarded)
        ) {
            payload["generation"] = generation.into();
        }
        pill_feedback::send(app, event, payload);
    }
    if let (Some((name, _)), Some(take)) = (paste, take) {
        if let Some(native) = native(app) {
            pill_feedback::schedule_terminal_hide(native, take, name);
        }
    }
}

/// Every pill event an outcome produces, in order. Pure, so tests pin the wire.
pub(super) fn pill_events(scope: Scope, outcome: &Outcome) -> Vec<(&'static str, Value)> {
    let generation = scope.generation().unwrap_or_default();
    if let Some((kind, action)) = blocked_kind(outcome) {
        return vec![(
            "dictation-blocked",
            json!({"generation": generation, "kind": kind, "action": action}),
        )];
    }
    if let Some(kind) = notice_kind(outcome) {
        if matches!(outcome, Outcome::ActionFailed(ActionFailed::SwapBack(_)))
            && scope.generation().is_some()
        {
            return vec![(
                "island-notice",
                json!({"kind":kind,"generation":generation}),
            )];
        }
        return vec![("island-notice", json!({ "kind": kind }))];
    }
    if let Some((_, payload)) = paste_outcome_for(scope.generation(), outcome) {
        return vec![("paste-outcome", payload)];
    }
    match outcome {
        Outcome::Ignored(Ignored::QueueFull { unfinished }) => {
            vec![("queue-full", json!({ "unfinished": unfinished }))]
        }
        Outcome::Held(Held { reason }) => {
            let (name, icon_key) =
                crate::recording::queue::held_app(generation).unwrap_or_default();
            vec![(
                "dictation-held",
                json!({
                    "generation": generation,
                    "reason": reason,
                    "app": { "name": name, "icon_key": icon_key },
                }),
            )]
        }
        Outcome::NothingHeard(NothingHeard::TooShort { hold }) => vec![(
            "recording-too-short",
            json!({"generation": generation, "mode": if *hold { "hold" } else { "toggle" }}),
        )],
        Outcome::Kept(recovery) => vec![(
            "dictation-recovery",
            serde_json::to_value(&**recovery).unwrap(),
        )],
        Outcome::Note(note) => vec![(
            "dictation-note",
            serde_json::to_value(crate::recording::island::NoteEvent {
                generation,
                note: note.clone(),
            })
            .unwrap(),
        )],
        _ => vec![],
    }
}

fn blocked_kind(outcome: &Outcome) -> Option<(BlockedKind, IslandAction)> {
    Some(match outcome {
        Outcome::Refused(refusal) => match refusal {
            Refusal::LicenseCheckFailed => (
                BlockedKind::LicenseCheckFailed,
                IslandAction::RecheckLicense,
            ),
            Refusal::LicenseVerifyRequired => (
                BlockedKind::LicenseVerifyRequired,
                IslandAction::RecheckLicense,
            ),
            Refusal::TrialNotStarted => (BlockedKind::TrialNotStarted, IslandAction::OpenLicense),
            Refusal::TrialEnded => (BlockedKind::TrialEnded, IslandAction::OpenLicense),
            Refusal::LicenseLoading => (BlockedKind::StartingUp, IslandAction::RecheckLicense),
            Refusal::NoSource {
                cloud_key_missing: true,
                ..
            }
            | Refusal::EngineMissing {
                cloud_key_missing: true,
                ..
            } => (BlockedKind::CloudKeyMissing, IslandAction::OpenCloudKeys),
            Refusal::NoSource { .. }
            | Refusal::SelectedModel(_)
            | Refusal::EngineMissing { .. } => (BlockedKind::NoEngine, IslandAction::OpenModels),
            Refusal::CloudKeyRejected => {
                (BlockedKind::CloudKeyRejected, IslandAction::OpenCloudKeys)
            }
            Refusal::SonioxStorageFull => {
                (BlockedKind::SonioxStorageFull, IslandAction::OpenStorage)
            }
            // Space is freed outside Voicetypr: the pill notice has no button;
            // the tray's item opens Settings.
            Refusal::DiskFull => (BlockedKind::DiskFull, IslandAction::OpenSettings),
            Refusal::AccessibilityOff => (
                BlockedKind::AccessibilityOff,
                IslandAction::OpenAccessibility,
            ),
            Refusal::StillFinishing => return None,
        },
        Outcome::StartFailed(StartFailure::Microphone(mic)) => match mic {
            MicFailure::PermissionDenied => (
                BlockedKind::MicPermissionDenied,
                IslandAction::OpenMicSettings,
            ),
            MicFailure::Busy => (BlockedKind::MicBusy, IslandAction::ChooseMic),
            MicFailure::Missing => (BlockedKind::MicMissing, IslandAction::ChooseMic),
        },
        _ => return None,
    })
}

fn notice_kind(outcome: &Outcome) -> Option<NoticeKind> {
    Some(match outcome {
        Outcome::Ignored(Ignored::Throttled) => NoticeKind::ShortcutThrottled,
        Outcome::Ignored(Ignored::StillFinishing) | Outcome::Refused(Refusal::StillFinishing) => {
            NoticeKind::Finishing
        }
        Outcome::Ignored(Ignored::SecureInput) => NoticeKind::SecureInput,
        Outcome::StartFailed(StartFailure::Other) => NoticeKind::RecordingFailed,
        Outcome::TakeEnded(TakeEnded::SilenceStopped) => NoticeKind::SilenceStopped,
        Outcome::TakeEnded(TakeEnded::SilenceDiscarded) => NoticeKind::SilenceDiscarded,
        Outcome::TakeEnded(TakeEnded::MicrophoneChanged | TakeEnded::CancelFailed) => {
            NoticeKind::RecordingFailed
        }
        Outcome::NothingHeard(NothingHeard::NoSpeech) => NoticeKind::NoSpeech,
        Outcome::TranscribeFailed(TranscribeFailed {
            retry_from_history: true,
        }) => NoticeKind::HistoryRetry,
        Outcome::TranscribeFailed(TranscribeFailed {
            retry_from_history: false,
        }) => NoticeKind::TranscriptionFailed,
        Outcome::Delivered(Delivered::CopyFailed { in_history: true }) => NoticeKind::CopyFailed,
        Outcome::Delivered(Delivered::PasteFailed { in_history: true }) => NoticeKind::PasteFailed,
        Outcome::Delivered(Delivered::PasteUncertain { in_history: true }) => {
            NoticeKind::PasteUncertainHistory
        }
        Outcome::Delivered(Delivered::PasteUncertain { in_history: false }) => {
            NoticeKind::PasteUncertainUnsaved
        }
        Outcome::Delivered(
            Delivered::CopyFailed { in_history: false }
            | Delivered::PasteFailed { in_history: false },
        ) => NoticeKind::TextLost,
        Outcome::Changed(Changed::SwappedToUnpolished) => NoticeKind::SwappedToUnpolished,
        Outcome::Changed(Changed::PolishOn) => NoticeKind::PolishOn,
        Outcome::Changed(Changed::PolishOff) => NoticeKind::PolishOff,
        Outcome::Changed(Changed::PolishNeedsSetup) => NoticeKind::PolishSetup,
        Outcome::Changed(Changed::ShortcutsRetired) => NoticeKind::ShortcutsRetired,
        Outcome::Live(Live::LongSilence) => NoticeKind::LongSilence,
        Outcome::ActionFailed(failed) => match failed {
            ActionFailed::NothingInHistory => NoticeKind::NothingInHistory,
            ActionFailed::CopyLast => NoticeKind::CopyLastFailed,
            ActionFailed::PasteLast => NoticeKind::PasteLastFailed,
            ActionFailed::PasteLastCopied => NoticeKind::PasteLastCopied,
            ActionFailed::Cancel => NoticeKind::CancelFailed,
            ActionFailed::SwapBack(reason) => {
                use crate::insertion::swap_back::SwapSkipped::*;
                match reason {
                    NothingToUndo => NoticeKind::SwapNothingToUndo,
                    Expired => NoticeKind::SwapExpired,
                    TypedSince => NoticeKind::SwapTypedSince,
                    FocusChanged => NoticeKind::SwapFocusChanged,
                    Terminal => NoticeKind::SwapTerminal,
                    CantVerify => NoticeKind::SwapCantVerify,
                    SecureInput => NoticeKind::SwapSecureInput,
                    NotWatching => NoticeKind::SwapNotWatching,
                    Busy => NoticeKind::SwapBusy,
                    UncertainWrite => NoticeKind::SwapUncertainWrite,
                }
            }
            ActionFailed::PolishToggle => NoticeKind::PolishToggleFailed,
            ActionFailed::OpenDashboard => NoticeKind::OpenDashboardFailed,
        },
        _ => return None,
    })
}

fn island_state(outcome: &Outcome) -> Option<Value> {
    if let Some(kind) = notice_kind(outcome) {
        let kind = match kind {
            NoticeKind::PasteUncertainHistory => NoticeKind::PasteFailed,
            NoticeKind::PasteUncertainUnsaved => NoticeKind::TextLost,
            other => other,
        };
        return Some(serde_json::to_value(kind).unwrap());
    }
    match outcome {
        Outcome::NothingHeard(NothingHeard::TooShort { .. }) => Some("recording_too_short".into()),
        Outcome::Kept(_) => Some("recovery".into()),
        Outcome::Ignored(Ignored::QueueFull { .. }) => Some("queue_full".into()),
        Outcome::Held(_) => Some("held".into()),
        Outcome::Note(note) => serde_json::to_value(note)
            .ok()
            .and_then(|v| v.get("kind").cloned()),
        _ => None,
    }
}

fn paste_outcome_for(take: Option<u64>, outcome: &Outcome) -> Option<(&'static str, Value)> {
    match *outcome {
        Outcome::Delivered(Delivered::Text {
            paste,
            words,
            polished,
        }) => {
            let payload =
                crate::commands::text::paste_outcome_wire(&paste, words, polished, take, false);
            Some((payload.0, payload.1))
        }
        Outcome::Delivered(Delivered::AudioClip { paste }) => {
            let payload = crate::commands::text::paste_outcome_wire(&paste, 0, false, take, true);
            Some((payload.0, payload.1))
        }
        _ => None,
    }
}

fn dashboard_event(outcome: &Outcome) -> Option<(&'static str, Value)> {
    let Outcome::Refused(refusal) = outcome else {
        return None;
    };
    Some(match refusal {
        Refusal::LicenseCheckFailed => (
            "license-required",
            json!({
                "title": "License Check Failed",
                "message": "License check failed. Open License and retry, or re-enter your existing license key to activate it again.",
                "action": "restore"
            }),
        ),
        Refusal::LicenseVerifyRequired => (
            "license-required",
            json!({
                "title": "License Verification Required",
                "message": "Connect to the internet and revalidate your license to continue recording.",
                "action": "revalidate"
            }),
        ),
        Refusal::TrialNotStarted => (
            "license-required",
            json!({
                "title": "Start your free trial",
                "message": "Start your free trial here to dictate. If you already purchased a license, enter your key instead.",
                "action": "restore",
                "kind": "trial_not_started"
            }),
        ),
        Refusal::TrialEnded => (
            "license-required",
            json!({
                "title": "License Required",
                "message": "No active license or trial was found. If you already purchased a license, re-enter your existing key here to activate it again.",
                "action": "restore",
                "kind": "trial_ended"
            }),
        ),
        Refusal::NoSource {
            remote_unavailable,
            cloud_key_missing,
        } => {
            let (title, message) = if *remote_unavailable {
                (
                    "Selected Remote Unavailable",
                    "Selected remote unavailable. Reconnect or choose another source.",
                )
            } else if *cloud_key_missing {
                (
                    "No Speech Recognition Sources",
                    "Please configure your cloud transcription key in Transcription before recording.",
                )
            } else {
                ("No Speech Recognition Sources", "Connect a cloud provider or download a local model in Transcription before recording.")
            };
            (
                "no-models-error",
                json!({"title": title, "message": message, "action": "open-settings"}),
            )
        }
        Refusal::SelectedModel(message) => (
            "no-models-error",
            json!({
                "title": "Selected Model Unavailable", "message": message, "action": "open-settings"
            }),
        ),
        Refusal::EngineMissing { message, .. } => (
            "no-models-error",
            json!({
                "title": "No Models Installed", "message": message, "action": "open-settings"
            }),
        ),
        Refusal::LicenseLoading
        | Refusal::CloudKeyRejected
        | Refusal::SonioxStorageFull
        | Refusal::DiskFull
        | Refusal::AccessibilityOff
        | Refusal::StillFinishing => return None,
    })
}

/// The production handle, when this is one; test runtimes have no tray or window.
fn native<R: tauri::Runtime>(app: &AppHandle<R>) -> Option<&AppHandle> {
    (app as &dyn std::any::Any).downcast_ref::<AppHandle>()
}

/// Withdraw a notice that described a live state which has ended.
pub(crate) fn clear_notice<R: tauri::Runtime>(app: &AppHandle<R>, kind: NoticeKind) {
    pill_feedback::send(app, "island-notice-clear", json!({ "kind": kind }));
}

fn emit_visible_main<R: tauri::Runtime>(
    app: &AppHandle<R>,
    event: &str,
    payload: Value,
) -> Result<(), tauri::Error> {
    if app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
    {
        app.emit_to("main", event, payload)
    } else {
        Ok(())
    }
}

/// The queue's live rows: take ids and phases only, never content.
pub(super) fn show_queue<R: tauri::Runtime>(
    app: &AppHandle<R>,
    rows: &[crate::recording::queue::Row],
) {
    pill_feedback::send(app, "take-queue", json!({ "takes": rows }));
}

//! With the pill set to Never nothing on screen says why a dictation did not
//! start or where its text went, so a system notification does. Every outcome
//! is listed: one that stays quiet says so here, on purpose.
use super::notify_memory::Sent;
use super::*;
use crate::commands::pill_feedback;
use crate::insertion::swap_back;
use crate::recording::island::RecoveryKind;
use std::borrow::Cow;
use std::sync::Mutex;
use std::time::Instant;

/// When the same news may be told again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Repeat {
    /// Each one is a different loss, or the user asked for it just now.
    Always,
    /// One per take, however often the shortcut is pressed while it finishes.
    PerTake,
    /// One per kept recording and attempt: its card is published again when
    /// its audio finishes or a cancel restores it, which is not a new failure.
    PerRecording(String, u64),
    /// One per cause in a while: pressing a blocked shortcut again and again
    /// says nothing new.
    PerCause,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Notice {
    pub(super) title: &'static str,
    pub(super) body: Cow<'static, str>,
    pub(super) repeat: Repeat,
}
impl Notice {
    fn new(title: &'static str, body: impl Into<Cow<'static, str>>, repeat: Repeat) -> Self {
        Self {
            title,
            body: body.into(),
            repeat,
        }
    }
}

fn on_mac_or_pc(mac: &'static str, windows: &'static str) -> &'static str {
    if cfg!(target_os = "windows") {
        windows
    } else {
        mac
    }
}

/// Pure, and without a wildcard: a new outcome does not compile until someone
/// decides whether a user with no pill needs to hear about it.
pub(super) fn notice(outcome: &Outcome) -> Option<Notice> {
    match outcome {
        Outcome::Ignored(ignored) => ignored_notice(*ignored),
        Outcome::Refused(refusal) => Some(refusal_notice(refusal)),
        Outcome::StartFailed(failure) => Some(start_failure_notice(*failure)),
        Outcome::TakeEnded(ended) => Some(take_ended_notice(*ended)),
        // The user let go or tapped straight away: they know nothing was said.
        Outcome::NothingHeard(NothingHeard::TooShort { .. }) => None,
        Outcome::NothingHeard(NothingHeard::NoSpeech) => Some(no_speech()),
        Outcome::TranscribeFailed(TranscribeFailed { retry_from_history }) => Some(Notice::new(
            "Transcription failed",
            if *retry_from_history {
                "Open History in Voicetypr to retry it."
            } else {
                "Please dictate it again."
            },
            Repeat::Always,
        )),
        Outcome::Kept(recovery) => Some(kept_notice(recovery)),
        Outcome::Delivered(delivered) => delivered_notice(*delivered),
        Outcome::Held(Held { reason }) => {
            use crate::recording::queue::HeldReason;
            Some(Notice::new(
                match reason {
                    HeldReason::WindowClosed => "Not pasted: that window is closed",
                    HeldReason::NotInFront => "Not pasted: you moved to another window",
                },
                on_mac_or_pc(
                    "Your text is safe. Copy it from History, or from Voicetypr in the menu bar.",
                    "Your text is safe. Copy it from History, or from the Voicetypr tray icon.",
                ),
                Repeat::Always,
            ))
        }
        Outcome::Note(note) => note_notice(note),
        Outcome::Changed(changed) => changed_notice(*changed),
        // The take goes on; if it ends by itself, that is told.
        Outcome::Live(Live::LongSilence) => None,
        Outcome::ActionFailed(failed) => Some(action_failed_notice(*failed)),
    }
}

fn ignored_notice(ignored: Ignored) -> Option<Notice> {
    match ignored {
        // A double press of the same shortcut.
        Ignored::Throttled => None,
        Ignored::StillFinishing => Some(still_finishing()),
        Ignored::QueueFull { .. } => Some(Notice::new(
            "Too many dictations at once",
            "Voicetypr is still finishing your earlier dictations. Try again in a moment.",
            Repeat::PerCause,
        )),
        Ignored::SecureInput => Some(Notice::new(
            "Your shortcut may be blocked",
            "Another app is reading a password (Secure Input). Start or stop from the Voicetypr menu.",
            Repeat::PerCause,
        )),
    }
}

fn still_finishing() -> Notice {
    Notice::new(
        "Still transcribing",
        "Your last dictation is still being transcribed. Press your shortcut again when it's done.",
        Repeat::PerTake,
    )
}

fn no_speech() -> Notice {
    Notice::new(
        "No speech heard",
        "Voicetypr didn't hear any words. Check your microphone, then dictate again.",
        Repeat::PerCause,
    )
}

fn refusal_notice(refusal: &Refusal) -> Notice {
    let (title, body) = match refusal {
        Refusal::LicenseCheckFailed | Refusal::LicenseVerifyRequired => (
            "Couldn't verify your license",
            "Connect to the internet, then recheck it in Voicetypr.",
        ),
        Refusal::TrialNotStarted => (
            "Start your free trial",
            "Open Voicetypr to start your 7 free days, then dictate.",
        ),
        Refusal::TrialEnded => (
            "Your free trial has ended",
            "Open Voicetypr to buy a license or enter your key.",
        ),
        Refusal::LicenseLoading => (
            "Voicetypr is still starting",
            "Try your shortcut again in a moment.",
        ),
        Refusal::NoSource {
            remote_unavailable: true,
            ..
        } => (
            "Your other computer is offline",
            "Reconnect it, or choose another engine in Transcription.",
        ),
        Refusal::NoSource {
            cloud_key_missing: true,
            ..
        }
        | Refusal::EngineMissing {
            cloud_key_missing: true,
            ..
        } => (
            "Cloud key missing",
            "Add your key on the Transcription screen to dictate.",
        ),
        Refusal::NoSource { .. } => (
            "No voice engine set up",
            "Download a model or add a cloud key in Transcription.",
        ),
        Refusal::SelectedModel(_) | Refusal::EngineMissing { .. } => (
            "Your voice model isn't ready",
            "Download it again or choose another in Transcription.",
        ),
        Refusal::CloudKeyRejected => (
            "Cloud key rejected",
            "Your cloud key was rejected. Update it on the Transcription screen.",
        ),
        Refusal::SonioxStorageFull => (
            "Soniox storage is full",
            "Delete old recordings in Voicetypr to keep dictating.",
        ),
        Refusal::DiskFull => ("Disk is full", "Free up space to dictate."),
        Refusal::AccessibilityOff => return accessibility_off(),
        Refusal::StillFinishing => return still_finishing(),
    };
    Notice::new(title, body, Repeat::PerCause)
}

fn accessibility_off() -> Notice {
    Notice::new(
        "Allow Accessibility to paste",
        "Your words are on the clipboard. Paste them yourself, or allow Voicetypr in Accessibility settings.",
        Repeat::PerCause,
    )
}

fn start_failure_notice(failure: StartFailure) -> Notice {
    let (title, body) = match failure {
        StartFailure::Microphone(MicFailure::PermissionDenied) => (
            "Microphone access is off",
            on_mac_or_pc(
                "Allow Voicetypr in System Settings → Privacy & Security → Microphone.",
                "Allow Voicetypr in Settings → Privacy & security → Microphone.",
            ),
        ),
        StartFailure::Microphone(MicFailure::Busy) => (
            "Another app is using your microphone",
            "Close the call, or choose another microphone in the Voicetypr menu.",
        ),
        StartFailure::Microphone(MicFailure::Missing) => (
            "No microphone found",
            "Plug one in, or choose another in the Voicetypr menu.",
        ),
        StartFailure::Microphone(MicFailure::Unknown) => (
            "Couldn't start the microphone",
            "Try again, or choose another microphone in the Voicetypr menu.",
        ),
        StartFailure::Other => (
            "Recording failed",
            "Voicetypr could not start recording. Please try again.",
        ),
    };
    Notice::new(title, body, Repeat::PerCause)
}

fn take_ended_notice(ended: TakeEnded) -> Notice {
    let (title, body) = match ended {
        TakeEnded::SilenceStopped => (
            "Stopped after 5 minutes of silence",
            "What you said before that is being transcribed.",
        ),
        TakeEnded::SilenceDiscarded => (
            "Stopped after 5 minutes of silence",
            "No sound was recorded. Check your microphone, then dictate again.",
        ),
        TakeEnded::MicrophoneChanged => (
            "Dictation stopped",
            "You changed the microphone while dictating. Please dictate it again.",
        ),
        TakeEnded::CancelFailed => return action_failed_notice(ActionFailed::Cancel),
    };
    Notice::new(title, body, Repeat::Always)
}

fn delivered_notice(delivered: Delivered) -> Option<Notice> {
    use crate::commands::text::PasteOutcome;
    let (title, body) = match delivered {
        Delivered::Text { paste, .. } | Delivered::AudioClip { paste } => match paste {
            PasteOutcome::Pasted => return None,
            // The take also presents `Refusal::AccessibilityOff`: one cause, told once.
            PasteOutcome::NoPermission => return Some(accessibility_off()),
            PasteOutcome::LeftInClipboard => (
                "Copied, but not pasted",
                on_mac_or_pc(
                    "Press ⌘V where you want it.",
                    "Press Ctrl+V where you want it.",
                ),
            ),
        },
        Delivered::CopyFailed { in_history: true } => (
            "Couldn't copy",
            "Copy your transcription from History in Voicetypr.",
        ),
        Delivered::PasteFailed { in_history: true } => (
            "Couldn't paste",
            "Copy your transcription from History in Voicetypr.",
        ),
        Delivered::CopyFailed { in_history: false }
        | Delivered::PasteFailed { in_history: false } => (
            "Your words were not saved",
            "Voicetypr could not paste, copy or save them. Please dictate again.",
        ),
        Delivered::PasteUncertain { in_history } => (
            "Check the field before pasting again",
            if in_history {
                "If the text is missing, copy it from History in Voicetypr."
            } else {
                "Not saved to History. If the text is missing, dictate again."
            },
        ),
    };
    Some(Notice::new(title, body, Repeat::Always))
}

fn kept_notice(recovery: &crate::recording::kept::Recovery) -> Notice {
    use crate::recording::kept::DeliveryIssue;
    let once = Repeat::PerRecording(recovery.id().to_owned(), recovery.generation());
    if recovery.source_changed {
        return Notice::new(
            "Original source unavailable",
            "Reconnect it or choose an on-device model in History.",
            once,
        );
    }
    if let Some(issue) = recovery.delivery_issue() {
        let (title, body) = match issue {
            DeliveryIssue::CheckSave | DeliveryIssue::TranscribeForHistory => (
                "Check before pasting again",
                "History couldn't be saved. Open History to save without pasting again.",
            ),
            DeliveryIssue::Check => ("Check before pasting again", "Review the text in History."),
            DeliveryIssue::Save => (
                "Couldn't save to History",
                "Retry in History to save without pasting again.",
            ),
            DeliveryIssue::Settings => (
                "Couldn't read settings",
                "Open History in Voicetypr to try again.",
            ),
            DeliveryIssue::Busy
            | DeliveryIssue::Target
            | DeliveryIssue::Paste
            | DeliveryIssue::Copy
            | DeliveryIssue::Unsaved
            | DeliveryIssue::Storage => (
                "Couldn't deliver the text",
                "Open History in Voicetypr to try again.",
            ),
        };
        return Notice::new(title, body, once);
    }
    let failed = Notice::new(
        "Transcription failed",
        "Your recording is kept. Open Voicetypr to retry it.",
        once.clone(),
    );
    match recovery.kind() {
        RecoveryKind::Incomplete => {
            let disk_full = recovery.partial.is_some_and(|p| p.disk_full);
            let title = if recovery.retry_failed() {
                "Retry failed · Recording incomplete"
            } else if disk_full {
                "Disk full · Recording incomplete"
            } else {
                "Recording incomplete"
            };
            let action = if recovery.unsaved {
                "Only part may be available. It may not survive quitting. Check History before you quit."
            } else if disk_full {
                "Free up space, then retry from History."
            } else {
                "Retry the available audio from History."
            };
            Notice::new(
                title,
                cut_short_body(recovery.partial.and_then(|p| p.captured_ms), action),
                once,
            )
        }
        RecoveryKind::NoSpeech | RecoveryKind::NoAudio | RecoveryKind::MicDroppedEmpty
            if recovery.retry_failed() =>
        {
            failed
        }
        RecoveryKind::NoSpeech => no_speech(),
        RecoveryKind::NoAudio => mic_silent(),
        RecoveryKind::MicDroppedEmpty => Notice::new(
            "Your microphone disconnected",
            "Nothing was recorded. Reconnect it or choose another, then dictate again.",
            Repeat::PerCause,
        ),
        RecoveryKind::Unknown
        | RecoveryKind::CloudFailed
        | RecoveryKind::NetworkOffline
        | RecoveryKind::ModelMissing
        | RecoveryKind::RemoteOffline
        | RecoveryKind::Integrity
        | RecoveryKind::EngineTimedOut
        | RecoveryKind::EngineFailed
        | RecoveryKind::KeyRejected => failed,
    }
}

fn mic_silent() -> Notice {
    Notice::new(
        "No sound from your microphone",
        "It may be muted. Check it, or choose another in the Voicetypr menu.",
        Repeat::PerCause,
    )
}

fn note_notice(note: &Note) -> Option<Notice> {
    Some(match note {
        Note::MicDropped { captured_ms } => Notice::new(
            "Your microphone disconnected",
            cut_short_body(Some(*captured_ms), "The rest was not recorded."),
            Repeat::Always,
        ),
        Note::MicSilent | Note::MicSilentLive => mic_silent(),
        Note::StorageFailed => Notice::new(
            "Couldn't save the recording",
            "Check History for a retry before you quit. If it's not there, please dictate again.",
            Repeat::Always,
        ),
        Note::DiskFull {
            captured_ms: Some(0),
        } => Notice::new(
            "Disk full",
            "Nothing was recorded. Free up space to keep dictating.",
            Repeat::Always,
        ),
        Note::DiskFull { captured_ms } => Notice::new(
            "Disk full",
            cut_short_body(
                *captured_ms,
                "Free up space, then retry the audio in Voicetypr.",
            ),
            Repeat::Always,
        ),
        Note::WriteFailed {
            captured_ms: Some(0),
        } => Notice::new(
            "Recording failed",
            "Voicetypr couldn't save the audio. Nothing was recorded.",
            Repeat::Always,
        ),
        Note::WriteFailed { captured_ms } => Notice::new(
            "Couldn't save all the audio",
            cut_short_body(*captured_ms, "Retry the audio in Voicetypr."),
            Repeat::Always,
        ),
        Note::MicSwitched => Notice::new(
            "Dictation stopped",
            "The microphone changed before you spoke. Dictate again when ready.",
            Repeat::PerCause,
        ),
        Note::ParakeetPreparing => Notice::new(
            "Loading the speech model",
            "Your dictation is safe. It can take up to half a minute this time.",
            Repeat::PerCause,
        ),
        // A command that did nothing leaves the user's text as it was.
        Note::CommandMode { .. } => Notice::new(
            "That command didn't run",
            "Your text is unchanged. Check the selection and try again.",
            Repeat::PerCause,
        ),
        // The text arrived; only how it was made differs, and it is there to read.
        Note::TranslateFailed
        | Note::ModelFallback { .. }
        | Note::GpuFallback { .. }
        | Note::PolishSkipped { .. }
        | Note::PolishCliCommand { .. }
        | Note::CommandSkipped { .. }
        | Note::SendSkipped { .. }
        | Note::AgentNoteOffer => return None,
    })
}

fn changed_notice(changed: Changed) -> Option<Notice> {
    match changed {
        Changed::PolishNeedsSetup => Some(Notice::new(
            "Set up an AI model to use Polish",
            "Choose an AI model on the Polish screen.",
            Repeat::PerCause,
        )),
        // What the user asked for happened.
        Changed::SwappedToUnpolished
        | Changed::VoiceEditUndone
        | Changed::PolishOn
        | Changed::PolishOff
        | Changed::ShortcutsRetired => None,
    }
}

/// A shortcut that did nothing says why.
fn action_failed_notice(failed: ActionFailed) -> Notice {
    let (title, body) = match failed {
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
    };
    Notice::new(title, body, Repeat::Always)
}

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

static SENT: Mutex<Sent> = Mutex::new(Sent::new());

pub(super) fn when_pill_is_off<R: tauri::Runtime>(
    app: &AppHandle<R>,
    generation: u64,
    outcome: &Outcome,
) {
    let Some(notice) = notice(outcome) else {
        return;
    };
    let Some(native) = super::wire::native(app) else {
        return;
    };
    if pill_feedback::pill_mode(native) != "never" {
        return;
    }
    let sent = || SENT.lock().unwrap_or_else(|e| e.into_inner());
    if !sent().admit(&notice, generation, Instant::now()) {
        return;
    }
    use tauri_plugin_notification::NotificationExt;
    if let Err(error) = native
        .notification()
        .builder()
        .title(notice.title)
        .body(notice.body.as_ref())
        .show()
    {
        log::warn!("Failure notification not shown: {error}");
        sent().forget(&notice);
    }
}

#[cfg(test)]
#[path = "notify_tests.rs"]
mod tests;

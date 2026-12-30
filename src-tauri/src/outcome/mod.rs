//! One typed, content-free outcome per user action, and the one place that shows it.
//!
//! Stages decide *what happened*; only [`present`] decides *how the user is told*.
//! The pill and dashboard emitters are private to this module, so a stage cannot
//! show anything without naming an [`Outcome`], and every variant must have a
//! presentation for `present` to compile.
mod notify;
mod notify_memory;
mod wire;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub use crate::recording::island::PolishReason;
pub use crate::recording::island::{BlockedKind, IslandAction, Note};
use tauri::AppHandle;

pub(crate) use crate::recording::take::TakeId;
pub(crate) use wire::{clear_notice, NoticeKind};

#[must_use = "an outcome must reach outcome::present"]
#[derive(Clone, Debug)]
pub enum Outcome {
    /// A shortcut or tray press was heard but changed nothing.
    Ignored(Ignored),
    /// A start gate refused the dictation.
    Refused(Refusal),
    /// Recording could not start.
    StartFailed(StartFailure),
    /// A running take ended early.
    TakeEnded(TakeEnded),
    /// The take ended without words to transcribe.
    NothingHeard(NothingHeard),
    /// The take could not be turned into text.
    TranscribeFailed(TranscribeFailed),
    /// The take's audio was kept for a retry.
    Kept(Box<crate::recording::kept::Recovery>),
    /// What happened to the finished text.
    Delivered(Delivered),
    /// The text was kept for Paste here: its take's window is gone or not in front.
    Held(Held),
    /// A fact about a take that otherwise went through.
    Note(Note),
    /// Something the user changed by shortcut.
    Changed(Changed),
    /// Live state of the running take.
    Live(Live),
    /// A shortcut other than dictation could not do what it was asked.
    ActionFailed(ActionFailed),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ignored {
    /// A second press inside the 300 ms toggle window.
    Throttled,
    /// The last take is still transcribing.
    StillFinishing,
    /// The dictation queue is full: this many takes are still finishing.
    QueueFull { unfinished: usize },
    /// macOS Secure Input took the shortcut; the fallback may not cover it.
    // macOS-only producer; kept everywhere so the variant set is the same.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    SecureInput,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    LicenseCheckFailed,
    LicenseVerifyRequired,
    TrialNotStarted,
    TrialEnded,
    LicenseLoading,
    /// No usable source at start. The flags mirror the availability snapshot.
    NoSource {
        remote_unavailable: bool,
        cloud_key_missing: bool,
    },
    /// The selected local model is missing; the message comes from a fixed table.
    SelectedModel(&'static str),
    /// The engine chosen at stop time is missing.
    EngineMissing {
        cloud_key_missing: bool,
        message: String,
    },
    CloudKeyRejected,
    SonioxStorageFull,
    /// Too little free space to keep a take; see
    /// [`crate::recording::storage::start_refusal`].
    DiskFull,
    AccessibilityOff,
    /// The last take is still transcribing and the pill is off, so nothing on
    /// screen says so. Presented from [`Ignored::StillFinishing`] in that mode.
    StillFinishing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartFailure {
    Microphone(MicFailure),
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicFailure {
    PermissionDenied,
    Busy,
    Missing,
    /// The recorder gave a reason that names none of the above.
    Unknown,
}

impl MicFailure {
    /// Name the recorder's start error, only as far as its text really does.
    pub fn from_start_error(error: &str) -> Self {
        let error = error.to_ascii_lowercase();
        if error.contains("permission") || error.contains("access") {
            Self::PermissionDenied
        } else if error.contains("busy") || error.contains("in use") {
            Self::Busy
        } else if [
            "no input device",
            "no default input",
            "not found",
            "not available",
            "no longer available",
        ]
        .iter()
        .any(|missing| error.contains(missing))
        {
            Self::Missing
        } else {
            Self::Unknown
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeEnded {
    /// Five minutes of silence after speech: the take stops and is transcribed.
    SilenceStopped,
    /// Five minutes with no signal at all: the take is discarded.
    SilenceDiscarded,
    /// The microphone was changed in Settings during a take.
    MicrophoneChanged,
    /// Cancelling after the silence timeout failed.
    CancelFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NothingHeard {
    TooShort { hold: bool },
    NoSpeech,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscribeFailed {
    pub retry_from_history: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivered {
    /// The text reached the clipboard and was pasted, or was left there.
    Text {
        paste: crate::commands::text::PasteOutcome,
        words: u32,
        polished: bool,
    },
    /// The voice clip reached the clipboard and was pasted, or was left there.
    AudioClip {
        paste: crate::commands::text::PasteOutcome,
    },
    /// The clipboard copy itself failed; \`in_history\` once History has the text.
    CopyFailed {
        in_history: bool,
    },
    /// The text was not pasted for a reason other than Accessibility;
    /// `in_history` once History has the text.
    PasteFailed {
        in_history: bool,
    },
    PasteUncertain {
        in_history: bool,
    },
}

/// Why a take's text waits on a Paste here card instead of being pasted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub reason: crate::recording::queue::HeldReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Changed {
    SwappedToUnpolished,
    VoiceEditUndone,
    PolishOn,
    PolishOff,
    PolishNeedsSetup,
    ShortcutsRetired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Live {
    LongSilence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionFailed {
    /// Copy or paste last transcription found nothing in History.
    NothingInHistory,
    /// The last transcription could not reach the clipboard.
    CopyLast,
    /// The last transcription could not be pasted.
    PasteLast,
    /// The last transcription was left on the clipboard instead of pasted.
    PasteLastCopied,
    /// The take was cancelled, but the recorder reported an error stopping.
    Cancel,
    /// Polish could not be switched on or off.
    PolishToggle,
    SwapBack(crate::insertion::swap_back::SwapSkipped),
    /// The main window could not be opened.
    OpenDashboard,
}

/// Who an outcome belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// One dictation take. A take that is no longer current never shows a blocker or a note.
    Take(TakeId),
    /// The app as a whole: a setting changed, or text that did not come from a take.
    Session,
}

impl Scope {
    /// A take still identified by its recording generation.
    pub(crate) fn take(generation: u64) -> Self {
        Self::Take(TakeId::new(generation))
    }

    pub(crate) fn generation(self) -> Option<u64> {
        match self {
            Self::Take(take) => Some(take.generation()),
            Self::Session => None,
        }
    }
}

tokio::task_local! {
    static CAPTURED: std::sync::Mutex<Vec<Outcome>>;
}

/// Run `work` and hand back, besides its output, every outcome it presented on
/// this task, so a caller in another process hears what the user was shown.
pub(crate) async fn capture<F: std::future::Future>(work: F) -> (F::Output, Vec<Outcome>) {
    CAPTURED
        .scope(std::sync::Mutex::new(Vec::new()), async move {
            let output = work.await;
            let shown = CAPTURED.with(|shown| {
                std::mem::take(&mut *shown.lock().unwrap_or_else(|e| e.into_inner()))
            });
            (output, shown)
        })
        .await
}

/// The only way dictation feedback reaches the user.
pub fn present<R: tauri::Runtime>(app: &AppHandle<R>, scope: Scope, outcome: Outcome) {
    if scope
        .generation()
        .is_some_and(|generation| crate::recording::headless::outcome(generation, &outcome))
    {
        return;
    }
    let _ = CAPTURED.try_with(|shown| {
        shown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(outcome.clone())
    });
    // A headless start's refusal goes back to the command line only.
    if crate::recording::headless::starting() {
        return;
    }
    wire::show(app, scope, outcome);
}

/// Every unfinished take's phase for the pill, in start order. Live state, not
/// an outcome: it carries take ids and phases only.
pub(crate) fn show_queue<R: tauri::Runtime>(
    app: &AppHandle<R>,
    rows: &[crate::recording::queue::Row],
) {
    wire::show_queue(app, rows);
}

/// Present an outcome for the take the app is on now.
/// A headless start's outcome belongs to no earlier take (it is captured for
/// the command line); while a headless take is current, anything else (the
/// user's hotkey refused, say) is the app's, and the user sees it.
pub fn present_now<R: tauri::Runtime>(app: &AppHandle<R>, outcome: Outcome) {
    let take = crate::commands::audio::current_take();
    let scope = if crate::recording::headless::starting()
        || crate::recording::headless::is(take.generation())
    {
        Scope::Session
    } else {
        Scope::Take(take)
    };
    present(app, scope, outcome);
}

/// A failure the user has already been shown. Only [`fail`] makes one, so a
/// caller holding `Err(Told)` never presents a second card for it.
#[derive(Debug)]
pub struct Told(String);

impl Told {
    /// The internal reason, for logs and command callers.
    pub fn reason(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<Told> for String {
    fn from(told: Told) -> Self {
        told.0
    }
}

/// Present `outcome` and hand back the error that proves it was shown.
pub fn fail<R: tauri::Runtime>(
    app: &AppHandle<R>,
    scope: Scope,
    outcome: Outcome,
    reason: impl Into<String>,
) -> Told {
    present(app, scope, outcome);
    Told(reason.into())
}

/// [`fail`] for the take the app is on now.
pub fn fail_now<R: tauri::Runtime>(
    app: &AppHandle<R>,
    outcome: Outcome,
    reason: impl Into<String>,
) -> Told {
    present_now(app, outcome);
    Told(reason.into())
}

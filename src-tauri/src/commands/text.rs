use arboard::Clipboard;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;
use tauri::Manager;
use tauri_plugin_store::StoreExt;

#[cfg(not(target_os = "macos"))]
#[path = "text_clipboard_legacy.rs"]
mod legacy;
#[cfg(not(target_os = "macos"))]
use legacy::*;
#[path = "text_retry.rs"]
mod retry;
pub(crate) use retry::RetryPaste;

// rdev keyboard simulation (Linux paste only; macOS uses core-graphics, Windows uses Win32 SendInput).
#[cfg(target_os = "linux")]
use rdev::{simulate, EventType, Key as RdevKey, SimulateError};

// Enigo is only used by the Linux paste fallback below.
#[cfg(target_os = "linux")]
use enigo::{
    Direction::{Click, Press, Release},
    Enigo, Key, Keyboard, Settings,
};

use crate::insertion::send::{self, SendRequest};
use crate::recording::queue::{Commit, HeldReason};
use crate::utils::stop_stages::{self, Mark};

static INSERTION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Ensure prose ending in sentence punctuation has exactly one trailing space.
///
/// This is applied at the insertion boundary only, so stored transcription
/// history remains clean. Rules:
/// - `Hello world.` → `Hello world. `
/// - `Hello world. ` → `Hello world. ` (normalize to one)
/// - `Hello world` → `Hello world` (no sentence end, no space)
/// - `https://example.com.` → `https://example.com.` (URL-like, skip)
/// - `foo@bar.com.` → `foo@bar.com.` (email-like, skip)
/// - `x = y.` → `x = y.` (code-like, skip)
/// - `One.\n\nTwo.` → `One.\n\nTwo. ` (paragraphed prose; guards check the last line)
/// - `One.\nTwo.` → unchanged (single newlines are caller structure)
pub(crate) fn ensure_trailing_sentence_space(text: &str) -> String {
    let without_trailing_spaces = text.trim_end_matches(' ');
    if without_trailing_spaces.is_empty() {
        return text.to_string();
    }

    // Preserve explicit structural whitespace. The helper is for ergonomic
    // sentence spacing, not for rewriting caller-provided newlines/tabs at the
    // insertion boundary. The one multi-line shape that still gets the space is
    // paragraphed prose (a blank line between paragraphs, from the shared
    // formatting stage); its guards then look at the last line only.
    if without_trailing_spaces.ends_with('\n')
        || without_trailing_spaces.ends_with('\r')
        || without_trailing_spaces.ends_with('\t')
        || without_trailing_spaces.contains('\r')
    {
        return text.to_string();
    }
    let last_line = match without_trailing_spaces.rfind('\n') {
        Some(_) if !without_trailing_spaces.contains("\n\n") => return text.to_string(),
        Some(index) => &without_trailing_spaces[index + 1..],
        None => without_trailing_spaces,
    };

    let closing_punctuation = ['"', '\'', '“', '”', '’', ')', ']', '}'];
    let sentence_end = last_line
        .chars()
        .rev()
        .find(|c| !closing_punctuation.contains(c));

    // Only add space after sentence-ending punctuation, allowing closing
    // quotes/brackets after the punctuation.
    if !matches!(sentence_end, Some('.' | '!' | '?' | '।' | '۔')) {
        return text.to_string();
    }

    // Detect contexts where a trailing space would be harmful.
    let semantic_end = last_line.trim_end_matches(|c| closing_punctuation.contains(&c));
    let before_period = semantic_end.strip_suffix('.').unwrap_or(semantic_end);
    let looks_like_url = semantic_end.contains("://")
        || before_period.ends_with(".com")
        || before_period.ends_with(".org")
        || before_period.ends_with(".net")
        || before_period.ends_with(".io")
        || before_period.ends_with(".dev")
        || before_period.ends_with(".app");
    // Email-like: contains @ with no spaces (even if followed by period)
    let looks_like_email = before_period.contains('@') && !before_period.contains(' ');
    let looks_like_code = semantic_end.contains('=')
        || semantic_end.contains("->")
        || semantic_end.contains("::")
        || semantic_end.contains('{')
        || semantic_end.contains('}')
        || semantic_end.contains(';');

    if looks_like_url || looks_like_email || looks_like_code {
        return text.to_string();
    }

    // Preserve exactly one trailing space after the original closing punctuation.
    format!("{} ", without_trailing_spaces)
}

/// Why text was not pasted. The paste-outcome card was not shown for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PasteError {
    /// The take was cancelled or replaced, so it wants no text.
    Discarded,
    /// Another paste was running.
    Busy,
    /// The text could not be put on the clipboard or pasted.
    Failed,
}

impl std::fmt::Display for PasteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Discarded => "Dictation discarded",
            Self::Busy => "Text insertion already in progress",
            Self::Failed => "Text could not be pasted",
        })
    }
}

const NO_PERMISSION: &str = "No accessibility permission - text copied to clipboard. Please paste manually or grant accessibility permission.";

/// A command's answer: `true` when the paste was posted, `false` when it was
/// not; a missing permission stays an error for callers.
fn posted(result: Result<Inserted, PasteError>) -> Result<bool, String> {
    match result {
        Ok(Inserted::Posted) => Ok(true),
        Ok(Inserted::Copied) => Ok(false),
        Ok(Inserted::Held(_)) => Err("Focus changed; choose where to paste and try again".into()),
        Ok(Inserted::NoPermission) => Err(NO_PERMISSION.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
pub async fn insert_text(app: tauri::AppHandle, text: String) -> Result<(), String> {
    posted(paste_outside_take(app, text).await).map(|_| ())
}

/// Paste text that belongs to no take.
pub(crate) async fn paste_outside_take(
    app: tauri::AppHandle,
    text: String,
) -> Result<Inserted, PasteError> {
    insert_text_with_generation(
        app,
        (text, None),
        None,
        false,
        SendRequest::Never,
        None,
        None,
    )
    .await
    .result
}

/// What became of a dictation's text at the insertion itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Inserted {
    Posted,
    /// Left on the clipboard (the Copied card).
    Copied,
    /// Accessibility is off: the text was left on the clipboard, not pasted.
    NoPermission,
    /// An older take's window was not in front at the last check: nothing was
    /// pasted or copied, the text is the caller's to hold.
    Held(crate::recording::queue::HeldReason),
}

/// True when the paste was posted, false when the text was left on the clipboard.
pub(crate) async fn insert_text_posted(
    app: tauri::AppHandle,
    text: String,
) -> Result<bool, String> {
    posted(paste_outside_take(app, text).await)
}

pub(crate) type HistoryLease =
    std::sync::Arc<std::sync::OnceLock<crate::commands::updater::UpdateBlocker>>;

pub(crate) struct Insertion {
    pub result: Result<Inserted, PasteError>,
    pub may_have_posted: bool,
}

/// Paste a take's text. Every `Ok` outcome but `Held` was presented as its
/// paste card; a held take is the caller's to hold and present.
pub(crate) async fn insert_dictation_text(
    app: tauri::AppHandle,
    text: (String, Option<String>),
    generation: u64,
    polished: bool,
    send_request: SendRequest,
    history: Option<HistoryLease>,
) -> Insertion {
    let insertion = insert_text_with_generation(
        app.clone(),
        text,
        Some(generation),
        polished,
        send_request,
        None,
        history,
    )
    .await;
    if insertion.result.is_err() {
        // A permission outcome already owns its 2.5 s timeout. Other errors
        // have no terminal feedback; release the window immediately.
        super::pill_feedback::hide_after_failed_delivery(&app, generation);
    }
    insertion
}

pub(crate) async fn insert_retry_text(
    app: tauri::AppHandle,
    text: String,
    generation: u64,
    polished: bool,
    receipt: RetryPaste,
) -> Result<Inserted, PasteError> {
    insert_text_with_generation(
        app,
        (text, None),
        Some(generation),
        polished,
        SendRequest::Never,
        Some(receipt),
        None,
    )
    .await
    .result
}

async fn insert_text_with_generation(
    app: tauri::AppHandle,
    text: (String, Option<String>),
    generation: Option<u64>,
    polished: bool,
    send_request: SendRequest,
    retry: Option<RetryPaste>,
    history: Option<HistoryLease>,
) -> Insertion {
    let guard = match InsertionGuard::acquire(generation, history).await {
        Ok(guard) => std::sync::Arc::new(guard),
        Err(error) => {
            return Insertion {
                result: Err(error),
                may_have_posted: false,
            };
        }
    };
    let state_app = app.clone();
    let result = insert_guarded(
        app,
        text,
        generation,
        polished,
        send_request,
        retry.clone(),
        guard.clone(),
    )
    .await;
    let may_have_posted = guard.posted.load(Ordering::Acquire)
        || retry.as_ref().is_some_and(RetryPaste::may_have_posted);
    let result = result.map_err(|error| {
        log::error!("Failed to insert text: {error}");
        if may_have_posted {
            return PasteError::Failed;
        }
        let discarded = retry.as_ref().is_some_and(RetryPaste::cancelled)
            || generation.is_some_and(|generation| {
                crate::commands::audio::delivery_aborted(
                    state_app
                        .state::<crate::AppState>()
                        .is_take_cancelled(generation),
                    generation,
                )
            });
        if discarded {
            PasteError::Discarded
        } else {
            PasteError::Failed
        }
    });
    Insertion {
        result,
        may_have_posted,
    }
}

async fn insert_guarded(
    app: tauri::AppHandle,
    text: (String, Option<String>),
    generation: Option<u64>,
    polished: bool,
    send_request: SendRequest,
    retry: Option<RetryPaste>,
    guard: std::sync::Arc<InsertionGuard>,
) -> Result<Inserted, String> {
    let delivery = app
        .state::<crate::AppState>()
        .update_handoff
        .admit_clipboard()?;
    let retry_window = if retry.is_some() {
        tokio::task::spawn_blocking(crate::insertion::voice_keys::frontmost)
            .await
            .map_err(|_| "Retry window unavailable".to_string())?
    } else {
        None
    };
    // Check accessibility permission
    #[cfg(target_os = "macos")]
    let has_accessibility_permission = {
        use crate::commands::permissions::check_accessibility_permission;
        check_accessibility_permission(app.clone()).await?
    };

    #[cfg(not(target_os = "macos"))]
    let has_accessibility_permission = true;

    // Move to a blocking task since clipboard operations are synchronous
    let keep_transcription_in_clipboard = {
        let store = app
            .store("settings")
            .map_err(|e| format!("Failed to access settings: {}", e))?;
        store
            .get("keep_transcription_in_clipboard")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    };

    let (text, replacement) = text;
    let words = text.split_whitespace().count() as u32;
    let outcome_app = app.clone();
    let outcome_app_for_commit = app.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let delivery = std::cell::Cell::new(Some(delivery));
        let mark_posted = || {
            if let Some(history) = &guard.history {
                if let Some(lease) = delivery.take() {
                    let _ = history.set(lease);
                }
            }
            guard.posted.store(true, Ordering::Release);
        };
        // Apply trailing sentence space only at the insertion boundary,
        // so stored transcription history remains clean.
        let insertable_text = ensure_trailing_sentence_space(&text);
        // Always use clipboard method for reliability and to prevent duplicate insertion
        // This function handles both copying to clipboard and pasting at cursor
        let commit = |boundary: &dyn Fn() -> Commit| {
            let same_window = || {
                retry_window.is_some() && retry_window == crate::insertion::voice_keys::frontmost()
            };
            let target = retry.as_ref().map(|receipt| retry::Target {
                receipt,
                same_window: &same_window,
            });
            insert_via_clipboard(
                (
                    insertable_text,
                    replacement.map(|s| ensure_trailing_sentence_space(&s)),
                ),
                has_accessibility_permission,
                Some(app),
                InsertIntent::Dictation(keep_transcription_in_clipboard),
                generation,
                (send_request, target, &mark_posted),
                boundary,
            )
        };
        if let Some(generation) = generation {
            let state = outcome_app_for_commit.state::<crate::AppState>();
            crate::commands::audio::persist_if_current(&state, generation, || {
                // An older take whose window already left the front is held
                // before its text ever touches the clipboard.
                if let Some(reason) = crate::recording::queue::held_reason(generation, true) {
                    return Ok(Err(reason));
                }
                commit(&|| crate::recording::queue::commit_delivery(generation))
            })
            .ok_or_else(|| "Dictation discarded".to_string())?
        } else {
            let same_window = || {
                guard.manual_window.is_some()
                    && guard.manual_window == crate::insertion::voice_keys::frontmost()
            };
            if !same_window() {
                return Ok(Err(HeldReason::NotInFront));
            }
            commit(&|| {
                if same_window() {
                    Commit::Paste
                } else {
                    Commit::Hold(HeldReason::NotInFront)
                }
            })
        }
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))??;
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(reason) => return Ok(Inserted::Held(reason)),
    };
    crate::outcome::present(
        &outcome_app,
        generation.map_or(crate::outcome::Scope::Session, crate::outcome::Scope::take),
        crate::outcome::Outcome::Delivered(crate::outcome::Delivered::Text {
            paste: outcome,
            words,
            polished,
        }),
    );
    Ok(match outcome {
        PasteOutcome::Pasted => Inserted::Posted,
        PasteOutcome::LeftInClipboard => Inserted::Copied,
        PasteOutcome::NoPermission => Inserted::NoPermission,
    })
}

/// Copy plain text to the system clipboard without attempting to paste
#[tauri::command]
pub async fn copy_text_to_clipboard(text: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let mut clipboard =
            Clipboard::new().map_err(|e| format!("Failed to initialize clipboard: {}", e))?;
        clipboard
            .set_text(&text)
            .map_err(|e| format!("Failed to set clipboard: {}", e))?;
        Ok(())
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}
pub(crate) async fn copy_dictation_text_to_clipboard(
    app: tauri::AppHandle,
    text: String,
    generation: u64,
) -> Result<(), String> {
    let delivery = app.state::<crate::AppState>().update_handoff.admit_work()?;
    tokio::task::spawn_blocking(move || {
        let _delivery = delivery;
        #[cfg(not(target_os = "macos"))]
        let mut guard = CLIPBOARD_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let state = app.state::<crate::AppState>();
        let mut clipboard = Clipboard::new().map_err(|_| "Clipboard unavailable".to_string())?;
        let current = || {
            // This take's own token: a newer take's cancel never discards it.
            if crate::commands::audio::delivery_aborted(
                state.cancellation_for(generation).is_cancelled(),
                generation,
            ) {
                Err("Dictation discarded".to_string())
            } else {
                Ok(())
            }
        };
        write_clipboard_if_current(&mut clipboard, &text, &current)?;
        #[cfg(not(target_os = "macos"))]
        {
            *guard = None;
        }
        Ok(())
    })
    .await
    .map_err(|_| "Clipboard copy failed".to_string())?
}

/// Minimal clipboard seam so insertion sequencing is unit-testable.
trait ClipboardOps {
    #[cfg(any(not(target_os = "macos"), test))]
    fn sequence(&self) -> Option<u32> {
        None
    }
    #[cfg(any(not(target_os = "macos"), test))]
    fn replace_if_unchanged(
        &mut self,
        expected: Option<u32>,
        text: Option<&str>,
    ) -> Result<(), String> {
        if self.sequence() != expected {
            return Err("Clipboard changed before write".into());
        }
        match text {
            Some(text) => self.set_text(text),
            None => self.clear(),
        }
    }
    #[cfg(any(not(target_os = "macos"), test))]
    fn clear(&mut self) -> Result<(), String>;
    #[cfg(any(not(target_os = "macos"), test))]
    fn get_text(&mut self) -> Result<String, String>;
    fn set_text(&mut self, text: &str) -> Result<(), String>;
}

impl ClipboardOps for Clipboard {
    #[cfg(target_os = "windows")]
    fn replace_if_unchanged(
        &mut self,
        expected: Option<u32>,
        text: Option<&str>,
    ) -> Result<(), String> {
        let check = || {
            if expected.is_some_and(|id| id != 0 && legacy::sequence() == id) {
                Ok(())
            } else {
                Err("Clipboard changed before write".to_string())
            }
        };
        match text {
            Some(text) => {
                let writer = self.set();
                check()?;
                writer.text(text)
            }
            None => {
                let clear = self.clear_with();
                check()?;
                clear.default()
            }
        }
        .map_err(|_| "Clipboard write failed".into())
    }

    #[cfg(any(not(target_os = "macos"), test))]
    fn clear(&mut self) -> Result<(), String> {
        Clipboard::clear(self).map_err(|e| e.to_string())
    }

    #[cfg(target_os = "windows")]
    fn sequence(&self) -> Option<u32> {
        Some(legacy::sequence())
    }

    #[cfg(any(not(target_os = "macos"), test))]
    fn get_text(&mut self) -> Result<String, String> {
        Clipboard::get_text(self).map_err(|e| e.to_string())
    }

    fn set_text(&mut self, text: &str) -> Result<(), String> {
        Clipboard::set_text(self, text).map_err(|e| e.to_string())
    }
}

/// What happened to the paste attempt — decides restore behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PasteOutcome {
    Pasted,
    LeftInClipboard,
    NoPermission,
}

#[derive(Clone, serde::Serialize)]
struct PasteOutcomePayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<u64>,
    outcome: &'static str,
    words: u32,
    polished: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    audio_clip: bool,
}

fn paste_outcome_payload(
    outcome: &PasteOutcome,
    words: u32,
    polished: bool,
) -> PasteOutcomePayload {
    PasteOutcomePayload {
        generation: None,
        outcome: match outcome {
            PasteOutcome::Pasted => "pasted",
            PasteOutcome::LeftInClipboard => "copied",
            PasteOutcome::NoPermission => "no_permission",
        },
        words,
        polished,
        audio_clip: false,
    }
}

// None means the dictation copy was skipped; false means it failed. Manual
// copy commands keep using copy_text_to_clipboard and never enter this seam.
fn dictation_copy_payload(
    succeeded: Option<bool>,
    words: u32,
    polished: bool,
) -> Option<PasteOutcomePayload> {
    (succeeded == Some(true))
        .then(|| paste_outcome_payload(&PasteOutcome::LeftInClipboard, words, polished))
}

pub(crate) fn emit_dictation_copy_outcome(
    app: &tauri::AppHandle,
    succeeded: Option<bool>,
    words: u32,
    generation: u64,
    polished: bool,
) {
    if dictation_copy_payload(succeeded, words, polished).is_some() {
        crate::outcome::present(
            app,
            crate::outcome::Scope::take(generation),
            crate::outcome::Outcome::Delivered(crate::outcome::Delivered::Text {
                paste: PasteOutcome::LeftInClipboard,
                words,
                polished,
            }),
        );
    }
}

/// The `paste-outcome` wire for `crate::outcome`: its name and payload.
pub(crate) fn paste_outcome_wire(
    outcome: &PasteOutcome,
    words: u32,
    polished: bool,
    generation: Option<u64>,
    audio_clip: bool,
) -> (&'static str, serde_json::Value) {
    let mut payload = paste_outcome_payload(outcome, words, polished);
    payload.generation = generation;
    payload.audio_clip = audio_clip;
    (payload.outcome, serde_json::to_value(payload).unwrap())
}

fn paste_completed_cue_eligible(outcome: &PasteOutcome) -> bool {
    matches!(outcome, PasteOutcome::Pasted)
}

#[cfg(any(not(target_os = "macos"), test))]
const CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(500);

// Platform-specific clipboard settle delay (after set_text, before paste).
#[cfg(target_os = "macos")]
const CLIPBOARD_SETTLE_DELAY: Duration = Duration::from_millis(15);
#[cfg(target_os = "windows")]
const CLIPBOARD_SETTLE_DELAY: Duration = Duration::from_millis(25);
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const CLIPBOARD_SETTLE_DELAY: Duration = Duration::from_millis(50);

// Platform-specific pre-paste delay in try_paste_with_rdev (0 = skip entirely).
#[cfg(target_os = "macos")]
const RDEV_PRE_PASTE_DELAY: Duration = Duration::from_millis(0);
#[cfg(target_os = "windows")]
const RDEV_PRE_PASTE_DELAY: Duration = Duration::from_millis(20);
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const RDEV_PRE_PASTE_DELAY: Duration = Duration::from_millis(50);

/// Set the clipboard to `text`, let it settle, then paste, returning the paste
/// outcome. Capturing the previous clipboard and scheduling a restore is the
/// caller's responsibility, so it can serialize that against deferred restores.
fn write_clipboard_if_current(
    clipboard: &mut dyn ClipboardOps,
    text: &str,
    current: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    current()?;
    clipboard
        .set_text(text)
        .map_err(|_| "Clipboard copy failed".to_string())
}
#[cfg(test)]
fn run_clipboard_insertion(
    clipboard: &mut dyn ClipboardOps,
    paste: &mut dyn FnMut() -> PasteOutcome,
    sleep: &mut dyn FnMut(Duration),
    text: &str,
    current: &dyn Fn() -> Result<(), String>,
) -> Result<PasteOutcome, String> {
    let before = clipboard.sequence();
    let original = clipboard.get_text().ok();
    run_committed_insertion(
        clipboard,
        &mut || Ok(paste()),
        sleep,
        text,
        current,
        &|| Commit::Paste,
        ClipboardWrite {
            before,
            original: original.as_deref(),
            sequence: &std::cell::Cell::new(None),
            may_have_posted: &std::cell::Cell::new(false),
        },
    )
    .map(|delivered| delivered.unwrap_or(PasteOutcome::LeftInClipboard))
}

/// The paste boundary, after the clipboard settled and right before the key
/// is posted: a cancel or a window change during the settle still wins here.
/// `Some` holds the take: nothing is pasted.
fn commit_at_boundary(
    current: &dyn Fn() -> Result<(), String>,
    commit: &dyn Fn() -> Commit,
) -> Result<Option<HeldReason>, String> {
    current()?;
    match commit() {
        Commit::Paste => Ok(None),
        Commit::Hold(reason) => Ok(Some(reason)),
        Commit::Cancelled | Commit::Rejudge => Err("Dictation discarded".to_string()),
    }
}

#[cfg(any(not(target_os = "macos"), test))]
struct ClipboardWrite<'a> {
    before: Option<u32>,
    original: Option<&'a str>,
    sequence: &'a std::cell::Cell<Option<u32>>,
    may_have_posted: &'a std::cell::Cell<bool>,
}

#[cfg(any(not(target_os = "macos"), test))]
fn restore_if_owned(
    clipboard: &mut dyn ClipboardOps,
    text: &str,
    sequence: Option<u32>,
    original: Option<&str>,
) -> bool {
    for _ in 0..2 {
        if sequence == Some(0) || clipboard.sequence() != sequence {
            return false;
        }
        let Ok(now) = clipboard.get_text() else {
            continue;
        };
        if now != text || clipboard.sequence() != sequence {
            return false;
        }
        if clipboard.replace_if_unchanged(sequence, original).is_ok() {
            return true;
        }
    }
    false
}

/// Set the clipboard to `text`, let it settle, commit at the paste boundary,
/// then paste. A take held there, or by the paste's own last check before the
/// key, posts nothing and gets `original` back on the clipboard while it
/// still holds the take's text.
#[cfg(any(not(target_os = "macos"), test))]
fn run_committed_insertion(
    clipboard: &mut dyn ClipboardOps,
    paste: &mut dyn FnMut() -> Result<PasteOutcome, HeldReason>,
    sleep: &mut dyn FnMut(Duration),
    text: &str,
    current: &dyn Fn() -> Result<(), String>,
    commit: &dyn Fn() -> Commit,
    write: ClipboardWrite<'_>,
) -> Result<Result<PasteOutcome, HeldReason>, String> {
    stop_stages::mark(Mark::ClipboardSettleStart);
    current()?;
    clipboard.replace_if_unchanged(write.before, Some(text))?;
    write.sequence.set(clipboard.sequence());

    log::info!("Set clipboard content ({} chars)", text.chars().count());

    sleep(CLIPBOARD_SETTLE_DELAY);
    stop_stages::mark(Mark::ClipboardSettleDone);

    let result = (|| {
        if !clipboard.get_text().is_ok_and(|now| now == text)
            || write.sequence.get() == Some(0)
            || clipboard.sequence() != write.sequence.get()
        {
            return Err("Clipboard changed before paste".into());
        }
        let held = commit_at_boundary(current, commit)?;
        let result = held.map_or_else(paste, Err);
        if matches!(
            result,
            Ok(PasteOutcome::LeftInClipboard | PasteOutcome::NoPermission)
        ) {
            if write.may_have_posted.get() {
                return Err("Paste delivery uncertain".into());
            }
            current()?;
        }
        Ok(result)
    })();
    if !matches!(result, Ok(Ok(_))) && !write.may_have_posted.get() {
        restore_if_owned(clipboard, text, write.sequence.get(), write.original);
    }
    result
}

#[cfg(target_os = "windows")]
pub(crate) fn drain_clipboard_for_exit(started: std::time::Instant) {
    let deadline = started + CLIPBOARD_RESTORE_DELAY + Duration::from_millis(250);
    if !crate::commands::updater::UpdateBlocker::drain_clipboard_until(deadline) {
        log::warn!("Clipboard work did not finish within the quit budget");
    }
}

/// Block until the clipboard restore of the last paste has run, for a process
/// about to exit (the hidden `return-probe` CLI).
#[cfg(target_os = "windows")]
pub(crate) fn wait_for_clipboard_restore() {
    legacy::wait_for_restore();
}

/// The cursor paste with no running app, for the hidden `return-probe` CLI:
/// the same clipboard paste, restore and last check at the key (`commit`) as
/// a take's, with no take, Enter, cue or pill. Blocking.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn paste_without_app(
    text: String,
    commit: &dyn Fn() -> Commit,
) -> Result<Result<PasteOutcome, HeldReason>, String> {
    insert_via_clipboard(
        (text, None),
        true,
        None,
        InsertIntent::Dictation(false),
        None,
        (SendRequest::Never, None, &|| {}),
        commit,
    )
}

enum InsertIntent<'a> {
    Dictation(bool),
    ReplaceSelection(&'a dyn Fn() -> bool),
}

pub(crate) fn replace_selection(
    app: &tauri::AppHandle,
    generation: u64,
    text: String,
    check: &dyn Fn() -> bool,
) -> bool {
    let Ok(_slot) = INSERTION.try_lock() else {
        return false;
    };
    let Ok(_lease) = app
        .state::<crate::AppState>()
        .update_handoff
        .admit_clipboard()
    else {
        return false;
    };
    let commit = || {
        if crate::recording::queue::commit_written(generation) {
            Commit::Paste
        } else {
            Commit::Cancelled
        }
    };
    matches!(
        insert_via_clipboard(
            (text, None),
            true,
            Some(app.clone()),
            InsertIntent::ReplaceSelection(check),
            Some(generation),
            (SendRequest::Never, None, &|| {}),
            &commit
        ),
        Ok(Ok(PasteOutcome::Pasted))
    )
}

fn insert_via_clipboard(
    (text, replacement): (String, Option<String>),
    has_accessibility_permission: bool,
    app_handle: Option<tauri::AppHandle>,
    intent: InsertIntent<'_>,
    dictation_generation: Option<u64>,
    (send_request, retry, mark_posted): (SendRequest, Option<retry::Target<'_>>, &dyn Fn()),
    commit: &dyn Fn() -> Commit,
) -> Result<Result<PasteOutcome, HeldReason>, String> {
    let check_app = app_handle.clone();
    let current = || {
        if retry
            .as_ref()
            .is_some_and(|target| target.receipt.cancelled())
        {
            return Err("Dictation discarded".to_string());
        }
        if let (Some(app), Some(generation)) = (&check_app, dictation_generation) {
            if crate::commands::audio::delivery_aborted(
                app.state::<crate::AppState>()
                    .cancellation_for(generation)
                    .is_cancelled(),
                generation,
            ) {
                return Err("Dictation discarded".to_string());
            }
        }
        Ok(())
    };
    current()?;
    let epoch = crate::insertion::swap_back::invalidate();
    let original_len = text.len();
    let keep_transcription_in_clipboard = match intent {
        InsertIntent::Dictation(keep) => keep,
        InsertIntent::ReplaceSelection(check) => {
            let guarded = || {
                current()?;
                if check() {
                    Ok(())
                } else {
                    Err("Selection changed".into())
                }
            };
            guarded()?;
            let receipt = RetryPaste::default();
            let result = receipt.insert(
                &text,
                app_handle.as_ref(),
                check,
                retry::ClipboardPolicy::Retry { keep: false },
                &guarded,
                commit,
                true,
            );
            if receipt.may_have_posted() {
                crate::insertion::voice_keys::forget_insertion();
            }
            return result;
        }
    };
    // All cursor delivery (native paste and keyboard fallback) shares this
    // boundary, already on spawn_blocking. Clipboard-only commands bypass it.
    let text = if has_accessibility_permission && !keytrigger::backend::secure_input_enabled() {
        stop_stages::mark(Mark::LeadingSpaceStart);
        let text = crate::insertion::leading_space::prepare(text);
        stop_stages::mark(Mark::LeadingSpaceDone);
        text
    } else {
        text
    };
    let swap = dictation_generation
        .zip(replacement)
        .filter(|_| matches!(send_request, SendRequest::Never))
        .map(|(generation, mut replacement)| {
            if text.len() > original_len {
                replacement.insert(0, ' ');
            }
            (generation, text.clone(), replacement)
        });
    let candidate = std::cell::Cell::new(None);
    // Set when the last check right before the paste key holds the take.
    #[cfg(not(target_os = "macos"))]
    let owner = std::cell::Cell::new(None);
    #[cfg(not(target_os = "macos"))]
    let may_have_posted = std::cell::Cell::new(false);
    let held_at_key = std::cell::Cell::new(None);
    let post = || {
        // A registered hotkey never authorizes injection into a protected field.
        // Keep words for deliberate manual paste, with no automatic restore.
        if keytrigger::backend::secure_input_enabled() {
            // This early return is a deferral too, so it names its blocker.
            if let Some(generation) = dictation_generation {
                crate::commands::dictation_telemetry::paste_blocked(
                    generation,
                    crate::insertion::menu_tracking::PasteBlock::SecureInput,
                );
            }
            return PasteOutcome::LeftInClipboard;
        }
        let paste_current = || {
            current()?;
            if keytrigger::backend::secure_input_enabled() {
                return Err("Secure Input is on".to_string());
            }
            // An older take's window is judged again right before the key itself.
            match commit() {
                Commit::Hold(reason) => {
                    held_at_key.set(Some(reason));
                    Err("Held at the paste".to_string())
                }
                Commit::Cancelled | Commit::Rejudge => Err("Dictation discarded".to_string()),
                Commit::Paste => {
                    #[cfg(target_os = "windows")]
                    {
                        current()?;
                        if !owner
                            .get()
                            .is_some_and(|id| id != 0 && id == legacy::sequence())
                        {
                            return Err("Clipboard changed before paste".to_string());
                        }
                    }
                    Ok(())
                }
            }
        };
        let at_key = || {
            if let (Some((generation, inserted, replacement)), Some(app)) = (&swap, &app_handle) {
                candidate.set(crate::insertion::swap_back::capture(
                    app,
                    epoch,
                    *generation,
                    inserted,
                    replacement,
                ));
            }
            paste_current()
        };
        // Check if we have accessibility permissions before attempting to paste
        if !has_accessibility_permission {
            log::warn!(
                "No accessibility permission - text copied to clipboard but cannot paste automatically"
            );
            return PasteOutcome::NoPermission;
        }

        use crate::insertion::menu_tracking::PasteBlock;
        let probes = std::cell::Cell::new(0u8);
        let blocked = std::cell::Cell::new(None::<PasteBlock>);
        crate::insertion::menu_tracking::dispatch_if_ready(
            || {
                probes.set(probes.get().saturating_add(1));
                let block = if keytrigger::backend::secure_input_enabled() {
                    Some(PasteBlock::SecureInput)
                } else {
                    crate::insertion::menu_tracking::paste_block(app_handle.as_ref())
                };
                blocked.set(block);
                block.is_none()
            },
            || match try_paste_with_rdev(&paste_current, &at_key) {
                Ok(outcome) => {
                    #[cfg(not(target_os = "macos"))]
                    may_have_posted.set(true);
                    if cfg!(target_os = "windows") {
                        mark_posted();
                    }
                    outcome
                }
                Err(e) => {
                    log::warn!("rdev paste failed: {}, trying AppleScript fallback", e);

                    // Fallback to AppleScript
                    let paste_result = panic::catch_unwind(AssertUnwindSafe(|| {
                        try_paste_with_applescript(&at_key)
                    }));

                    match paste_result {
                        Ok(Ok(_)) => {
                            log::info!("Paste shortcut posted with AppleScript");
                            PasteOutcome::Pasted
                        }
                        Ok(Err(e)) => {
                            log::warn!(
                                "AppleScript paste failed: {}, text remains in clipboard",
                                e
                            );
                            // Notify user through island feedback that paste failed but text is in clipboard
                            // Don't fail - text is still in clipboard for manual paste
                            PasteOutcome::LeftInClipboard
                        }
                        Err(panic_err) => {
                            log::error!(
                                "PANIC during paste: {:?}, text remains in clipboard",
                                panic_err
                            );
                            // Notify user through island feedback about the failure
                            // Don't fail - text is still in clipboard for manual paste
                            PasteOutcome::LeftInClipboard
                        }
                    }
                }
            },
        )
        .unwrap_or_else(|| {
            log::info!(
                "Paste deferred: reason={} probe={} text kept on clipboard",
                blocked.get().map_or("unknown", PasteBlock::as_str),
                if probes.get() > 1 {
                    "after_post"
                } else {
                    "before_post"
                }
            );
            if let (Some(generation), Some(block)) = (dictation_generation, blocked.get()) {
                crate::commands::dictation_telemetry::paste_blocked(generation, block);
            }
            PasteOutcome::LeftInClipboard
        })
    };
    #[cfg_attr(target_os = "macos", allow(unused_mut))]
    let mut paste = || {
        let outcome = post();
        held_at_key.take().map_or(Ok(outcome), Err)
    };

    // Remember a dictation only while voice commands are on, for "delete that".
    let remember_for_commands = dictation_generation.is_some()
        && app_handle
            .as_ref()
            .and_then(|app| crate::writing::load_writing_settings(app).ok())
            .is_some_and(|settings| settings.editing_commands);
    let wants_enter = matches!(send_request, SendRequest::Enter { .. });
    crate::insertion::voice_keys::forget_insertion();
    let before_paste =
        (remember_for_commands || wants_enter).then(crate::insertion::voice_keys::before_paste);
    // Enter goes only into the app the take was started in, judged from the
    // same window snapshot the after-paste checks compare against.
    let in_take_app = match (&send_request, &before_paste) {
        (SendRequest::Enter { app_name }, Some(before)) => send::is_take_app(app_name, before),
        _ => false,
    };

    let outcome = if let Some(target) = &retry {
        target.receipt.insert(
            &text,
            app_handle.as_ref().filter(|_| has_accessibility_permission),
            target.same_window,
            retry::ClipboardPolicy::Retry {
                keep: keep_transcription_in_clipboard,
            },
            &current,
            commit,
            false,
        )?
    } else {
        #[cfg(target_os = "macos")]
        {
            current()?;
            let transaction = crate::writing::clipboard_transaction::begin(
                &text,
                keep_transcription_in_clipboard,
            )?;
            thread::sleep(CLIPBOARD_SETTLE_DELAY);
            let result = commit_at_boundary(&current, commit).and_then(|held| match held {
                Some(reason) => Ok(Err(reason)),
                None => match paste() {
                    Ok(outcome) => current().map(|()| Ok(outcome)),
                    Err(reason) => Ok(Err(reason)),
                },
            });
            match result {
                // Nothing was pasted: the user's clipboard comes back now.
                Ok(Err(_)) => crate::writing::clipboard_transaction::abandon(transaction),
                _ => crate::writing::clipboard_transaction::finish(
                    transaction,
                    matches!(result, Ok(Ok(PasteOutcome::Pasted))),
                ),
            }
            result?
        }

        #[cfg(not(target_os = "macos"))]
        {
            let clipboard =
                Clipboard::new().map_err(|e| format!("Failed to initialize clipboard: {}", e))?;
            legacy::insert(
                clipboard,
                &mut paste,
                text,
                keep_transcription_in_clipboard,
                current,
                commit,
                (&owner, &may_have_posted),
            )?
        }
    };
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(reason) => return Ok(Err(reason)),
    };
    if outcome == PasteOutcome::Pasted {
        if let Some(candidate) = candidate.take() {
            candidate.posted();
        }
    }
    if let Some(before_paste) = before_paste
        .clone()
        .filter(|_| remember_for_commands && outcome == PasteOutcome::Pasted)
    {
        crate::insertion::voice_keys::remember_insertion(before_paste);
    }
    let sent = match (&send_request, &before_paste, app_handle.as_ref()) {
        (SendRequest::Refused(reason), _, _) => {
            (outcome == PasteOutcome::Pasted).then_some(Err(*reason))
        }
        (_, Some(before), Some(app)) => {
            let start_app = || dictation_generation.is_some_and(send::has_start_app);
            press_enter_after_paste(
                app,
                outcome,
                wants_enter,
                in_take_app,
                before,
                &current,
                &start_app,
            )
        }
        _ => None,
    };
    if let (Some(Err(reason)), Some(app), Some(generation)) =
        (sent, app_handle.as_ref(), dictation_generation)
    {
        crate::outcome::present(
            app,
            crate::outcome::Scope::take(generation),
            crate::outcome::Outcome::Note(crate::outcome::Note::SendSkipped { reason }),
        );
    }
    let play_completed_cue = paste_completed_cue_eligible(&outcome);

    // Commit clipboard restoration state before best-effort feedback. The cue
    // means Voicetypr successfully completed its paste command; arbitrary
    // target applications do not expose a reliable text-acceptance signal.
    if play_completed_cue {
        if let Some(app) = app_handle.as_ref() {
            crate::commands::audio_feedback::play_audio_feedback(
                app,
                crate::commands::audio_feedback::AudioFeedbackCue::PasteCompleted,
            );
        }
    }

    Ok(Ok(outcome))
}

/// Enter after a dictation's paste, through the same key path as the "send"
/// voice command; see `insertion::send` for when it may go.
pub(crate) fn press_enter_after_paste(
    app: &tauri::AppHandle,
    outcome: PasteOutcome,
    wants_enter: bool,
    in_take_app: bool,
    before: &crate::insertion::voice_keys::BeforePaste,
    current: &dyn Fn() -> Result<(), String>,
    start_app: &dyn Fn() -> bool,
) -> Option<Result<(), send::SendSkipped>> {
    use crate::insertion::{menu_tracking, voice_keys};
    let watching = || app.state::<crate::AppState>().trigger_engine.is_running();
    // Only the menu probe before the key: a probe after it could not tell
    // whether Enter already went.
    let mut press_enter = |ready: &dyn Fn() -> Result<(), String>| {
        if keytrigger::backend::secure_input_enabled() || !menu_tracking::paste_ready(Some(app)) {
            return Err("Enter can't be pressed now".to_string());
        }
        // `perform` calls this after its own waits, right before the key.
        let key_ready = || {
            ready()?;
            if keytrigger::backend::secure_input_enabled() {
                return Err("Secure Input is on".to_string());
            }
            Ok(())
        };
        voice_keys::perform(crate::writing::VoiceCommand::Send, watching(), &key_ready)
            .map_err(|_| "Enter was not pressed".to_string())
    };
    send::after_paste(
        outcome,
        wants_enter,
        in_take_app,
        before,
        send::Keys {
            current,
            start_app,
            wait: &mut thread::sleep,
            observe: &voice_keys::before_paste,
            watching: &watching,
            press_enter: &mut press_enter,
        },
    )
}

pub(crate) fn try_paste_with_applescript(
    current: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    current()?;
    // Use AppleScript on macOS
    #[cfg(target_os = "macos")]
    {
        log::debug!("Using AppleScript for keyboard simulation");

        // AppleScript to simulate Cmd+V
        let script = r#"
            tell application "System Events"
                keystroke "v" using {command down}
            end tell
        "#;

        match std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .output()
        {
            Ok(output) => {
                if output.status.success() {
                    // AppleScript paste successful
                    Ok(())
                } else {
                    let error = String::from_utf8_lossy(&output.stderr);
                    log::error!("AppleScript paste failed: {}", error);
                    Err(format!("AppleScript failed: {}", error))
                }
            }
            Err(e) => {
                log::error!("Failed to run AppleScript: {}", e);
                Err(format!("Failed to run AppleScript: {}", e))
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        // Keep Enigo as fallback for Linux due to X11/Wayland differences
        log::debug!("Using Enigo fallback for Linux keyboard simulation");

        let mut enigo = Enigo::new(&Settings::default())
            .map_err(|e| format!("Failed to initialize Enigo: {:?}", e))?;

        // Simulate Ctrl+V on Linux
        enigo
            .key(Key::Control, Press)
            .map_err(|e| format!("Failed to press Control: {:?}", e))?;
        thread::sleep(Duration::from_millis(20));
        if let Err(error) = current() {
            let _ = enigo.key(Key::Control, Release);
            return Err(error);
        }
        enigo
            .key(Key::Unicode('v'), Click)
            .map_err(|e| format!("Failed to click V: {:?}", e))?;
        thread::sleep(Duration::from_millis(20));
        enigo
            .key(Key::Control, Release)
            .map_err(|e| format!("Failed to release Control: {:?}", e))?;

        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        // Windows has no fallback: paste_windows' batched SendInput is the only path.
        log::debug!("No fallback for Windows - SendInput paste should have worked");
        Err("Windows paste failed (SendInput, no fallback)".to_string())
    }
}

pub(crate) fn copy_held_text(text: String, seal: impl FnOnce() -> bool) -> bool {
    // Reserve the same slot as Retry and live insertion through the native write.
    let Ok(_slot) = INSERTION.try_lock() else {
        return false;
    };
    #[cfg(target_os = "macos")]
    {
        crate::writing::clipboard_transaction::try_copy_held(&text, seal)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let Ok(restore) = CLIPBOARD_GUARD.try_lock() else {
            return false;
        };
        if restore.is_some() {
            return false;
        }
        let Ok(mut clipboard) = Clipboard::new() else {
            return false;
        };
        let writer = clipboard.set();
        seal() && writer.text(text).is_ok()
    }
}

// Shared with the blocking worker: aborting the waiter must not free its slot.
pub(crate) struct InsertionGuard {
    pub(crate) posted: AtomicBool,
    history: Option<HistoryLease>,
    manual_window: Option<crate::insertion::voice_keys::Focus>,
    _slot: tokio::sync::MutexGuard<'static, ()>,
    _cursor: Option<crate::insertion::return_to_field::Cursor>,
}

impl InsertionGuard {
    pub(crate) async fn for_swap() -> Result<Self, PasteError> {
        Self::acquire(None, None).await
    }

    pub(crate) async fn acquire(
        generation: Option<u64>,
        history: Option<HistoryLease>,
    ) -> Result<Self, PasteError> {
        let manual_window = if generation.is_none() {
            Some(crate::insertion::voice_keys::frontmost().ok_or(PasteError::Failed)?)
        } else {
            None
        };
        // Live queue delivery already owns the cursor, including Returned.
        let cursor = if generation.is_some_and(crate::recording::queue::is_alive) {
            None
        } else {
            Some(
                crate::insertion::return_to_field::cursor_for_window(false, manual_window.clone())
                    .await
                    .ok_or(PasteError::Busy)?,
            )
        };
        Ok(Self {
            history,
            posted: AtomicBool::new(false),
            manual_window,
            _slot: INSERTION.try_lock().map_err(|_| PasteError::Busy)?,
            _cursor: cursor,
        })
    }
}

pub(crate) async fn insertion_idle(wait: bool) -> bool {
    if wait {
        drop(INSERTION.lock().await);
        true
    } else {
        INSERTION.try_lock().is_ok()
    }
}

// Helper function to send events with proper timing (Linux paste only)
#[cfg(target_os = "linux")]
fn send_key_event(event_type: &EventType) -> Result<(), SimulateError> {
    match simulate(event_type) {
        Ok(()) => {
            // Let the OS catch up - critical for proper key recognition
            thread::sleep(Duration::from_millis(50));
            Ok(())
        }
        Err(e) => {
            log::error!("Failed to send event {:?}: {:?}", event_type, e);
            Err(e)
        }
    }
}

// rdev implementation for more reliable paste
fn try_paste_with_rdev(
    current: &dyn Fn() -> Result<(), String>,
    at_key: &dyn Fn() -> Result<(), String>,
) -> Result<PasteOutcome, String> {
    let paste_start = std::time::Instant::now();
    log::info!("=== PASTE CHAIN START ===");
    log::debug!("Platform: {}", std::env::consts::OS);
    log::debug!(
        "Method: rdev primary, fallback available: {}",
        cfg!(any(target_os = "macos", target_os = "linux"))
    );

    // Pre-paste delay; 0 on macOS (skip entirely), conservative on Windows/Linux.
    if !RDEV_PRE_PASTE_DELAY.is_zero() {
        thread::sleep(RDEV_PRE_PASTE_DELAY);
    }

    current()?;
    let result = {
        #[cfg(target_os = "macos")]
        {
            paste_mac(at_key, None).map(|()| PasteOutcome::Pasted)
        }

        #[cfg(target_os = "windows")]
        {
            paste_windows(at_key, None)
        }

        #[cfg(target_os = "linux")]
        {
            paste_linux(at_key)
                .map(|()| PasteOutcome::Pasted)
                .map_err(|e| format!("Failed to paste on Linux: {:?}", e))
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            Err("Unsupported platform for rdev".to_string())
        }
    };

    let paste_duration = paste_start.elapsed();
    match &result {
        Ok(PasteOutcome::Pasted) => {
            log::info!(
                "=== PASTE SHORTCUT SENT in {}ms ===",
                paste_duration.as_millis()
            );
        }
        Ok(_) => log::warn!("Paste shortcut only partially posted"),
        Err(e) => {
            log::warn!(
                "=== PASTE FAILED in {}ms: {} ===",
                paste_duration.as_millis(),
                e
            );
        }
    }

    result
}

#[cfg(target_os = "macos")]
pub(crate) fn paste_mac(
    current: &dyn Fn() -> Result<(), String>,
    receipt: Option<&RetryPaste>,
) -> Result<(), String> {
    use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

    // Virtual keycode for 'V' (kVK_ANSI_V).
    const VK_V: u16 = 9;

    log::debug!("Starting macOS paste simulation (core-graphics ⌘V)");

    // Settle delay (kept from the previous implementation).
    thread::sleep(Duration::from_millis(15));

    // Build ⌘V deterministically: the Command flag is set ON the V key events
    // themselves, so the paste no longer depends on the OS tracking a separately
    // posted synthetic Cmd key-down (rdev's approach, which intermittently dropped
    // the modifier and pasted a bare "v").
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|_| "Failed to create CGEventSource".to_string())?;
    let cmd = CGEventFlags::CGEventFlagCommand;

    let key_down = CGEvent::new_keyboard_event(source.clone(), VK_V, true)
        .map_err(|_| "Failed to create Cmd+V key-down event".to_string())?;
    key_down.set_flags(cmd);
    let key_up = CGEvent::new_keyboard_event(source, VK_V, false)
        .map_err(|_| "Failed to create Cmd+V key-up event".to_string())?;
    key_up.set_flags(cmd);
    current()?;
    key_down.post(CGEventTapLocation::HID);
    if let Some(receipt) = receipt {
        receipt.posted();
    }

    thread::sleep(Duration::from_millis(15));

    key_up.post(CGEventTapLocation::HID);

    log::debug!("macOS paste simulation completed (core-graphics)");
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn paste_windows(
    current: &dyn Fn() -> Result<(), String>,
    receipt: Option<&RetryPaste>,
) -> Result<PasteOutcome, String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VIRTUAL_KEY, VK_CONTROL, VK_V,
    };

    log::debug!("Starting Windows paste simulation (batched SendInput Ctrl+V)");

    fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: keytrigger::INJECTED_SIGNATURE,
                },
            },
        }
    }

    // Ctrl down, V down, V up, Ctrl up injected as ONE atomic batch: a single
    // SendInput call is serialized by Win32 and never interleaved with other input,
    // so V is always processed with Ctrl held. Deterministic analogue of the macOS
    // core-graphics fix, replacing rdev's four separate injections (which could let V
    // land before the held Ctrl registered).
    let inputs = [
        key(VK_CONTROL, false),
        key(VK_V, false),
        key(VK_V, true),
        key(VK_CONTROL, true),
    ];
    let cb = std::mem::size_of::<INPUT>() as i32;

    stop_stages::mark(Mark::SendInputSettleStart);
    // Settle before injecting (matches prior Windows timing).
    thread::sleep(Duration::from_millis(50));

    // SAFETY: `inputs` is a valid, correctly-sized slice of INPUT for the call.
    current()?;
    let mut sent = unsafe { SendInput(&inputs, cb) } as usize;
    if sent == inputs.len() {
        stop_stages::mark(Mark::SendInput);
        log::debug!("Windows paste injected {} events", sent);
        return Ok(PasteOutcome::Pasted);
    }

    // SendInput reports the count actually inserted; 0 means fully blocked (e.g. another
    // thread's BlockInput / UIPI) so nothing happened and a retry is safe. A partial
    // inject (1..=3) is NOT retried, to avoid a double paste.
    if sent == 0 {
        if let Some(receipt) = receipt {
            receipt.rearm()?;
        }
        log::warn!("Windows paste blocked (0 events); retrying once");
        thread::sleep(Duration::from_millis(50));
        current()?;
        sent = unsafe { SendInput(&inputs, cb) } as usize;
        if sent == inputs.len() {
            stop_stages::mark(Mark::SendInput);
            return Ok(PasteOutcome::Pasted);
        }
    }
    if sent > 0 {
        let releases = if sent == 2 {
            &inputs[2..]
        } else {
            &inputs[3..]
        };
        unsafe { SendInput(releases, cb) };
    }
    if sent >= 2 {
        if let Some(receipt) = receipt {
            receipt.posted();
        } else {
            return Ok(PasteOutcome::LeftInClipboard);
        }
    }

    Err(format!(
        "SendInput injected {}/{} Ctrl+V events (input blocked?)",
        sent,
        inputs.len()
    ))
}

#[cfg(target_os = "linux")]
fn paste_linux(current: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
    log::debug!("Starting Linux paste simulation with rdev");
    current()?;
    send_key_event(&EventType::KeyPress(RdevKey::ControlLeft)).map_err(|_| "Paste failed")?;
    let result = current().and_then(|()| {
        send_key_event(&EventType::KeyPress(RdevKey::KeyV)).map_err(|_| "Paste failed".into())
    });
    if result.is_ok() {
        let _ = send_key_event(&EventType::KeyRelease(RdevKey::KeyV));
    }
    let _ = send_key_event(&EventType::KeyRelease(RdevKey::ControlLeft));
    result?;
    log::debug!("Linux paste simulation completed");
    Ok(())
}

#[cfg(test)]
mod clipboard_insertion {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn completed_paste_cue_requires_successful_paste_command() {
        assert!(paste_completed_cue_eligible(&PasteOutcome::Pasted));
        assert!(!paste_completed_cue_eligible(
            &PasteOutcome::LeftInClipboard
        ));
        assert!(!paste_completed_cue_eligible(&PasteOutcome::NoPermission));
    }

    struct MockClipboard {
        current: String,
        history: Vec<String>,
        events: Rc<RefCell<Vec<String>>>,
        sequence: Rc<std::cell::Cell<u32>>,
    }

    impl MockClipboard {
        fn new(current: &str, events: Rc<RefCell<Vec<String>>>) -> Self {
            Self {
                current: current.to_string(),
                history: Vec::new(),
                events,
                sequence: Rc::new(std::cell::Cell::new(1)),
            }
        }
    }

    impl ClipboardOps for MockClipboard {
        fn clear(&mut self) -> Result<(), String> {
            self.set_text("")
        }

        fn sequence(&self) -> Option<u32> {
            Some(self.sequence.get())
        }

        fn get_text(&mut self) -> Result<String, String> {
            self.events.borrow_mut().push("get".to_string());
            Ok(self.current.clone())
        }

        fn set_text(&mut self, text: &str) -> Result<(), String> {
            self.events.borrow_mut().push(format!("set:{text}"));
            self.sequence.set(self.sequence.get() + 1);
            self.current = text.to_string();
            self.history.push(self.current.clone());
            Ok(())
        }
    }

    fn sleep_recorder(
        events: Rc<RefCell<Vec<String>>>,
        sleeps: Rc<RefCell<Vec<Duration>>>,
    ) -> impl FnMut(Duration) {
        move |duration| {
            events
                .borrow_mut()
                .push(format!("sleep:{}", duration.as_millis()));
            sleeps.borrow_mut().push(duration);
        }
    }

    #[test]
    fn cancel_or_new_generation_during_clipboard_wait_prevents_write() {
        let events = Rc::new(RefCell::new(Vec::new()));
        for cancelled in [true, false] {
            let mut clipboard = MockClipboard::new("previous", events.clone());
            let mut paste = || panic!("must not paste");
            let mut sleep = |_| {};
            // Inject the state observed after waiting for CLIPBOARD_GUARD.
            let active_generation = std::cell::Cell::new(if cancelled { 1 } else { 2 });
            let check = || {
                if cancelled || active_generation.get() != 1 {
                    Err("discarded".into())
                } else {
                    Ok(())
                }
            };
            assert!(run_clipboard_insertion(
                &mut clipboard,
                &mut paste,
                &mut sleep,
                "transcription",
                &check
            )
            .is_err());
            assert!(clipboard.history.is_empty());
        }
    }
    #[test]
    fn copy_only_checks_after_injected_clipboard_wait() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut clipboard = MockClipboard::new("previous", events);
        let cancelled = std::cell::Cell::new(false);
        let generation = std::cell::Cell::new(1);
        let check = || {
            if cancelled.get() || generation.get() != 1 {
                Err("discarded".into())
            } else {
                Ok(())
            }
        };
        // A clipboard lock/open delay overlaps Escape or a new take.
        cancelled.set(true);
        assert!(write_clipboard_if_current(&mut clipboard, "transcription", &check).is_err());
        cancelled.set(false);
        generation.set(2);
        assert!(write_clipboard_if_current(&mut clipboard, "transcription", &check).is_err());
        assert!(clipboard.history.is_empty());
    }
    #[test]
    fn escape_during_settle_prevents_paste_dispatch() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut clipboard = MockClipboard::new("previous", events);
        let cancelled = std::cell::Cell::new(false);
        let mut paste = || panic!("Escape during settle must prevent paste");
        let mut sleep = |_| cancelled.set(true);
        let current = || {
            if cancelled.get() {
                Err("discarded".into())
            } else {
                Ok(())
            }
        };
        assert!(run_clipboard_insertion(
            &mut clipboard,
            &mut paste,
            &mut sleep,
            "transcription",
            &current
        )
        .is_err());
        assert_eq!(clipboard.history, ["transcription", "previous"]);
        assert_eq!(clipboard.current, "previous");
    }
    #[test]
    fn a_new_copy_even_of_the_same_text_during_settle_prevents_dispatch_and_restore() {
        let mut clipboard = MockClipboard::new("previous", Rc::default());
        let sequence = clipboard.sequence.clone();
        let result = run_committed_insertion(
            &mut clipboard,
            &mut || panic!("another writer owns the clipboard"),
            &mut |_| sequence.set(sequence.get() + 1),
            "transcription",
            &|| Ok(()),
            &|| Commit::Paste,
            ClipboardWrite {
                before: Some(1),
                original: Some("previous"),
                sequence: &std::cell::Cell::new(None),
                may_have_posted: &std::cell::Cell::new(false),
            },
        );
        assert!(result.is_err());
        assert_eq!(clipboard.history, ["transcription"]);
    }

    #[test]
    fn cancellation_after_a_post_and_failed_menu_probe_never_restores_immediately() {
        let mut clipboard = MockClipboard::new("previous", Rc::default());
        let posted = std::cell::Cell::new(false);
        let mut probes = [true, false].into_iter();
        let result = run_committed_insertion(
            &mut clipboard,
            &mut || {
                Ok(crate::insertion::menu_tracking::dispatch_if_ready(
                    || probes.next().unwrap(),
                    || {
                        posted.set(true);
                        PasteOutcome::Pasted
                    },
                )
                .unwrap_or(PasteOutcome::LeftInClipboard))
            },
            &mut |_| {},
            "transcription",
            &|| {
                if posted.get() {
                    Err("discarded".into())
                } else {
                    Ok(())
                }
            },
            &|| Commit::Paste,
            ClipboardWrite {
                before: Some(1),
                original: Some("previous"),
                sequence: &std::cell::Cell::new(None),
                may_have_posted: &posted,
            },
        );
        assert!(result.is_err());
        assert_eq!(clipboard.history, ["transcription"]);
    }

    #[test]
    fn a_window_change_during_the_settle_holds_the_take_and_gives_the_clipboard_back() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut clipboard = MockClipboard::new("previous", events);
        let moved = std::cell::Cell::new(false);
        let mut paste = || panic!("a held take must not paste");
        let mut sleep = |_| moved.set(true);
        let commit = || {
            if moved.get() {
                Commit::Hold(HeldReason::NotInFront)
            } else {
                Commit::Paste
            }
        };
        let delivered = run_committed_insertion(
            &mut clipboard,
            &mut paste,
            &mut sleep,
            "transcription",
            &|| Ok(()),
            &commit,
            ClipboardWrite {
                before: Some(1),
                original: Some("previous"),
                sequence: &std::cell::Cell::new(None),
                may_have_posted: &std::cell::Cell::new(false),
            },
        );
        assert_eq!(delivered, Ok(Err(HeldReason::NotInFront)));
        assert_eq!(clipboard.current, "previous");
    }

    #[test]
    fn a_window_change_at_the_key_itself_holds_the_take_and_gives_the_clipboard_back() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut clipboard = MockClipboard::new("previous", events);
        // The paste's own last check before the key found the window gone.
        let mut paste = || -> Result<PasteOutcome, HeldReason> { Err(HeldReason::WindowClosed) };
        let delivered = run_committed_insertion(
            &mut clipboard,
            &mut paste,
            &mut |_| {},
            "transcription",
            &|| Ok(()),
            &|| Commit::Paste,
            ClipboardWrite {
                before: Some(1),
                original: Some("previous"),
                sequence: &std::cell::Cell::new(None),
                may_have_posted: &std::cell::Cell::new(false),
            },
        );
        assert_eq!(delivered, Ok(Err(HeldReason::WindowClosed)));
        assert_eq!(clipboard.current, "previous");
    }

    #[test]
    fn a_cancel_during_the_settle_wins_over_the_paste() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut clipboard = MockClipboard::new("previous", events);
        let cancelled = std::cell::Cell::new(false);
        let committed = std::cell::Cell::new(false);
        let mut paste = || panic!("a cancelled take must not paste");
        let mut sleep = |_| cancelled.set(true);
        let commit = || {
            if cancelled.get() {
                Commit::Cancelled
            } else {
                committed.set(true);
                Commit::Paste
            }
        };
        assert!(run_committed_insertion(
            &mut clipboard,
            &mut paste,
            &mut sleep,
            "transcription",
            &|| Ok(()),
            &commit,
            ClipboardWrite {
                before: Some(1),
                original: Some("previous"),
                sequence: &std::cell::Cell::new(None),
                may_have_posted: &std::cell::Cell::new(false),
            },
        )
        .is_err());
        assert!(!committed.get(), "the paste committed before the settle");
        assert_eq!(clipboard.current, "previous");
    }

    // --- run_clipboard_insertion tests (set -> settle -> paste; no restore here) ---

    #[test]
    fn run_insertion_sets_settles_and_returns_pasted() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let sleeps = Rc::new(RefCell::new(Vec::new()));
        let mut clipboard = MockClipboard::new("previous", events.clone());
        let mut paste = {
            let events = events.clone();
            move || {
                events.borrow_mut().push("paste".to_string());
                PasteOutcome::Pasted
            }
        };
        let mut sleep = sleep_recorder(events.clone(), sleeps.clone());

        let outcome = run_clipboard_insertion(
            &mut clipboard,
            &mut paste,
            &mut sleep,
            "transcription",
            &|| Ok(()),
        )
        .unwrap();

        assert_eq!(outcome, PasteOutcome::Pasted);
        assert_eq!(clipboard.current, "transcription");
        assert_eq!(clipboard.history, vec!["transcription"]);
        // Settles once, never blocks on the 500 ms restore (that is deferred).
        assert!(sleeps.borrow().contains(&CLIPBOARD_SETTLE_DELAY));
        assert!(!sleeps.borrow().contains(&CLIPBOARD_RESTORE_DELAY));
        // Ordering: set before settle before paste.
        let events = events.borrow();
        let set_idx = events
            .iter()
            .position(|e| e == "set:transcription")
            .unwrap();
        let paste_idx = events.iter().position(|e| e == "paste").unwrap();
        assert!(set_idx < paste_idx);
    }

    #[test]
    fn run_insertion_returns_left_in_clipboard() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let sleeps = Rc::new(RefCell::new(Vec::new()));
        let mut clipboard = MockClipboard::new("previous", events.clone());
        let mut paste = || PasteOutcome::LeftInClipboard;
        let mut sleep = sleep_recorder(events, sleeps);

        let outcome = run_clipboard_insertion(
            &mut clipboard,
            &mut paste,
            &mut sleep,
            "transcription",
            &|| Ok(()),
        )
        .unwrap();

        assert_eq!(outcome, PasteOutcome::LeftInClipboard);
        assert_eq!(clipboard.current, "transcription");
    }

    #[test]
    fn menu_interception_keeps_text_and_reports_copied_without_completed_cue() {
        for probes in [[false, false], [true, false]] {
            let events = Rc::new(RefCell::new(Vec::new()));
            let mut clipboard = MockClipboard::new("original", events);
            let mut probes = probes.into_iter();
            let mut paste = || {
                crate::insertion::menu_tracking::dispatch_if_ready(
                    || probes.next().unwrap(),
                    || PasteOutcome::Pasted,
                )
                .unwrap_or(PasteOutcome::LeftInClipboard)
            };
            let outcome = run_clipboard_insertion(
                &mut clipboard,
                &mut paste,
                &mut |_| {},
                "transcription",
                &|| Ok(()),
            )
            .unwrap();
            assert_eq!(clipboard.current, "transcription");
            assert_eq!(paste_outcome_payload(&outcome, 1, false).outcome, "copied");
            assert!(!paste_completed_cue_eligible(&outcome));
        }
    }

    #[test]
    fn run_insertion_returns_no_permission() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let sleeps = Rc::new(RefCell::new(Vec::new()));
        let mut clipboard = MockClipboard::new("previous", events.clone());
        let mut paste = || PasteOutcome::NoPermission;
        let mut sleep = sleep_recorder(events, sleeps);

        // The Err mapping now lives in the caller; the core just reports outcome.
        let outcome = run_clipboard_insertion(
            &mut clipboard,
            &mut paste,
            &mut sleep,
            "transcription",
            &|| Ok(()),
        )
        .unwrap();

        assert_eq!(outcome, PasteOutcome::NoPermission);
        assert_eq!(clipboard.current, "transcription");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_successful_dictation_copy_emits_content_free_copied_outcome() {
        assert!(dictation_copy_payload(None, 38, false).is_none());
        assert!(dictation_copy_payload(Some(false), 38, false).is_none());
        let payload = dictation_copy_payload(Some(true), 38, false).unwrap();
        assert_eq!(
            serde_json::to_value(payload).unwrap(),
            serde_json::json!({ "outcome": "copied", "words": 38, "polished": false })
        );
    }

    #[test]
    fn paste_outcomes_map_to_content_free_payloads() {
        for (outcome, expected) in [
            (PasteOutcome::Pasted, "pasted"),
            (PasteOutcome::LeftInClipboard, "copied"),
            (PasteOutcome::NoPermission, "no_permission"),
        ] {
            let payload = paste_outcome_payload(&outcome, 38, false);
            let value = serde_json::to_value(payload).unwrap();
            assert_eq!(value["outcome"], expected);
            assert_eq!(value["words"], 38);
            let keys: Vec<_> = value
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(keys, vec!["outcome", "polished", "words"]);
            assert!(value.get("text").is_none());
        }
    }

    #[test]
    fn polished_provenance_survives_every_delivery_outcome() {
        for outcome in [
            PasteOutcome::Pasted,
            PasteOutcome::LeftInClipboard,
            PasteOutcome::NoPermission,
        ] {
            for polished in [true, false] {
                let value =
                    serde_json::to_value(paste_outcome_payload(&outcome, 1, polished)).unwrap();
                assert_eq!(value["polished"], polished);
                assert_eq!(value.as_object().unwrap().len(), 3);
            }
        }
    }

    #[test]
    fn sentence_end_gets_trailing_space() {
        assert_eq!(
            ensure_trailing_sentence_space("Hello world."),
            "Hello world. "
        );
    }

    #[test]
    fn exclamation_gets_trailing_space() {
        assert_eq!(
            ensure_trailing_sentence_space("That's great!"),
            "That's great! "
        );
    }

    #[test]
    fn question_mark_gets_trailing_space() {
        assert_eq!(
            ensure_trailing_sentence_space("How are you?"),
            "How are you? "
        );
    }

    #[test]
    fn existing_trailing_spaces_normalize_to_one() {
        assert_eq!(
            ensure_trailing_sentence_space("Hello world.   "),
            "Hello world. "
        );
    }

    #[test]
    fn no_sentence_end_no_space() {
        assert_eq!(ensure_trailing_sentence_space("Hello world"), "Hello world");
    }

    #[test]
    fn comma_no_space() {
        assert_eq!(
            ensure_trailing_sentence_space("Hello world,"),
            "Hello world,"
        );
    }

    #[test]
    fn url_no_space() {
        assert_eq!(
            ensure_trailing_sentence_space("Visit https://example.com."),
            "Visit https://example.com."
        );
    }

    #[test]
    fn email_no_space() {
        assert_eq!(
            ensure_trailing_sentence_space("user@example.com."),
            "user@example.com."
        );
    }

    #[test]
    fn code_like_no_space() {
        assert_eq!(ensure_trailing_sentence_space("x = y."), "x = y.");
    }

    #[test]
    fn multiline_no_space() {
        assert_eq!(
            ensure_trailing_sentence_space("Hello.\nWorld."),
            "Hello.\nWorld."
        );
    }

    #[test]
    fn paragraphed_prose_gets_trailing_space() {
        assert_eq!(
            ensure_trailing_sentence_space("Hello.\n\nWorld."),
            "Hello.\n\nWorld. "
        );
        assert_eq!(
            ensure_trailing_sentence_space("One. Two.\n\nThree.\n\nFour?  "),
            "One. Two.\n\nThree.\n\nFour? "
        );
    }

    #[test]
    fn paragraphed_text_with_no_sentence_end_is_unchanged() {
        assert_eq!(
            ensure_trailing_sentence_space("Hello.\n\nWorld"),
            "Hello.\n\nWorld"
        );
    }

    #[test]
    fn paragraphed_text_guards_apply_to_last_line_only() {
        // Code-like or URL-like text on an earlier line does not block the space.
        assert_eq!(
            ensure_trailing_sentence_space("x = y.\n\nDone."),
            "x = y.\n\nDone. "
        );
        // A URL or code-like last line still blocks it.
        assert_eq!(
            ensure_trailing_sentence_space("Hello.\n\nSee https://example.com."),
            "Hello.\n\nSee https://example.com."
        );
        assert_eq!(
            ensure_trailing_sentence_space("Hello.\n\nresult = ok."),
            "Hello.\n\nresult = ok."
        );
        assert_eq!(
            ensure_trailing_sentence_space("Hello.\n\nmail user@example.com."),
            "Hello.\n\nmail user@example.com."
        );
    }

    #[test]
    fn paragraph_break_before_trailing_newline_is_preserved() {
        assert_eq!(
            ensure_trailing_sentence_space("Hello.\n\nWorld.\n"),
            "Hello.\n\nWorld.\n"
        );
    }

    #[test]
    fn trailing_newline_is_preserved() {
        assert_eq!(ensure_trailing_sentence_space("Hello.\n"), "Hello.\n");
    }

    #[test]
    fn closing_quote_gets_trailing_space() {
        assert_eq!(
            ensure_trailing_sentence_space("He said \"yes.\""),
            "He said \"yes.\" "
        );
    }

    #[test]
    fn curly_closing_quote_gets_trailing_space() {
        assert_eq!(
            ensure_trailing_sentence_space("He said “yes.”"),
            "He said “yes.” "
        );
    }

    #[test]
    fn closing_paren_gets_trailing_space() {
        assert_eq!(
            ensure_trailing_sentence_space("That works (really!)"),
            "That works (really!) "
        );
    }

    #[test]
    fn empty_string_unchanged() {
        assert_eq!(ensure_trailing_sentence_space(""), "");
    }

    #[test]
    fn only_whitespace_unchanged() {
        assert_eq!(ensure_trailing_sentence_space("   "), "   ");
    }

    #[test]
    fn tld_like_ending_no_space() {
        // .com ending should not get a space (ambiguous with domain)
        assert_eq!(
            ensure_trailing_sentence_space("example.com."),
            "example.com."
        );
    }

    #[test]
    fn normal_prose_with_period() {
        // Normal dictation: sentence with a period
        assert_eq!(
            ensure_trailing_sentence_space("The quick brown fox jumps over the lazy dog."),
            "The quick brown fox jumps over the lazy dog. "
        );
    }

    #[test]
    fn repeated_sentence_insertions_keep_boundaries() {
        let combined = format!(
            "{}{}{}",
            ensure_trailing_sentence_space("This is the testing bro one two three."),
            ensure_trailing_sentence_space("This is a testing blow one to three."),
            ensure_trailing_sentence_space("This is a testing row on to three."),
        );

        assert_eq!(
            combined,
            "This is the testing bro one two three. This is a testing blow one to three. This is a testing row on to three. "
        );
    }

    #[test]
    fn code_assignment_sentence_like_no_space() {
        assert_eq!(
            ensure_trailing_sentence_space("result = ok."),
            "result = ok."
        );
    }
}

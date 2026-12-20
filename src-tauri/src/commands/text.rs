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
#[path = "text_clipboard.rs"]
mod clipboard;
#[path = "text_platform.rs"]
mod platform;
#[path = "text_retry.rs"]
mod retry;

#[cfg(test)]
use self::clipboard::run_clipboard_insertion;
pub(crate) use self::clipboard::{copy_held_text, replace_selection};
#[cfg(target_os = "windows")]
pub(crate) use self::clipboard::{drain_clipboard_for_exit, wait_for_clipboard_restore};
use self::clipboard::{
    insert_via_clipboard, write_clipboard_if_current, InsertIntent, CLIPBOARD_SETTLE_DELAY,
    RDEV_PRE_PASTE_DELAY,
};
#[cfg(any(not(target_os = "macos"), test))]
use self::clipboard::{
    run_committed_insertion, ClipboardOps, ClipboardWrite, CLIPBOARD_RESTORE_DELAY,
};
#[cfg(target_os = "macos")]
pub(crate) use self::platform::paste_mac;
#[cfg(target_os = "windows")]
pub(crate) use self::platform::paste_windows;
use self::platform::try_paste_with_rdev;
pub(crate) use self::platform::{press_enter_after_paste, try_paste_with_applescript};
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

#[cfg(test)]
#[path = "text_clipboard_tests.rs"]
mod clipboard_insertion;
#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;

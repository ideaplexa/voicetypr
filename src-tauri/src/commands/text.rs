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
#[path = "text_spacing.rs"]
mod spacing;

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
#[cfg(target_os = "macos")]
use self::platform::settle_take;
use self::platform::try_paste_with_rdev;
pub(crate) use self::platform::{
    paste_with_fallback, press_enter_after_paste, try_paste_with_applescript,
};
pub(crate) use retry::RetryPaste;
pub(crate) use spacing::ensure_trailing_sentence_space;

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
use crate::insertion::swap_back::UndoPayload;
use crate::recording::queue::{Commit, HeldReason};
use crate::utils::stop_stages::{self, Mark};

static INSERTION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
        crate::insertion::agent_note::NotePlan::Nothing,
        None,
        None,
    )
    .await
    .insertion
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

pub(crate) struct DictationInsertion {
    pub insertion: Insertion,
    pub in_note_app: bool,
    pub note_embedded: bool,
}

/// Paste a take's text. Every `Ok` outcome but `Held` was presented as its
/// paste card; a held take is the caller's to hold and present.
pub(crate) async fn insert_dictation_text(
    app: tauri::AppHandle,
    text: (String, Option<UndoPayload>),
    generation: u64,
    polished: bool,
    send_request: SendRequest,
    agent_note: crate::insertion::agent_note::NotePlan,
    history: Option<HistoryLease>,
) -> DictationInsertion {
    let delivered = insert_text_with_generation(
        app.clone(),
        text,
        Some(generation),
        polished,
        send_request,
        agent_note,
        None,
        history,
    )
    .await;
    if delivered.insertion.result.is_err() {
        // A permission outcome already owns its 2.5 s timeout. Other errors
        // have no terminal feedback; release the window immediately.
        super::pill_feedback::hide_after_failed_delivery(&app, generation);
    }
    delivered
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
        crate::insertion::agent_note::NotePlan::Nothing,
        Some(receipt),
        None,
    )
    .await
    .insertion
    .result
}

#[allow(clippy::too_many_arguments)]
async fn insert_text_with_generation(
    app: tauri::AppHandle,
    text: (String, Option<UndoPayload>),
    generation: Option<u64>,
    polished: bool,
    send_request: SendRequest,
    agent_note: crate::insertion::agent_note::NotePlan,
    retry: Option<RetryPaste>,
    history: Option<HistoryLease>,
) -> DictationInsertion {
    let guard = match InsertionGuard::acquire(generation, history).await {
        Ok(guard) => std::sync::Arc::new(guard),
        Err(error) => {
            return DictationInsertion {
                insertion: Insertion {
                    result: Err(error),
                    may_have_posted: false,
                },
                in_note_app: false,
                note_embedded: false,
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
        agent_note,
        retry.clone(),
        guard.clone(),
    )
    .await;
    let may_have_posted = guard.posted.load(Ordering::Acquire)
        || retry.as_ref().is_some_and(RetryPaste::may_have_posted);
    let (result, in_note_app, note_embedded) = match result {
        Ok((inserted, in_note_app, note_embedded)) => (Ok(inserted), in_note_app, note_embedded),
        Err(error) => {
            log::error!("Failed to insert text: {error}");
            let mapped = if may_have_posted {
                PasteError::Failed
            } else {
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
            };
            (Err(mapped), false, false)
        }
    };
    DictationInsertion {
        insertion: Insertion {
            result,
            may_have_posted,
        },
        in_note_app,
        note_embedded,
    }
}

#[allow(clippy::too_many_arguments)]
async fn insert_guarded(
    app: tauri::AppHandle,
    text: (String, Option<UndoPayload>),
    generation: Option<u64>,
    polished: bool,
    send_request: SendRequest,
    agent_note: crate::insertion::agent_note::NotePlan,
    retry: Option<RetryPaste>,
    guard: std::sync::Arc<InsertionGuard>,
) -> Result<(Inserted, bool, bool), String> {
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
    let (outcome, in_note_app, note_embedded) = tokio::task::spawn_blocking(move || {
        let delivery = std::cell::Cell::new(Some(delivery));
        let mark_posted = || {
            if let Some(history) = &guard.history {
                if let Some(lease) = delivery.take() {
                    let _ = history.set(lease);
                }
            }
            guard.posted.store(true, Ordering::Release);
        };
        let resolve_and_insert = |boundary: &dyn Fn(bool) -> Commit| {
            // Revalidate the target app and active website inside the blocking
            // insertion worker — after InsertionGuard, accessibility, and hold
            // checks — right before writing to the clipboard.
            let in_note_app = crate::insertion::agent_note::in_delivery_app_blocking(&agent_note);
            let prefixed = crate::insertion::agent_note::text_for(
                &agent_note,
                in_note_app,
                &text,
                std::time::Instant::now(),
            );
            let note_embedded = prefixed.is_some();
            let text_to_paste = prefixed.unwrap_or_else(|| text.clone());
            let replacement = replacement.map(|undo| {
                let prefix = text_to_paste.strip_suffix(&text).unwrap_or_default();
                undo.map_text(|original| format!("{prefix}{original}"))
            });
            // Apply trailing sentence space only at the insertion boundary,
            // so stored transcription history remains clean.
            let insertable_text = ensure_trailing_sentence_space(&text_to_paste);
            let same_window = || {
                retry_window.is_some() && retry_window == crate::insertion::voice_keys::frontmost()
            };
            let target = retry.as_ref().map(|receipt| retry::Target {
                receipt,
                same_window: &same_window,
            });
            let result = insert_via_clipboard(
                (
                    insertable_text,
                    replacement.map(|u| u.map_text(|s| ensure_trailing_sentence_space(&s))),
                ),
                has_accessibility_permission,
                Some(app),
                InsertIntent::Dictation(keep_transcription_in_clipboard),
                generation,
                (send_request, target, &mark_posted),
                &|| boundary(note_embedded),
            )?;
            Ok::<_, String>((result, in_note_app, note_embedded))
        };
        if let Some(generation) = generation {
            let state = outcome_app_for_commit.state::<crate::AppState>();
            crate::commands::audio::persist_if_current(&state, generation, || {
                // An older take whose window already left the front is held
                // before its text ever touches the clipboard.
                if let Some(reason) = crate::recording::queue::held_reason(generation, true) {
                    return Ok((Err(reason), false, false));
                }
                resolve_and_insert(&|note_embedded| {
                    // Revalidate app & active tab host AFTER clipboard settle,
                    // right before the paste key posts, so a same-window tab
                    // switch during settle never receives an AI-app note.
                    if !crate::insertion::agent_note::boundary_matches_blocking(
                        note_embedded,
                        &agent_note,
                    ) {
                        return Commit::Hold(HeldReason::NotInFront);
                    }
                    crate::recording::queue::commit_delivery(generation)
                })
            })
            .ok_or_else(|| "Dictation discarded".to_string())?
        } else {
            let same_window = || {
                guard.manual_window.is_some()
                    && guard.manual_window == crate::insertion::voice_keys::frontmost()
            };
            if !same_window() {
                return Ok((Err(HeldReason::NotInFront), false, false));
            }
            resolve_and_insert(&|_| {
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
        Err(reason) => return Ok((Inserted::Held(reason), in_note_app, note_embedded)),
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
    Ok((
        match outcome {
            PasteOutcome::Pasted => Inserted::Posted,
            PasteOutcome::LeftInClipboard => Inserted::Copied,
            PasteOutcome::NoPermission => Inserted::NoPermission,
        },
        in_note_app,
        note_embedded,
    ))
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

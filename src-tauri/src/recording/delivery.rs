//! How a finished take's text reaches the user: held for Paste here, pasted at
//! the cursor, or copied to the clipboard.
use crate::commands::audio::{delivery_aborted, persist_if_current};
use crate::commands::text::{PasteError, PasteOutcome};
use crate::outcome::{Delivered, Fallback};
use crate::recording::queue::HeldReason;
use crate::AppState;
use std::time::Instant;
use tauri::{AppHandle, Manager};

/// What one delivery attempt did. A failure that points at History is
/// presented by [`present_failure`] once History has answered; every other
/// outcome was already presented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// A cancel or a newer take won before the text was committed.
    Discarded,
    /// The text waits on a Paste here card.
    Held,
    /// Auto-paste ran: `posted` is false when the text was left on the clipboard.
    Pasted {
        posted: bool,
        ms: u64,
    },
    /// Accessibility is off: the text is on the clipboard and its card is shown.
    NoPermission {
        ms: u64,
    },
    /// The paste failed; `on_clipboard` when the fallback copy worked.
    PasteFailed {
        on_clipboard: bool,
        ms: u64,
    },
    /// Auto-paste is off and the text was copied.
    Copied {
        ms: u64,
    },
    CopyFailed {
        ms: u64,
    },
}

/// Deliver `text` for `generation`. `held` is the hold decided before the
/// pre-delivery pause; focus or a newer take may have moved since, so it is rechecked.
pub(crate) async fn deliver_dictation(
    app: &AppHandle,
    generation: u64,
    text: &str,
    polished: bool,
    held: Option<HeldReason>,
    auto_paste: bool,
) -> Delivery {
    let state = app.state::<AppState>();
    if let Some(reason) =
        held.or_else(|| crate::recording::queue::held_reason(generation, auto_paste))
    {
        let held_now = persist_if_current(&state, generation, || {
            crate::recording::queue::hold(app, generation, text.to_owned());
        });
        if held_now.is_none() {
            return Delivery::Discarded;
        }
        crate::outcome::present(
            app,
            crate::outcome::Scope::take(generation),
            crate::outcome::Outcome::Held(crate::outcome::Held { reason }),
        );
        Delivery::Held
    } else if auto_paste {
        paste(app, &state, generation, text, polished).await
    } else {
        copy(app, &state, generation, text, polished).await
    }
}

async fn paste(
    app: &AppHandle,
    state: &AppState,
    generation: u64,
    text: &str,
    polished: bool,
) -> Delivery {
    let agent_note = crate::insertion::agent_note::for_take(generation);
    let in_note_app = crate::insertion::agent_note::in_app(&agent_note);
    let text_to_paste =
        crate::insertion::agent_note::text_for(&agent_note, in_note_app, text, Instant::now())
            .unwrap_or_else(|| text.to_owned());
    let Some(insert) = persist_if_current(state, generation, || {
        crate::commands::text::insert_dictation_text(
            app.clone(),
            text_to_paste,
            generation,
            polished,
            crate::insertion::send::for_take(generation),
        )
    }) else {
        log::info!("Skipped text insertion for stale/cancelled generation {generation}");
        return Delivery::Discarded;
    };
    let started = Instant::now();
    let result = insert.await;
    match result {
        Ok(PasteOutcome::Pasted) => {
            log::debug!("Paste posted at cursor");
            crate::insertion::agent_note::pasted(
                app,
                generation,
                &agent_note,
                in_note_app,
                Instant::now(),
            );
            Delivery::Pasted {
                posted: true,
                ms: elapsed_ms(started),
            }
        }
        Ok(PasteOutcome::LeftInClipboard) => {
            log::info!("Paste not posted; text left on clipboard (Copied)");
            Delivery::Pasted {
                posted: false,
                ms: elapsed_ms(started),
            }
        }
        Ok(PasteOutcome::NoPermission) => {
            crate::outcome::present(
                app,
                crate::outcome::Scope::take(generation),
                crate::outcome::Outcome::Refused(crate::outcome::Refusal::AccessibilityOff),
            );
            Delivery::NoPermission {
                ms: elapsed_ms(started),
            }
        }
        Err(PasteError::Discarded) => Delivery::Discarded,
        // A paste that is still running owns the clipboard, so nothing is copied over it.
        Err(PasteError::Busy) => Delivery::PasteFailed {
            on_clipboard: false,
            ms: elapsed_ms(started),
        },
        Err(PasteError::Failed) => {
            let on_clipboard = match persist_if_current(state, generation, || {
                crate::commands::text::copy_dictation_text_to_clipboard(
                    app.clone(),
                    text.to_owned(),
                    generation,
                )
            }) {
                Some(copy) => copy.await.is_ok(),
                None => return Delivery::Discarded,
            };
            if on_clipboard {
                present_unless_discarded(
                    app,
                    state,
                    generation,
                    Delivered::PasteFailed(Fallback::OnClipboard),
                );
            }
            Delivery::PasteFailed {
                on_clipboard,
                ms: elapsed_ms(started),
            }
        }
    }
}

async fn copy(
    app: &AppHandle,
    state: &AppState,
    generation: u64,
    text: &str,
    polished: bool,
) -> Delivery {
    let Some(copy) = persist_if_current(state, generation, || {
        crate::commands::text::copy_dictation_text_to_clipboard(
            app.clone(),
            text.to_owned(),
            generation,
        )
    }) else {
        log::info!("Skipped clipboard copy for stale/cancelled generation {generation}");
        return Delivery::Discarded;
    };
    let started = Instant::now();
    let result = copy.await;
    match result {
        Ok(_) => {
            log::debug!("Text copied to clipboard (auto-paste disabled)");
            crate::commands::text::emit_dictation_copy_outcome(
                app,
                Some(true),
                text.split_whitespace().count() as u32,
                generation,
                polished,
            );
            Delivery::Copied {
                ms: elapsed_ms(started),
            }
        }
        Err(e) => {
            log::error!("Failed to copy text to clipboard: {}", e);
            crate::commands::pill_feedback::schedule_terminal_hide(app, generation, "failed");
            Delivery::CopyFailed {
                ms: elapsed_ms(started),
            }
        }
    }
}

/// Present a failed delivery that only History can still recover, once the
/// History save has answered: `saved` is whether it holds the text.
pub(crate) fn present_failure(app: &AppHandle, generation: u64, delivery: Delivery, saved: bool) {
    if let Some(failed) = failure_after_history(delivery, saved) {
        present_unless_discarded(app, &app.state::<AppState>(), generation, failed);
    }
}

/// The card for a delivery that left the text nowhere but History.
fn failure_after_history(delivery: Delivery, saved: bool) -> Option<Delivered> {
    let fallback = if saved {
        Fallback::InHistory
    } else {
        Fallback::Lost
    };
    match delivery {
        Delivery::PasteFailed {
            on_clipboard: false,
            ..
        } => Some(Delivered::PasteFailed(fallback)),
        Delivery::CopyFailed { .. } => Some(Delivered::CopyFailed { in_history: saved }),
        _ => None,
    }
}

/// A discarded take wants no text, so it is not told it got none.
fn present_unless_discarded(app: &AppHandle, state: &AppState, generation: u64, failed: Delivered) {
    if !delivery_aborted(state.is_take_cancelled(generation), generation) {
        crate::outcome::present(
            app,
            crate::outcome::Scope::take(generation),
            crate::outcome::Outcome::Delivered(failed),
        );
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_delivery_points_at_history_only_when_history_has_the_text() {
        let paste_failed = Delivery::PasteFailed {
            on_clipboard: false,
            ms: 0,
        };
        let copy_failed = Delivery::CopyFailed { ms: 0 };
        assert_eq!(
            failure_after_history(paste_failed, true),
            Some(Delivered::PasteFailed(Fallback::InHistory))
        );
        assert_eq!(
            failure_after_history(paste_failed, false),
            Some(Delivered::PasteFailed(Fallback::Lost))
        );
        assert_eq!(
            failure_after_history(copy_failed, true),
            Some(Delivered::CopyFailed { in_history: true })
        );
        assert_eq!(
            failure_after_history(copy_failed, false),
            Some(Delivered::CopyFailed { in_history: false })
        );
    }

    #[test]
    fn text_on_the_clipboard_or_pasted_needs_no_history_card() {
        for delivery in [
            Delivery::PasteFailed {
                on_clipboard: true,
                ms: 0,
            },
            Delivery::NoPermission { ms: 0 },
            Delivery::Pasted {
                posted: false,
                ms: 0,
            },
            Delivery::Copied { ms: 0 },
            Delivery::Held,
            Delivery::Discarded,
        ] {
            assert_eq!(failure_after_history(delivery, false), None, "{delivery:?}");
        }
    }
}

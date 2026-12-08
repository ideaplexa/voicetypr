//! How a finished take's text reaches the user: held for Paste here, pasted at
//! the cursor, or copied to the clipboard.
use crate::commands::audio::{delivery_aborted, persist_if_current};
use crate::recording::queue::HeldReason;
use crate::AppState;
use std::time::Instant;
use tauri::{AppHandle, Manager};

/// What one delivery attempt did. Every failure was already presented.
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
    PasteFailed {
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
        Ok(crate::commands::text::Inserted::Held(reason)) => {
            crate::recording::queue::hold_at_paste(app, generation, text.to_owned(), reason);
            Delivery::Held
        }
        Ok(crate::commands::text::Inserted::Posted) => {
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
        Ok(crate::commands::text::Inserted::Copied) => {
            log::info!("Paste not posted; text left on clipboard (Copied)");
            Delivery::Pasted {
                posted: false,
                ms: elapsed_ms(started),
            }
        }
        Err(e) => {
            log::error!("Failed to insert text: {}", e);
            // A discarded take wants no text, so it is not told it got none.
            if !delivery_aborted(state.is_take_cancelled(generation), generation) {
                crate::outcome::present(
                    app,
                    crate::outcome::Scope::take(generation),
                    if crate::commands::text::needs_accessibility(&e) {
                        crate::outcome::Outcome::Refused(crate::outcome::Refusal::AccessibilityOff)
                    } else {
                        crate::outcome::Outcome::Delivered(crate::outcome::Delivered::PasteFailed)
                    },
                );
            }
            Delivery::PasteFailed {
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
            if !delivery_aborted(state.is_take_cancelled(generation), generation) {
                crate::outcome::present(
                    app,
                    crate::outcome::Scope::take(generation),
                    crate::outcome::Outcome::Delivered(crate::outcome::Delivered::CopyFailed),
                );
            }
            Delivery::CopyFailed {
                ms: elapsed_ms(started),
            }
        }
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

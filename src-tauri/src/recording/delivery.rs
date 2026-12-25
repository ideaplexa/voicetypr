//! How a finished take's text reaches the user: held for Paste here, pasted at
//! the cursor, or copied to the clipboard.
use crate::commands::audio::{delivery_aborted, persist_if_current};
use crate::commands::dictation_telemetry::DictationCompletionGuard;
use crate::commands::text::{HistoryLease, Inserted, PasteError};
use crate::insertion::swap_back::UndoPayload;
use crate::outcome::Delivered;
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
    /// The text waits in memory for an explicit action.
    Held,
    Written {
        ms: u64,
    },
    /// Auto-paste ran: `posted` is false when the text was left on the clipboard.
    Pasted {
        posted: bool,
        ms: u64,
    },
    /// Accessibility is off: the text is on the clipboard and its card is shown.
    NoPermission {
        ms: u64,
    },
    PasteFailed {
        ms: u64,
    },
    PasteUncertain {
        ms: u64,
    },
    /// Auto-paste is off and the text was copied.
    Copied {
        ms: u64,
    },
    CopyFailed {
        ms: u64,
    },
    /// A headless take: the text went back to the command line.
    Returned,
    /// Voice edits left no text: the clipboard and the cursor stay untouched,
    /// and History keeps what was said.
    NothingToInsert,
}

impl Delivery {
    fn may_have_posted(self) -> bool {
        matches!(
            self,
            Self::Pasted { posted: true, .. } | Self::PasteUncertain { .. }
        )
    }

    pub(crate) fn analytics_outcome(self) -> crate::product_analytics::DeliveryOutcome {
        use crate::product_analytics::DeliveryOutcome;
        match self {
            Self::Pasted { posted: true, .. } | Self::Written { .. } => DeliveryOutcome::Pasted,
            Self::Pasted { posted: false, .. }
            | Self::NoPermission { .. }
            | Self::Copied { .. } => DeliveryOutcome::Copied,
            Self::Held => DeliveryOutcome::Held,
            Self::Discarded => DeliveryOutcome::Discarded,
            // No OS paste or clipboard delivery was attempted; the CLI received it.
            Self::Returned | Self::NothingToInsert => DeliveryOutcome::NotAttempted,
            Self::PasteFailed { .. } | Self::PasteUncertain { .. } | Self::CopyFailed { .. } => {
                DeliveryOutcome::Failed
            }
        }
    }

    pub(crate) fn history_eligible(self, state: &AppState, generation: u64) -> bool {
        if self == Self::Discarded {
            return false;
        }
        if !delivery_aborted(state.is_take_cancelled(generation), generation) {
            return true;
        }
        cfg!(target_os = "windows")
            && self.may_have_posted()
            && state.update_handoff.is_exiting()
            && crate::recording::queue::owns_alive(state, generation)
    }
}

/// Deliver `text` for `generation`. `held` is the hold decided before the
/// pre-delivery pause; focus or a newer take may have moved since, so it is rechecked.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn deliver_dictation(
    app: &AppHandle,
    generation: u64,
    text: &str,
    polished: bool,
    undo: Option<&UndoPayload>,
    held: Option<HeldReason>,
    auto_paste: bool,
    history: Option<HistoryLease>,
    completion: &mut DictationCompletionGuard,
) -> Delivery {
    use crate::insertion::return_to_field::{self, Landing};
    let state = app.state::<AppState>();
    let mut give_back = None;
    let delivery = if crate::recording::headless::is(generation) {
        let returned = persist_if_current(&state, generation, || {
            crate::recording::headless::deliver(generation, text)
        });
        if returned.is_some() {
            Delivery::Returned
        } else {
            Delivery::Discarded
        }
    } else if let Some(empty) = nothing_to_insert(&state, generation, text) {
        // No outcome is shown; Idle rests the island and the window may go.
        if empty == Delivery::NothingToInsert {
            crate::commands::pill_feedback::schedule_terminal_hide(app, generation, "cleared");
        }
        empty
    } else {
        let held = held.or_else(|| crate::recording::queue::held_reason(generation, auto_paste));
        // An older take whose field lost focus is written or returned to first.
        let landing = if auto_paste {
            return_to_field::land(app, generation, held, text).await
        } else {
            Landing::AsBefore(held)
        };
        match landing {
            Landing::AsBefore(None) if auto_paste => {
                if return_to_field::cursor_for_paste(true).await.is_some() {
                    paste(
                        app,
                        &state,
                        generation,
                        text,
                        polished,
                        undo,
                        history,
                        &mut *completion,
                    )
                    .await
                } else {
                    hold_delivery(app, &state, generation, text, HeldReason::NotInFront)
                }
            }
            Landing::AsBefore(Some(reason)) => hold_delivery(app, &state, generation, text, reason),
            Landing::AsBefore(None) => copy(app, &state, generation, text, polished).await,
            Landing::Written { ms } => {
                written(app, generation, text, polished, ms, &mut *completion)
            }
            Landing::Returned(back) => {
                give_back = Some(back);
                paste(
                    app,
                    &state,
                    generation,
                    text,
                    polished,
                    None,
                    history,
                    &mut *completion,
                )
                .await
            }
            Landing::Discarded => Delivery::Discarded,
        }
    };
    completion.delivery(&delivery);
    if let Some(give_back) = give_back {
        give_back.finish(delivery.may_have_posted()).await;
    }
    delivery
}

/// Whether there is anything to type. A line break is text.
pub(crate) fn has_insertable_text(text: &str) -> bool {
    !text.trim().is_empty() || text.contains('\n')
}

/// Ends a take with nothing to type before anything touches the clipboard or
/// the cursor: pasting "" would delete the selection.
fn nothing_to_insert(state: &AppState, generation: u64, text: &str) -> Option<Delivery> {
    if has_insertable_text(text) {
        return None;
    }
    Some(
        persist_if_current(state, generation, || Delivery::NothingToInsert)
            .unwrap_or(Delivery::Discarded),
    )
}

pub(crate) struct AudioClipDelivery {
    pub(crate) delivery: Delivery,
}

/// Deliver a finished take as a file. Unlike text, an older audio take has no
/// in-memory Paste here representation: if focus no longer commits it, it is
/// discarded rather than pasted into the wrong app.
///
/// Ownership of `clip` (and its `ProtectedPath` lease) transfers into the
/// blocking paste worker so aborting the outer async task can never unlink
/// the backing file while the worker is placing it on the clipboard or posting
/// paste.
pub(crate) async fn deliver_audio_clip(
    app: &AppHandle,
    generation: u64,
    clip: crate::insertion::audio_clip::EncodedClip,
    send_request: crate::insertion::send::SendRequest,
    completion: &mut DictationCompletionGuard,
) -> AudioClipDelivery {
    let state = app.state::<AppState>();
    let Some(insert) = persist_if_current(&state, generation, || {
        crate::insertion::audio_clip::paste_dictation_clip(
            app.clone(),
            clip,
            generation,
            send_request,
        )
    }) else {
        log::info!("Skipped audio clip insertion for stale/cancelled generation {generation}");
        return AudioClipDelivery {
            delivery: Delivery::Discarded,
        };
    };
    let started = Instant::now();
    let result = insert.await;
    let delivery = match result.insertion.result {
        Ok(Inserted::Held(_)) => Delivery::Discarded,
        Ok(Inserted::Posted) => {
            completion.native_posted();
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            crate::whisper::eager_final::pasted(generation);
            Delivery::Pasted {
                posted: true,
                ms: elapsed_ms(started),
            }
        }
        Ok(Inserted::Copied) => Delivery::Pasted {
            posted: false,
            ms: elapsed_ms(started),
        },
        Ok(Inserted::NoPermission) => {
            crate::outcome::present(
                app,
                crate::outcome::Scope::take(generation),
                crate::outcome::Outcome::Refused(crate::outcome::Refusal::AccessibilityOff),
            );
            Delivery::NoPermission {
                ms: elapsed_ms(started),
            }
        }
        Err(PasteError::Failed) if result.insertion.may_have_posted => Delivery::PasteUncertain {
            ms: elapsed_ms(started),
        },
        Err(PasteError::Discarded) => Delivery::Discarded,
        Err(PasteError::Busy | PasteError::Failed) => Delivery::PasteFailed {
            ms: elapsed_ms(started),
        },
    };
    completion.delivery(&delivery);
    AudioClipDelivery { delivery }
}

fn hold_delivery(
    app: &AppHandle,
    state: &AppState,
    generation: u64,
    text: &str,
    reason: HeldReason,
) -> Delivery {
    let held_now = persist_if_current(state, generation, || {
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
}

#[allow(clippy::too_many_arguments)]
async fn paste(
    app: &AppHandle,
    state: &AppState,
    generation: u64,
    text: &str,
    polished: bool,
    undo: Option<&UndoPayload>,
    history: Option<HistoryLease>,
    telemetry: &mut DictationCompletionGuard,
) -> Delivery {
    let agent_note = crate::insertion::agent_note::for_take(generation);
    let tone_app = crate::writing::tone::active_app(app);
    let Some(insert) = persist_if_current(state, generation, || {
        crate::commands::text::insert_dictation_text(
            app.clone(),
            (text.to_owned(), undo.cloned()),
            generation,
            polished,
            crate::insertion::send::for_take(generation),
            agent_note.clone(),
            history,
        )
    }) else {
        log::info!("Skipped text insertion for stale/cancelled generation {generation}");
        return Delivery::Discarded;
    };
    let started = Instant::now();
    let delivered = insert.await;
    let insertion = delivered.insertion;
    match insertion.result {
        Ok(Inserted::Held(reason)) => {
            crate::recording::queue::hold_at_paste(app, generation, text.to_owned(), reason);
            Delivery::Held
        }
        Ok(Inserted::Posted) => {
            telemetry.native_posted();
            if !delivered.note_embedded {
                if let Some(active) = tone_app.filter(|active| {
                    crate::writing::tone::active_key(app).as_deref() == Some(active.key.as_str())
                }) {
                    crate::writing::tone::remember_insertion(
                        app,
                        generation,
                        active.key,
                        Some(active.app_name.as_str()),
                        text,
                        undo.and_then(UndoPayload::polish_text),
                    );
                }
            }
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            crate::whisper::eager_final::pasted(generation);
            log::debug!("Paste posted at cursor");
            crate::insertion::agent_note::pasted(
                app,
                generation,
                &agent_note,
                delivered.in_note_app,
                Instant::now(),
            );
            Delivery::Pasted {
                posted: true,
                ms: elapsed_ms(started),
            }
        }
        Ok(Inserted::Copied) => {
            log::info!("Paste not posted; text left on clipboard (Copied)");
            Delivery::Pasted {
                posted: false,
                ms: elapsed_ms(started),
            }
        }
        Ok(Inserted::NoPermission) => {
            crate::outcome::present(
                app,
                crate::outcome::Scope::take(generation),
                crate::outcome::Outcome::Refused(crate::outcome::Refusal::AccessibilityOff),
            );
            Delivery::NoPermission {
                ms: elapsed_ms(started),
            }
        }
        Err(PasteError::Failed) if insertion.may_have_posted => Delivery::PasteUncertain {
            ms: elapsed_ms(started),
        },
        Err(PasteError::Discarded) => Delivery::Discarded,
        Err(PasteError::Busy | PasteError::Failed) => Delivery::PasteFailed {
            ms: elapsed_ms(started),
        },
    }
}

/// An older take written straight into its field: shown as pasted. No key
/// was pressed, so Enter and the agent note never follow it.
fn written(
    app: &AppHandle,
    generation: u64,
    text: &str,
    polished: bool,
    ms: u64,
    telemetry: &mut DictationCompletionGuard,
) -> Delivery {
    telemetry.native_posted();
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    crate::whisper::eager_final::pasted(generation);
    log::debug!("Take {generation} written into its field");
    crate::insertion::return_to_field::after_write(generation);
    crate::outcome::present(
        app,
        crate::outcome::Scope::take(generation),
        crate::outcome::Outcome::Delivered(Delivered::Text {
            paste: crate::commands::text::PasteOutcome::Pasted,
            words: text.split_whitespace().count() as u32,
            polished,
        }),
    );
    Delivery::Written { ms }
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

/// Present recovery once History answers, including a held take whose
/// card was suppressed and whose text could not be saved.
pub(crate) fn present_failure(app: &AppHandle, generation: u64, delivery: Delivery, saved: bool) {
    let state = app.state::<AppState>();
    // A discarded take wants no text, so it is not told it got none.
    if delivery_aborted(state.is_take_cancelled(generation), generation) {
        if delivery == Delivery::Held {
            crate::recording::queue::recovery::dismiss_hidden(generation);
        }
        return;
    }
    if delivery == Delivery::Held {
        if saved {
            crate::recording::queue::recovery::dismiss_hidden(generation);
        } else {
            crate::recording::queue::recovery::offer(app, generation);
        }
    }
    if let Some(failed) = failure_after_history(delivery, saved) {
        crate::outcome::present(
            app,
            crate::outcome::Scope::take(generation),
            crate::outcome::Outcome::Delivered(failed),
        );
    }
}

/// The card for a delivery that left the text nowhere but History.
fn failure_after_history(delivery: Delivery, saved: bool) -> Option<Delivered> {
    match delivery {
        Delivery::PasteFailed { .. } => Some(Delivered::PasteFailed { in_history: saved }),
        Delivery::PasteUncertain { .. } => Some(Delivered::PasteUncertain { in_history: saved }),
        Delivery::CopyFailed { .. } => Some(Delivered::CopyFailed { in_history: saved }),
        _ => None,
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

#[cfg(test)]
#[path = "delivery_empty_tests.rs"]
mod empty_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_analytics_outcome_is_closed_and_terminal() {
        use crate::product_analytics::DeliveryOutcome;
        for (delivery, expected) in [
            (
                Delivery::Pasted {
                    posted: true,
                    ms: 0,
                },
                DeliveryOutcome::Pasted,
            ),
            (Delivery::Written { ms: 0 }, DeliveryOutcome::Pasted),
            (Delivery::Copied { ms: 0 }, DeliveryOutcome::Copied),
            (Delivery::Held, DeliveryOutcome::Held),
            (Delivery::Discarded, DeliveryOutcome::Discarded),
            (
                Delivery::Pasted {
                    posted: false,
                    ms: 0,
                },
                DeliveryOutcome::Copied,
            ),
            (Delivery::NoPermission { ms: 0 }, DeliveryOutcome::Copied),
            (Delivery::PasteFailed { ms: 0 }, DeliveryOutcome::Failed),
            (Delivery::PasteUncertain { ms: 0 }, DeliveryOutcome::Failed),
            (Delivery::CopyFailed { ms: 0 }, DeliveryOutcome::Failed),
        ] {
            assert_eq!(delivery.analytics_outcome(), expected, "{delivery:?}");
        }
    }

    #[test]
    fn a_failed_delivery_points_at_history_only_when_history_has_the_text() {
        let paste_failed = Delivery::PasteFailed { ms: 0 };
        let copy_failed = Delivery::CopyFailed { ms: 0 };
        assert_eq!(
            failure_after_history(paste_failed, true),
            Some(Delivered::PasteFailed { in_history: true })
        );
        assert_eq!(
            failure_after_history(paste_failed, false),
            Some(Delivered::PasteFailed { in_history: false })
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
    fn a_possible_post_needs_landing_time_and_a_check_before_repeating() {
        let uncertain = Delivery::PasteUncertain { ms: 0 };
        assert!(uncertain.may_have_posted());
        assert!(Delivery::Pasted {
            posted: true,
            ms: 0
        }
        .may_have_posted());
        assert!(!Delivery::Pasted {
            posted: false,
            ms: 0
        }
        .may_have_posted());
        assert!(!Delivery::PasteFailed { ms: 0 }.may_have_posted());
        for in_history in [false, true] {
            assert_eq!(
                failure_after_history(uncertain, in_history),
                Some(Delivered::PasteUncertain { in_history })
            );
        }
    }

    #[test]
    fn a_delivery_that_reached_the_user_needs_no_history_card() {
        for delivery in [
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

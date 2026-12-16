use super::*;
use crate::insertion::menu_tracking;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};

const OPEN: u8 = 0;
const CANCELLED: u8 = 1;
const SEALED: u8 = 2;
const STOP_AFTER_ATTEMPT: u8 = 3;
const POSTED: u8 = 4;

#[derive(Clone, Default)]
pub(crate) struct RetryPaste(Arc<AtomicU8>);

pub(super) enum ClipboardPolicy {
    Retry { keep: bool },
    Swap,
}

pub(super) struct Target<'a> {
    pub(super) receipt: &'a RetryPaste,
    pub(super) same_window: &'a dyn Fn() -> bool,
}

impl RetryPaste {
    pub(crate) fn cancel_before_dispatch(&self) -> bool {
        let previous =
            self.0
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |state| match state {
                    OPEN => Some(CANCELLED),
                    SEALED => Some(STOP_AFTER_ATTEMPT),
                    _ => None,
                });
        matches!(previous, Ok(OPEN) | Err(CANCELLED))
    }

    pub(crate) fn may_have_posted(&self) -> bool {
        self.0.load(Ordering::SeqCst) == POSTED
    }

    pub(super) fn cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst) == CANCELLED
    }

    fn seal(&self) -> Result<(), String> {
        self.0
            .compare_exchange(OPEN, SEALED, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| ())
            .map_err(|_| "Retry no longer active".to_string())
    }

    #[cfg(test)]
    pub(crate) fn seal_dispatch_for_test(&self) -> bool {
        self.seal().is_ok()
    }

    #[cfg(test)]
    pub(crate) fn mark_posted_for_test(&self) {
        self.posted();
    }

    #[cfg(target_os = "windows")]
    pub(super) fn rearm(&self) -> Result<(), String> {
        self.0
            .compare_exchange(SEALED, OPEN, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| ())
            .map_err(|_| "Retry stopped after blocked paste".to_string())
    }

    pub(super) fn posted(&self) {
        self.0.store(POSTED, Ordering::SeqCst);
    }

    pub(crate) fn swap(
        text: &str,
        app: &tauri::AppHandle,
        current: &dyn Fn() -> Result<(), String>,
    ) -> bool {
        matches!(
            Self::default().insert(
                text,
                Some(app),
                &|| true,
                ClipboardPolicy::Swap,
                current,
                &|| Commit::Paste,
                false,
            ),
            Ok(Ok(PasteOutcome::Pasted))
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert(
        &self,
        text: &str,
        authorized_app: Option<&tauri::AppHandle>,
        same_window: &dyn Fn() -> bool,
        policy: ClipboardPolicy,
        current: &dyn Fn() -> Result<(), String>,
        commit: &dyn Fn() -> Commit,
        replacement: bool,
    ) -> Result<Result<PasteOutcome, HeldReason>, String> {
        let keep = matches!(policy, ClipboardPolicy::Retry { keep: true });
        let dispatch = |owned: &dyn Fn() -> bool, token_current: &dyn Fn() -> bool| {
            let authorize = || {
                current()?;
                match if replacement { Commit::Paste } else { commit() } {
                    Commit::Paste => (),
                    Commit::Hold(reason) => return Ok(Some(reason)),
                    Commit::Cancelled => {
                        self.cancel_before_dispatch();
                        return Err("Retry discarded".to_string());
                    }
                    Commit::Rejudge => return Err("Retry not authorized".to_string()),
                }
                if !owned() {
                    return Err("Retry clipboard changed".to_string());
                }
                Ok(None)
            };
            thread::sleep(CLIPBOARD_SETTLE_DELAY);
            if let Some(reason) = authorize()? {
                return Ok(Err(reason));
            }
            let ready = || {
                !keytrigger::backend::secure_input_enabled()
                    && menu_tracking::paste_ready(authorized_app)
            };
            if authorized_app.is_none() || !ready() {
                if replacement {
                    return Err("Command paste unavailable".into());
                }
                if matches!(policy, ClipboardPolicy::Swap) {
                    return Err("Swap no longer authorized".into());
                }
                if let Some(reason) = authorize()? {
                    return Ok(Err(reason));
                }
                current()?;
                if !token_current() {
                    return Err("Retry clipboard changed".to_string());
                }
                self.seal()?;
                return Ok(Ok(if authorized_app.is_some() {
                    PasteOutcome::LeftInClipboard
                } else {
                    PasteOutcome::NoPermission
                }));
            }

            let held = std::cell::Cell::new(None);
            let at_key = || {
                if let Some(reason) = authorize()? {
                    held.set(Some(reason));
                    return Err("Retry held".to_string());
                }
                if !ready() {
                    return Err("Retry paste no longer ready".to_string());
                }
                if !replacement && !same_window() {
                    held.set(Some(HeldReason::NotInFront));
                    return Err("Retry window changed".to_string());
                }
                current()?;
                if keytrigger::backend::secure_input_enabled() || !token_current() {
                    return Err("Retry paste no longer safe".to_string());
                }
                if replacement && commit() != Commit::Paste {
                    return Err("Command cancelled".into());
                }
                self.seal()
            };
            if !RDEV_PRE_PASTE_DELAY.is_zero() {
                thread::sleep(RDEV_PRE_PASTE_DELAY);
            }
            #[cfg(target_os = "macos")]
            let result = paste_mac(&at_key, Some(self));
            #[cfg(target_os = "windows")]
            let result = paste_windows(&at_key, Some(self));
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            let result: Result<(), String> = {
                let _ = at_key;
                Err("Retry paste unavailable".to_string())
            };
            if let Some(reason) = held.get() {
                return Ok(Err(reason));
            }
            result?;
            self.posted();
            if !ready() {
                return Err("Retry paste uncertain".to_string());
            }
            Ok(Ok(PasteOutcome::Pasted))
        };

        #[cfg(target_os = "macos")]
        {
            use crate::writing::clipboard_transaction as board;
            let transaction = board::begin_retry(text, current)?;
            let owned = || board::owns(transaction);
            let result = dispatch(&owned, &owned);
            if self.may_have_posted() || matches!(result, Ok(Ok(_))) {
                board::finish(transaction, self.may_have_posted() && !keep);
            } else {
                board::abandon(transaction);
            }
            result
        }
        #[cfg(not(target_os = "macos"))]
        legacy::insert_retry(text, keep, current, self, dispatch)
    }
}

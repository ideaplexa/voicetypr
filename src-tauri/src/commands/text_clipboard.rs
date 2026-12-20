use super::*;

/// Minimal clipboard seam so insertion sequencing is unit-testable.
pub(super) trait ClipboardOps {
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

#[cfg(any(not(target_os = "macos"), test))]
pub(super) const CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(500);

// Platform-specific clipboard settle delay (after set_text, before paste).
#[cfg(target_os = "macos")]
pub(super) const CLIPBOARD_SETTLE_DELAY: Duration = Duration::from_millis(15);
#[cfg(target_os = "windows")]
pub(super) const CLIPBOARD_SETTLE_DELAY: Duration = Duration::from_millis(25);
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) const CLIPBOARD_SETTLE_DELAY: Duration = Duration::from_millis(50);

// Platform-specific pre-paste delay in try_paste_with_rdev (0 = skip entirely).
#[cfg(target_os = "macos")]
pub(super) const RDEV_PRE_PASTE_DELAY: Duration = Duration::from_millis(0);
#[cfg(target_os = "windows")]
pub(super) const RDEV_PRE_PASTE_DELAY: Duration = Duration::from_millis(20);
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) const RDEV_PRE_PASTE_DELAY: Duration = Duration::from_millis(50);

/// Set the clipboard to `text`, let it settle, then paste, returning the paste
/// outcome. Capturing the previous clipboard and scheduling a restore is the
/// caller's responsibility, so it can serialize that against deferred restores.
pub(super) fn write_clipboard_if_current(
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
pub(super) fn run_clipboard_insertion(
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
pub(super) struct ClipboardWrite<'a> {
    pub(super) before: Option<u32>,
    pub(super) original: Option<&'a str>,
    pub(super) sequence: &'a std::cell::Cell<Option<u32>>,
    pub(super) may_have_posted: &'a std::cell::Cell<bool>,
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
pub(super) fn run_committed_insertion(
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

pub(super) enum InsertIntent<'a> {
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

pub(super) fn insert_via_clipboard(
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

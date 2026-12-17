//! A single, volatile receipt for a verified desktop paste.
use super::{
    return_to_field::platform,
    voice_keys::{self, Focus},
};
use crate::outcome::{self, ActionFailed, Changed, Outcome, Scope};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapSkipped {
    NothingToUndo,
    Expired,
    TypedSince,
    FocusChanged,
    Terminal,
    CantVerify,
    SecureInput,
    NotWatching,
    Busy,
    UncertainWrite,
}
impl SwapSkipped {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::NothingToUndo => "No polished paste to undo",
            Self::Expired => "Too late to undo Polish",
            Self::TypedSince => "You typed after the paste",
            Self::FocusChanged => "The field changed",
            Self::Terminal => "Can’t undo Polish in a terminal",
            Self::CantVerify => "Can’t verify the pasted text",
            Self::SecureInput => "Secure Input is on",
            Self::NotWatching => "Can’t check for typing",
            Self::Busy => "Another insertion is in progress",
            Self::UncertainWrite => "Check the field before pasting",
        }
    }

    pub(crate) fn offers_copy(self) -> bool {
        matches!(
            self,
            Self::Expired
                | Self::TypedSince
                | Self::FocusChanged
                | Self::Terminal
                | Self::CantVerify
                | Self::SecureInput
                | Self::NotWatching
        )
    }
}

const WINDOW: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(20);
const LIMIT: Duration = Duration::from_millis(500);

pub(super) fn hash_utf16(units: &[u16]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &u in units {
        hash ^= u64::from(u);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub caret: usize,
    pub length: usize,
    /// Optional content fingerprint (whole document on Windows, bounded pre-caret
    /// window on macOS) used to catch grouped undos that revert an equal-length
    /// earlier edit. Never stores raw text.
    pub context_hash: Option<u64>,
}
impl Snapshot {
    pub(super) fn plus(self, n: usize) -> Option<Self> {
        Some(Self {
            caret: self.caret.checked_add(n)?,
            length: self.length.checked_add(n)?,
            context_hash: None,
        })
    }
    pub(super) fn same_position(self, other: Self) -> bool {
        self.caret == other.caret && self.length == other.length
    }
}

struct SwapRecord<F = platform::Element> {
    generation: u64,
    posted_at: Instant,
    key_downs: u64,
    watcher_epoch: u64,
    focus: Focus,
    field: F,
    before: Snapshot,
    pasted_utf16_len: usize,
    inserted_text: String,
    replacement_text: String,
    is_terminal: bool,
}

impl<F> std::fmt::Debug for SwapRecord<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SwapRecord")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

struct CopyFallback {
    generation: u64,
    text: String,
    reason: SwapSkipped,
}
struct State {
    epoch: u64,
    receipt: Option<SwapRecord>,
    copy: Option<CopyFallback>,
}
static LAST: Mutex<State> = Mutex::new(State {
    epoch: 0,
    receipt: None,
    copy: None,
});
fn last() -> std::sync::MutexGuard<'static, State> {
    LAST.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn invalidate() -> u64 {
    let mut state = last();
    state.epoch = state.epoch.wrapping_add(1);
    state.receipt = None;
    state.copy = None;
    state.epoch
}

pub(crate) fn copy_fallback_generation() -> Option<u64> {
    last().copy.as_ref().map(|c| c.generation)
}

#[tauri::command]
pub(crate) async fn copy_last_pre_polish(generation: u64) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let (epoch, text) = {
            let state = last();
            let copy = state
                .copy
                .as_ref()
                .filter(|c| c.generation == generation)
                .ok_or("Original no longer available")?;
            (state.epoch, copy.text.clone())
        };
        crate::commands::text::copy_held_text(text, || {
            let state = last();
            state.epoch == epoch && state.copy.is_some() && !secure()
        })
        .then_some(())
        .ok_or_else(|| "Could not copy original".to_owned())
    })
    .await
    .map_err(|_| "Could not copy original".to_owned())?
}

#[derive(Clone, Copy)]
struct Guards {
    busy: bool,
    secure: bool,
    watching: bool,
    keys: u64,
    focused: Option<bool>,
    now: Instant,
}
type SwapPlan = Result<(), SwapSkipped>;
fn decide<F>(record: Option<&SwapRecord<F>>, g: Guards) -> SwapPlan {
    use SwapSkipped::*;
    if g.secure {
        return Err(SecureInput);
    }
    if g.busy {
        return Err(Busy);
    }
    let r = record.ok_or(NothingToUndo)?;
    if r.is_terminal {
        return Err(Terminal);
    }
    if g.now.duration_since(r.posted_at) > WINDOW {
        return Err(Expired);
    }
    if !g.watching {
        return Err(NotWatching);
    }
    if g.keys != r.key_downs {
        return Err(TypedSince);
    }
    if !g.focused.ok_or(CantVerify)? {
        return Err(FocusChanged);
    }
    Ok(())
}

fn confirm_receipt<F>(r: SwapRecord<F>, after: Option<Snapshot>) -> Option<SwapRecord<F>> {
    (!r.is_terminal
        && r.pasted_utf16_len > 0
        && r.before.plus(r.pasted_utf16_len)?.same_position(after?))
    .then_some(r)
}

#[derive(Debug, PartialEq, Eq)]
enum UndoCheck {
    Restored,
    Untouched,
    RemovedMore,
    Unmeasurable,
}
fn check_undo(before: Snapshot, after: Snapshot, now: Option<Snapshot>) -> UndoCheck {
    match now {
        Some(s) if s.same_position(before) => {
            if before
                .context_hash
                .zip(s.context_hash)
                .is_some_and(|(a, b)| a != b)
            {
                UndoCheck::RemovedMore
            } else {
                UndoCheck::Restored
            }
        }
        Some(s) if s.same_position(after) => UndoCheck::Untouched,
        Some(s) if s.length < before.length => UndoCheck::RemovedMore,
        _ => UndoCheck::Unmeasurable,
    }
}

pub(crate) struct Candidate {
    epoch: u64,
    copy: CopyFallback,
    record: Option<SwapRecord>,
}
fn focused() -> Option<(platform::Element, bool)> {
    #[cfg(target_os = "macos")]
    return platform::Element::swap_focused();
    #[cfg(not(target_os = "macos"))]
    platform::focused()
}
fn is_focused(field: &platform::Element) -> Option<bool> {
    #[cfg(target_os = "macos")]
    return field.swap_is_focused();
    #[cfg(not(target_os = "macos"))]
    platform::is_focused(field)
}
fn terminal() -> Option<bool> {
    crate::writing::capture_active_app_context()
        .map(|hint| crate::writing::classify(&hint) == crate::writing::AppCategory::Terminal)
}
fn watcher_epoch(app: &AppHandle) -> Option<u64> {
    app.state::<crate::AppState>()
        .trigger_engine
        .running_epoch()
}
fn secure() -> bool {
    keytrigger::backend::secure_input_enabled()
}

pub(crate) fn capture(
    app: &AppHandle,
    epoch: u64,
    generation: u64,
    inserted: &str,
    replacement: &str,
) -> Option<Candidate> {
    if crate::commands::audio::recording_generation_is_stale(generation)
        || secure()
        || !crate::recording::queue::desktop_dictation(generation)
        || inserted == replacement
    {
        return None;
    }
    let mut copy = CopyFallback {
        generation,
        text: replacement.into(),
        reason: SwapSkipped::CantVerify,
    };
    let record = (|| {
        let focus = voice_keys::frontmost()?;
        if terminal()? {
            copy.reason = SwapSkipped::Terminal;
            return None;
        }
        let Some(watcher_epoch) = watcher_epoch(app) else {
            copy.reason = SwapSkipped::NotWatching;
            return None;
        };
        let keys = keytrigger::text_key_downs();
        let (field, false) = focused()? else {
            return None;
        };
        let before = field.measure(None)?;
        if is_focused(&field) != Some(true)
            || voice_keys::frontmost() != Some(focus.clone())
            || keytrigger::text_key_downs() != keys
        {
            return None;
        }
        Some(SwapRecord {
            generation,
            posted_at: Instant::now(),
            key_downs: keys,
            watcher_epoch,
            focus,
            field,
            before,
            pasted_utf16_len: inserted.encode_utf16().count(),
            inserted_text: inserted.into(),
            replacement_text: replacement.into(),
            is_terminal: false,
        })
    })();
    Some(Candidate {
        epoch,
        copy,
        record,
    })
}

impl Candidate {
    pub(crate) fn posted(self) {
        let Self {
            epoch,
            copy,
            record,
        } = self;
        {
            let mut state = last();
            if state.epoch != epoch
                || crate::commands::audio::recording_generation_is_stale(copy.generation)
            {
                return;
            }
            state.copy = Some(copy);
        }
        let Some(record) = record else { return };
        tauri::async_runtime::spawn_blocking(move || {
            while record.posted_at.elapsed() < LIMIT {
                if last().epoch != epoch
                    || secure()
                    || keytrigger::text_key_downs() != record.key_downs
                    || is_focused(&record.field) != Some(true)
                {
                    return;
                }
                let after = record.field.measure(Some(&record.inserted_text));
                if let Some(expected) = record.before.plus(record.pasted_utf16_len) {
                    if after.is_some_and(|s| s.same_position(expected)) {
                        let mut state = last();
                        if state.epoch == epoch && record.posted_at.elapsed() <= LIMIT {
                            state.receipt = confirm_receipt(record, after);
                        }
                        return;
                    }
                }
                std::thread::sleep(POLL);
            }
        });
    }
}

impl SwapRecord {
    fn check(&self, app: &AppHandle, epoch: u64) -> SwapPlan {
        use SwapSkipped::*;
        if secure() {
            return Err(SecureInput);
        }
        if !super::menu_tracking::paste_ready(Some(app)) {
            return Err(CantVerify);
        }
        if terminal().ok_or(CantVerify)? {
            return Err(Terminal);
        }
        let focused = is_focused(&self.field)
            .and_then(|same| Some(same && voice_keys::frontmost()? == self.focus));
        decide(
            Some(self),
            Guards {
                busy: false,
                secure: secure(),
                watching: watcher_epoch(app) == Some(self.watcher_epoch),
                keys: keytrigger::text_key_downs(),
                focused,
                now: Instant::now(),
            },
        )?;
        if last().epoch != epoch
            || crate::commands::audio::recording_generation_is_stale(self.generation)
        {
            return Err(CantVerify);
        }
        Ok(())
    }

    fn perform(&self, app: &AppHandle, epoch: u64) -> SwapPlan {
        use SwapSkipped::*;
        let current = || self.check(app, epoch);
        let after = self.before.plus(self.pasted_utf16_len).ok_or(CantVerify)?;
        let verified = || {
            current()?;
            if !self
                .field
                .measure(Some(&self.inserted_text))
                .is_some_and(|s| s.same_position(after))
            {
                return Err(CantVerify);
            }
            current()
        };
        verified()?;
        #[cfg(target_os = "macos")]
        if self.field.can_replace().ok_or(CantVerify)? {
            return self.field.replace(
                self.before,
                &self.inserted_text,
                &self.replacement_text,
                &current,
            );
        }
        voice_keys::undo(&|| verified().map_err(|_| "Paste changed".to_owned()))
            .map_err(|_| UncertainWrite)?;
        let started = Instant::now();
        loop {
            current().map_err(|_| UncertainWrite)?;
            match check_undo(self.before, after, self.field.measure(None)) {
                UndoCheck::Restored => break,
                UndoCheck::RemovedMore => {
                    #[cfg(target_os = "macos")]
                    let _ = voice_keys::redo(&|| current().map_err(|_| "Focus changed".into()));
                    return Err(UncertainWrite);
                }
                _ if started.elapsed() >= LIMIT => return Err(UncertainWrite),
                _ => std::thread::sleep(POLL),
            }
        }
        let restored = || {
            if current().is_ok()
                && check_undo(self.before, after, self.field.measure(None)) == UndoCheck::Restored
                && current().is_ok()
            {
                Ok(())
            } else {
                Err("Field changed".into())
            }
        };
        if !crate::commands::text::RetryPaste::swap(&self.replacement_text, app, &restored) {
            return Err(UncertainWrite);
        }
        let expected = self
            .before
            .plus(self.replacement_text.encode_utf16().count())
            .ok_or(UncertainWrite)?;
        let start = Instant::now();
        while start.elapsed() < LIMIT {
            current().map_err(|_| UncertainWrite)?;
            if self
                .field
                .measure(Some(&self.replacement_text))
                .is_some_and(|s| s.same_position(expected))
            {
                return Ok(());
            }
            std::thread::sleep(POLL);
        }
        Err(UncertainWrite)
    }
}

pub(crate) async fn run(app: AppHandle) {
    use SwapSkipped::*;
    let (epoch, generation) = {
        let state = last();
        (state.epoch, state.copy.as_ref().map(|c| c.generation))
    };
    let worker = app.clone();
    let result = async {
        if secure() {
            return Err(SecureInput);
        }
        let guard = crate::commands::text::InsertionGuard::for_swap()
            .await
            .map_err(|_| Busy)?;
        let lease = worker
            .state::<crate::AppState>()
            .update_handoff
            .admit_clipboard()
            .map_err(|_| Busy)?;
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let _lease = lease;
            let record = {
                let mut state = last();
                if state.epoch != epoch {
                    return Err(NothingToUndo);
                }
                state
                    .receipt
                    .take()
                    .ok_or_else(|| state.copy.as_ref().map_or(NothingToUndo, |c| c.reason))?
            };
            let result = record.perform(&worker, epoch);
            if result.is_ok() || result == Err(UncertainWrite) {
                voice_keys::forget_insertion()
            }
            let mut state = last();
            if state.epoch == epoch {
                if let Err(reason) = result {
                    if let Some(copy) = &mut state.copy {
                        copy.reason = reason
                    }
                } else {
                    state.copy = None
                }
            }
            result
        })
        .await
        .unwrap_or(Err(UncertainWrite))
    }
    .await;
    let scope = generation
        .filter(|_| {
            let state = last();
            state.epoch == epoch
                && state.copy.is_some()
                && result.is_err()
                && result != Err(SecureInput)
        })
        .map_or(Scope::Session, Scope::take);
    crate::menu::runtime::refresh(&app);
    outcome::present(
        &app,
        scope,
        match result {
            Ok(()) => Outcome::Changed(Changed::SwappedToUnpolished),
            Err(reason) => Outcome::ActionFailed(ActionFailed::SwapBack(reason)),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record(text: &str) -> SwapRecord<()> {
        SwapRecord {
            generation: 7,
            posted_at: Instant::now(),
            key_downs: 3,
            watcher_epoch: 1,
            focus: Focus::new(1, "field-window"),
            field: (),
            before: Snapshot {
                caret: 2,
                length: 6,
                context_hash: Some(0x1111),
            },
            pasted_utf16_len: text.encode_utf16().count(),
            inserted_text: text.into(),
            replacement_text: "private original".into(),
            is_terminal: false,
        }
    }
    fn valid() -> Guards {
        Guards {
            busy: false,
            secure: false,
            watching: true,
            keys: 3,
            focused: Some(true),
            now: Instant::now(),
        }
    }
    #[test]
    fn only_a_current_unmodified_receipt_authorizes_a_swap() {
        use SwapSkipped::*;
        let r = record("edited");
        let g = valid();
        assert_eq!(decide(Some(&r), g), Ok(()));
        assert_eq!(decide::<()>(None, g), Err(NothingToUndo));
        for (guards, reason) in [
            (Guards { busy: true, ..g }, Busy),
            (Guards { secure: true, ..g }, SecureInput),
            (
                Guards {
                    watching: false,
                    ..g
                },
                NotWatching,
            ),
            (Guards { keys: 4, ..g }, TypedSince),
            (Guards { focused: None, ..g }, CantVerify),
            (
                Guards {
                    focused: Some(false),
                    ..g
                },
                FocusChanged,
            ),
            (
                Guards {
                    now: r.posted_at + WINDOW + POLL,
                    ..g
                },
                Expired,
            ),
        ] {
            assert_eq!(decide(Some(&r), guards), Err(reason))
        }
    }
    #[test]
    fn terminal_never_arms_or_dispatches() {
        let mut r = record("command");
        r.is_terminal = true;
        let mut keys = 0;
        assert_eq!(
            decide(Some(&r), valid()).map(|_| keys += 1),
            Err(SwapSkipped::Terminal)
        );
        assert_eq!(keys, 0);
        let after = r.before.plus(r.pasted_utf16_len);
        assert!(confirm_receipt(r, after).is_none());
    }
    #[test]
    fn exact_caret_and_document_delta_in_utf16_are_required() {
        for (text, units) in [
            ("abc", 3),
            ("😃", 2),
            ("日本", 2),
            ("a\nb", 3),
            ("a\r\nb", 4),
        ] {
            let after = Snapshot {
                caret: 2 + units,
                length: 6 + units,
                context_hash: None,
            };
            assert!(confirm_receipt(record(text), Some(after)).is_some());
            for wrong in [
                None,
                Some(Snapshot {
                    caret: after.caret - 1,
                    ..after
                }),
                Some(Snapshot {
                    length: after.length + 1,
                    ..after
                }),
            ] {
                assert!(confirm_receipt(record(text), wrong).is_none());
            }
        }
        assert!(confirm_receipt(record(""), Some(record("").before)).is_none());
    }
    #[test]
    fn undo_requires_both_original_measurements() {
        let before = Snapshot {
            caret: 2,
            length: 6,
            context_hash: Some(0xabcd),
        };
        let after = before.plus(4).unwrap();
        for (actual, expected) in [
            (Some(before), UndoCheck::Restored),
            (
                Some(Snapshot {
                    caret: 2,
                    length: 6,
                    context_hash: Some(0xdead),
                }),
                UndoCheck::RemovedMore,
            ),
            (Some(after), UndoCheck::Untouched),
            (
                Some(Snapshot {
                    caret: 1,
                    length: 5,
                    context_hash: Some(0xabcd),
                }),
                UndoCheck::RemovedMore,
            ),
            (
                Some(Snapshot {
                    caret: 3,
                    length: 6,
                    context_hash: Some(0xabcd),
                }),
                UndoCheck::Unmeasurable,
            ),
            (None, UndoCheck::Unmeasurable),
        ] {
            assert_eq!(check_undo(before, after, actual), expected)
        }
    }
    #[test]
    fn debug_omits_both_payloads_and_window() {
        let r = record("private polish");
        let debug = format!("{r:?}");
        for private in [&r.inserted_text, &r.replacement_text, &r.focus.window_id] {
            assert!(!debug.contains(private))
        }
    }
}

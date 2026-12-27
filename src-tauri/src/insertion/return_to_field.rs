//! An older take in a burst goes back to the field it started in (MOI-1284).
//! The newest take keeps today's destination, but not while a return owns focus.
//!
//! Order: the field is still focused, so it pastes as today; else the text is
//! written straight into the field, confirmed by the field's own length or
//! selection (macOS) or value (Windows); else, in a gap (mic free, no typing
//! for a second), focus goes back to the field, is read back, the take pastes
//! and focus is given back to the user. Anything else holds the text for Paste
//! here.
//! A password field is never written to and never returned to. Focus never
//! goes to a window off the Space or virtual desktop in front: such a field
//! is written or held.
//!
//! Only element references, window and process IDs are kept, in memory: never
//! text, titles or app names, and nothing about them is logged. A Windows write
//! reads the field's text to rewrite it, and drops it with the write.
use crate::recording::queue::{HeldReason, Verdict};
use std::sync::atomic::Ordering;
use std::time::Duration;

#[cfg(test)]
use crate::insertion::voice_keys::Focus;
#[cfg(test)]
use std::time::Instant;

mod borrowed;
mod landing;
#[cfg(any(target_os = "windows", test))]
mod splice;

use borrowed::{capture_allowed, observe_borrowed, UNCONFIRMED};
pub(crate) use borrowed::{cursor_for_paste, cursor_for_window, Cursor};
pub(crate) use landing::{after_write, land, land_field, GiveBack, Take};
use landing::{OPENED, RETURNS};

#[cfg(test)]
use borrowed::{left_borrowed_field, validated_observation, Borrowed, CURSOR};
#[cfg(test)]
use landing::{after_paste, gives_back, Gate, Quiet};

#[cfg(target_os = "macos")]
pub(super) mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos as platform;
#[cfg(target_os = "windows")]
pub(crate) mod windows;
#[cfg(target_os = "windows")]
pub(super) use windows as platform;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[path = "return_to_field_fallback.rs"]
pub(super) mod platform;

/// Focused-element relation to a borrowed field, scoped to window ownership so
/// an element read during a transient switch to another window cannot spoof a
/// same-window field change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ElementFocus {
    SameField,
    OtherFieldInSameWindow,
    DifferentWindow,
}

/// How focus went back to a field, for the one support log line per older take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Via {
    /// macOS Accessibility focus.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Ax,
    /// Windows UIA SetFocus.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    SetFocus,
    /// Windows Alt press around SetForegroundWindow.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    Alt,
}

fn via_code(via: Via) -> &'static str {
    match via {
        Via::Ax => "returned via ax",
        Via::SetFocus => "returned via setfocus",
        Via::Alt => "returned via alt",
    }
}

/// The route an older take's text took: generation and route code only.
pub(crate) fn route_code(landing: &Landing) -> &'static str {
    match landing {
        Landing::Written { .. } => "written",
        Landing::Returned(give_back) => via_code(give_back.1),
        Landing::AsBefore(None) => "in place",
        Landing::AsBefore(Some(HeldReason::NotInFront)) => "held not_in_front",
        Landing::AsBefore(Some(HeldReason::WindowClosed)) => "held window_closed",
        Landing::Discarded => "discarded",
    }
}

/// No typing for this long counts as a gap.
const QUIET: Duration = Duration::from_secs(1);
/// A take waits at most this long, over every retry, for a gap; then its
/// text is held. Every later take waits behind it, so it stays short.
const GAP_DEADLINE: Duration = Duration::from_secs(10);
const GAP_RECHECK: Duration = Duration::from_millis(100);
/// A new take's capture waits at most this long for a return to finish.
const CAPTURE_WAIT: Duration = Duration::from_secs(5);
/// A posted paste is still queued for the field's app when the paste call
/// returns, and queued keys follow focus: within one app (two windows of one
/// process) a give-back before the app reads them lands the paste where the
/// user was. After a posted paste, focus stays on the field this long: the
/// time the clipboard restore already allows the app to read it. A timer,
/// not a proof that the paste landed.
const PASTE_LANDS: Duration = Duration::from_millis(500);

/// The focused field a take started in.
pub(crate) struct Field {
    element: platform::Element,
    /// A password field: never written to and never returned to.
    secure: bool,
}

/// The captured field, as it is now.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldNow {
    /// Its state cannot be read: the window check alone decides, as before.
    Unknown,
    Focused,
    /// It exists but another field has focus.
    Elsewhere,
    /// Another field has focus and its window is not on the Space or virtual
    /// desktop in front (macOS also: a full-screen app elsewhere, minimised),
    /// or that cannot be told. Focus never goes there: nothing is switched.
    OffSpace,
    /// It no longer exists.
    Gone,
    /// A password field, at capture or now, or one whose protection cannot be read now.
    Secure,
}

impl Field {
    /// Whether this element has focus now, password field or not.
    pub(crate) fn has_focus(&self) -> bool {
        platform::is_focused(&self.element) == Some(true)
    }

    fn now(&self) -> FieldNow {
        field_now(self.secure, || platform::state(&self.element))
    }
}

/// A password field is not even read again: it is held whatever it shows.
fn field_now(secure: bool, read: impl FnOnce() -> FieldNow) -> FieldNow {
    if secure {
        FieldNow::Secure
    } else {
        read()
    }
}

/// What an older take does with its field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Paste,
    /// Write straight into the field, else return to it in a gap.
    Return,
    /// Write straight into the field, else hold: focus never moves.
    WriteOrHold,
    Hold(HeldReason),
}

/// `window` is the queue's window check; the field refines it.
pub(crate) fn route(window: Verdict, field: FieldNow) -> Route {
    match (window, field) {
        (Verdict::Hold(HeldReason::WindowClosed), _) => Route::Hold(HeldReason::WindowClosed),
        (_, FieldNow::Secure | FieldNow::Gone) => Route::Hold(HeldReason::NotInFront),
        (Verdict::Paste, FieldNow::Unknown | FieldNow::Focused) => Route::Paste,
        (Verdict::Hold(reason), FieldNow::Unknown | FieldNow::Focused) => Route::Hold(reason),
        (_, FieldNow::Elsewhere) => Route::Return,
        (_, FieldNow::OffSpace) => Route::WriteOrHold,
    }
}

/// The paste key never writes or returns: anything but a plain paste holds.
pub(crate) fn at_key_verdict(route: Route) -> Verdict {
    match route {
        Route::Paste => Verdict::Paste,
        Route::Return | Route::WriteOrHold => Verdict::Hold(HeldReason::NotInFront),
        Route::Hold(reason) => Verdict::Hold(reason),
    }
}

/// Whether a window with these bounds (x, y, width, height, in points) is in
/// the on-screen list of the Space in front, matched by owner and bounds.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn window_on_screen(
    listed: impl IntoIterator<Item = (i32, [f64; 4])>,
    pid: i32,
    bounds: [f64; 4],
) -> bool {
    listed.into_iter().any(|(owner, listed)| {
        owner == pid
            && listed
                .iter()
                .zip(bounds)
                .all(|(listed, bound)| (listed - bound).abs() <= 1.0)
    })
}

/// What writing straight into the field did.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Write {
    /// Not possible here; nothing was written.
    NotTried,
    /// The field showed exactly the text.
    Written,
    /// The write was sent but the field did not show it: it may be there.
    Unconfirmed,
    /// The take was cancelled at the last check; nothing was written.
    Discarded,
}

/// The field's length and selection, in UTF-16 units, around a write.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) length: Option<isize>,
    /// Selection start and length.
    pub(crate) selection: Option<(isize, isize)>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Snapshot {
    pub(crate) fn readable(&self) -> bool {
        self.length.is_some() || self.selection.is_some()
    }
}

/// Whether `after` shows `inserted` UTF-16 units written over `before`'s selection.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn confirmed(before: Snapshot, after: Snapshot, inserted: isize) -> bool {
    if inserted <= 0 {
        return false;
    }
    let replaced = before.selection.map_or(0, |(_, length)| length);
    let by_length = matches!(
        (before.length, after.length),
        (Some(before), Some(after)) if after == before - replaced + inserted
    );
    let by_selection = matches!(
        (before.selection, after.selection),
        (Some((start, _)), Some(now)) if now == (start + inserted, 0)
    );
    by_length || by_selection
}

/// How an older take's text lands.
pub(crate) enum Landing {
    /// Hold or paste exactly as the queue's window check decided.
    AsBefore(Option<HeldReason>),
    /// Written straight into its field.
    Written { ms: u64 },
    /// Its field is focused again: paste, then call [`GiveBack::finish`].
    Returned(GiveBack),
    /// Cancelled while it waited.
    Discarded,
}

/// The focused field and the front window now, for a take that is starting.
/// Read while no return is in progress, so a new take never captures an
/// older take's field or window. If a return outlasts the wait, nothing is
/// captured: should the take land as an older take, it is held (the newest
/// take never reads its destination).
pub(crate) fn capture<W>(window: impl FnOnce() -> Option<W>) -> (Option<Field>, Option<W>) {
    capture_within(CAPTURE_WAIT, window)
}

fn capture_within<W>(
    at_most: Duration,
    window: impl FnOnce() -> Option<W>,
) -> (Option<Field>, Option<W>) {
    // A return cannot begin until both are read.
    after_returns_within(at_most, || {
        if !capture_allowed(observe_borrowed) {
            return (None, None);
        }
        let field = platform::focused().map(|(element, secure)| Field { element, secure });
        (field, window())
    })
    .unwrap_or((None, None))
}

/// `read` now, unless focus is away at an older take's field: a return
/// cannot begin while it reads. None while a return is in progress.
pub(crate) fn unless_returning<T>(read: impl FnOnce() -> T) -> Option<T> {
    let returns = RETURNS.lock().unwrap_or_else(|e| e.into_inner());
    (*returns == 0 && !UNCONFIRMED.load(Ordering::Acquire)).then(read)
}

/// `read` once focus has been given back from any return in progress; None
/// if a return outlasts the wait.
pub(crate) fn after_returns<T>(read: impl FnOnce() -> T) -> Option<T> {
    after_returns_within(CAPTURE_WAIT, || {
        (!UNCONFIRMED.load(Ordering::Acquire)).then(read)
    })?
}

fn after_returns_within<T>(at_most: Duration, read: impl FnOnce() -> T) -> Option<T> {
    read_after_return_wait(at_most, read, || {})
}

fn read_after_return_wait<T>(
    at_most: Duration,
    read: impl FnOnce() -> T,
    mut waiting: impl FnMut(),
) -> Option<T> {
    let returns = RETURNS.lock().unwrap_or_else(|e| e.into_inner());
    let (returns, _) = OPENED
        .wait_timeout_while(returns, at_most, |returns| {
            if *returns == 0 {
                return false;
            }
            waiting();
            true
        })
        .unwrap_or_else(|e| e.into_inner());
    (*returns == 0).then(read)
}

/// A return in progress until the value is dropped.
#[cfg(test)]
pub(crate) fn return_in_progress() -> impl Send {
    Gate::close(CURSOR.try_lock().unwrap())
}

/// The field check at the paste key itself, for an older take: the window
/// check refined by the field. No return happens here; a field that lost
/// focus since is held.
pub(crate) fn at_key(field: Option<&Field>, window: Verdict) -> Verdict {
    let Some(field) = field else {
        return window;
    };
    at_key_verdict(route(window, field.now()))
}

#[cfg(test)]
mod tests;

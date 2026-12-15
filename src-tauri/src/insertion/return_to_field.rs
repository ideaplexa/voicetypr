//! An older take in a burst goes back to the field it started in (MOI-1284).
//! The newest take keeps today's destination, but not while a return owns focus.
//!
//! Order: the field is still focused, so it pastes as today; else (macOS) the
//! text is written straight into the field, confirmed by the field's own
//! length or selection; else, in a gap (mic free, no typing for a second),
//! focus goes back to the field, is read back, the take pastes and focus is
//! given back to the user. Anything else holds the text for Paste here.
//! A password field is never written to and never returned to. Focus never
//! goes to a window off the Space or virtual desktop in front: such a field
//! is written (macOS) or held.
//!
//! Only element references and window IDs are kept, in memory: never text,
//! titles or app names, and nothing about them is logged.
use crate::insertion::voice_keys::{frontmost, Focus};
use crate::recording::queue::{HeldReason, Verdict};
use crate::{AppState, RecordingState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

#[cfg(target_os = "macos")]
pub(super) mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos as platform;
#[cfg(target_os = "windows")]
pub(super) mod windows;
#[cfg(target_os = "windows")]
pub(super) use windows as platform;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) mod platform {
    pub(in crate::insertion) struct Element;
    impl Element {
        pub(in crate::insertion) fn measure(
            &self,
            _: Option<&str>,
        ) -> Option<crate::insertion::swap_back::Snapshot> {
            None
        }
    }
    pub(in crate::insertion) fn focused() -> Option<(Element, bool)> {
        None
    }
    pub(super) fn state(_: &Element) -> super::FieldNow {
        super::FieldNow::Unknown
    }
    pub(super) fn write(_: &Element, _: &str, _: &dyn Fn() -> bool, _: &dyn Fn()) -> super::Write {
        super::Write::NotTried
    }
    pub(super) fn focus(_: &Element) -> Option<super::Via> {
        None
    }
    pub(in crate::insertion) fn is_focused(_: &Element) -> Option<bool> {
        None
    }
    pub(super) fn observe_element(_: &Element) -> Option<super::ElementFocus> {
        None
    }
}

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
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Write {
    /// Not possible here; nothing was written.
    NotTried,
    /// The field's length or selection moved by exactly the text.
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

pub(crate) struct Borrowed {
    field: Option<Arc<Field>>,
    window: Option<Focus>,
}

static UNCONFIRMED: AtomicBool = AtomicBool::new(false);

fn capture_allowed(
    observe: impl FnOnce(Option<&Field>) -> (Option<ElementFocus>, Option<Focus>),
) -> bool {
    if !UNCONFIRMED.load(Ordering::Acquire) {
        return true;
    }
    let Ok(mut cursor) = CURSOR.try_lock() else {
        return false;
    };
    let Some(borrowed) = cursor.as_ref() else {
        return true;
    };
    let observation = observe(borrowed.field.as_deref());
    confirm_departure(&mut cursor, observation)
}

fn observe_borrowed(field: Option<&Field>) -> (Option<ElementFocus>, Option<Focus>) {
    let before = frontmost();
    let focused = field.and_then(|field| platform::observe_element(&field.element));
    let after = frontmost();
    // Bind any element observation to a stable front window across the read.
    let front = before.filter(|window| after.as_ref() == Some(window));
    (focused, front)
}

fn confirm_departure(
    cursor: &mut Cursor,
    (focused, front): (Option<ElementFocus>, Option<Focus>),
) -> bool {
    if let Some(borrowed) = cursor.as_mut() {
        if !left_borrowed_field(focused, &mut borrowed.window, front) {
            return false;
        }
        **cursor = None;
        UNCONFIRMED.store(false, Ordering::Release);
    }
    true
}

fn left_borrowed_field(
    focused: Option<ElementFocus>,
    window: &mut Option<Focus>,
    front: Option<Focus>,
) -> bool {
    // Any departure proof — including an element read — must be bound to a
    // validated front window; fail closed when the front window is unknown.
    let Some(now) = front else {
        return false;
    };
    match focused {
        Some(ElementFocus::SameField) => false,
        Some(ElementFocus::OtherFieldInSameWindow) => true,
        // A different-window element (for example, observed during a transient
        // C -> B -> C switch) or an unreadable element only proves departure
        // when the validated front window itself differs from the borrowed one.
        Some(ElementFocus::DifferentWindow) | None => {
            window.get_or_insert_with(|| now.clone()) != &now
        }
    }
}

pub(crate) type Cursor = tokio::sync::MutexGuard<'static, Option<Borrowed>>;
static CURSOR: tokio::sync::Mutex<Option<Borrowed>> = tokio::sync::Mutex::const_new(None);

/// Keep a return from moving focus until the paste finishes. Explicit commands
/// are for right here, not wherever focus happens to be after a wait.
pub(crate) async fn cursor_for_paste(wait: bool) -> Option<Cursor> {
    cursor_for_window(wait, None).await
}

// Both manual and waiting pastes must bind the borrowed-field observation to a
// single stable front window across the read, failing closed on any transient
// switch (e.g. C -> B -> C) or unreadable window.
fn validated_observation(
    wait: bool,
    requested: Option<Focus>,
    mut front: impl FnMut() -> Option<Focus>,
    observe: impl FnOnce() -> (Option<ElementFocus>, Option<Focus>),
) -> Option<(Option<ElementFocus>, Option<Focus>)> {
    let before = front()?;
    let anchor = if wait {
        requested.unwrap_or_else(|| before.clone())
    } else {
        requested?
    };
    if before != anchor {
        return None;
    }
    let now = observe();
    (now.1.as_ref() == Some(&anchor) && front().as_ref() == Some(&anchor)).then_some(now)
}

pub(crate) async fn cursor_for_window(wait: bool, window: Option<Focus>) -> Option<Cursor> {
    tokio::time::timeout(CAPTURE_WAIT, async {
        let mut cursor = if wait {
            CURSOR.lock().await
        } else {
            CURSOR.try_lock().ok()?
        };
        if !crate::commands::text::insertion_idle(wait).await {
            return None;
        }
        if let Some(borrowed) = cursor.as_ref() {
            let field = borrowed.field.clone();
            let requested = window.or_else(|| (!wait).then(frontmost).flatten());
            let observation = blocking(move || {
                validated_observation(wait, requested, frontmost, || {
                    observe_borrowed(field.as_deref())
                })
            })
            .await??;
            if !confirm_departure(&mut cursor, observation) {
                return None;
            }
        }
        Some(cursor)
    })
    .await
    .ok()?
}

/// Decide, and if needed return to, an older take's field. `held` is the
/// queue's window check; the newest take and a take without a captured field
/// land exactly as it says.
pub(crate) async fn land(
    app: &AppHandle,
    generation: u64,
    held: Option<HeldReason>,
    text: &str,
) -> Landing {
    if crate::recording::queue::newest(generation) {
        return Landing::AsBefore(held);
    }
    let landing = match crate::recording::queue::field(generation) {
        Some(field) => {
            let take = Arc::new(QueuedTake {
                app: app.clone(),
                generation,
            });
            land_field(take, field, held, text).await
        }
        None => Landing::AsBefore(held),
    };
    log::info!("take {generation} route {}", route_code(&landing));
    landing
}

/// What a return asks of the take it is for. The queue answers from the take
/// and the app ([`QueuedTake`]); the `return-probe` CLI answers for a probe
/// with no take: never cancelled, the mic free.
pub(crate) trait Take: Send + Sync + 'static {
    /// Cancelled, or made stale by a newer recording.
    fn aborted(&self) -> bool;
    /// A recording is starting, on or stopping.
    fn mic_busy(&self) -> bool;
    /// Whether typing can be seen; if not, focus never moves.
    fn keys_watched(&self) -> bool;
    /// The last check before a straight write; after it the take cannot be cancelled.
    fn commit_write(&self) -> bool;
    /// The write was refused outright: the take can be cancelled again.
    fn uncommit_write(&self);
}

/// An older take in the queue, answered from its record and the app.
struct QueuedTake {
    app: AppHandle,
    generation: u64,
}

impl Take for QueuedTake {
    fn aborted(&self) -> bool {
        let state = self.app.state::<AppState>();
        crate::commands::audio::delivery_aborted(
            state.is_take_cancelled(self.generation),
            self.generation,
        )
    }

    fn mic_busy(&self) -> bool {
        matches!(
            self.app.state::<AppState>().get_current_state(),
            RecordingState::Starting | RecordingState::Recording | RecordingState::Stopping
        )
    }

    fn keys_watched(&self) -> bool {
        self.app.state::<AppState>().trigger_engine.is_running()
    }

    fn commit_write(&self) -> bool {
        let state = self.app.state::<AppState>();
        crate::commands::audio::persist_if_current(&state, self.generation, || {
            crate::recording::queue::commit_written(self.generation)
        }) == Some(true)
    }

    fn uncommit_write(&self) {
        crate::recording::queue::uncommit_written(self.generation);
    }
}

/// Land an older take's text in its captured field: `held` is the window
/// check. The queue's [`land`] and the `return-probe` CLI both come here.
pub(crate) async fn land_field(
    take: Arc<dyn Take>,
    field: Arc<Field>,
    held: Option<HeldReason>,
    text: &str,
) -> Landing {
    let window = held.map_or(Verdict::Paste, Verdict::Hold);
    let now = blocking({
        let field = field.clone();
        move || field.now()
    })
    .await
    .unwrap_or(FieldNow::Unknown);
    match route(window, now) {
        Route::Paste => Landing::AsBefore(None),
        Route::Hold(reason) => Landing::AsBefore(Some(reason)),
        Route::Return => return_to(take, field, text, true).await,
        Route::WriteOrHold => return_to(take, field, text, false).await,
    }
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

/// `may_move`: focus may go back to the field if the straight write fails.
async fn return_to(take: Arc<dyn Take>, field: Arc<Field>, text: &str, may_move: bool) -> Landing {
    let held = Landing::AsBefore(Some(HeldReason::NotInFront));
    if keytrigger::backend::secure_input_enabled() {
        return held;
    }
    let started = Instant::now();
    match write(&take, &field, text).await {
        Write::Written => {
            let ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            return Landing::Written { ms };
        }
        Write::Discarded => return Landing::Discarded,
        Write::Unconfirmed => return held,
        Write::NotTried if may_move => {}
        Write::NotTried => return held,
    }
    let deadline = Instant::now() + GAP_DEADLINE;
    loop {
        let keys = match wait_for_gap(&*take, deadline).await {
            Gap::Open(keys) => keys,
            Gap::Discarded => return Landing::Discarded,
            Gap::None => return held,
        };
        let Some(cursor) = cursor_for_paste(true).await else {
            return held;
        };
        let attempt = blocking({
            let take = take.clone();
            let field = field.clone();
            move || attempt_return(&*take, field, keys, cursor)
        })
        .await;
        match attempt {
            Some(Attempt::Returned(give_back)) => return Landing::Returned(give_back),
            Some(Attempt::AlreadyThere) => return Landing::AsBefore(None),
            Some(Attempt::Retry) => continue,
            Some(Attempt::Discarded) => return Landing::Discarded,
            Some(Attempt::Failed) | None => return held,
        }
    }
}

enum Attempt {
    Returned(GiveBack),
    /// The user went back to the field themselves.
    AlreadyThere,
    /// The gap closed before focus moved.
    Retry,
    Discarded,
    Failed,
}

/// One return, start to finish, with every check made again right before
/// focus moves. Runs to completion even if the take's task is aborted: the
/// give-back then runs on its own.
fn attempt_return(take: &dyn Take, field: Arc<Field>, keys: u64, cursor: Cursor) -> Attempt {
    let mut gate = Gate::close(cursor);
    match field.now() {
        FieldNow::Elsewhere => {}
        FieldNow::Focused => return Attempt::AlreadyThere,
        FieldNow::Unknown | FieldNow::Gone | FieldNow::Secure | FieldNow::OffSpace => {
            return Attempt::Failed
        }
    }
    let before = platform::focused().map(|(element, _)| element);
    // Judged after the reads above, right before focus moves.
    if take.aborted() {
        return Attempt::Discarded;
    }
    if take.mic_busy() || !take.keys_watched() || keytrigger::text_key_downs() != keys {
        return Attempt::Retry;
    }
    *gate.cursor = Some(Borrowed {
        field: None,
        window: None,
    });
    let mut back = Back {
        gate,
        field,
        before,
        keys,
    };
    if let Some(via) = platform::focus(&back.field.element) {
        if let Some(borrowed) = back.gate.cursor.as_mut() {
            borrowed.window = frontmost();
        }
        Attempt::Returned(GiveBack(Some(back), via))
    } else {
        // Undo any raise at once, before the user could act on it.
        back.run(false, false);
        Attempt::Failed
    }
}

/// Focus back to where the user was, after a return, unless they moved or
/// typed. If it is never finished (the take's task was aborted), it runs on
/// its own when dropped.
pub(crate) struct GiveBack(Option<Back>, Via);

struct Back {
    gate: Gate,
    field: Arc<Field>,
    before: Option<platform::Element>,
    keys: u64,
}

impl Back {
    fn run(self, moved: bool, posted: bool) {
        let now = moved.then(|| self.field.now());
        self.finish_at(now, posted);
    }

    fn finish_at(mut self, now: Option<FieldNow>, posted: bool) {
        let moved = now.is_some();
        if !moved && !self.field.has_focus() {
            if self.before.as_ref().and_then(platform::is_focused) == Some(true) {
                *self.gate.cursor = None;
            } else if let Some(borrowed) = self.gate.cursor.as_mut() {
                borrowed.window = frontmost();
            }
            return;
        }
        let on_field = now == Some(FieldNow::Focused);
        let keys = keytrigger::text_key_downs();
        let changed_window = matches!(now, Some(FieldNow::Elsewhere | FieldNow::OffSpace))
            && self
                .gate
                .cursor
                .as_ref()
                .and_then(|borrowed| borrowed.window.as_ref())
                .zip(frontmost().as_ref())
                .is_some_and(|(raised, now)| raised != now);
        if changed_window
            || (posted && on_field && self.keys != keys)
            || (gives_back(self.keys, keys, moved, on_field)
                && self.before.as_ref().and_then(platform::focus).is_some())
        {
            *self.gate.cursor = None;
        } else if let Some(borrowed) = self.gate.cursor.as_mut() {
            // A partial raise may focus a sibling, not our intended field.
            // Trust a field change only from a confirmed starting point.
            if on_field && self.field.has_focus() {
                borrowed.field = Some(self.field);
            }
            borrowed.window = frontmost();
        }
        drop(self.gate);
    }
}

impl GiveBack {
    /// After the paste; `posted`: its keys were sent and may still be queued.
    pub(crate) async fn finish(mut self, posted: bool) {
        if let Some(back) = self.0.take() {
            blocking(move || after_paste(posted, std::thread::sleep, || back.run(true, posted)))
                .await;
        }
    }
}

/// Focus goes back at once unless a posted paste may still be queued.
fn after_paste(posted: bool, wait: impl FnOnce(Duration), give_back: impl FnOnce()) {
    if posted {
        wait(PASTE_LANDS);
    }
    give_back();
}

impl Drop for GiveBack {
    fn drop(&mut self) {
        if let Some(back) = self.0.take() {
            let deadline = tokio::time::Instant::now() + CAPTURE_WAIT;
            tauri::async_runtime::spawn(async move {
                let _ = tokio::time::timeout_at(deadline, async move {
                    crate::commands::text::insertion_idle(true).await;
                    tokio::time::sleep(PASTE_LANDS).await;
                    let field = back.field.clone();
                    let permit = Arc::new(Mutex::new(Some(back)));
                    let pending = Arc::downgrade(&permit);
                    blocking(move || {
                        let now = field.now();
                        let Some(permit) = pending.upgrade() else {
                            return;
                        };
                        let back = permit.lock().unwrap_or_else(|e| e.into_inner()).take();
                        if let Some(back) = back.filter(|_| tokio::time::Instant::now() < deadline)
                        {
                            back.finish_at(Some(now), false);
                        }
                    })
                    .await;
                })
                .await;
            });
        }
    }
}

/// Focus goes back only if no key was typed since the return, and a return
/// that landed is still on its field (a click elsewhere is the user's choice).
pub(crate) fn gives_back(keys_then: u64, keys_now: u64, moved: bool, on_field: bool) -> bool {
    keys_then == keys_now && (!moved || on_field)
}

async fn write(take: &Arc<dyn Take>, field: &Arc<Field>, text: &str) -> Write {
    if field.secure {
        return Write::NotTried;
    }
    let text = crate::commands::text::ensure_trailing_sentence_space(text);
    let take = take.clone();
    let field = field.clone();
    blocking(move || {
        let commit = || take.commit_write();
        let uncommit = || take.uncommit_write();
        platform::write(&field.element, &text, &commit, &uncommit)
    })
    .await
    .unwrap_or(Write::NotTried)
}

/// A take written straight into its field had no paste for Enter or an agent
/// note to follow: both are used up, so neither can fire later.
pub(crate) fn after_write(generation: u64) {
    crate::insertion::swap_back::invalidate();
    let _ = crate::insertion::send::for_take(generation);
    let _ = crate::insertion::agent_note::for_take(generation);
    // "Delete that" undoes in the front app, where this text did not go.
    crate::insertion::voice_keys::forget_insertion();
}

#[derive(Debug, PartialEq, Eq)]
enum Gap {
    /// With the key count the quiet second ended on.
    Open(u64),
    /// Keys are not watched, or no gap came in time.
    None,
    Discarded,
}

/// Counts quiet time: the mic off and the key count unchanged.
pub(crate) struct Quiet {
    since: Instant,
    keys: u64,
}

impl Quiet {
    pub(crate) fn new(now: Instant, keys: u64) -> Self {
        Self { since: now, keys }
    }

    /// Whether a full second of quiet has passed by `now`.
    pub(crate) fn observe(&mut self, now: Instant, keys: u64, mic_busy: bool) -> bool {
        if mic_busy || keys != self.keys {
            self.since = now;
            self.keys = keys;
            return false;
        }
        now.saturating_duration_since(self.since) >= QUIET
    }
}

/// `deadline` covers every retry of one take's return.
async fn wait_for_gap(take: &dyn Take, deadline: Instant) -> Gap {
    let mut quiet = Quiet::new(Instant::now(), keytrigger::text_key_downs());
    loop {
        if take.aborted() {
            return Gap::Discarded;
        }
        // Typing cannot be ruled out while keys are not watched.
        if !take.keys_watched() {
            return Gap::None;
        }
        let now = Instant::now();
        let keys = keytrigger::text_key_downs();
        if quiet.observe(now, keys, take.mic_busy()) {
            return Gap::Open(keys);
        }
        if now >= deadline {
            return Gap::None;
        }
        tokio::time::sleep(GAP_RECHECK).await;
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tauri::async_runtime::spawn_blocking(work).await.ok()
}

/// Closed while focus is away from the user. A new take's capture waits for
/// it, and a return waits for a capture already reading.
struct Gate {
    cursor: Cursor,
}

static RETURNS: Mutex<usize> = Mutex::new(0);
static OPENED: Condvar = Condvar::new();

impl Gate {
    fn close(cursor: Cursor) -> Self {
        *RETURNS.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Self { cursor }
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        let mut returns = RETURNS.lock().unwrap_or_else(|e| e.into_inner());
        UNCONFIRMED.store(self.cursor.is_some(), Ordering::Release);
        *returns = returns.saturating_sub(1);
        OPENED.notify_all();
    }
}

#[cfg(test)]
mod tests;

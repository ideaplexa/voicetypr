//! Landing an older take: the straight write, the wait for a gap, the return
//! and the give-back.
use super::borrowed::{cursor_for_paste, Borrowed, Cursor, UNCONFIRMED};
use super::{
    platform, route, route_code, Field, FieldNow, Landing, Route, Via, Write, CAPTURE_WAIT,
    GAP_DEADLINE, GAP_RECHECK, PASTE_LANDS, QUIET,
};
use crate::insertion::voice_keys::frontmost;
use crate::recording::queue::{HeldReason, Verdict};
use crate::{AppState, RecordingState};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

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
pub(crate) struct GiveBack(Option<Back>, pub(super) Via);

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
pub(super) fn after_paste(posted: bool, wait: impl FnOnce(Duration), give_back: impl FnOnce()) {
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

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    tauri::async_runtime::spawn_blocking(work).await.ok()
}

/// Closed while focus is away from the user. A new take's capture waits for
/// it, and a return waits for a capture already reading.
pub(super) struct Gate {
    pub(super) cursor: Cursor,
}

pub(super) static RETURNS: Mutex<usize> = Mutex::new(0);
pub(super) static OPENED: Condvar = Condvar::new();

impl Gate {
    pub(super) fn close(cursor: Cursor) -> Self {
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

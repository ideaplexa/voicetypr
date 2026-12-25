//! The field and window a return borrowed focus to, until focus is seen to
//! leave them, and the cursor lock every paste takes.
use super::landing::blocking;
use super::{platform, ElementFocus, Field, CAPTURE_WAIT};
use crate::insertion::voice_keys::{frontmost, Focus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub(crate) struct Borrowed {
    pub(super) field: Option<Arc<Field>>,
    pub(super) window: Option<Focus>,
}

pub(super) static UNCONFIRMED: AtomicBool = AtomicBool::new(false);

pub(super) fn capture_allowed(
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

pub(super) fn observe_borrowed(field: Option<&Field>) -> (Option<ElementFocus>, Option<Focus>) {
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

pub(super) fn left_borrowed_field(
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
pub(super) static CURSOR: tokio::sync::Mutex<Option<Borrowed>> =
    tokio::sync::Mutex::const_new(None);

/// Keep a return from moving focus until the paste finishes. Explicit commands
/// are for right here, not wherever focus happens to be after a wait.
pub(crate) async fn cursor_for_paste(wait: bool) -> Option<Cursor> {
    cursor_for_window(wait, None).await
}

// Both manual and waiting pastes must bind the borrowed-field observation to a
// single stable front window across the read, failing closed on any transient
// switch (e.g. C -> B -> C) or unreadable window.
pub(super) fn validated_observation(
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

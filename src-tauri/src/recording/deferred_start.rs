//! A toggle start pressed while the mic is stopping waits for the mic to free.
//! Until then the next toggle press cancels it, rather than queueing a second
//! start, so the mic never opens against the user's last press.
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, MutexGuard,
};

static WAITING: Mutex<Option<u64>> = Mutex::new(None);

fn waiting() -> MutexGuard<'static, Option<u64>> {
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// A start now waits for the mic. At most one waits; a newer one replaces it.
pub(crate) fn defer() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    *waiting() = Some(id);
    id
}

/// A toggle press while a start waits: that start is cancelled. True if one was.
pub(crate) fn cancel() -> bool {
    waiting().take().is_some()
}

/// The wait is over: true if this start may go on (no press cancelled it).
pub(crate) fn claim(id: u64) -> bool {
    let mut waiting = waiting();
    if *waiting == Some(id) {
        *waiting = None;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_toggle_cancels_a_start_still_waiting_for_the_mic() {
        let first = defer();
        assert!(cancel(), "the second press finds the waiting start");
        assert!(
            !claim(first),
            "once the mic frees, the cancelled start stays cancelled"
        );
        let next = defer();
        assert!(claim(next), "an uncancelled start goes on");
        assert!(!cancel(), "nothing waits after it went on");
    }
}

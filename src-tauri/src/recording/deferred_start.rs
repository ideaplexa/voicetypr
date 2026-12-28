//! A toggle start pressed while the mic is stopping waits for the mic to free.
//! Until its start request is registered the next toggle press cancels it,
//! rather than queueing a second start, so the mic never opens against the
//! user's last press.
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, MutexGuard,
};
use tauri::{AppHandle, Manager, Runtime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Waiting(u64),
    /// The mic freed; the start is on its way to register its request.
    Handing(u64),
}

/// The one start waiting for the mic, kept beside the start requests so the
/// handover to a registered request is serialized with a press's cancel.
#[derive(Default)]
pub(crate) struct DeferredStart(Mutex<Option<Slot>>);

impl DeferredStart {
    fn slot(&self) -> MutexGuard<'_, Option<Slot>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A start now waits for the mic. At most one waits; a newer one replaces it.
    pub(crate) fn waiting(&self) -> bool {
        self.slot().is_some()
    }
    pub(crate) fn defer(&self) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        *self.slot() = Some(Slot::Waiting(id));
        id
    }

    /// A toggle press while a start waits or hands over: that start is
    /// cancelled. True if one was.
    pub(crate) fn cancel(&self) -> bool {
        self.slot().take().is_some()
    }

    pub(crate) fn cancel_id(&self, id: u64) {
        let mut slot = self.slot();
        if matches!(*slot, Some(Slot::Waiting(n) | Slot::Handing(n)) if n == id) {
            *slot = None;
        }
    }

    /// The wait is over: true if this start may go on (no press cancelled it).
    pub(crate) fn claim(&self, id: u64) -> bool {
        let mut slot = self.slot();
        if *slot == Some(Slot::Waiting(id)) {
            *slot = Some(Slot::Handing(id));
            true
        } else {
            false
        }
    }

    /// Called in the start-request lock as a request registers: false when a
    /// press cancelled the start that is handing over, so it never registers.
    /// Only that start's own request settles its slot; any other start passes.
    pub(crate) fn hand_over(&self) -> bool {
        let Ok(id) = HANDING.try_with(|id| *id) else {
            return true;
        };
        let mut slot = self.slot();
        if *slot != Some(Slot::Handing(id)) {
            return false;
        }
        *slot = None;
        true
    }

    fn forget(&self, id: u64) {
        let mut slot = self.slot();
        if *slot == Some(Slot::Handing(id)) {
            *slot = None;
        }
    }
}

tokio::task_local! {
    /// The deferred start whose own request is registering.
    static HANDING: u64;
}

fn deferred<R: Runtime>(app: &AppHandle<R>) -> &DeferredStart {
    app.state::<crate::AppState>()
        .inner()
        .pending_start
        .deferred()
}

/// A start pressed while the mic stops: it waits, cancellable by the next press.
pub(crate) fn defer<R: Runtime>(app: &AppHandle<R>) -> u64 {
    deferred(app).defer()
}

/// Held by a start that left the wait until it is over, registered or not.
pub(crate) struct Handover<R: Runtime> {
    app: AppHandle<R>,
    id: u64,
}

impl<R: Runtime> Drop for Handover<R> {
    fn drop(&mut self) {
        deferred(&self.app).forget(self.id);
    }
}

/// Wait for the mic to free. `None` when a later press took the start back;
/// otherwise the handover, held until the start is over, and whether the mic freed.
pub(crate) async fn wait_for_mic<R: Runtime>(
    app: &AppHandle<R>,
    id: u64,
    freed: impl std::future::Future<Output = bool>,
) -> Option<(Handover<R>, bool)> {
    let freed = freed.await;
    if !deferred(app).claim(id) {
        log::info!("Toggle: a later press cancelled the start waiting for the mic");
        return None;
    }
    let handover = Handover {
        app: app.clone(),
        id,
    };
    Some((handover, freed))
}

/// Run a start; a start that waited for the mic registers its request as itself.
pub(crate) async fn start<R: Runtime, T>(
    handover: Option<&Handover<R>>,
    start: impl std::future::Future<Output = T>,
) -> T {
    match handover {
        Some(handover) => HANDING.scope(handover.id, start).await,
        None => start.await,
    }
}

#[cfg(test)]
pub(crate) fn as_deferred<T>(id: u64, register: impl FnOnce() -> T) -> T {
    HANDING.sync_scope(id, register)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_cancelled_handover_does_not_restore_its_permission_to_start() {
        let deferred = DeferredStart::default();
        let old = deferred.defer();
        assert!(deferred.claim(old));
        assert!(deferred.cancel());
        let next = deferred.defer();
        assert!(!as_deferred(old, || deferred.hand_over()));
        assert!(deferred.claim(next));
        assert!(as_deferred(next, || deferred.hand_over()));
        assert!(!as_deferred(old, || deferred.hand_over()));
        assert!(deferred.hand_over());
    }

    #[test]
    fn a_second_toggle_cancels_a_start_still_waiting_for_the_mic() {
        let deferred = DeferredStart::default();
        let first = deferred.defer();
        assert!(
            deferred.cancel(),
            "the second press finds the waiting start"
        );
        assert!(
            !deferred.claim(first),
            "once the mic frees, the cancelled start stays cancelled"
        );
        let next = deferred.defer();
        assert!(deferred.claim(next), "an uncancelled start goes on");
        assert!(
            as_deferred(next, || deferred.hand_over()),
            "and registers its request"
        );
        assert!(!deferred.cancel(), "nothing waits after it went on");
    }
}

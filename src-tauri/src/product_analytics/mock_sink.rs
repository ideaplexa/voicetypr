use super::{configure_runtime, revoke_with_flush, scrub_event, Event, RuntimeState, RUNTIME};
use std::cell::RefCell;

thread_local! {
    static QUEUE: RefCell<Option<Vec<Event>>> = const { RefCell::new(None) };
}

pub(super) fn active() -> bool {
    QUEUE.with_borrow(Option::is_some)
}

pub(super) fn enqueue(event: Event) {
    QUEUE.with_borrow_mut(|queue| queue.as_mut().unwrap().push(event));
}

pub(crate) struct Sink(RuntimeState);

impl Sink {
    pub(crate) fn start() -> Self {
        assert!(QUEUE.replace(Some(Vec::new())).is_none());
        let mut runtime = RUNTIME.write();
        let generation = runtime.generation.wrapping_add(1);
        Self(std::mem::replace(
            &mut *runtime,
            RuntimeState {
                enabled: false,
                generation,
                install_id: None,
            },
        ))
    }

    pub(crate) fn opt_in(&self) {
        configure_runtime(true, Some(uuid::Uuid::new_v4().to_string()));
    }

    pub(crate) fn opt_out(&self) {
        revoke_with_flush(|| {});
    }

    pub(crate) fn drain(&self) -> Vec<Event> {
        let queued = QUEUE.replace(Some(Vec::new())).unwrap();
        queued.into_iter().filter_map(scrub_event).collect()
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        QUEUE.take();
        std::mem::swap(&mut self.0, &mut *RUNTIME.write());
    }
}

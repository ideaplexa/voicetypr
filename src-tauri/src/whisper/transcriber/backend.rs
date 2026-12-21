tokio::task_local! {
    /// Backend selected for this transcription attempt, recorded before initialization.
    /// A failed initialization retains its attempted backend; unrelated tasks cannot
    /// overwrite it. Reads outside the recording's scope return `None`.
    pub(crate) static ATTEMPT_BACKEND: std::cell::Cell<Option<&'static str>>;
}

pub(crate) fn record_attempt_backend(backend: &'static str) {
    let _ = ATTEMPT_BACKEND.try_with(|slot| slot.set(Some(backend)));
}

pub(crate) fn attempt_backend() -> Option<&'static str> {
    ATTEMPT_BACKEND.try_with(|slot| slot.get()).ok().flatten()
}

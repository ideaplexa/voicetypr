#[cfg(target_os = "macos")]
use super::macos as platform;
#[cfg(target_os = "windows")]
use super::windows as platform;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::Worker;
use super::{Status, BUDGET};
use crate::ai::context_reference::ContextReference;
use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};
use tauri::{AppHandle, Emitter};
use tauri_plugin_store::StoreExt;

/// One take's nearby-text session, kept on that take's record in the dictation
/// queue, so a newer take never erases an older take's context before its Polish.
pub(crate) struct Session {
    generation: u64,
    cancellation: Arc<AtomicBool>,
    status: Status,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    captured: Option<platform::Captured>,
}
impl Session {
    fn admit(&mut self, generation: u64, enabled: bool) -> Option<Arc<AtomicBool>> {
        if self.generation != generation || self.cancellation.load(Ordering::Acquire) {
            return None;
        }
        self.status = if enabled {
            Status::Timeout
        } else {
            Status::Disabled
        };
        Some(self.cancellation.clone())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancellation.store(true, Ordering::Release);
    }
}
tokio::task_local! { static GENERATION: u64; }

fn with_session<T>(generation: u64, work: impl FnOnce(&mut Session) -> T) -> Option<T> {
    crate::recording::queue::with_record(generation, |record| {
        record
            .context
            .as_mut()
            .filter(|s| s.generation == generation)
            .map(work)
    })
    .flatten()
}

/// The take begins with a fresh session on its own record.
pub(crate) fn reset(generation: u64) {
    let previous = crate::recording::queue::with_record(generation, |record| {
        record.context.replace(Session {
            generation,
            cancellation: Arc::new(AtomicBool::new(false)),
            status: Status::Disabled,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            captured: None,
        })
    });
    drop(previous);
}

pub(crate) async fn scope<F: Future>(generation: u64, future: F) -> F::Output {
    GENERATION.scope(generation, future).await
}

pub(super) fn cancellation_token(generation: u64) -> Option<Arc<AtomicBool>> {
    with_session(generation, |session| session.cancellation.clone())
}

/// Cancel one take's session; other takes keep theirs.
pub(crate) fn cancel(generation: u64) {
    discard(generation);
}
pub(crate) fn discard(generation: u64) {
    let previous =
        crate::recording::queue::with_record(generation, |record| record.context.take()).flatten();
    drop(previous);
    crate::recording::queue::finish_site_capture(generation);
}
// Stop cancels outstanding reads, not an already completed snapshot needed by
// this take's Polish. New takes and discard erase both.
pub(crate) fn stop(generation: u64) {
    with_session(generation, |session| {
        session.cancellation.store(true, Ordering::Release);
    });
    crate::recording::queue::finish_site_capture(generation);
}

pub(super) fn cancellation(generation: u64) -> Option<Arc<AtomicBool>> {
    with_session(generation, |session| session.cancellation.clone())
}

/// Read-only peek at an already captured reference for speculative work. This
/// never consumes the snapshot, validates the target or performs native IPC.
pub(crate) fn peek_reference_for_speculative(generation: u64) -> Option<ContextReference> {
    if generation == 0 || crate::recording::take::abandoned(generation) {
        return None;
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        with_session(generation, |session| {
            session.captured.as_ref().and_then(|captured| {
                captured
                    .reference
                    .selection
                    .is_empty()
                    .then(|| captured.reference.clone())
            })
        })
        .flatten()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

pub(crate) fn begin(app: &AppHandle, generation: u64) {
    if crate::commands::audio::recording_generation_is_stale(generation) {
        return;
    }
    super::hint::spawn(app, generation);
    crate::recording::queue::capture_destination(generation);
    let started = Instant::now();
    let store = app.store("settings").ok();
    let enabled = store.as_ref().is_some_and(|s| {
        s.get("ai_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            && s.get("polish_context_enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
    });
    let provider = store
        .as_ref()
        .and_then(|s| s.get("ai_provider"))
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    // Custom endpoints may be local; use their stricter budget conservatively.
    let local = provider == "custom";
    if crate::commands::audio::recording_generation_is_stale(generation) {
        return;
    }
    let Some(cancellation) = with_session(generation, |s| s.admit(generation, enabled)).flatten()
    else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if enabled {
            let deadline = started + BUDGET;
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let result = if let Some(worker) = Worker::claim() {
                let cancelled = cancellation.clone();
                tokio::time::timeout_at(
                    tokio::time::Instant::from_std(deadline),
                    tauri::async_runtime::spawn_blocking(move || {
                        let _worker = worker;
                        // Never an older take's field while its return holds focus.
                        let clear =
                            || crate::insertion::return_to_field::unless_returning(|| ()).is_some();
                        if !clear() {
                            return Err(Status::TargetChanged);
                        }
                        let read = platform::capture(local, deadline, &cancelled);
                        if clear() {
                            read
                        } else {
                            Err(Status::TargetChanged)
                        }
                    }),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(Err(Status::Timeout))
            } else {
                Err(Status::Timeout)
            };
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let result: Result<(), Status> = {
                let _ = (local, deadline);
                Err(Status::Unsupported)
            };
            with_session(generation, |session| {
                if !cancellation.load(Ordering::Acquire) && Instant::now() <= deadline {
                    match result {
                        #[cfg(any(target_os = "macos", target_os = "windows"))]
                        Ok(captured) => {
                            session.status = if captured.partial {
                                Status::Partial
                            } else {
                                Status::Available
                            };
                            session.captured = Some(captured);
                        }
                        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                        Ok(()) => {}
                        Err(status) => session.status = status,
                    }
                }
            });
        }
        let status = with_session(generation, |s| s.status);
        if let Some(status) = status {
            let _ = app.emit(
                "polish-context-status",
                serde_json::json!({"generation": generation, "status": status}),
            );
        }
    });
}

pub(crate) async fn reference_for_polish(app: &AppHandle) -> Option<ContextReference> {
    let generation = GENERATION.try_with(|g| *g).ok().filter(|g| *g != 0)?;
    if crate::recording::take::abandoned(generation) {
        return None;
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        // Move the snapshot to a bounded worker, never hold a session lock during native IPC.
        let captured = with_session(generation, |s| s.captured.take()).flatten()?;
        let worker = Worker::claim()?;
        let deadline = Instant::now() + BUDGET;
        let reference = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            tauri::async_runtime::spawn_blocking(move || {
                let _worker = worker;
                platform::validate(&captured.target, deadline)?;
                Ok(captured.reference)
            }),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Err(Status::Timeout));
        // Recheck after the worker: the take may have been cancelled meanwhile.
        if crate::recording::take::abandoned(generation) {
            return None;
        }
        match reference {
            Ok(reference) => with_session(generation, |_| reference),
            Err(status) => {
                with_session(generation, |session| session.status = status)?;
                let _ = app.emit(
                    "polish-context-status",
                    serde_json::json!({"generation": generation, "status": status}),
                );
                None
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(generation: u64) -> Session {
        Session {
            generation,
            cancellation: Arc::new(AtomicBool::new(false)),
            status: Status::Disabled,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            captured: None,
        }
    }

    #[test]
    fn stale_and_stopped_generations_cannot_start_native_reads() {
        let mut take = session(9);
        assert!(take.admit(8, true).is_none());
        let cancellation = take.admit(9, true).unwrap();
        cancellation.store(true, Ordering::Release);
        assert!(take.admit(9, true).is_none());
    }
}

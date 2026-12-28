//! Async post-publish project matching against configured `TermScope::Project`
//! names. Uses its own worker lease so a slow AX/UIA provider never delays or
//! wedges `hint::BUSY` or drops `app_name`, and never retains or logs raw titles.
use crate::writing::vocabulary_scope;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager};

static PROJECT_WORKER: AtomicBool = AtomicBool::new(false);

struct ProjectWorker;

impl ProjectWorker {
    fn claim() -> Option<Self> {
        PROJECT_WORKER
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for ProjectWorker {
    fn drop(&mut self) {
        PROJECT_WORKER.store(false, Ordering::Release);
    }
}

#[cfg_attr(
    not(any(target_os = "macos", target_os = "windows")),
    allow(unused_variables)
)]
pub(super) fn spawn(
    app: AppHandle,
    generation: u64,
    input_at_press: keytrigger::SecureInputState,
    pid: u64,
    window_title: Option<String>,
    bundle_id: Option<String>,
) {
    if crate::recording::headless::is(generation) || keytrigger::backend::secure_input_enabled() {
        return;
    }
    let Some(worker) = ProjectWorker::claim() else {
        return;
    };
    // Install the project completion gate synchronously before `hint::spawn` drops
    // its `HintSettler`, so streaming STT consumers waiting on `wait_for_hint`
    // deterministically wait for `matched_projects` when project terms exist.
    let settler = crate::recording::queue::begin_project_lookup(generation);
    tauri::async_runtime::spawn_blocking(move || {
        let _worker = worker;
        let _settler = settler;
        let state = app.state::<crate::state::AppState>();
        if super::hint::secure_input_since(
            input_at_press,
            state.trigger_engine.secure_input_state(),
            keytrigger::backend::secure_input_enabled(),
        ) || crate::commands::audio::recording_generation_is_stale(generation)
            || crate::recording::take::abandoned(generation)
            || state.is_take_cancelled(generation)
        {
            return;
        }
        let Ok(settings) = crate::writing::load_writing_settings(&app) else {
            return;
        };
        if !vocabulary_scope::has_enabled_project_terms(&settings) {
            return;
        }
        let matched = if let Some(title) = window_title {
            #[cfg(target_os = "windows")]
            if u32::try_from(pid)
                .ok()
                .filter(|&p| p > 0)
                .and_then(|pid| super::windows::process_image_path(pid).ok())
                .is_some_and(|path| {
                    matches!(
                        super::windows_policy::windows_app_policy(&path),
                        Err(super::Status::Secure)
                    )
                })
            {
                return;
            }
            vocabulary_scope::match_projects_in_title(&title, &settings)
        } else {
            #[cfg(target_os = "macos")]
            {
                let Some(mac_pid) = i32::try_from(pid).ok().filter(|&p| p > 0) else {
                    return;
                };
                let Some(cancelled) = super::session::cancellation_token(generation) else {
                    return;
                };
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(40);
                super::macos::matched_projects_in_focused_window(
                    mac_pid,
                    bundle_id.as_deref(),
                    &settings,
                    deadline,
                    &cancelled,
                )
            }
            #[cfg(target_os = "windows")]
            {
                let _ = bundle_id;
                let Some(win_pid) = u32::try_from(pid).ok().filter(|&p| p > 0) else {
                    return;
                };
                let Some(cancelled) = super::session::cancellation_token(generation) else {
                    return;
                };
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(40);
                super::windows::matched_projects_in_focused_window(
                    win_pid, &settings, deadline, &cancelled,
                )
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                Vec::new()
            }
        };
        if matched.is_empty() {
            return;
        }
        state.pending_start.with_active(&state, generation, || {
            if super::hint::secure_input_since(
                input_at_press,
                state.trigger_engine.secure_input_state(),
                keytrigger::backend::secure_input_enabled(),
            ) || crate::commands::audio::recording_generation_is_stale(generation)
                || crate::recording::take::abandoned(generation)
                || state.is_take_cancelled(generation)
            {
                return;
            }
            crate::recording::queue::set_matched_projects(generation, matched);
        });
    });
}

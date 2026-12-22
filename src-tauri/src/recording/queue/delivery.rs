use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use crate::insertion::return_to_field::Field;
use crate::insertion::voice_keys::Focus;
use crate::menu::languages::LanguageResolution;
use crate::recording::take::TakeId;
use crate::writing::ContextHint;

use super::core::{Commit, HeldReason, Phase, Verdict};
use super::state::{newest, queue, with_record};

/// Remember the front app, window and field this take started in. Runs off
/// the start path, after any return to an older take's field has given focus
/// back; reads no title and no text.
pub(crate) fn capture_destination(generation: u64) {
    tauri::async_runtime::spawn_blocking(move || {
        let (field, focus) =
            crate::insertion::return_to_field::capture(crate::insertion::voice_keys::frontmost);
        with_record(generation, |record| {
            record.destination.focus = focus;
            record.destination.field = field.map(Arc::new);
        });
    });
}

/// The field an older take started in, if it was captured.
pub(crate) fn field(generation: u64) -> Option<Arc<Field>> {
    with_record(generation, |r| r.destination.field.clone()).flatten()
}

pub(crate) fn captured_window(generation: u64) -> Option<Focus> {
    with_record(generation, |r| r.destination.focus.clone()).flatten()
}

/// The last check before an older take's text is written straight into its
/// field: the same as a paste's, without the window check, since no focus moves.
pub(crate) fn commit_written(generation: u64) -> bool {
    let mut queue = queue();
    let current = crate::commands::audio::current_recording_generation();
    queue.commit(generation, false, Verdict::Paste, current) == Commit::Paste
}

/// The write was refused outright, so nothing landed: the take can be cancelled again.
pub(crate) fn uncommit_written(generation: u64) {
    with_record(generation, |r| r.committed = false);
}
/// The destination guard, in one place so it can be widened later. The newest
/// take keeps today's delivery. An older take pastes only into the app and
/// window it started in; otherwise its text is held.
pub(crate) fn verdict(
    newest: bool,
    started: Option<&Focus>,
    front: Option<&Focus>,
    window_exists: impl FnOnce(&Focus) -> bool,
) -> Verdict {
    if newest {
        return Verdict::Paste;
    }
    match (started, front) {
        (Some(started), Some(front)) if started == front => Verdict::Paste,
        (Some(started), _) if !window_exists(started) => Verdict::Hold(HeldReason::WindowClosed),
        _ => Verdict::Hold(HeldReason::NotInFront),
    }
}

/// Judge this take's destination now, right before it lands. The newest
/// take reads no focus at all, exactly as before the queue.
pub(crate) fn destination_verdict(generation: u64) -> Verdict {
    if newest(generation) {
        return Verdict::Paste;
    }
    let started = with_record(generation, |r| r.destination.focus.clone()).flatten();
    verdict(
        false,
        started.as_ref(),
        crate::insertion::voice_keys::frontmost().as_ref(),
        crate::insertion::voice_keys::window_exists,
    )
}

/// The last check before a take's paste is posted, at the insertion itself: a
/// cancelled take, or an older take whose window is no longer in front, never
/// pastes. A take that passes can no longer be cancelled.
pub(crate) fn commit_delivery(generation: u64) -> Commit {
    let mut judged_newest = newest(generation);
    loop {
        let judged = if judged_newest {
            Verdict::Paste
        } else {
            let Some((started, field)) = with_record(generation, |r| {
                (r.destination.focus.clone(), r.destination.field.clone())
            }) else {
                return Commit::Cancelled;
            };
            let window = verdict(
                false,
                started.as_ref(),
                crate::insertion::voice_keys::frontmost().as_ref(),
                crate::insertion::voice_keys::window_exists,
            );
            crate::insertion::return_to_field::at_key(field.as_deref(), window)
        };
        // The generation is read under the queue lock that a take's begin takes.
        let mut queue = queue();
        let current = crate::commands::audio::current_recording_generation();
        match queue.commit(generation, judged_newest, judged, current) {
            Commit::Rejudge => judged_newest = false,
            commit => return commit,
        }
    }
}
/// The pill icon of the app this take started in, once its context is shown.
pub(crate) fn set_icon(generation: u64, icon_key: Option<String>) {
    with_record(generation, |r| r.destination.icon_key = icon_key);
}

pub(crate) struct HintSettler {
    gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

impl Drop for HintSettler {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.gate;
        let mut settled = lock.lock().unwrap_or_else(|e| e.into_inner());
        *settled = true;
        cvar.notify_all();
    }
}

/// Register an in-flight start-app hint lookup so streaming/eager consumers can
/// wait briefly for the press-time hint instead of racing ahead with an empty one.
pub(crate) fn begin_hint_lookup(generation: u64) -> Option<HintSettler> {
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let installed = with_record(generation, |r| {
        if r.hint.is_none() {
            r.hint_gate = Some(gate.clone());
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    installed.then_some(HintSettler { gate })
}

/// Wait up to `timeout` for a pending start-app hint lookup on `generation`.
/// Returns immediately if no lookup was started or it already settled.
pub(crate) fn wait_for_hint(generation: u64, timeout: Duration) {
    let Some(gate) = with_record(generation, |r| r.hint_gate.clone()).flatten() else {
        return;
    };
    let (lock, cvar) = &*gate;
    let settled = lock.lock().unwrap_or_else(|e| e.into_inner());
    if *settled {
        return;
    }
    let _ = cvar.wait_timeout_while(settled, timeout, |done| !*done);
}

/// Register an in-flight post-publish project lookup so streaming consumers
/// with enabled project vocabulary can wait briefly without holding `hint::BUSY`.
pub(crate) fn begin_project_lookup(generation: u64) -> Option<HintSettler> {
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let installed = with_record(generation, |r| {
        if r.hint.is_some() && !r.cancelled && r.phase != Phase::Settled {
            r.project_gate = Some(gate.clone());
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    installed.then_some(HintSettler { gate })
}

/// Wait up to `timeout` for a pending post-publish project lookup on `generation`.
/// Returns immediately if no lookup was started or it already settled.
pub(crate) fn wait_for_projects(generation: u64, timeout: Duration) {
    let Some(gate) = with_record(generation, |r| r.project_gate.clone()).flatten() else {
        return;
    };
    let (lock, cvar) = &*gate;
    let settled = lock.lock().unwrap_or_else(|e| e.into_inner());
    if *settled {
        return;
    }
    let _ = cvar.wait_timeout_while(settled, timeout, |done| !*done);
}

pub(crate) fn hint(generation: u64) -> Option<ContextHint> {
    with_record(generation, |r| r.hint.clone()).flatten()
}

/// The start hint is also where the destination card gets its app name.
pub(crate) fn set_hint(generation: u64, hint: ContextHint) {
    with_record(generation, |r| {
        r.destination.app_name = hint.app_name.clone();
        r.destination.process_path = hint.process_path.clone();
        r.hint = Some(hint);
    });
}

pub(crate) fn take_hint(generation: u64) -> Option<ContextHint> {
    let taken = with_record(generation, |r| {
        r.destination.site_category = None;
        r.destination.browser_destination = false;
        r.destination.site_capture_pending = false;
        r.destination.hint_capture_pending = false;
        r.hint.take()
    })
    .flatten();
    site_capture_notifier().notify_waiters();
    taken
}

pub(crate) fn site_capture_notifier() -> &'static Arc<tokio::sync::Notify> {
    static NOTIFY: LazyLock<Arc<tokio::sync::Notify>> =
        LazyLock::new(|| Arc::new(tokio::sync::Notify::new()));
    &NOTIFY
}

pub(crate) fn set_hint_capture_pending(generation: u64, pending: bool) {
    with_record(generation, |r| {
        if !r.cancelled && r.phase != Phase::Settled {
            r.destination.hint_capture_pending = pending;
        }
    });
    if !pending {
        site_capture_notifier().notify_waiters();
    }
}

pub(crate) fn set_browser_destination(generation: u64, is_browser: bool, site_pending: bool) {
    with_record(generation, |r| {
        if r.hint.is_some() && !r.cancelled && r.phase != Phase::Settled {
            r.destination.browser_destination = is_browser;
            r.destination.site_capture_pending = is_browser && site_pending;
            if !is_browser {
                r.destination.site_category = None;
                if let Some(hint) = r.hint.as_mut() {
                    hint.browser_host = None;
                }
            }
        }
    });
    if !is_browser || !site_pending {
        site_capture_notifier().notify_waiters();
    }
}

#[cfg(test)]
pub(crate) fn set_site_category(
    generation: u64,
    category: Option<crate::writing::AppCategory>,
) -> bool {
    let updated = with_record(generation, |r| {
        if r.hint.is_some()
            && r.destination.browser_destination
            && !r.cancelled
            && r.phase != Phase::Settled
        {
            r.destination.site_category = category;
            r.destination.site_capture_pending = false;
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    site_capture_notifier().notify_waiters();
    updated
}

/// Publish the verified ephemeral browser host together with its coarse site
/// category. The host is written only into the in-memory take hint and is
/// dropped with that hint; it is never serialized or logged.
pub(crate) fn set_browser_site(
    generation: u64,
    site: &crate::writing::browser_site::BrowserSite,
) -> bool {
    let updated = with_record(generation, |r| {
        if r.hint.is_some()
            && r.destination.browser_destination
            && !r.cancelled
            && r.phase != Phase::Settled
        {
            r.destination.site_category = site.category;
            r.destination.site_capture_pending = false;
            if let Some(hint) = r.hint.as_mut() {
                hint.browser_host = Some(site.host.clone());
            }
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    site_capture_notifier().notify_waiters();
    updated
}

pub(crate) fn set_matched_projects(generation: u64, projects: Vec<String>) -> bool {
    with_record(generation, |r| {
        if let Some(hint) = r
            .hint
            .as_mut()
            .filter(|_| !r.cancelled && r.phase != Phase::Settled)
        {
            hint.matched_projects = projects;
            true
        } else {
            false
        }
    })
    .unwrap_or(false)
}

pub(crate) fn finish_site_capture(generation: u64) {
    with_record(generation, |r| {
        r.destination.site_capture_pending = false;
        r.destination.hint_capture_pending = false;
    });
    site_capture_notifier().notify_waiters();
}

pub(crate) fn browser_destination_state(
    generation: u64,
) -> crate::writing::browser_site::BrowserDestinationState {
    with_record(generation, |r| {
        if r.cancelled || r.hint.is_none() {
            return crate::writing::browser_site::BrowserDestinationState {
                is_browser: false,
                site_category: None,
                site_pending: r.destination.hint_capture_pending && !r.cancelled,
            };
        }
        crate::writing::browser_site::BrowserDestinationState {
            is_browser: r.destination.browser_destination,
            site_category: r.destination.site_category,
            site_pending: r.destination.hint_capture_pending || r.destination.site_capture_pending,
        }
    })
    .unwrap_or_default()
}

pub(crate) fn set_language(take: TakeId, resolution: LanguageResolution) {
    with_record(take.generation(), |r| r.language = Some(resolution));
}

pub(crate) fn language(take: TakeId) -> Option<LanguageResolution> {
    with_record(take.generation(), |r| r.language.clone()).flatten()
}

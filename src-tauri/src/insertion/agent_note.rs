//! The note for AI apps (MOI-1279): an opt-in line at the start of a
//! dictation into an AI app or website, saying the text was dictated and may
//! hold mis-heard words. Off unless the user turned it on; the line is theirs
//! to edit. While it is off, the first good paste into a matching destination
//! offers it once in the pill.
//!
//! A session is one destination's run of dictations: it ends after 30 minutes
//! without a paste into that app or site, or when Voicetypr quits. The note
//! settings are pinned at take start; the destination is read back from the
//! take's ephemeral hint at delivery so a verified browser host can take part
//! without ever being persisted or logged.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

use crate::writing::{AgentNote, AgentNoteFrequency, AppCategory, ContextHint};

/// A session ends after this long without a dictation pasted into its destination.
pub(crate) const SESSION_GAP: Duration = Duration::from_secs(30 * 60);
/// Set once the pill has offered the note. Not a writing setting, so the
/// settings page cannot write it back.
const OFFERED_KEY: &str = "agent_note_offered";
const PINNED_KEPT: usize = 16;

/// What a take's delivery does about the note, decided from start-time settings.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum NotePlan {
    Nothing,
    /// Start the text with `line` in the physical `app`; `session` is the
    /// app-or-domain identity used for the 30-minute gap.
    Add {
        app: String,
        session: String,
        line: String,
        every_dictation: bool,
        /// Website target this note is scoped to; revalidated live before delivery.
        matched_domain: Option<String>,
    },
    /// The note is off and was never offered: offer it after a good paste
    /// into `app`.
    Offer {
        app: String,
    },
}

impl NotePlan {
    fn app(&self) -> Option<&str> {
        match self {
            Self::Add { app, .. } | Self::Offer { app } => Some(app),
            Self::Nothing => None,
        }
    }

    fn matched_domain(&self) -> Option<&str> {
        match self {
            Self::Add { matched_domain, .. } => matched_domain.as_deref(),
            _ => None,
        }
    }
}

struct Pinned {
    generation: u64,
    note: AgentNote,
    offered: bool,
}

static PINNED: Mutex<Vec<Pinned>> = Mutex::new(Vec::new());
/// The last pasted dictation per destination, by lowercase app/domain session key.
static SESSIONS: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

fn is_builtin_ai_destination(take_app: &ContextHint) -> bool {
    crate::writing::classify(take_app) == AppCategory::AiApps
        || take_app.polish_destination == Some(crate::writing::PolishDestination::AgentPrompt)
        || take_app
            .browser_host
            .as_deref()
            .and_then(crate::writing::browser_site::category_for_host)
            == Some(AppCategory::AiApps)
}

fn matching_target_session(
    target: &str,
    take_app: &ContextHint,
) -> Option<(String, Option<String>)> {
    if let Some(domain) = crate::writing::app_rules::domain_target(target) {
        let host = take_app.browser_host.as_deref()?;
        return crate::writing::browser_site::host_matches_domain(host, &domain)
            .then(|| (format!("site:{domain}"), Some(domain)));
    }
    crate::writing::app_rules::app_name_target_matches(target, take_app)
        .then(|| app_session_key(take_app))
        .flatten()
        .map(|session| (session, None))
}

fn app_session_key(take_app: &ContextHint) -> Option<String> {
    take_app
        .app_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| format!("app:{}", name.to_lowercase()))
}

fn matching_session(note: &AgentNote, take_app: &ContextHint) -> Option<(String, Option<String>)> {
    if note.use_default_ai_apps && is_builtin_ai_destination(take_app) {
        if let Some(host) = take_app.browser_host.as_deref().filter(|_| {
            take_app
                .browser_host
                .as_deref()
                .and_then(crate::writing::browser_site::category_for_host)
                == Some(AppCategory::AiApps)
        }) {
            let host = host.to_lowercase();
            return Some((format!("site:{host}"), Some(host)));
        }
        return app_session_key(take_app).map(|session| (session, None));
    }
    // Website targets are more specific than app targets, so they decide the
    // session identity first when both happen to match.
    for target in &note.targets {
        if crate::writing::app_rules::domain_target(target).is_some() {
            if let Some(session) = matching_target_session(target, take_app) {
                return Some(session);
            }
        }
    }
    note.targets
        .iter()
        .filter(|target| crate::writing::app_rules::domain_target(target).is_none())
        .find_map(|target| matching_target_session(target, take_app))
}

fn plan(note: &AgentNote, offered: bool, take_app: &ContextHint) -> NotePlan {
    let Some(app) = take_app
        .app_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return NotePlan::Nothing;
    };
    let Some((session, matched_domain)) = matching_session(note, take_app) else {
        return NotePlan::Nothing;
    };
    if note.enabled {
        return NotePlan::Add {
            app: app.to_lowercase(),
            session,
            line: note.line_or_default().to_string(),
            every_dictation: note.frequency == AgentNoteFrequency::EveryDictation,
            matched_domain,
        };
    }
    if offered {
        NotePlan::Nothing
    } else {
        NotePlan::Offer {
            app: app.to_lowercase(),
        }
    }
}

#[cfg(test)]
pub(crate) fn plan_for_test(note: &AgentNote, offered: bool, take_app: &ContextHint) -> NotePlan {
    plan(note, offered, take_app)
}

/// The note settings as the take starts, read before the slower app lookup.
pub(crate) struct AtStart {
    note: AgentNote,
    offered: bool,
}

impl AtStart {
    /// Whether this take should pay the bounded browser-host capture cost for
    /// the note even when Polish and formatting rules do not need it.
    pub(crate) fn needs_browser_site(&self) -> bool {
        (self.note.enabled || !self.offered)
            && (self.note.use_default_ai_apps
                || self
                    .note
                    .targets
                    .iter()
                    .any(|target| crate::writing::app_rules::domain_target(target).is_some()))
    }
}

pub(crate) fn at_start(app: &AppHandle) -> AtStart {
    AtStart {
        note: crate::writing::load_writing_settings(app)
            .map(|settings| settings.agent_note)
            .unwrap_or_default(),
        offered: offered(app),
    }
}

/// Pin the start-time note settings. The destination is deliberately read at
/// delivery from the take's queue hint because browser hosts arrive shortly
/// after the initial app pin through the bounded ephemeral capture.
pub(crate) fn pin_take(generation: u64, _take_app: &ContextHint, start: AtStart) {
    let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    pinned.retain(|take| take.generation != generation);
    pinned.push(Pinned {
        generation,
        note: start.note,
        offered: start.offered,
    });
    if pinned.len() > PINNED_KEPT {
        pinned.remove(0);
    }
}

/// The take's plan at its own delivery. The pin is used up. A take whose start
/// hint was cleared (for example by Secure Input) gets no note.
pub(crate) fn for_take(generation: u64) -> NotePlan {
    let start = {
        let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
        pinned
            .iter()
            .position(|take| take.generation == generation)
            .map(|index| pinned.remove(index))
    };
    let Some(start) = start else {
        return NotePlan::Nothing;
    };
    let Some(take_app) = crate::recording::queue::hint(generation) else {
        return NotePlan::Nothing;
    };
    plan(&start.note, start.offered, &take_app)
}

fn first_of_session(sessions: &[(String, Instant)], session: &str, now: Instant) -> bool {
    sessions
        .iter()
        .find(|(name, _)| name == session)
        .is_none_or(|(_, last)| now.saturating_duration_since(*last) >= SESSION_GAP)
}

/// Whether the app in front right before the paste is the app the take
/// started in. Even when a website target matched, the physical frontmost app
/// must still be the take's browser before the line is pasted.
pub(crate) fn in_app(plan: &NotePlan) -> bool {
    let Some(app) = plan.app() else {
        return false;
    };
    active_win_pos_rs::get_active_window()
        .ok()
        .is_some_and(|window| {
            let name = crate::context_capture::app_display_name::window_name(
                window.app_name,
                &window.process_path,
            );
            same_app(&name, app)
        })
}

/// Physical app check plus live website revalidation for website-scoped notes,
/// run inside the blocking paste worker right before clipboard write and paste.
/// An unreadable active tab fails closed and suppresses only the note.
pub(crate) fn in_delivery_app_blocking(plan: &NotePlan) -> bool {
    if !in_app(plan) {
        return false;
    }
    match plan.matched_domain() {
        Some(domain) => crate::insertion::site_guard::live_matches_blocking(domain),
        None => true,
    }
}

/// Final paste-boundary check after clipboard settle: if a note was embedded,
/// verify the physical app (and website host for website-scoped notes) still
/// matches immediately before posting the paste key.
pub(crate) fn boundary_matches_with(
    note_embedded: bool,
    plan: &NotePlan,
    app_in_front: impl FnOnce(&NotePlan) -> bool,
    site_matches: impl FnOnce(&str) -> bool,
) -> bool {
    if !note_embedded {
        return true;
    }
    if !app_in_front(plan) {
        return false;
    }
    match plan.matched_domain() {
        Some(domain) => site_matches(domain),
        None => true,
    }
}

pub(crate) fn boundary_matches_blocking(note_embedded: bool, plan: &NotePlan) -> bool {
    boundary_matches_with(
        note_embedded,
        plan,
        in_app,
        crate::insertion::site_guard::live_matches_blocking,
    )
}

fn same_app(front: &str, take_app: &str) -> bool {
    crate::writing::app_rules::same_app_identity(front, take_app)
}

/// The text to paste: the dictation, after the line when its frequency allows
/// it in the app the take started in.
pub(crate) fn text_for(plan: &NotePlan, in_app: bool, text: &str, now: Instant) -> Option<String> {
    let NotePlan::Add {
        session,
        line,
        every_dictation,
        ..
    } = plan
    else {
        return None;
    };
    let sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    (in_app && (*every_dictation || first_of_session(&sessions, session, now))).then(|| {
        format!(
            "{line}

{text}"
        )
    })
}

/// After a good paste: keep the destination's session going, or offer the note once.
pub(crate) fn pasted(
    app: &AppHandle,
    generation: u64,
    plan: &NotePlan,
    in_app: bool,
    now: Instant,
) {
    match plan {
        NotePlan::Nothing => {}
        NotePlan::Add { session, .. } => {
            if in_app {
                record_paste(session, now);
            }
            // Someone who turned it on before it was offered is never offered it later.
            if !offered(app) {
                mark_offered(app);
            }
        }
        NotePlan::Offer { .. } => {
            if !in_app || offered(app) {
                return;
            }
            mark_offered(app);
            crate::outcome::present(
                app,
                crate::outcome::Scope::take(generation),
                crate::outcome::Outcome::Note(crate::outcome::Note::AgentNoteOffer),
            );
        }
    }
}

fn record_paste(session: &str, now: Instant) {
    let mut sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    sessions.retain(|(name, _)| name != session);
    sessions.push((session.to_string(), now));
    if sessions.len() > PINNED_KEPT {
        sessions.remove(0);
    }
}

fn offered(app: &AppHandle) -> bool {
    app.store("settings")
        .ok()
        .and_then(|store| store.get(OFFERED_KEY))
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

fn mark_offered(app: &AppHandle) {
    if let Ok(store) = app.store("settings") {
        store.set(OFFERED_KEY, serde_json::Value::Bool(true));
        if store.save().is_err() {
            log::warn!("Could not save that the AI-app note was offered");
        }
    }
}

#[cfg(test)]
#[path = "agent_note_tests.rs"]
mod tests;

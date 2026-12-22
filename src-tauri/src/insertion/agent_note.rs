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
        .is_some_and(|window| same_app(&window.app_name, app))
}

/// Physical app check plus live website revalidation for website-scoped notes.
/// An unreadable active tab fails closed and suppresses only the note.
pub(crate) async fn in_delivery_app(plan: &NotePlan) -> bool {
    if !in_app(plan) {
        return false;
    }
    match plan.matched_domain() {
        Some(domain) => crate::insertion::site_guard::live_matches(domain).await,
        None => true,
    }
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
mod tests {
    use super::*;

    fn app(name: &str) -> ContextHint {
        ContextHint {
            app_name: Some(name.into()),
            ..ContextHint::default()
        }
    }

    fn browser(host: &str) -> ContextHint {
        ContextHint {
            app_name: Some("Google Chrome".into()),
            browser_host: Some(host.into()),
            ..ContextHint::default()
        }
    }

    fn on(line: &str) -> AgentNote {
        AgentNote {
            enabled: true,
            line: line.into(),
            ..AgentNote::default()
        }
    }

    #[test]
    fn the_note_is_off_until_turned_on_and_offered_only_once() {
        let off = AgentNote::default();
        assert!(!off.enabled);
        assert!(off.use_default_ai_apps);
        assert_eq!(
            plan(&off, false, &app("Claude")),
            NotePlan::Offer {
                app: "claude".into()
            }
        );
        assert_eq!(plan(&off, true, &app("Claude")), NotePlan::Nothing);
    }

    #[test]
    fn built_in_ai_apps_sites_and_terminal_agents_match() {
        let mut terminal = app("Terminal");
        terminal.polish_destination = Some(crate::writing::PolishDestination::AgentPrompt);
        for destination in [app("ChatGPT"), app("T3 Code"), terminal, browser("t3.chat")] {
            assert!(
                matches!(
                    plan(&on("Dictated"), true, &destination),
                    NotePlan::Add { .. }
                ),
                "destination should match: {destination:?}"
            );
        }
        for other in ["Slack", "Notes", "Mail"] {
            assert_eq!(plan(&on("Dictated"), true, &app(other)), NotePlan::Nothing);
        }
    }

    #[test]
    fn built_in_matching_can_be_turned_off_while_targets_still_match() {
        let note = AgentNote {
            use_default_ai_apps: false,
            targets: vec!["T3 Code".into()],
            ..on("Dictated")
        };
        assert_eq!(plan(&note, true, &app("ChatGPT")), NotePlan::Nothing);
        assert!(matches!(
            plan(&note, true, &app("T3 Code")),
            NotePlan::Add { .. }
        ));
    }

    #[test]
    fn website_targets_match_urls_on_domain_boundaries_only() {
        let note = AgentNote {
            targets: vec!["https://chatgpt.com/c/abc?x=1".into()],
            ..on("Dictated")
        };
        let matched = plan(&note, true, &browser("chatgpt.com"));
        assert_eq!(
            matched,
            NotePlan::Add {
                app: "google chrome".into(),
                session: "site:chatgpt.com".into(),
                line: "Dictated".into(),
                every_dictation: false,
                matched_domain: Some("chatgpt.com".into()),
            }
        );
        assert!(matches!(
            plan(&note, true, &browser("foo.chatgpt.com")),
            NotePlan::Add { .. }
        ));
        assert_eq!(
            plan(&note, true, &browser("evilchatgpt.com")),
            NotePlan::Nothing
        );
    }

    #[test]
    fn browser_ai_site_notes_carry_a_domain_and_fail_closed_when_it_changes() {
        let NotePlan::Add {
            matched_domain: Some(domain),
            ..
        } = plan(&on("Dictated"), true, &browser("chatgpt.com"))
        else {
            panic!("built-in AI site should produce a website-scoped note");
        };
        assert_eq!(domain, "chatgpt.com");
        assert!(crate::insertion::site_guard::host_satisfies(
            &domain,
            Some("chatgpt.com")
        ));
        assert!(!crate::insertion::site_guard::host_satisfies(
            &domain,
            Some("mail.google.com")
        ));
        assert!(!crate::insertion::site_guard::host_satisfies(&domain, None));
    }

    #[test]
    fn the_users_own_line_is_used_and_an_empty_one_falls_back_to_the_default() {
        let NotePlan::Add { line, .. } = plan(&on("  "), true, &app("Claude")) else {
            panic!("the note is on");
        };
        assert_eq!(line, crate::writing::DEFAULT_AGENT_NOTE);
        let NotePlan::Add { line, .. } = plan(&on("My line"), true, &app("Claude")) else {
            panic!("the note is on");
        };
        assert_eq!(line, "My line");
    }

    #[test]
    fn once_per_session_uses_thirty_quiet_minutes_per_destination() {
        let start = Instant::now();
        assert!(first_of_session(&[], "site:chatgpt.com", start));
        let sessions = vec![("site:chatgpt.com".to_string(), start)];
        assert!(!first_of_session(
            &sessions,
            "site:chatgpt.com",
            start + Duration::from_secs(60)
        ));
        assert!(first_of_session(
            &sessions,
            "site:claude.ai",
            start + Duration::from_secs(60)
        ));
        assert!(first_of_session(
            &sessions,
            "site:chatgpt.com",
            start + SESSION_GAP
        ));
    }

    #[test]
    fn every_dictation_never_suppresses_the_line() {
        let plan = NotePlan::Add {
            app: "claude".into(),
            session: "app:claude".into(),
            line: "Dictated".into(),
            every_dictation: true,
            matched_domain: None,
        };
        let now = Instant::now();
        assert_eq!(
            text_for(&plan, true, "One", now).as_deref(),
            Some("Dictated\n\nOne")
        );
        record_paste("app:claude", now);
        assert_eq!(
            text_for(&plan, true, "Two", now).as_deref(),
            Some("Dictated\n\nTwo")
        );
    }

    #[test]
    fn once_per_session_goes_before_only_the_first_dictation() {
        let session = "app:note-once-test";
        let plan = NotePlan::Add {
            app: "claude".into(),
            session: session.into(),
            line: "Dictated".into(),
            every_dictation: false,
            matched_domain: None,
        };
        let now = Instant::now();
        assert_eq!(text_for(&plan, false, "Into another app", now), None);
        assert_eq!(
            text_for(&plan, true, "Fix the login bug", now).as_deref(),
            Some("Dictated\n\nFix the login bug")
        );
        record_paste(session, now);
        assert_eq!(text_for(&plan, true, "And the tests", now), None);
    }

    #[test]
    fn the_line_goes_only_into_the_app_the_take_started_in() {
        assert!(same_app(" Claude ", "claude"));
        assert!(!same_app("TextEdit", "claude"));
        assert!(!in_app(&NotePlan::Nothing));
    }

    #[test]
    fn a_pin_reads_the_delivery_time_browser_host_and_is_used_once() {
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let generation = crate::recording::queue::test_take().generation();
        let note = AgentNote {
            targets: vec!["chatgpt.com".into()],
            ..on("x")
        };
        let start = AtStart {
            note,
            offered: true,
        };
        let pinned_app = browser("chatgpt.com");
        crate::recording::queue::set_hint(generation, pinned_app.clone());
        pin_take(generation, &pinned_app, start);
        assert_eq!(
            for_take(generation),
            NotePlan::Add {
                app: "google chrome".into(),
                session: "site:chatgpt.com".into(),
                line: "x".into(),
                every_dictation: false,
                matched_domain: Some("chatgpt.com".into()),
            }
        );
        assert_eq!(for_take(generation), NotePlan::Nothing);
        let _ = crate::recording::queue::take_hint(generation);
    }
}

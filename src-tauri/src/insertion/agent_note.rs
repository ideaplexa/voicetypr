//! The note for AI apps (MOI-1279): an opt-in line at the start of the first
//! dictation of a session into an AI app, saying the text was dictated and may
//! hold mis-heard words. Off unless the user turned it on; the line is theirs
//! to edit. While it is off, the first good paste into an AI app offers it
//! once in the pill.
//!
//! A session is one app's run of dictations: it ends after 30 minutes without
//! a dictation pasted into that app, or when Voicetypr quits. The plan comes
//! from the app the take started in and the settings of that moment, pinned at
//! its start; whether the session is new is judged at the take's own delivery.
//! Nothing is inferred from the spoken words, and the line is never logged.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

use crate::writing::{AgentNote, AppCategory, ContextHint};

/// A session ends after this long without a dictation pasted into its app.
pub(crate) const SESSION_GAP: Duration = Duration::from_secs(30 * 60);
/// Set once the pill has offered the note. Not a writing setting, so the
/// settings page cannot write it back.
const OFFERED_KEY: &str = "agent_note_offered";
const PINNED_KEPT: usize = 16;

/// What a take's delivery does about the note, decided at its start.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum NotePlan {
    Nothing,
    /// Start the text with `line` when it is the first of a session in `app`.
    Add {
        app: String,
        line: String,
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
}

struct Pinned {
    generation: u64,
    plan: NotePlan,
}

static PINNED: Mutex<Vec<Pinned>> = Mutex::new(Vec::new());
/// The last pasted dictation per app, by lowercased app name.
static SESSIONS: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

fn plan(note: &AgentNote, offered: bool, take_app: &ContextHint) -> NotePlan {
    let Some(app) = take_app
        .app_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return NotePlan::Nothing;
    };
    if crate::writing::classify(take_app) != AppCategory::AiApps {
        return NotePlan::Nothing;
    }
    if note.enabled {
        return NotePlan::Add {
            app: app.to_lowercase(),
            line: note.line_or_default().to_string(),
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

pub(crate) fn at_start(app: &AppHandle) -> AtStart {
    AtStart {
        note: crate::writing::load_writing_settings(app)
            .map(|settings| settings.agent_note)
            .unwrap_or_default(),
        offered: offered(app),
    }
}

/// Pin what this take does about the note, from the app it started in.
pub(crate) fn pin_take(generation: u64, take_app: &ContextHint, start: AtStart) {
    let plan = plan(&start.note, start.offered, take_app);
    let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    pinned.retain(|take| take.generation != generation);
    if plan == NotePlan::Nothing {
        return;
    }
    pinned.push(Pinned { generation, plan });
    if pinned.len() > PINNED_KEPT {
        pinned.remove(0);
    }
}

/// The take's plan at its own delivery. The pin is used up.
pub(crate) fn for_take(generation: u64) -> NotePlan {
    let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    pinned
        .iter()
        .position(|take| take.generation == generation)
        .map(|index| pinned.remove(index).plan)
        .unwrap_or(NotePlan::Nothing)
}

fn first_of_session(sessions: &[(String, Instant)], app: &str, now: Instant) -> bool {
    sessions
        .iter()
        .find(|(name, _)| name == app)
        .is_none_or(|(_, last)| now.saturating_duration_since(*last) >= SESSION_GAP)
}

/// Whether the app in front right before the paste is the AI app the take
/// started in. The line never goes into another app.
pub(crate) fn in_app(plan: &NotePlan) -> bool {
    let Some(app) = plan.app() else {
        return false;
    };
    active_win_pos_rs::get_active_window()
        .ok()
        .is_some_and(|window| same_app(&window.app_name, app))
}

fn same_app(front: &str, take_app: &str) -> bool {
    front.trim().to_lowercase() == take_app
}

/// The text to paste: the dictation, after the line when it opens a session
/// in the app the take started in.
pub(crate) fn text_for(plan: &NotePlan, in_app: bool, text: &str, now: Instant) -> Option<String> {
    let NotePlan::Add { app, line } = plan else {
        return None;
    };
    let sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    (in_app && first_of_session(&sessions, app, now)).then(|| format!("{line}\n\n{text}"))
}

/// After a good paste: keep the app's session going, or offer the note once.
pub(crate) fn pasted(
    app: &AppHandle,
    generation: u64,
    plan: &NotePlan,
    in_app: bool,
    now: Instant,
) {
    match plan {
        NotePlan::Nothing => {}
        NotePlan::Add { app: take_app, .. } => {
            if in_app {
                record_paste(take_app, now);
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

fn record_paste(app: &str, now: Instant) {
    let mut sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    sessions.retain(|(name, _)| name != app);
    sessions.push((app.to_string(), now));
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

    fn on(line: &str) -> AgentNote {
        AgentNote {
            enabled: true,
            line: line.into(),
        }
    }

    #[test]
    fn the_note_is_off_until_turned_on_and_offered_only_once() {
        let off = AgentNote::default();
        assert!(!off.enabled);
        assert_eq!(
            plan(&off, false, &app("Claude")),
            NotePlan::Offer {
                app: "claude".into()
            }
        );
        assert_eq!(plan(&off, true, &app("Claude")), NotePlan::Nothing);
    }

    #[test]
    fn only_an_ai_app_the_take_started_in_gets_the_note() {
        let mut agent = app("Terminal");
        agent.polish_destination = Some(crate::writing::PolishDestination::AgentPrompt);
        assert_eq!(plan(&on("Dictated"), false, &agent), NotePlan::Nothing);
        for other in ["Slack", "Terminal", "Notes", "Mail"] {
            assert_eq!(plan(&on("Dictated"), false, &app(other)), NotePlan::Nothing);
            assert_eq!(
                plan(&AgentNote::default(), false, &app(other)),
                NotePlan::Nothing
            );
        }
        assert_eq!(
            plan(&on("Dictated"), false, &ContextHint::default()),
            NotePlan::Nothing
        );
        assert_eq!(
            plan(&on("Dictated"), true, &app("ChatGPT")),
            NotePlan::Add {
                app: "chatgpt".into(),
                line: "Dictated".into()
            }
        );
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
    fn the_line_opens_a_session_and_comes_back_after_thirty_quiet_minutes() {
        let start = Instant::now();
        let mut sessions = Vec::new();
        assert!(first_of_session(&sessions, "claude", start));
        sessions.push(("claude".to_string(), start));
        assert!(!first_of_session(
            &sessions,
            "claude",
            start + Duration::from_secs(60)
        ));
        assert!(first_of_session(
            &sessions,
            "chatgpt",
            start + Duration::from_secs(60)
        ));
        assert!(!first_of_session(
            &sessions,
            "claude",
            start + SESSION_GAP - Duration::from_secs(1)
        ));
        assert!(first_of_session(&sessions, "claude", start + SESSION_GAP));
    }

    #[test]
    fn the_note_goes_before_the_dictated_words_on_its_own_line() {
        let plan = NotePlan::Add {
            app: "note-test-app".into(),
            line: "Dictated by voice.".into(),
        };
        let now = Instant::now();
        assert_eq!(text_for(&plan, false, "Into another app", now), None);
        assert_eq!(
            text_for(&plan, true, "Fix the login bug", now).as_deref(),
            Some("Dictated by voice.\n\nFix the login bug")
        );
        record_paste("note-test-app", now);
        assert_eq!(text_for(&plan, true, "And the tests", now), None);
        let offer = NotePlan::Offer {
            app: "note-test-app".into(),
        };
        assert_eq!(text_for(&offer, true, "words", now), None);
        assert_eq!(text_for(&NotePlan::Nothing, true, "words", now), None);
    }

    #[test]
    fn the_line_goes_only_into_the_app_the_take_started_in() {
        assert!(same_app(" Claude ", "claude"));
        assert!(!same_app("TextEdit", "claude"));
        assert!(!in_app(&NotePlan::Nothing));
    }

    #[test]
    fn a_pin_belongs_to_its_own_take_and_is_used_once() {
        let plan = NotePlan::Add {
            app: "claude".into(),
            line: "x".into(),
        };
        PINNED.lock().unwrap().push(Pinned {
            generation: 7_301,
            plan: plan.clone(),
        });
        assert_eq!(for_take(7_302), NotePlan::Nothing);
        assert_eq!(for_take(7_301), plan);
        assert_eq!(for_take(7_301), NotePlan::Nothing);
    }
}

//! Enter after pasting: one Enter after a dictation, so a prompt reaches a
//! chat or AI app with no keyboard touch.
//!
//! It is asked for per app ("Press Enter after pasting" in Per-app styles,
//! off by default) and never inferred from the words. It belongs to the take:
//! when the take starts, the app it was started in and the Enter settings of
//! that moment are pinned; its own delivery uses them and nothing else. Enter
//! is pressed only after Voicetypr posted the paste itself, so never after a
//! clipboard-only fallback, a refused paste or a cancelled take, and only into
//! the take's app, while the window that took the paste is still in front and
//! no key was pressed since. Those are checked again immediately before the
//! key. A terminal gets Enter only from a row naming it. When Enter was due
//! after a good paste but not pressed, the pill says why.
//!
//! The "dictate and send" shortcut marks the take it starts: that take asks
//! for Enter in its app whatever the rows say, with two exceptions the pill
//! reports: a terminal without a row asking for Enter, and a take whose start
//! app is unknown.

use std::sync::Mutex;
use std::time::Duration;

use super::voice_keys::BeforePaste;
use crate::commands::text::PasteOutcome;
use crate::writing::{AppCategory, AppFormattingRule, ContextHint, WritingSettings};

/// Time for the app to take the paste before Enter arrives. Editors that
/// insert pasted text asynchronously would otherwise send without it.
pub(crate) const SETTLE: Duration = Duration::from_millis(150);

/// Whether a take ends with Enter, decided from what was pinned at its start.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum SendRequest {
    Never,
    /// Enter, but only into the app the take was started in.
    Enter {
        app_name: String,
        matched_domain: Option<String>,
    },
    /// Asked for with the shortcut, but refused before the paste for this reason.
    Refused(SendSkipped),
}

/// Why Enter was not pressed after a paste that asked for it. Shown in the pill.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SendSkipped {
    /// A key was pressed after the paste.
    TypedSince,
    /// Another app or window came to the front, or the paste went elsewhere.
    FocusChanged,
    /// The trigger engine is not watching keys, so typing cannot be ruled out.
    NotWatching,
    /// Secure Input, an open menu, a held modifier or the system refused the key.
    KeyFailed,
    /// "Dictate and send" in a terminal without a row asking for Enter.
    Terminal,
    /// "Dictate and send" for a take whose start app is unknown.
    UnknownApp,
}

/// Takes the "dictate and send" shortcut started or stopped, by recording generation.
static SEND_TAKES: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// Mark a take the "dictate and send" shortcut started or stopped.
pub(crate) fn mark_send_take(generation: u64) {
    if crate::recording::queue::is_command(generation) {
        return;
    }
    let mut takes = SEND_TAKES.lock().unwrap_or_else(|e| e.into_inner());
    takes.retain(|take| *take != generation);
    takes.push(generation);
    if takes.len() > PINNED_KEPT {
        takes.remove(0);
    }
}

/// Whether the shortcut started this take; the mark is used up.
fn take_send_mark(generation: u64) -> bool {
    let mut takes = SEND_TAKES.lock().unwrap_or_else(|e| e.into_inner());
    let marked = takes.contains(&generation);
    takes.retain(|take| *take != generation);
    marked
}

/// The Enter rows a take read at its start.
struct PinnedTake {
    generation: u64,
    rules: Vec<AppFormattingRule>,
}

/// A few pinned takes, so takes waiting for delivery keep theirs.
static PINNED: Mutex<Vec<PinnedTake>> = Mutex::new(Vec::new());
const PINNED_KEPT: usize = 16;

/// The Enter rows now, read by the take's start worker before its app lookup.
pub(crate) fn rules_now(app: &tauri::AppHandle) -> Vec<AppFormattingRule> {
    crate::writing::load_writing_settings(app)
        .map(|settings| settings.app_formatting_rules)
        .unwrap_or_default()
}

/// Pin the Enter rows a take read at its start.
pub(crate) fn pin_take(generation: u64, rules: Vec<AppFormattingRule>) {
    pin(PinnedTake { generation, rules });
}

/// The take's start-time rows without consuming them. Delivery decisions that
/// happen before Enter (audio routing) read this; `for_take` still owns the pin.
pub(crate) fn pinned_rules(generation: u64) -> Option<Vec<AppFormattingRule>> {
    PINNED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|take| take.generation == generation)
        .map(|take| take.rules.clone())
}

fn pin(take: PinnedTake) {
    let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
    pinned.retain(|other| other.generation != take.generation);
    pinned.push(take);
    if pinned.len() > PINNED_KEPT {
        pinned.remove(0);
    }
}

/// What the take asks for at its own delivery, in the app the take is for
/// (`writing::take_app`). Enter submits, so it never guesses: a take with no
/// start app (or whose app Secure Input cleared) asks for none. The pinned rows
/// are used up.
pub(crate) fn for_take(generation: u64) -> SendRequest {
    let send_take = take_send_mark(generation);
    let rules = {
        let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
        let index = pinned.iter().position(|take| take.generation == generation);
        index.map(|index| pinned.remove(index).rules)
    };
    let never_guess = || None;
    let app =
        crate::writing::take_app(crate::recording::take::TakeId::new(generation), never_guess);
    decide(app, rules.unwrap_or_default(), send_take)
}

/// `send_take`: the "dictate and send" shortcut started or stopped the take.
fn decide(app: Option<ContextHint>, rules: Vec<AppFormattingRule>, send_take: bool) -> SendRequest {
    let Some(app) = app.filter(|app| app.app_name.is_some()) else {
        return if send_take {
            SendRequest::Refused(SendSkipped::UnknownApp)
        } else {
            SendRequest::Never
        };
    };
    let settings = WritingSettings {
        app_formatting_rules: rules,
        ..WritingSettings::default()
    };
    let mut matched_domain = strongest_enter_domain(&settings, Some(&app));
    if send_take && matched_domain.is_none() {
        matched_domain = builtin_ai_host(&app);
    }
    let enter = SendRequest::Enter {
        app_name: app.app_name.clone().unwrap_or_default(),
        matched_domain,
    };
    if app_wants_enter(&settings, Some(&app)) {
        return enter;
    }
    if !send_take {
        return SendRequest::Never;
    }
    if crate::writing::classify(&app) == AppCategory::Terminal {
        return SendRequest::Refused(SendSkipped::Terminal);
    }
    enter
}

/// Whether the take still has the start app its Enter was decided for.
pub(crate) fn has_start_app(generation: u64) -> bool {
    crate::writing::take_app(crate::recording::take::TakeId::new(generation), || None).is_some()
}

fn builtin_ai_host(app: &ContextHint) -> Option<String> {
    let host = app.browser_host.as_deref()?;
    (crate::writing::browser_site::category_for_host(host) == Some(AppCategory::AiApps))
        .then(|| host.to_lowercase())
}

fn strongest_enter_rules<'a>(
    settings: &'a WritingSettings,
    app: &ContextHint,
) -> Vec<(&'a AppFormattingRule, usize)> {
    let matching: Vec<_> = settings
        .app_formatting_rules
        .iter()
        .filter_map(|rule| {
            crate::writing::app_rules::rule_match_specificity(rule, app)
                .map(|specificity| (rule, specificity))
        })
        .collect();
    let Some(longest) = matching.iter().map(|(_, specificity)| *specificity).max() else {
        return Vec::new();
    };
    matching
        .into_iter()
        .filter(|(_, specificity)| *specificity == longest)
        .collect()
}

fn strongest_enter_domain(settings: &WritingSettings, app: Option<&ContextHint>) -> Option<String> {
    strongest_enter_rules(settings, app?)
        .iter()
        .find_map(|(rule, _)| crate::writing::app_rules::domain_target(&rule.app_name))
}

/// Whether the rows ask for Enter in this app or website. The most specific
/// row decides, on or off; equal-specificity rows must all ask for Enter.
pub(crate) fn app_wants_enter(settings: &WritingSettings, app: Option<&ContextHint>) -> bool {
    let Some(app) = app else {
        return false;
    };
    let strongest = strongest_enter_rules(settings, app);
    !strongest.is_empty() && strongest.iter().all(|(rule, _)| rule.press_enter)
}

/// Whether the window that will take the paste belongs to the take's app.
pub(crate) fn is_take_app(take_app: &str, before: &BeforePaste) -> bool {
    before.focus.is_some()
        && before
            .app_name
            .as_deref()
            .is_some_and(|name| crate::writing::app_rules::same_app_identity(name, take_app))
}

/// Whether nothing happened between the paste and now.
fn unchanged_since(
    before: &BeforePaste,
    now: &BeforePaste,
    watching: bool,
) -> Result<(), SendSkipped> {
    if !watching {
        return Err(SendSkipped::NotWatching);
    }
    if before.focus.is_none() || before.focus != now.focus {
        return Err(SendSkipped::FocusChanged);
    }
    if before.key_downs != now.key_downs {
        return Err(SendSkipped::TypedSince);
    }
    Ok(())
}

/// Presses Enter, calling its argument immediately before the key goes down.
pub(crate) type PressEnter<'a> =
    dyn FnMut(&dyn Fn() -> Result<(), String>) -> Result<(), String> + 'a;

/// The world as seen from the insertion worker, a seam for tests.
pub(crate) struct Keys<'a> {
    /// Fails when the take was cancelled or replaced.
    pub(crate) current: &'a dyn Fn() -> Result<(), String>,
    /// Whether the take still has its start app; Secure Input clears it.
    pub(crate) start_app: &'a dyn Fn() -> bool,
    pub(crate) wait: &'a mut dyn FnMut(Duration),
    /// The front window and key-down count now.
    pub(crate) observe: &'a dyn Fn() -> BeforePaste,
    /// Whether the trigger engine is counting keys now.
    pub(crate) watching: &'a dyn Fn() -> bool,
    /// Live fail-closed check for a website-scoped Enter.
    pub(crate) site_matches: &'a dyn Fn(&str) -> bool,
    /// Presses Enter, calling `ready` immediately before the key goes down
    /// (after any menu or modifier wait), and not pressing when it fails.
    pub(crate) press_enter: &'a mut PressEnter<'a>,
}

/// Press Enter after a paste when `wanted`, the paste went into the take's
/// own app and nothing happened since. `None`: Enter was not due (not wanted,
/// not pasted, or the take was cancelled, which has its own feedback).
/// `Some(Err)`: due but not pressed, or the key may not have gone through.
pub(crate) fn after_paste(
    paste: PasteOutcome,
    wanted: bool,
    in_take_app: bool,
    before: &BeforePaste,
    required_domain: Option<&str>,
    keys: Keys<'_>,
) -> Option<Result<(), SendSkipped>> {
    if !wanted || paste != PasteOutcome::Pasted {
        return None;
    }
    if !in_take_app {
        return Some(Err(SendSkipped::FocusChanged));
    }
    (keys.wait)(SETTLE);
    let refused = std::cell::Cell::new(None);
    let ready_focus = || {
        (keys.current)()?;
        if !(keys.start_app)() {
            refused.set(Some(SendSkipped::UnknownApp));
            return Err("The take's start app was cleared".to_string());
        }
        unchanged_since(before, &(keys.observe)(), (keys.watching)()).map_err(|reason| {
            refused.set(Some(reason));
            "Nothing may happen between the paste and Enter".to_string()
        })
    };
    let ready = || {
        ready_focus()?;
        if let Some(domain) = required_domain {
            if !(keys.site_matches)(domain) {
                refused.set(Some(SendSkipped::FocusChanged));
                return Err("The browser tab changed".to_string());
            }
        }
        Ok(())
    };
    ready_focus().ok();
    if (keys.current)().is_err() {
        return None;
    }
    if let Some(reason) = refused.get() {
        return Some(Err(reason));
    }
    match (keys.press_enter)(&ready) {
        Ok(()) => Some(Ok(())),
        Err(_) if (keys.current)().is_err() => None,
        Err(_) => Some(Err(refused.get().unwrap_or(SendSkipped::KeyFailed))),
    }
}

#[cfg(test)]
mod tests;

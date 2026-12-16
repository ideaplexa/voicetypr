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
    let enter = SendRequest::Enter {
        app_name: app.app_name.clone().unwrap_or_default(),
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

/// Whether the rows ask for Enter in this app. The most specific row decides,
/// on or off: the longest row name that occurs in the app's name, so a row
/// naming the app exactly always wins. A terminal counts only a row naming it
/// exactly, so a row meant for another app never runs a command.
pub(crate) fn app_wants_enter(settings: &WritingSettings, app: Option<&ContextHint>) -> bool {
    let Some(app) = app else {
        return false;
    };
    let Some(app_name) = app
        .app_name
        .as_deref()
        .map(|name| name.trim().to_lowercase())
    else {
        return false;
    };
    let rule_name = |rule: &AppFormattingRule| rule.app_name.trim().to_lowercase();
    let rules = settings
        .app_formatting_rules
        .iter()
        .filter(|rule| !rule_name(rule).is_empty());
    let terminal = crate::writing::classify(app) == AppCategory::Terminal;
    let matching: Vec<_> = rules
        .filter(|rule| {
            let name = rule_name(rule);
            if terminal {
                name == app_name
            } else {
                app_name.contains(&name)
            }
        })
        .collect();
    let Some(longest) = matching.iter().map(|rule| rule_name(rule).len()).max() else {
        return false;
    };
    matching
        .iter()
        .filter(|rule| rule_name(rule).len() == longest)
        .all(|rule| rule.press_enter)
}

/// Whether the window that will take the paste belongs to the take's app.
pub(crate) fn is_take_app(take_app: &str, before: &BeforePaste) -> bool {
    before.focus.is_some()
        && before
            .app_name
            .as_deref()
            .is_some_and(|name| name.trim().to_lowercase() == take_app.trim().to_lowercase())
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
    let ready = || {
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
    ready().ok();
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
mod tests {
    use super::*;
    use crate::ai::prompts::EnhancementPreset;
    use crate::insertion::voice_keys::Focus;
    use std::cell::Cell;

    fn moment(window: &str, key_downs: u64) -> BeforePaste {
        BeforePaste {
            focus: Some(Focus {
                process_id: 7,
                window_id: window.into(),
            }),
            app_name: Some("Claude".into()),
            key_downs,
        }
    }

    fn rule(app_name: &str, enabled: bool, press_enter: bool) -> AppFormattingRule {
        AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: app_name.into(),
            preset: EnhancementPreset::Message,
            enabled,
            press_enter,
        }
    }

    fn app(name: &str) -> ContextHint {
        ContextHint {
            app_name: Some(name.into()),
            ..ContextHint::default()
        }
    }

    fn rules(rules: Vec<AppFormattingRule>) -> WritingSettings {
        WritingSettings {
            app_formatting_rules: rules,
            ..WritingSettings::default()
        }
    }

    /// One delivery as the insertion worker sees it. `timeline` is what each
    /// successive look at the front window returns; `cancel_after` makes the
    /// take stale once that many cancellation checks have passed.
    struct World {
        paste: PasteOutcome,
        wanted: bool,
        in_take_app: bool,
        watching: bool,
        cancel_after: Option<u32>,
        timeline: Vec<BeforePaste>,
        press: Result<(), String>,
        /// Whether the take still has its start app at each successive check.
        start_app: Vec<bool>,
    }

    impl World {
        fn good() -> Self {
            Self {
                paste: PasteOutcome::Pasted,
                wanted: true,
                in_take_app: true,
                watching: true,
                cancel_after: None,
                timeline: vec![moment("1", 40)],
                press: Ok(()),
                start_app: vec![true],
            }
        }

        /// The result, and how many times Enter actually went down.
        fn run(self) -> (Option<Result<(), SendSkipped>>, u32) {
            let checks = Cell::new(0);
            let looks = Cell::new(0);
            let presses = Cell::new(0);
            let current = || {
                checks.set(checks.get() + 1);
                match self.cancel_after {
                    Some(limit) if checks.get() > limit => Err("Dictation discarded".to_string()),
                    _ => Ok(()),
                }
            };
            let observe = || {
                let index = looks.get().min(self.timeline.len() - 1);
                looks.set(looks.get() + 1);
                self.timeline[index].clone()
            };
            let start_checks = Cell::new(0);
            let start_app = || {
                let index = start_checks.get().min(self.start_app.len() - 1);
                start_checks.set(start_checks.get() + 1);
                self.start_app[index]
            };
            let watching = || self.watching;
            let press = self.press.clone();
            let mut press_enter = |ready: &dyn Fn() -> Result<(), String>| {
                ready()?;
                press.clone()?;
                presses.set(presses.get() + 1);
                Ok(())
            };
            let result = after_paste(
                self.paste,
                self.wanted,
                self.in_take_app,
                &moment("1", 40),
                Keys {
                    current: &current,
                    start_app: &start_app,
                    wait: &mut |_| {},
                    observe: &observe,
                    watching: &watching,
                    press_enter: &mut press_enter,
                },
            );
            (result, presses.get())
        }
    }

    #[test]
    fn enter_follows_a_posted_paste_in_the_take_app() {
        assert_eq!(World::good().run(), (Some(Ok(())), 1));
    }

    #[test]
    fn enter_is_never_pressed_when_the_text_did_not_land_by_paste() {
        for paste in [PasteOutcome::LeftInClipboard, PasteOutcome::NoPermission] {
            assert_eq!(
                World {
                    paste,
                    ..World::good()
                }
                .run(),
                (None, 0)
            );
        }
    }

    #[test]
    fn enter_is_never_pressed_when_the_take_did_not_ask_for_it() {
        assert_eq!(
            World {
                wanted: false,
                ..World::good()
            }
            .run(),
            (None, 0)
        );
    }

    #[test]
    fn a_take_cancelled_at_any_point_before_the_key_never_presses_enter() {
        for cancel_after in 0..3 {
            let (result, presses) = World {
                cancel_after: Some(cancel_after),
                ..World::good()
            }
            .run();
            assert_eq!(presses, 0, "cancelled after {cancel_after} checks");
            assert_eq!(result, None);
        }
    }

    #[test]
    fn a_paste_that_landed_in_another_app_than_the_take_started_in_is_not_sent() {
        assert_eq!(
            World {
                in_take_app: false,
                ..World::good()
            }
            .run(),
            (Some(Err(SendSkipped::FocusChanged)), 0)
        );
    }

    #[test]
    fn typing_or_a_window_change_after_the_paste_stops_enter() {
        for (now, reason) in [
            (moment("1", 41), SendSkipped::TypedSince),
            (moment("2", 40), SendSkipped::FocusChanged),
        ] {
            assert_eq!(
                World {
                    timeline: vec![now],
                    ..World::good()
                }
                .run(),
                (Some(Err(reason)), 0)
            );
        }
        assert_eq!(
            World {
                watching: false,
                ..World::good()
            }
            .run(),
            (Some(Err(SendSkipped::NotWatching)), 0)
        );
    }

    #[test]
    fn typing_during_the_wait_before_the_key_is_caught_right_before_it() {
        // Clean after the settle, typed while a menu or modifier wait ran.
        assert_eq!(
            World {
                timeline: vec![moment("1", 40), moment("1", 41)],
                ..World::good()
            }
            .run(),
            (Some(Err(SendSkipped::TypedSince)), 0)
        );
    }

    #[test]
    fn a_take_whose_start_app_secure_input_cleared_is_never_sent() {
        for start_app in [vec![false], vec![true, false]] {
            assert_eq!(
                World {
                    start_app: start_app.clone(),
                    ..World::good()
                }
                .run(),
                (Some(Err(SendSkipped::UnknownApp)), 0),
                "start app at each check: {start_app:?}"
            );
        }
    }

    #[test]
    fn a_refused_key_is_reported_once_and_never_retried() {
        assert_eq!(
            World {
                press: Err("Secure Input is on".into()),
                ..World::good()
            }
            .run(),
            (Some(Err(SendSkipped::KeyFailed)), 0)
        );
    }

    #[test]
    fn the_take_app_is_judged_on_the_window_that_takes_the_paste() {
        let before = moment("1", 40);
        assert!(is_take_app("claude", &before));
        assert!(!is_take_app("Slack", &before));
        assert!(!is_take_app(
            "Claude",
            &BeforePaste {
                focus: None,
                ..before
            }
        ));
    }

    #[test]
    fn only_an_app_with_enter_turned_on_asks_for_it() {
        let settings = rules(vec![
            rule("Slack", true, false),
            rule("claude", false, true),
        ]);
        assert!(app_wants_enter(&settings, Some(&app("Claude"))));
        assert!(!app_wants_enter(&settings, Some(&app("Slack"))));
        assert!(!app_wants_enter(&settings, Some(&app("Notes"))));
        assert!(!app_wants_enter(&settings, None));
        assert!(!app_wants_enter(
            &WritingSettings::default(),
            Some(&app("Claude"))
        ));
    }

    #[test]
    fn a_row_naming_the_app_exactly_decides_even_against_a_looser_row() {
        let settings = rules(vec![rule("Code", true, true), rule("Xcode", true, false)]);
        assert!(!app_wants_enter(&settings, Some(&app("Xcode"))));
        assert!(app_wants_enter(&settings, Some(&app("Visual Studio Code"))));
    }

    #[test]
    fn a_terminal_gets_enter_only_from_a_row_naming_it_exactly() {
        let claude = rules(vec![rule("Claude", true, true)]);
        assert!(!app_wants_enter(&claude, Some(&app("Terminal"))));
        assert!(!app_wants_enter(&claude, Some(&app("Ghostty"))));
        // Rows meant for Alacritty and Telegram must not reach Terminal.
        let loose = rules(vec![rule("al", true, true), rule("Te", true, true)]);
        assert!(!app_wants_enter(&loose, Some(&app("Terminal"))));
        assert!(app_wants_enter(&loose, Some(&app("Telegram"))));
        let iterm = rules(vec![rule("iTerm", true, true)]);
        assert!(!app_wants_enter(&iterm, Some(&app("iTerm2"))));
        let iterm2 = rules(vec![rule("iterm2", true, true)]);
        assert!(app_wants_enter(&iterm2, Some(&app("iTerm2"))));
        let terminal_off = rules(vec![
            rule("Term", true, true),
            rule("Terminal", true, false),
        ]);
        assert!(!app_wants_enter(&terminal_off, Some(&app("Terminal"))));
    }

    #[test]
    fn the_most_specific_row_decides_on_or_off() {
        let settings = rules(vec![rule("i", true, true), rule("Slack", true, false)]);
        assert!(!app_wants_enter(&settings, Some(&app("Slack Insiders"))));
        assert!(app_wants_enter(&settings, Some(&app("Discord"))));
        let tied = rules(vec![rule("Sla", true, true), rule("ack", true, false)]);
        assert!(!app_wants_enter(&tied, Some(&app("Slack"))));
    }

    fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
        crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// A take that started in `name`, with the Enter rows of that moment.
    fn started_in(name: &str, rules: Vec<AppFormattingRule>) -> u64 {
        let generation = crate::recording::queue::test_take().generation();
        crate::recording::queue::set_hint(generation, app(name));
        pin_take(generation, rules);
        generation
    }

    #[test]
    fn a_take_uses_the_app_and_settings_pinned_at_its_start_once() {
        let _lifecycle = lifecycle();
        let claude = started_in("Claude", vec![rule("Claude", true, true)]);
        let slack = started_in("Slack", vec![rule("Claude", true, true)]);
        assert_eq!(for_take(slack), SendRequest::Never);
        assert_eq!(
            for_take(claude),
            SendRequest::Enter {
                app_name: "Claude".into()
            }
        );
        assert_eq!(for_take(claude), SendRequest::Never);
    }

    #[test]
    fn a_take_whose_start_app_was_cleared_never_sends_in_whatever_is_in_front() {
        let _lifecycle = lifecycle();
        let claude_rows = || vec![rule("Claude", true, true)];
        let cleared = started_in("Claude", claude_rows());
        crate::recording::queue::take_hint(cleared);
        assert_eq!(for_take(cleared), SendRequest::Never);
        let shortcut = started_in("Claude", claude_rows());
        crate::recording::queue::take_hint(shortcut);
        mark_send_take(shortcut);
        assert_eq!(
            for_take(shortcut),
            SendRequest::Refused(SendSkipped::UnknownApp)
        );
    }

    fn pinned(name: &str) -> Option<ContextHint> {
        Some(app(name))
    }

    #[test]
    fn dictate_and_send_sends_in_any_app_but_a_terminal_without_a_row_for_it() {
        let enter = |name: &str| SendRequest::Enter {
            app_name: name.into(),
        };
        assert_eq!(decide(pinned("Slack"), vec![], true), enter("Slack"));
        assert_eq!(decide(pinned("Slack"), vec![], false), SendRequest::Never);
        let mut agent = app("Terminal");
        agent.polish_destination = Some(crate::writing::PolishDestination::AgentPrompt);
        assert_eq!(
            decide(Some(agent), vec![], true),
            SendRequest::Refused(SendSkipped::Terminal)
        );
        for terminal in ["Terminal", "Ghostty"] {
            assert_eq!(
                decide(pinned(terminal), vec![], true),
                SendRequest::Refused(SendSkipped::Terminal)
            );
        }
        assert_eq!(
            decide(pinned("Ghostty"), vec![rule("Ghostty", false, true)], true),
            enter("Ghostty")
        );
        assert_eq!(
            decide(None, vec![], true),
            SendRequest::Refused(SendSkipped::UnknownApp)
        );
        assert_eq!(decide(None, vec![], false), SendRequest::Never);
    }

    #[test]
    fn a_send_mark_belongs_to_its_own_take_and_is_used_once() {
        mark_send_take(9_101);
        assert!(!take_send_mark(9_102));
        assert!(take_send_mark(9_101));
        assert!(!take_send_mark(9_101));
    }

    #[test]
    fn a_rule_saved_before_enter_existed_keeps_it_off() {
        let stored = serde_json::json!({
            "app_formatting_rules": [{"app_name": "Claude", "preset": "Message", "enabled": true}]
        });
        let settings: WritingSettings = serde_json::from_value(stored).unwrap();
        assert!(!settings.app_formatting_rules[0].press_enter);
        assert!(!app_wants_enter(&settings, Some(&app("Claude"))));
    }
}

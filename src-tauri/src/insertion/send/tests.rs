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
        style_mode: None,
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
        let site_matches = |_: &str| true;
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
            None,
            Keys {
                current: &current,
                start_app: &start_app,
                wait: &mut |_| {},
                observe: &observe,
                watching: &watching,
                site_matches: &site_matches,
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
            app_name: "Claude".into(),
            matched_domain: None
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
        matched_domain: None,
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

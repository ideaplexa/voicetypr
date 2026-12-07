//! Enter after pasting: one Enter after a dictation, so a prompt reaches a
//! chat or AI app with no keyboard touch.
//!
//! It is asked for per app ("Press Enter after pasting" in Per-app styles,
//! off by default) and never inferred from the words. It belongs to the take:
//! the app the take was started in decides, and Enter goes only into that app
//! at the take's own delivery. Enter is pressed only after Voicetypr posted the
//! paste itself, so never after a clipboard-only fallback, a refused paste or a
//! cancelled take, and only while the window that took the paste is still in
//! front with no key pressed since. A terminal gets Enter only through its own
//! per-app setting, like any other app. When Enter was due after a good paste
//! but not pressed, the pill says why.

use std::time::Duration;

use super::voice_keys::BeforePaste;
use crate::commands::text::PasteOutcome;
use crate::writing::{ContextHint, WritingSettings};

/// Time for the app to take the paste before Enter arrives. Editors that
/// insert pasted text asynchronously would otherwise send without it.
pub(crate) const SETTLE: Duration = Duration::from_millis(150);

/// Whether a take ends with Enter, decided from the app it was started in.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum SendRequest {
    Never,
    /// Enter, but only into the app the take was started in.
    Enter {
        app_name: String,
    },
}

/// Why Enter was not pressed after a paste that asked for it. Shown in the pill.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SendSkipped {
    /// A key was pressed after the paste.
    TypedSince,
    /// Another app or window came to the front.
    FocusChanged,
    /// The trigger engine is not watching keys, so typing cannot be ruled out.
    NotWatching,
    /// Secure Input, an open menu, a held modifier or the system refused the key.
    KeyFailed,
}

/// Whether the app in front asks for Enter after pasting.
pub(crate) fn app_wants_enter(settings: &WritingSettings, app: Option<&ContextHint>) -> bool {
    crate::writing::matching_app_rule(
        settings
            .app_formatting_rules
            .iter()
            .filter(|rule| rule.press_enter),
        app,
    )
    .is_some()
}

/// What a take asks for: Enter when the app it was started in has it on.
pub(crate) fn for_take(settings: &WritingSettings, take_app: Option<&ContextHint>) -> SendRequest {
    match take_app.and_then(|app| app.app_name.as_deref()) {
        Some(app_name) if app_wants_enter(settings, take_app) => SendRequest::Enter {
            app_name: app_name.to_string(),
        },
        _ => SendRequest::Never,
    }
}

/// `for_take` for a finished dictation, from the start app its writing
/// metadata carries. No metadata or no settings means no Enter.
pub(crate) fn for_dictation(
    app: &tauri::AppHandle,
    writing_metadata: Option<&serde_json::Value>,
) -> SendRequest {
    let take_app = writing_metadata
        .and_then(|metadata| metadata.get("context_hint"))
        .and_then(|hint| serde_json::from_value::<ContextHint>(hint.clone()).ok());
    crate::writing::load_writing_settings(app)
        .map(|settings| for_take(&settings, take_app.as_ref()))
        .unwrap_or(SendRequest::Never)
}

/// Whether the app in front is the one the take was started in.
pub(crate) fn is_take_app(take_app: &str, front: Option<&ContextHint>) -> bool {
    front
        .and_then(|front| front.app_name.as_deref())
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

/// The world as seen from the insertion worker, a seam for tests.
pub(crate) struct Keys<'a> {
    /// Fails when the take was cancelled or replaced.
    pub(crate) current: &'a dyn Fn() -> Result<(), String>,
    pub(crate) wait: &'a mut dyn FnMut(Duration),
    /// The front window and key-down count now.
    pub(crate) observe: &'a dyn Fn() -> BeforePaste,
    pub(crate) press_enter: &'a mut dyn FnMut() -> Result<(), String>,
}

/// Press Enter after a paste when `wanted`, the paste went into the take's
/// own app and nothing happened since. `None`: Enter was not due (not wanted,
/// not pasted, or the take was cancelled, which has its own feedback).
/// `Some(Err)`: due but not pressed.
pub(crate) fn after_paste(
    paste: PasteOutcome,
    wanted: bool,
    in_take_app: bool,
    before: &BeforePaste,
    watching: bool,
    keys: Keys<'_>,
) -> Option<Result<(), SendSkipped>> {
    if !wanted || paste != PasteOutcome::Pasted {
        return None;
    }
    if !in_take_app {
        return Some(Err(SendSkipped::FocusChanged));
    }
    (keys.wait)(SETTLE);
    (keys.current)().ok()?;
    if let Err(reason) = unchanged_since(before, &(keys.observe)(), watching) {
        return Some(Err(reason));
    }
    match (keys.press_enter)() {
        Ok(()) => Some(Ok(())),
        Err(_) if (keys.current)().is_err() => None,
        Err(_) => Some(Err(SendSkipped::KeyFailed)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::prompts::EnhancementPreset;
    use crate::insertion::voice_keys::Focus;
    use crate::writing::AppFormattingRule;
    use std::cell::Cell;

    fn moment(window: &str, key_downs: u64) -> BeforePaste {
        BeforePaste {
            focus: Some(Focus {
                process_id: 7,
                window_id: window.into(),
            }),
            key_downs,
        }
    }

    fn rule(app_name: &str, enabled: bool, press_enter: bool) -> AppFormattingRule {
        AppFormattingRule {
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

    /// Runs `after_paste` and counts the Enter presses it made.
    fn run(
        paste: PasteOutcome,
        wanted: bool,
        in_take_app: bool,
        watching: bool,
        cancelled: bool,
        now: BeforePaste,
        press: Result<(), String>,
    ) -> (Option<Result<(), SendSkipped>>, u32) {
        let presses = Cell::new(0);
        let current = || {
            if cancelled {
                Err("Dictation discarded".to_string())
            } else {
                Ok(())
            }
        };
        let mut wait = |_| {};
        let observe = || now.clone();
        let mut press_enter = || {
            presses.set(presses.get() + 1);
            press.clone()
        };
        let result = after_paste(
            paste,
            wanted,
            in_take_app,
            &moment("1", 40),
            watching,
            Keys {
                current: &current,
                wait: &mut wait,
                observe: &observe,
                press_enter: &mut press_enter,
            },
        );
        (result, presses.get())
    }

    #[test]
    fn enter_follows_a_posted_paste_in_an_app_that_asked_for_it() {
        assert_eq!(
            run(
                PasteOutcome::Pasted,
                true,
                true,
                true,
                false,
                moment("1", 40),
                Ok(())
            ),
            (Some(Ok(())), 1)
        );
    }

    #[test]
    fn enter_is_never_pressed_when_the_text_did_not_land_by_paste() {
        for paste in [PasteOutcome::LeftInClipboard, PasteOutcome::NoPermission] {
            assert_eq!(
                run(paste, true, true, true, false, moment("1", 40), Ok(())),
                (None, 0)
            );
        }
    }

    #[test]
    fn enter_is_never_pressed_when_the_app_did_not_ask_for_it() {
        assert_eq!(
            run(
                PasteOutcome::Pasted,
                false,
                true,
                true,
                false,
                moment("1", 40),
                Ok(())
            ),
            (None, 0)
        );
    }

    #[test]
    fn a_cancelled_take_never_presses_enter() {
        assert_eq!(
            run(
                PasteOutcome::Pasted,
                true,
                true,
                true,
                true,
                moment("1", 40),
                Ok(())
            ),
            (None, 0)
        );
    }

    #[test]
    fn enter_waits_for_nothing_to_have_happened_since_the_paste() {
        assert_eq!(
            run(
                PasteOutcome::Pasted,
                true,
                true,
                true,
                false,
                moment("1", 41),
                Ok(())
            ),
            (Some(Err(SendSkipped::TypedSince)), 0)
        );
        assert_eq!(
            run(
                PasteOutcome::Pasted,
                true,
                true,
                true,
                false,
                moment("2", 40),
                Ok(())
            ),
            (Some(Err(SendSkipped::FocusChanged)), 0)
        );
        assert_eq!(
            run(
                PasteOutcome::Pasted,
                true,
                true,
                false,
                false,
                moment("1", 40),
                Ok(())
            ),
            (Some(Err(SendSkipped::NotWatching)), 0)
        );
    }

    #[test]
    fn a_refused_key_is_reported_once_and_never_retried() {
        assert_eq!(
            run(
                PasteOutcome::Pasted,
                true,
                true,
                true,
                false,
                moment("1", 40),
                Err("Secure Input is on".into())
            ),
            (Some(Err(SendSkipped::KeyFailed)), 1)
        );
    }

    #[test]
    fn only_an_app_with_enter_turned_on_asks_for_it() {
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("Slack", true, false), rule("claude", false, true)],
            ..WritingSettings::default()
        };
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
    fn a_terminal_gets_enter_only_from_its_own_setting() {
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("Claude", true, true)],
            ..WritingSettings::default()
        };
        assert!(!app_wants_enter(&settings, Some(&app("Terminal"))));
        assert!(!app_wants_enter(&settings, Some(&app("Ghostty"))));
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("Ghostty", true, true)],
            ..WritingSettings::default()
        };
        assert!(app_wants_enter(&settings, Some(&app("Ghostty"))));
    }

    #[test]
    fn a_paste_that_landed_in_another_app_than_the_take_started_in_is_not_sent() {
        let presses = Cell::new(0);
        let mut press_enter = || {
            presses.set(presses.get() + 1);
            Ok(())
        };
        let result = after_paste(
            PasteOutcome::Pasted,
            true,
            false,
            &moment("1", 40),
            true,
            Keys {
                current: &|| Ok(()),
                wait: &mut |_| {},
                observe: &|| moment("1", 40),
                press_enter: &mut press_enter,
            },
        );
        assert_eq!(
            (result, presses.get()),
            (Some(Err(SendSkipped::FocusChanged)), 0)
        );
    }

    #[test]
    fn the_app_a_take_started_in_decides_whether_it_ends_with_enter() {
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("Claude", true, true)],
            ..WritingSettings::default()
        };
        assert_eq!(
            for_take(&settings, Some(&app("Claude"))),
            SendRequest::Enter {
                app_name: "Claude".into()
            }
        );
        assert_eq!(for_take(&settings, Some(&app("Slack"))), SendRequest::Never);
        assert_eq!(for_take(&settings, None), SendRequest::Never);
        assert!(is_take_app("Claude", Some(&app("claude"))));
        assert!(!is_take_app("Claude", Some(&app("Slack"))));
        assert!(!is_take_app("Claude", None));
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

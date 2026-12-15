use super::held;
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Card,
    Hidden,
    Ready,
    Copying,
    Writing,
    Failed,
}

pub(crate) fn suppressed(generation: u64) {
    if let Some(entry) = held().get_mut(&generation) {
        if entry.recovery == Route::Card {
            entry.recovery = Route::Hidden;
        }
    }
}

/// Drop a suppressed (pill=never) held entry once it no longer needs tray
/// recovery (e.g. saved to History or discarded), leaving visible cards and
/// active tray recovery entries untouched.
pub(crate) fn dismiss_hidden(generation: u64) -> bool {
    let mut entries = held();
    if entries
        .get(&generation)
        .is_some_and(|entry| entry.recovery == Route::Hidden)
    {
        entries.remove(&generation);
        return true;
    }
    false
}

pub(crate) fn offer(app: &AppHandle, generation: u64) {
    if expose(generation) {
        crate::menu::runtime::refresh(app);
        notify(app, generation, "Dictation not saved to History");
    }
}

fn expose(generation: u64) -> bool {
    let mut entries = held();
    let Some(entry) = entries.get_mut(&generation) else {
        return false;
    };
    if entry.recovery != Route::Hidden {
        return false;
    }
    entry.recovery = Route::Ready;
    true
}

fn notify(app: &AppHandle, generation: u64, title: &'static str) {
    let location = if cfg!(target_os = "windows") {
        "system tray"
    } else {
        "menu bar"
    };
    let _ = app
        .notification()
        .builder()
        .title(title)
        .body(format!(
            "Before quitting, open the {location} icon and choose Unsaved Dictation #{generation} → Copy."
        ))
        .show();
}

pub(crate) fn unsaved() -> Vec<(u64, bool)> {
    held()
        .iter()
        .rev()
        .filter_map(|(&generation, entry)| match entry.recovery {
            Route::Ready | Route::Copying | Route::Writing => Some((generation, false)),
            Route::Failed => Some((generation, true)),
            Route::Hidden | Route::Card => None,
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Discarded,
    AlreadyWriting,
    Copy(u64),
    Busy(u64),
}

fn claim(action: &str) -> Option<Action> {
    let (verb, id) = action.split_once('_')?;
    let generation = id.parse().ok()?;
    let mut entries = held();
    let copying = entries
        .values()
        .any(|e| matches!(e.recovery, Route::Copying | Route::Writing));
    let entry = entries.get_mut(&generation)?;
    match (verb, entry.recovery) {
        ("discard", Route::Ready | Route::Failed | Route::Copying) => {
            entries.remove(&generation);
            Some(Action::Discarded)
        }
        ("discard", Route::Writing) => Some(Action::AlreadyWriting),
        ("copy", Route::Ready | Route::Failed) => {
            if copying {
                entry.recovery = Route::Failed;
                return Some(Action::Busy(generation));
            }
            entry.recovery = Route::Copying;
            Some(Action::Copy(generation))
        }
        _ => None,
    }
}

pub(crate) fn handle(app: &AppHandle, action: &str) {
    match claim(action) {
        Some(Action::Discarded) => crate::menu::runtime::refresh(app),
        Some(Action::AlreadyWriting) => {
            let _ = app
                .notification()
                .builder()
                .title("Copy already started")
                .body("It’s too late to cancel this copy.")
                .show();
        }
        Some(Action::Busy(generation)) => {
            crate::menu::runtime::refresh(app);
            notify(app, generation, "Another copy is in progress");
        }
        Some(Action::Copy(generation)) => {
            // Reserve before dispatch so Quit cannot drain past this writer.
            let delivery = app
                .state::<crate::AppState>()
                .update_handoff
                .admit_clipboard();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let copied = tokio::task::spawn_blocking(move || {
                    let Ok(_delivery) = delivery else {
                        return false;
                    };
                    pending_text(generation).is_some_and(|text| {
                        crate::commands::text::copy_held_text(text, || seal(generation))
                    })
                })
                .await
                .unwrap_or(false);
                if finish_copy(generation, copied) {
                    crate::menu::runtime::refresh(&app);
                    if !copied {
                        notify(&app, generation, "Couldn’t copy the unsaved dictation");
                    }
                }
            });
        }
        None => {}
    }
}

fn pending_text(generation: u64) -> Option<String> {
    held()
        .get(&generation)
        .filter(|entry| entry.recovery == Route::Copying)
        .map(|entry| entry.text.clone())
}

fn seal(generation: u64) -> bool {
    let mut entries = held();
    let Some(entry) = entries.get_mut(&generation) else {
        return false;
    };
    if entry.recovery != Route::Copying {
        return false;
    }
    entry.recovery = Route::Writing;
    true
}

fn finish_copy(generation: u64, copied: bool) -> bool {
    let mut entries = held();
    let Some(entry) = entries.get_mut(&generation) else {
        return false;
    };
    if !matches!(entry.recovery, Route::Copying | Route::Writing) {
        return false;
    }
    if copied {
        entries.remove(&generation);
    } else {
        entry.recovery = Route::Failed;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::queue::HeldText;

    #[test]
    fn only_the_claimed_take_can_be_copied_and_discard_wins_over_failure() {
        let first = u64::MAX - 501;
        let second = first + 1;
        for generation in [first, second] {
            held().insert(
                generation,
                HeldText {
                    text: generation.to_string(),
                    app_name: String::new(),
                    icon_key: None,
                    recovery: Route::Card,
                },
            );
            assert_eq!(claim(&format!("copy_{generation}")), None);
            assert!(!expose(generation));
            suppressed(generation);
            assert!(super::super::take_held(generation).is_none());
            assert!(expose(generation));
            assert!(super::super::take_held(generation).is_none());
            assert!(!expose(generation));
        }
        let copy = format!("copy_{first}");
        assert_eq!(claim(&copy), Some(Action::Copy(first)));
        assert_eq!(claim(&copy), None);
        assert_eq!(claim(&format!("copy_{second}")), Some(Action::Busy(second)));
        assert_eq!(pending_text(first), Some(first.to_string()));
        assert!(finish_copy(first, false));
        assert!(unsaved().contains(&(first, true)));
        assert_eq!(claim(&copy), Some(Action::Copy(first)));
        assert_eq!(claim(&format!("discard_{first}")), Some(Action::Discarded));
        assert_eq!(pending_text(first), None);
        assert!(!seal(first));
        assert!(!finish_copy(first, false));
        assert_eq!(claim(&copy), None);
        assert_eq!(claim(&format!("copy_{second}")), Some(Action::Copy(second)));
        assert_eq!(pending_text(second), Some(second.to_string()));
        assert!(seal(second));
        assert!(super::super::take_held(second).is_none());
        assert_eq!(
            claim(&format!("discard_{second}")),
            Some(Action::AlreadyWriting)
        );
        assert!(finish_copy(second, false));
        assert_eq!(claim(&format!("copy_{second}")), Some(Action::Copy(second)));
        assert!(seal(second));
        assert!(finish_copy(second, true));
        assert!(!held().contains_key(&second));
    }

    #[test]
    fn dismiss_hidden_drops_only_suppressed_entries_and_preserves_cards_and_tray_recovery() {
        let hidden = u64::MAX - 510;
        let card = hidden + 1;
        let ready = hidden + 2;
        for (generation, recovery) in [
            (hidden, Route::Hidden),
            (card, Route::Card),
            (ready, Route::Ready),
        ] {
            held().insert(
                generation,
                HeldText {
                    text: format!("text-{generation}"),
                    app_name: String::new(),
                    icon_key: None,
                    recovery,
                },
            );
        }
        assert!(dismiss_hidden(hidden));
        assert!(!held().contains_key(&hidden));
        assert!(!dismiss_hidden(hidden));

        assert!(!dismiss_hidden(card));
        assert!(held().contains_key(&card));

        assert!(!dismiss_hidden(ready));
        assert!(held().contains_key(&ready));

        // Cleanup test entries.
        let mut entries = held();
        entries.remove(&card);
        entries.remove(&ready);
    }
}

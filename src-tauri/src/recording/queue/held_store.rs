use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use tauri::AppHandle;

use super::core::{HeldReason, Verdict};
use super::delivery::destination_verdict;
use super::recovery;
use super::state::with_record;

/// The take's window left the front at the paste itself: its text is held for
/// Paste here, nothing was pasted or copied.
pub(crate) fn hold_at_paste(app: &AppHandle, generation: u64, text: String, reason: HeldReason) {
    hold(app, generation, text);
    let held = crate::outcome::Outcome::Held(crate::outcome::Held { reason });
    crate::outcome::present(app, crate::outcome::Scope::take(generation), held);
}

/// Why this take's text must be held instead of pasted, if it must.
pub(crate) fn held_reason(generation: u64, pasting: bool) -> Option<HeldReason> {
    match destination_verdict(generation) {
        Verdict::Hold(reason) if pasting => Some(reason),
        _ => None,
    }
}

pub(crate) struct HeldText {
    pub(super) text: String,
    pub(super) app_name: String,
    pub(super) icon_key: Option<String>,
    pub(super) recovery: recovery::Route,
}

static HELD: Mutex<BTreeMap<u64, HeldText>> = Mutex::new(BTreeMap::new());

pub(super) fn held() -> MutexGuard<'static, BTreeMap<u64, HeldText>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keep a take's text in memory for its card or session-only tray recovery.
pub(crate) fn hold(app: &AppHandle, generation: u64, text: String) {
    let destination = with_record(generation, |r| r.destination.clone()).unwrap_or_default();
    let icon_key = destination.icon_key.or_else(|| {
        destination
            .process_path
            .as_deref()
            .and_then(|path| crate::pill::icons::register(app, std::path::Path::new(path)))
    });
    held().insert(
        generation,
        HeldText {
            text,
            app_name: destination.app_name.unwrap_or_default(),
            icon_key,
            recovery: recovery::Route::Card,
        },
    );
    log::info!("take {generation} held");
}

/// The app a held take was started in, for its card only.
pub(crate) fn held_app(generation: u64) -> Option<(String, Option<String>)> {
    held()
        .get(&generation)
        .map(|h| (h.app_name.clone(), h.icon_key.clone()))
}

pub(crate) fn take_held(generation: u64) -> Option<String> {
    take_held_entry(generation).map(|h| h.text)
}

pub(super) fn take_held_entry(generation: u64) -> Option<HeldText> {
    let mut entries = held();
    if entries.get(&generation)?.recovery != recovery::Route::Card {
        return None;
    }
    entries.remove(&generation)
}

pub(super) fn restore_held(generation: u64, entry: HeldText) {
    held().insert(generation, entry);
}

#[cfg(test)]
pub(crate) fn test_hold(generation: u64) {
    restore_held(
        generation,
        HeldText {
            text: String::new(),
            app_name: "App".into(),
            icon_key: None,
            recovery: recovery::Route::Card,
        },
    );
}

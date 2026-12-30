use crate::recording::island::{BlockedKind, IslandAction};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};
use tauri::AppHandle;
use tauri_plugin_store::StoreExt;
#[derive(Default)]
struct Status {
    started: Option<Instant>,
    blocked: Option<(BlockedKind, IslandAction)>,
    revision: u64,
}
static STATUS: Mutex<Status> = Mutex::new(Status {
    started: None,
    blocked: None,
    revision: 0,
});
static STATUS_ITEM: Mutex<Option<Arc<tauri::menu::MenuItem<tauri::Wry>>>> = Mutex::new(None);
pub fn install(menu: &tauri::menu::Menu<tauri::Wry>) {
    let item = menu
        .get("status")
        .and_then(|i| i.as_menuitem().cloned())
        .map(Arc::new);
    let old = {
        let mut slot = STATUS_ITEM.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *slot, item)
    };
    // Native item lookup AND destruction must happen outside our mutex.
    drop(old);
}
pub fn refresh(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = crate::commands::settings::update_tray_menu(app).await;
    });
}
pub fn blocked(app: &AppHandle, kind: BlockedKind, action: IslandAction) {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).blocked = Some((kind, action));
    refresh(app);
}
/// The last dictation's blocker, if none has started since.
pub(super) fn last_blocker() -> Option<(BlockedKind, IslandAction)> {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).blocked
}
pub fn clear_blocked() {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).blocked = None;
}
/// Read the live blocker while replay drains, without emitting under this lock.
pub(crate) fn with_blocked_kind<T>(work: impl FnOnce(Option<BlockedKind>) -> T) -> T {
    let status = STATUS.lock().unwrap_or_else(|e| e.into_inner());
    work(status.blocked.map(|(kind, _)| kind))
}
/// Seconds the take on the mic has been recording.
pub(super) fn recording_seconds() -> Option<u64> {
    let status = STATUS.lock().unwrap_or_else(|e| e.into_inner());
    status.started.map(|t| t.elapsed().as_secs())
}
pub(super) fn problem(kind: BlockedKind) -> &'static str {
    match kind {
        BlockedKind::LicenseCheckFailed => "License check failed",
        BlockedKind::LicenseVerifyRequired => "License verification required",
        BlockedKind::TrialEnded => "Trial ended",
        BlockedKind::TrialNotStarted => "Trial not started",
        BlockedKind::NoEngine => "No engine available",
        BlockedKind::CloudKeyMissing => "Cloud key missing",
        BlockedKind::CloudKeyRejected => "Cloud key rejected",
        BlockedKind::SonioxStorageFull => "Soniox storage full",
        BlockedKind::DiskFull => "Disk full",
        BlockedKind::MicPermissionDenied => "Microphone access is off",
        BlockedKind::MicMissing => "Microphone missing",
        BlockedKind::MicBusy => "Microphone busy",
        BlockedKind::MicFailed => "Couldn't start the microphone",
        BlockedKind::AccessibilityOff => "Accessibility permission needed",
        BlockedKind::StartingUp => "Starting up",
    }
}
pub fn recording_changed(app: &AppHandle, state: crate::RecordingState) {
    let (changed, revision) = {
        let mut status = STATUS.lock().unwrap_or_else(|e| e.into_inner());
        if state == crate::RecordingState::Starting {
            status.blocked = None;
        }
        let recording = state == crate::RecordingState::Recording;
        if recording == status.started.is_some() {
            return;
        }
        status.revision += 1;
        status.started = recording.then(Instant::now);
        if recording {
            status.blocked = None;
        }
        (recording, status.revision)
    };
    refresh(app);
    if changed {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                {
                    let status = STATUS.lock().unwrap_or_else(|e| e.into_inner());
                    if status.revision != revision || status.started.is_none() {
                        return;
                    }
                }
                let captured = STATUS_ITEM
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if app
                    .run_on_main_thread(move || {
                        update_recording_label(
                            &STATUS,
                            &STATUS_ITEM,
                            revision,
                            captured,
                            |item, text| {
                                let _ = item.set_text(text);
                            },
                        );
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
    }
}
/// Runs on main: reject a stopped take or replaced menu before calling native
/// code. Arc identity distinguishes different installs of the same "status" id.
fn update_recording_label<T>(
    status: &Mutex<Status>,
    item: &Mutex<Option<Arc<T>>>,
    revision: u64,
    captured: Option<Arc<T>>,
    set_text: impl FnOnce(Arc<T>, String),
) -> bool {
    let Some(captured) = captured else {
        return false;
    };
    let text = {
        let status = status.lock().unwrap_or_else(|e| e.into_inner());
        if status.revision != revision {
            return false;
        }
        let Some(started) = status.started else {
            return false;
        };
        super::model::recording_label(started.elapsed().as_secs())
    };
    let current = {
        let item = item.lock().unwrap_or_else(|e| e.into_inner());
        item.as_ref()
            .is_some_and(|item| Arc::ptr_eq(item, &captured))
    };
    if !current {
        return false;
    }
    // Windows menu APIs synchronously marshal to the UI thread. That thread
    // may itself need STATUS or STATUS_ITEM: never hold either across this call.
    set_text(captured, text);
    true
}
pub fn shortcut_text(app: &AppHandle) -> String {
    let primary = crate::commands::shortcuts::get_effective_primary_shortcut(app.clone()).ok();
    let ptt = app.store("settings").ok().and_then(|store| {
        let hold = store
            .get("recording_mode")
            .and_then(|v| v.as_str().map(str::to_owned))
            .as_deref()
            == Some("push_to_talk");
        let separate = store
            .get("use_different_ptt_key")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        (hold && separate)
            .then(|| {
                store
                    .get("ptt_hotkey")
                    .and_then(|v| v.as_str().map(str::to_owned))
            })
            .flatten()
            .filter(|s| !s.trim().is_empty())
    });
    let raw = ptt
        .or_else(|| {
            primary.and_then(|p| {
                p.hotkey.or_else(|| {
                    p.binding.map(|b| {
                        if !b.shortcut.is_empty() {
                            b.shortcut
                        } else if let Some(modifier) = b.modifier {
                            format!("{:?} {:?}", modifier.side, modifier.modifier)
                        } else {
                            "Recording shortcut".into()
                        }
                    })
                })
            })
        })
        .unwrap_or_else(|| {
            if cfg!(target_os = "windows") {
                "Ctrl+Space"
            } else {
                "Alt+Space"
            }
            .into()
        });
    if cfg!(target_os = "macos") {
        raw.replace("CommandOrControl", "⌘")
            .replace("CmdOrCtrl", "⌘")
            .replace("Command", "⌘")
            .replace("Meta", "⌘")
            .replace("Control", "⌃")
            .replace("Ctrl", "⌃")
            .replace("Alt", "⌥")
            .replace("Shift", "⇧")
            .replace('+', "")
    } else {
        raw.replace("CommandOrControl", "Ctrl")
            .replace("CmdOrCtrl", "Ctrl")
            .replace("Control", "Ctrl")
    }
}

#[cfg(test)]
mod tests;

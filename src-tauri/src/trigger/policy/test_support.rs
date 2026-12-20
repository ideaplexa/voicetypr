use super::*;
use crate::commands::shortcuts::{ModifierSpec, ShortcutTrigger};

pub(super) fn combo(shortcut: &str) -> RecordingShortcut {
    RecordingShortcut::Combo {
        shortcut: shortcut.to_string(),
    }
}

pub(super) fn lone(gesture: Gesture) -> RecordingShortcut {
    RecordingShortcut::LoneModifier {
        modifier: ModifierKind::Alt,
        side: SideKind::Right,
        gesture,
    }
}

pub(super) fn reason(verdict: Verdict) -> Option<RefusalReason> {
    match verdict {
        Verdict::Ok => None,
        Verdict::Refused { reason, .. } => Some(reason),
    }
}

pub(super) fn lone_binding(id: &str, trigger_kind: TriggerKind) -> ShortcutBinding {
    let hold = trigger_kind == TriggerKind::ModifierHold;
    ShortcutBinding {
        id: id.to_string(),
        action: if hold {
            ShortcutAction::HoldToRecord
        } else {
            ShortcutAction::ToggleRecording
        },
        shortcut: String::new(),
        trigger: if hold {
            ShortcutTrigger::Hold
        } else {
            ShortcutTrigger::Pressed
        },
        enabled: true,
        allow_risky_combo: false,
        trigger_kind,
        modifier: Some(ModifierSpec {
            modifier: ModifierKind::Alt,
            side: SideKind::Right,
        }),
    }
}

pub(super) fn keys(
    hotkey: &str,
    mode: &str,
    separate_ptt: bool,
    ptt: Option<&str>,
) -> RecordingKeys {
    RecordingKeys {
        hotkey: hotkey.to_string(),
        recording_mode: mode.to_string(),
        use_different_ptt_key: separate_ptt,
        ptt_hotkey: ptt.map(str::to_string),
        bindings: Vec::new(),
        unreadable_rows: 0,
    }
}

pub(super) fn mock_app() -> (tauri::App<tauri::test::MockRuntime>, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    (app, root)
}

/// Makes the store's file and folder read-only so the next save fails.
#[cfg(unix)]
pub(super) fn fail_saves(root: &std::path::Path, failing: bool) {
    use std::os::unix::fs::PermissionsExt;
    let file = root.join("settings");
    let (file_mode, dir_mode) = if failing {
        (0o400, 0o500)
    } else {
        (0o600, 0o700)
    };
    if file.exists() {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(file_mode)).unwrap();
    }
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(dir_mode)).unwrap();
}

#[cfg(unix)]
pub(super) fn on_disk(root: &std::path::Path, key: &str) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(root.join("settings")).unwrap();
    serde_json::from_str::<serde_json::Value>(&text)
        .unwrap()
        .get(key)
        .cloned()
}

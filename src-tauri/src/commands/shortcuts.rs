mod action_effects;
mod definitions;
mod lifecycle;
mod model;
mod primary;
mod settings_commands;
mod storage;
mod validation;

#[allow(unused_imports)]
pub use crate::commands::key_normalizer::is_single_key_shortcut;

#[allow(unused_imports)]
pub use action_effects::{
    latest_copyable_transcription_text, next_ai_enabled,
    should_normalize_preset_to_clean_on_enable, toggle_ai_formatting,
};
#[allow(unused_imports)]
pub use definitions::list_shortcut_actions;
#[allow(unused_imports)]
pub use model::ShortcutActionDefinition;
#[allow(unused_imports)]
pub use model::{
    ExistingShortcutStrings, ModifierKind, ModifierSpec, ShortcutAction, ShortcutBinding,
    ShortcutSettings, ShortcutTrigger, SideKind, TriggerKind,
};
#[allow(unused_imports)]
pub use primary::{
    get_effective_primary_shortcut, set_primary_recording_shortcut, EffectivePrimaryShortcut,
    PrimaryShortcutKind, PrimaryShortcutMode, SetPrimaryRecordingShortcutRequest,
};
#[allow(unused_imports)]
pub use settings_commands::{get_shortcut_settings, update_shortcut_settings};
#[allow(unused_imports)]
pub use validation::MAX_SINGLE_KEY_BINDINGS;

#[allow(unused_imports)]
pub(crate) use model::{
    hold_shortcut_transition, pressed_shortcut_should_run, CustomHoldTransition,
};
#[allow(unused_imports)]
pub(crate) use primary::{
    active_native_primary, effective_primary, next_primary_keys, save_primary_recording_shortcut,
    sync_runtime_recording_mode, FALLBACK_PRIMARY,
};
#[allow(unused_imports)]
pub(crate) use settings_commands::save_shortcut_settings;
#[allow(unused_imports)]
pub(crate) use storage::LoadedShortcutSettings;
#[allow(unused_imports)]
pub(crate) use storage::{
    decode_shortcut_settings_value, disable_stored_binding, load_shortcut_settings,
    read_shortcut_settings, stored_shortcut_value, stored_unreadable_rows, SHORTCUT_BINDINGS_KEY,
};
#[allow(unused_imports)]
pub(crate) use validation::validate_shortcut_settings_keeping;

#[cfg(test)]
#[allow(unused_imports)]
pub use validation::{normalized_custom_shortcut_conflict, validate_shortcut_settings};

#[cfg(test)]
use crate::AppState;
#[cfg(test)]
use definitions::shortcut_action_definitions;
#[cfg(test)]
use keytrigger::KeyPhase;
#[cfg(test)]
use lifecycle::rebuild_after_shortcut_save;
#[cfg(test)]
use primary::replace_primary;
#[cfg(test)]
use tauri::Manager;
#[cfg(test)]
use tauri_plugin_store::StoreExt;

#[cfg(test)]
mod hold_ownership_tests;

#[cfg(test)]
mod save_outcome_tests;

#[cfg(test)]
mod dictate_and_send_tests;

#[cfg(test)]
mod primary_replacement_tests;

#[test]
fn command_mode_is_an_unbound_pressed_combo() {
    assert!(ShortcutSettings::default().bindings.is_empty());
    assert!(shortcut_action_definitions()
        .iter()
        .any(|d| d.action == ShortcutAction::CommandMode && !d.allows_single_key));
    let mut b:ShortcutBinding=serde_json::from_value(serde_json::json!({"action":"command_mode","shortcut":"Control+Alt+S","id":"command","trigger":"pressed","enabled":true,"allow_risky_combo":false})).unwrap();
    assert_eq!(serde_json::to_value(&b).unwrap()["action"], "command_mode");
    let valid = |b: &ShortcutBinding| {
        validate_shortcut_settings(
            ShortcutSettings {
                bindings: vec![b.clone()],
            },
            &Default::default(),
        )
        .is_ok()
    };
    assert!(valid(&b));
    b.trigger = ShortcutTrigger::Hold;
    assert!(!valid(&b));
    b.trigger = ShortcutTrigger::Pressed;
    b.trigger_kind = TriggerKind::IsolatedTap;
    assert!(!valid(&b));
}

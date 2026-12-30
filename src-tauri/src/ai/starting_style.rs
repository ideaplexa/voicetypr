//! The Polish style a new user picked in onboarding ("What will you mostly
//! dictate?"). It waits in settings until Polish first turns on, becomes the
//! Default style then, and is cleared so later changes follow Settings.
use crate::ai::prompts::{migrate_preset_str, EnhancementOptions, EnhancementPreset};
use tauri_plugin_store::Store;

pub(crate) const KEY: &str = "starting_polish_style";

/// A stored starting style, if it names a Polish style; anything else is dropped.
pub(crate) fn normalize(stored: Option<&str>) -> Option<String> {
    let preset = migrate_preset_str(stored?, true);
    preset
        .requires_ai_formatting()
        .then(|| {
            serde_json::to_value(preset)
                .ok()?
                .as_str()
                .map(str::to_owned)
        })
        .flatten()
}

fn enabled_preset(starting: Option<&str>, saved: Option<&str>) -> EnhancementPreset {
    normalize(starting)
        .or_else(|| normalize(saved))
        .map(|name| migrate_preset_str(&name, true))
        .unwrap_or(EnhancementPreset::CleanDictation)
}

/// Global Polish options while Polish is on: the starting style once, else the
/// style already chosen (it outlives turning Polish off), else Clean.
pub(crate) fn take_enabled_options<R: tauri::Runtime>(store: &Store<R>) -> EnhancementOptions {
    let options = enabled_options(store);
    store.delete(KEY);
    options
}

pub(crate) fn enabled_options<R: tauri::Runtime>(store: &Store<R>) -> EnhancementOptions {
    let starting = store.get(KEY);
    let saved = store.get("enhancement_options");
    EnhancementOptions {
        preset: enabled_preset(
            starting.as_ref().and_then(|value| value.as_str()),
            saved
                .as_ref()
                .and_then(|value| value.get("preset"))
                .and_then(|preset| preset.as_str()),
        ),
    }
}

/// Only a configured and enabled user provider can run Polish.
#[derive(serde::Serialize, Debug, PartialEq, Eq)]
pub struct PolishStatus {
    /// The next dictation will be polished.
    will_run: bool,
    own_provider_ready: bool,
    own_provider_enabled: bool,
    builtin_enabled: bool,
    builtin: crate::ai::builtin::Availability,
}

fn status(own_provider_ready: bool, own_provider_enabled: bool) -> PolishStatus {
    use crate::ai::builtin::Availability;
    PolishStatus {
        will_run: own_provider_ready && own_provider_enabled,
        own_provider_ready,
        own_provider_enabled,
        builtin_enabled: false,
        builtin: if own_provider_ready {
            Availability::OwnProvider
        } else {
            Availability::NoAccess
        },
    }
}

#[tauri::command]
pub async fn polish_status(app: tauri::AppHandle) -> Result<PolishStatus, String> {
    use tauri_plugin_store::StoreExt;
    let own_provider_ready = crate::commands::ai::has_ai_model_and_key(&app)?;
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let own_provider_enabled = store
        .get("ai_enabled")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    Ok(status(own_provider_ready, own_provider_enabled))
}

#[tauri::command]
pub async fn polish_can_run(app: tauri::AppHandle) -> Result<bool, String> {
    Ok(polish_status(app).await?.will_run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polish_requires_an_enabled_user_provider() {
        for ready in [true, false] {
            for enabled in [true, false] {
                let state = status(ready, enabled);
                assert_eq!(state.will_run, ready && enabled);
                assert!(!state.builtin_enabled);
            }
        }
    }

    #[test]
    fn polish_starts_in_the_style_picked_during_onboarding() {
        for (picked, style) in [
            ("Message", EnhancementPreset::Message),
            ("Code", EnhancementPreset::Code),
            ("Writing", EnhancementPreset::Writing),
        ] {
            assert_eq!(enabled_preset(Some(picked), None), style);
            assert_eq!(enabled_preset(Some(picked), Some("Notes")), style);
        }
    }

    #[test]
    fn polish_turns_back_on_in_the_style_already_chosen() {
        assert_eq!(
            enabled_preset(None, Some("Message")),
            EnhancementPreset::Message
        );
        assert_eq!(
            enabled_preset(Some("nonsense"), Some("Code")),
            EnhancementPreset::Code
        );
    }

    #[test]
    fn without_a_usable_pick_polish_starts_clean() {
        assert_eq!(
            enabled_preset(None, None),
            EnhancementPreset::CleanDictation
        );
        assert_eq!(
            enabled_preset(Some("PersonalDictation"), Some("PersonalDictation")),
            EnhancementPreset::CleanDictation
        );
        assert_eq!(
            enabled_preset(Some("nonsense"), Some("nonsense")),
            EnhancementPreset::CleanDictation
        );
    }

    #[test]
    fn only_polish_style_names_are_saved() {
        assert_eq!(normalize(Some("Message")).as_deref(), Some("Message"));
        assert_eq!(normalize(Some("PersonalDictation")), None);
        assert_eq!(normalize(Some("")), None);
        assert_eq!(normalize(None), None);
    }
}

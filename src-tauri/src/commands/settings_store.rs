//! Store adapters for settings with distinct persistence rules.
use serde_json::json;

pub(crate) fn load_own_parakeet_v3<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> bool {
    store
        .get("labs_own_parakeet_v3")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

pub(crate) fn load_own_nano_metal<R: tauri::Runtime>(store: &tauri_plugin_store::Store<R>) -> bool {
    store
        .get(crate::parakeet::nano_metal::FLAG)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

pub(crate) fn load_parakeet_vocabulary_bias<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> bool {
    store
        .get("labs_parakeet_vocabulary_bias")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

pub(super) fn load_polish_context<R: tauri::Runtime>(store: &tauri_plugin_store::Store<R>) -> bool {
    store
        .get("polish_context_enabled")
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

pub(super) fn save_polish_context<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    enabled: bool,
) {
    store.set("polish_context_enabled", json!(enabled));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::settings::{persist_generic_settings, Settings};

    #[tokio::test]
    async fn own_parakeet_defaults_off_and_generic_persistence_keeps_manual_opt_in() {
        let defaults = Settings::default();
        assert!(!defaults.labs_own_parakeet_v3);
        let mut old_payload = serde_json::to_value(defaults).unwrap();
        old_payload
            .as_object_mut()
            .unwrap()
            .remove("labs_own_parakeet_v3");
        let old_settings: Settings = serde_json::from_value(old_payload).unwrap();
        assert!(!old_settings.labs_own_parakeet_v3);

        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
                .disable_auto_save()
                .build()
                .unwrap();
        assert!(!load_own_parakeet_v3(&store));
        store.set("labs_own_parakeet_v3", json!("true"));
        assert!(!load_own_parakeet_v3(&store));
        store.set("labs_own_parakeet_v3", json!(true));
        persist_generic_settings(&store).await.unwrap();
        store.reload_ignore_defaults().unwrap();
        assert!(load_own_parakeet_v3(&store));
    }

    #[tokio::test]
    async fn own_nano_metal_defaults_off_and_generic_persistence_keeps_manual_opt_in() {
        let defaults = Settings::default();
        assert!(!defaults.labs_own_nano_metal);
        let mut old_payload = serde_json::to_value(defaults).unwrap();
        old_payload
            .as_object_mut()
            .unwrap()
            .remove("labs_own_nano_metal");
        let old_settings: Settings = serde_json::from_value(old_payload).unwrap();
        assert!(!old_settings.labs_own_nano_metal);

        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
                .disable_auto_save()
                .build()
                .unwrap();
        assert!(!load_own_nano_metal(&store));
        store.set("labs_own_nano_metal", json!("true"));
        assert!(!load_own_nano_metal(&store));
        store.set("labs_own_nano_metal", json!(true));
        persist_generic_settings(&store).await.unwrap();
        store.reload_ignore_defaults().unwrap();
        assert!(load_own_nano_metal(&store));
    }

    #[tokio::test]
    async fn vocabulary_bias_defaults_off_and_generic_persistence_keeps_manual_opt_in() {
        let defaults = Settings::default();
        assert!(!defaults.labs_parakeet_vocabulary_bias);
        let mut old_payload = serde_json::to_value(defaults).unwrap();
        old_payload
            .as_object_mut()
            .unwrap()
            .remove("labs_parakeet_vocabulary_bias");
        let old_settings: Settings = serde_json::from_value(old_payload).unwrap();
        assert!(!old_settings.labs_parakeet_vocabulary_bias);

        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
                .disable_auto_save()
                .build()
                .unwrap();
        assert!(!load_parakeet_vocabulary_bias(&store));
        store.set("labs_parakeet_vocabulary_bias", json!("true"));
        assert!(!load_parakeet_vocabulary_bias(&store));
        store.set("labs_parakeet_vocabulary_bias", json!(true));
        persist_generic_settings(&store).await.unwrap();
        store.reload_ignore_defaults().unwrap();
        assert!(load_parakeet_vocabulary_bias(&store));
    }

    #[test]
    fn polish_context_defaults_on_and_round_trips_explicit_choices() {
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
                .build()
                .unwrap();
        assert!(load_polish_context(&store));
        store.set("polish_context_enabled", json!("invalid"));
        assert!(load_polish_context(&store));
        for enabled in [false, true] {
            save_polish_context(&store, enabled);
            store.save().unwrap();
            store.reload().unwrap();
            assert_eq!(load_polish_context(&store), enabled);
            assert_eq!(store.get("polish_context_enabled"), Some(json!(enabled)));
        }
    }
}

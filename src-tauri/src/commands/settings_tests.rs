use super::{
    get_autostart_status, normalize_settings_mode, recording_retention_days_from_legacy_count,
    recording_retention_days_to_value, resolve_pill_indicator_mode, set_autostart,
    update_channel_to_persist,
};
use crate::commands::updater::UpdateChannel;
use serde_json::json;

#[test]
fn saving_visibility_deletes_the_legacy_key() {
    let dir = tempfile::tempdir().unwrap();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let store = tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
        .build()
        .unwrap();
    store.set("show_pill_indicator", json!(true));
    super::save_pill_indicator_mode(&store, "never");
    assert_eq!(store.get("pill_indicator_mode"), Some(json!("never")));
    assert!(store.get("show_pill_indicator").is_none());
    store.save().unwrap();
}
#[test]
fn resolve_pill_indicator_mode_prefers_new_value() {
    let resolved = resolve_pill_indicator_mode(
        Some("always".to_string()),
        Some(false),
        "when_recording".to_string(),
    );

    assert_eq!(resolved, "always");
}

#[test]
fn resolve_pill_indicator_mode_migrates_legacy_true() {
    let resolved = resolve_pill_indicator_mode(None, Some(true), "when_recording".to_string());

    assert_eq!(resolved, "always");
}

#[test]
fn resolve_pill_indicator_mode_migrates_legacy_false() {
    let resolved = resolve_pill_indicator_mode(None, Some(false), "when_recording".to_string());

    assert_eq!(resolved, "when_recording");
}

#[test]
fn resolve_pill_indicator_mode_uses_default() {
    let resolved =
        resolve_pill_indicator_mode(None, None, super::Settings::default().pill_indicator_mode);
    assert_eq!(resolved, "always");
    assert_eq!(
        resolve_pill_indicator_mode(
            Some("when_recording".into()),
            None,
            super::Settings::default().pill_indicator_mode
        ),
        "when_recording"
    );
}

#[test]
fn settings_mode_accepts_advanced_and_falls_back_to_recommended() {
    assert_eq!(normalize_settings_mode(Some("advanced")), "recommended");
    assert_eq!(normalize_settings_mode(Some("recommended")), "recommended");
    assert_eq!(normalize_settings_mode(Some("invalid")), "recommended");
    assert_eq!(normalize_settings_mode(None), "recommended");
}

/// Verify the autostart command functions exist and compile.
/// Compilation IS the test: if the functions don't exist or have
/// wrong signatures, the imports and generate_handler! macro will fail.
#[test]
fn test_autostart_commands_exist() {
    // Binding to a static reference proves the function items exist
    // at the expected path. The Tauri generate_handler! macro does
    // further compile-time signature validation in lib.rs.
    let _get = get_autostart_status;
    let _set = set_autostart;
}

#[test]
fn recording_retention_days_none_saves_as_null() {
    assert_eq!(
        recording_retention_days_to_value(None),
        serde_json::Value::Null
    );
}

#[test]
fn recording_retention_days_some_saves_as_number() {
    assert_eq!(recording_retention_days_to_value(Some(30)), json!(30));
}

#[test]
fn recording_retention_days_migrates_legacy_counts_conservatively() {
    assert_eq!(recording_retention_days_from_legacy_count(25), Some(7));
    assert_eq!(recording_retention_days_from_legacy_count(50), Some(30));
    assert_eq!(recording_retention_days_from_legacy_count(100), Some(90));
}

#[test]
fn recording_retention_days_legacy_unlimited_counts_keep_forever() {
    assert_eq!(recording_retention_days_from_legacy_count(0), None);
    assert_eq!(recording_retention_days_from_legacy_count(250), None);
    assert_eq!(recording_retention_days_from_legacy_count(1), None);
}
#[test]
fn legacy_implicit_stable_channel_is_removed() {
    assert_eq!(
        update_channel_to_persist(Some("stable"), false, false, UpdateChannel::Stable,),
        None
    );
}

#[test]
fn explicit_and_legacy_beta_channels_remain_authoritative() {
    assert_eq!(
        update_channel_to_persist(None, false, true, UpdateChannel::Stable),
        Some(UpdateChannel::Stable)
    );
    assert_eq!(
        update_channel_to_persist(Some("stable"), true, false, UpdateChannel::Stable,),
        Some(UpdateChannel::Stable)
    );
    assert_eq!(
        update_channel_to_persist(Some("beta"), false, false, UpdateChannel::Beta),
        Some(UpdateChannel::Beta)
    );
}

use super::*;
#[tokio::test]
async fn generic_save_waits_for_opt_out_transaction_and_preserves_it() {
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings");
    let store = tauri_plugin_store::StoreBuilder::new(app.handle(), &path)
        .build()
        .unwrap();
    crate::telemetry::save_consent_values(&store, true, true);
    store.save().unwrap();
    // Pause the dedicated consent transaction with the generic save ready.
    let consent_guard = crate::commands::telemetry::CONSENT_MUTATION_LOCK
        .lock()
        .await;
    let generic = persist_generic_settings(&store);
    tokio::pin!(generic);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), &mut generic)
            .await
            .is_err()
    );
    crate::telemetry::save_consent_values(&store, false, true);
    store.save().unwrap();
    drop(consent_guard);
    generic.await.unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["telemetry_enabled"], false);
    assert!(saved.get("telemetry_install_id").is_none());
    assert!(saved.get("analytics_install_id").is_none());
    assert_eq!(saved["privacy_consent_version"], 2);
}

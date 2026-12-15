use super::*;
use crate::commands::first_week::{commit_first_week, FirstWeekProgress};
use crate::commands::telemetry::{
    defer_privacy_consent_for_session, get_telemetry_status, set_telemetry_consent,
};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::test::MockRuntime;
use tauri_plugin_store::{StoreBuilder, StoreExt};

static REFUSE: AtomicBool = AtomicBool::new(false);

fn app_in(dir: &tempfile::TempDir) -> tauri::App<MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.path().to_str().unwrap().to_owned();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    StoreBuilder::new(app.handle(), "settings")
        .disable_auto_save()
        .serialize(|entries| {
            if REFUSE.load(Ordering::SeqCst) {
                return Err("write refused".into());
            }
            Ok(serde_json::to_vec(entries)?)
        })
        .build()
        .unwrap();
    REFUSE.store(false, Ordering::SeqCst);
    configure_runtime(false, None);
    app
}

fn restart_consent(dir: &tempfile::TempDir) -> StoredAnalyticsConsent {
    read_consent_from_path(&dir.path().join("settings"))
}

fn accepted(epoch: u64) -> bool {
    scrub_event(event_with_generation("onboarding.completed", epoch)).is_some()
}

#[tokio::test]
#[serial_test::serial(analytics_runtime)]
async fn restart_after_first_week_save_reads_only_committed_consent() {
    const CHILD: &str = "VOICETYPR_TEST_RESTART_CONSENT";
    if let Ok(identifier) = std::env::var(CHILD) {
        let expected = std::env::var("VOICETYPR_TEST_EXPECT_GRANT").unwrap() == "yes";
        let saved = read_consent(&identifier);
        assert!(!saved.consent_required);
        assert_eq!(saved.enabled, expected);
        assert_eq!(saved.install_id.is_some(), expected);
        configure_runtime(saved.effective_enabled(), saved.install_id);
        let epoch = RUNTIME.read().generation;
        assert_eq!(accepted(epoch), expected);
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let app = app_in(&dir);
    let handle = app.handle();
    let store = app.store("settings").unwrap();
    let restart = |expected| {
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "product_analytics::tests::failed_consent::restart_after_first_week_save_reads_only_committed_consent",
            ])
            .env(CHILD, dir.path())
            .env("VOICETYPR_TEST_EXPECT_GRANT", if expected { "yes" } else { "no" })
            .output()
            .unwrap();
        assert!(run.status.success());
        assert!(String::from_utf8_lossy(&run.stdout).contains("1 passed"));
    };

    set_telemetry_consent(handle.clone(), true).await.unwrap();
    REFUSE.store(true, Ordering::SeqCst);
    assert!(set_telemetry_consent(handle.clone(), false).await.is_err());
    assert!(commit_first_week(&store, FirstWeekProgress::default()).is_err());
    restart(true);
    REFUSE.store(false, Ordering::SeqCst);
    commit_first_week(&store, FirstWeekProgress::default()).unwrap();
    restart(false);
    REFUSE.store(true, Ordering::SeqCst);
    assert!(set_telemetry_consent(handle.clone(), true).await.is_err());
    REFUSE.store(false, Ordering::SeqCst);
    commit_first_week(&store, FirstWeekProgress::default()).unwrap();
    restart(false);
}

#[tokio::test]
#[serial_test::serial(analytics_runtime)]
async fn unchecked_done_stays_unchecked_through_failed_home_saves() {
    let dir = tempfile::tempdir().unwrap();
    let app = app_in(&dir);
    let handle = app.handle();
    let store = app.store("settings").unwrap();
    let initial = get_telemetry_status(handle.clone()).await.unwrap();
    assert!(initial.enabled && initial.consent_required);
    REFUSE.store(true, Ordering::SeqCst);
    assert!(set_telemetry_consent(handle.clone(), false).await.is_err());
    let finish = crate::trigger::policy::write_recording_keys_with(
        handle,
        |keys| Ok(keys.clone()),
        |store| {
            store.set("onboarding_completed", true);
            crate::commands::settings::stage_generic_migrations(store);
            Ok(())
        },
        "not saved",
    );
    assert_eq!(finish.err(), Some("not saved".into()));
    assert!(commit_first_week(&store, FirstWeekProgress::default()).is_err());
    assert!(!restart_consent(&dir).effective_enabled());
    let after = RUNTIME.read().generation;
    assert!(!accepted(after));
    for _ in 0..2 {
        let home = get_telemetry_status(handle.clone()).await.unwrap();
        assert!(home.consent_required);
        assert!(!home.enabled);
        defer_privacy_consent_for_session().await.unwrap();
    }
    drop(app);
    let reopened = app_in(&dir);
    let fresh = get_telemetry_status(reopened.handle().clone())
        .await
        .unwrap();
    assert!(fresh.enabled && fresh.consent_required);
    assert!(!restart_consent(&dir).effective_enabled());
}

#[tokio::test]
#[serial_test::serial(analytics_runtime)]
async fn revocation_beats_old_disk_and_old_and_new_events() {
    let dir = tempfile::tempdir().unwrap();
    let app = app_in(&dir);
    let handle = app.handle();
    let store = app.store("settings").unwrap();
    set_telemetry_consent(handle.clone(), true).await.unwrap();
    let disk = restart_consent(&dir);
    assert!(disk.effective_enabled());
    configure_runtime(disk.effective_enabled(), disk.install_id);
    let before = consent_epoch().unwrap();
    assert!(accepted(before));
    REFUSE.store(true, Ordering::SeqCst);
    assert!(set_telemetry_consent(handle.clone(), false).await.is_err());
    assert!(!accepted(before));
    let after = RUNTIME.read().generation;
    assert_ne!(after, before);
    assert!(!accepted(after));
    assert!(restart_consent(&dir).effective_enabled());
    let retry = get_telemetry_status(handle.clone()).await.unwrap();
    assert!(!retry.enabled && retry.consent_required);
    assert!(set_telemetry_consent(handle.clone(), true).await.is_err());
    assert!(!get_telemetry_status(handle.clone()).await.unwrap().enabled);
    REFUSE.store(false, Ordering::SeqCst);
    commit_first_week(&store, FirstWeekProgress::default()).unwrap();
    let disk = restart_consent(&dir);
    assert!(!disk.enabled && !disk.consent_required && disk.install_id.is_none());
    let saved = get_telemetry_status(handle.clone()).await.unwrap();
    assert!(!saved.enabled && !saved.consent_required);
    assert!(consent_epoch().is_none());
    set_telemetry_consent(handle.clone(), true).await.unwrap();
    assert!(get_telemetry_status(handle.clone()).await.unwrap().enabled);
    let disk = restart_consent(&dir);
    assert!(disk.effective_enabled());
    configure_runtime(disk.effective_enabled(), disk.install_id);
    assert!(!accepted(before));
    assert!(accepted(consent_epoch().unwrap()));
    configure_runtime(false, None);
}

#[tokio::test]
#[serial_test::serial(analytics_runtime)]
async fn failed_reenable_cannot_hitchhike_on_unrelated_save() {
    let dir = tempfile::tempdir().unwrap();
    let app = app_in(&dir);
    let handle = app.handle();
    let store = app.store("settings").unwrap();
    set_telemetry_consent(handle.clone(), false).await.unwrap();
    REFUSE.store(true, Ordering::SeqCst);
    assert!(set_telemetry_consent(handle.clone(), true).await.is_err());
    assert!(consent_epoch().is_none());
    REFUSE.store(false, Ordering::SeqCst);
    commit_first_week(&store, FirstWeekProgress::default()).unwrap();
    let disk = restart_consent(&dir);
    assert!(!disk.effective_enabled());
    assert!(disk.install_id.is_none());
}

#[tokio::test]
#[serial_test::serial(analytics_runtime)]
async fn legacy_grant_without_acknowledgement_cannot_return_after_decline() {
    let dir = tempfile::tempdir().unwrap();
    let app = app_in(&dir);
    let handle = app.handle();
    let store = app.store("settings").unwrap();
    store.set(KEY_ANALYTICS_ENABLED, true);
    store.set(KEY_ANALYTICS_INSTALL_ID, uuid::Uuid::new_v4().to_string());
    store.save().unwrap();
    assert!(!restart_consent(&dir).effective_enabled());
    REFUSE.store(true, Ordering::SeqCst);
    assert!(set_telemetry_consent(handle.clone(), false).await.is_err());
    let retry = get_telemetry_status(handle.clone()).await.unwrap();
    assert!(!retry.enabled && retry.consent_required);
    REFUSE.store(false, Ordering::SeqCst);
    crate::commands::settings::persist_generic_settings(&store)
        .await
        .unwrap();
    let disk = restart_consent(&dir);
    assert!(!disk.enabled && !disk.consent_required && disk.install_id.is_none());
    assert!(consent_epoch().is_none());
}

use super::*;

#[test]
fn a_licence_change_during_dictation_keeps_the_take_and_the_next_press_stops_it() {
    use crate::recording::toggle::{route, ToggleRoute};
    use crate::RecordingState::*;
    for live in [Starting, Recording, Stopping, Transcribing] {
        let state = AppState::new();
        for phase in [Starting, Recording, Stopping, Transcribing] {
            state.transition_recording_state(phase).unwrap();
            if phase == live {
                break;
            }
        }

        settle_recording_state(&state, "during license activation");

        assert_eq!(state.get_current_state(), live);
        let next_press = route(&state);
        match live {
            Starting | Recording => assert_eq!(next_press, ToggleRoute::Stop),
            _ => assert_eq!(next_press, ToggleRoute::Finishing),
        }
    }
}

#[test]
fn a_licence_change_after_a_failed_dictation_clears_the_error() {
    let state = AppState::new();
    state
        .transition_recording_state(crate::RecordingState::Error)
        .unwrap();

    settle_recording_state(&state, "after successful activation");

    assert_eq!(state.get_current_state(), crate::RecordingState::Idle);
    assert_eq!(
        crate::recording::toggle::route(&state),
        crate::recording::toggle::ToggleRoute::Start
    );
}

fn at(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value)
        .unwrap()
        .with_timezone(&Utc)
}

#[test]
fn a_failed_check_in_the_last_partial_hour_keeps_the_trial() {
    use crate::license::trial_clock::TrialClock;
    let expires = at("2026-11-24T12:00:00Z");
    assert_eq!(
        offline_trial(
            TrialClock::Valid,
            expires,
            at("2026-11-24T11:20:00Z"),
            Some(2)
        ),
        OfflineTrial::Active { days_left: 1 }
    );
    assert_eq!(
        offline_trial(
            TrialClock::Valid,
            expires,
            at("2026-11-24T11:59:59Z"),
            Some(1)
        ),
        OfflineTrial::Active { days_left: 1 }
    );
    assert_eq!(
        offline_trial(
            TrialClock::Valid,
            expires,
            at("2026-11-21T12:00:00Z"),
            Some(1)
        ),
        OfflineTrial::Active { days_left: 3 }
    );
}

#[test]
fn a_failed_check_never_ends_a_trial_before_its_end() {
    use crate::license::trial_clock::TrialClock;
    let expires = at("2026-11-24T12:00:00Z");
    let now = at("2026-11-24T11:30:00Z");
    assert_eq!(
        offline_trial(TrialClock::Valid, expires, now, None),
        OfflineTrial::CheckFailed
    );
    assert_eq!(
        offline_trial(TrialClock::CheckRequired, expires, now, Some(1)),
        OfflineTrial::CheckFailed
    );
    assert_eq!(
        offline_trial(
            TrialClock::Expired,
            expires,
            at("2026-11-24T12:00:00Z"),
            Some(1)
        ),
        OfflineTrial::Ended
    );
}

#[test]
fn failed_license_check_is_terminal_until_successful_recovery() {
    assert!(matches!(
        RuntimeLicenseCache::default(),
        RuntimeLicenseCache::Loading
    ));
    let failed = RuntimeLicenseCache::from_check(&Err(
        "Stored value for 'license' could not be decrypted; the saved entry was preserved"
            .to_string(),
    ));
    assert!(matches!(failed, RuntimeLicenseCache::Failed));

    let recovered = licensed_status(
        LicenseVerificationState::Verified,
        None,
        Some(Utc::now() + Duration::days(90)),
    );
    let ready = RuntimeLicenseCache::from_check(&Ok(recovered));
    let RuntimeLicenseCache::Ready(cached) = ready else {
        panic!("successful reactivation must replace the failed state");
    };
    assert_eq!(cached.status.status, LicenseState::Licensed);
    assert!(cached.is_valid());
}

#[test]
fn repeated_verification_failures_escalate_without_expiring_entitlement() {
    assert_eq!(
        verification_state_for_failures(1),
        LicenseVerificationState::OfflineGrace
    );
    assert_eq!(
        verification_state_for_failures(2),
        LicenseVerificationState::OfflineGrace
    );
    assert_eq!(
        verification_state_for_failures(3),
        LicenseVerificationState::NeedsRevalidation
    );

    let deadline = Utc::now() + Duration::days(90);
    let status = licensed_status(
        verification_state_for_failures(3),
        Some("90 days offline remaining".to_string()),
        Some(deadline),
    );
    assert_eq!(status.status, LicenseState::Licensed);
    assert_eq!(
        status.verification_state,
        Some(LicenseVerificationState::NeedsRevalidation)
    );
    assert!(!status.verification_window_expired(Utc::now()));
    assert!(status.verification_window_expired(deadline));
}

#[test]
fn verified_license_requires_revalidation_at_exact_deadline() {
    let deadline = Utc::now() + Duration::days(90);
    let status = licensed_status(LicenseVerificationState::Verified, None, Some(deadline));

    assert!(!status.verification_window_expired(deadline - Duration::milliseconds(1)));
    assert!(status.verification_window_expired(deadline));
}

#[test]
fn only_definitive_entitlement_messages_delete_a_stored_license() {
    assert!(should_delete_invalid_license("License revoked"));
    assert!(should_delete_invalid_license("License not found"));
    assert!(!should_delete_invalid_license(
        "This license is registered to a different device."
    ));
    assert!(!should_delete_invalid_license(
        "License service temporarily unavailable"
    ));
}

#[test]
fn old_cached_license_status_deserializes_without_verification_metadata() {
    let status: LicenseStatus = serde_json::from_value(serde_json::json!({
        "status": "licensed",
        "trial_days_left": null,
        "license_type": "pro",
        "license_key": "VT-TEST-LICENSE",
        "expires_at": null
    }))
    .expect("legacy cached status should remain readable");

    assert_eq!(status.status, LicenseState::Licensed);
    assert_eq!(status.verification_state, None);
}

const OLD_KEY: &str = "VT-OLD-CACHED-KEY-1234";

fn mock_app(dir: &std::path::Path) -> tauri::App<tauri::test::MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.to_str().unwrap().to_string();
    tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap()
}

#[cfg(unix)]
#[test]
fn a_check_that_cannot_open_the_cache_replaces_an_earlier_result_with_a_failure() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let app = mock_app(dir.path());
    app.manage(AppState::new());
    let status = licensed_status(LicenseVerificationState::Verified, None, None);
    cache_license_status(
        &tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap(),
        &status,
    );
    tauri::async_runtime::block_on(async {
        *app.state::<AppState>().license_cache.write().await =
            RuntimeLicenseCache::from_check(&Ok(status));
    });
    let file = dir.path().join("cache");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();

    let opened = tauri::async_runtime::block_on(open_for_check(app.handle()));

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        opened.err().as_deref(),
        Some(crate::simple_cache::UNREADABLE)
    );
    let runtime = tauri::async_runtime::block_on(async {
        matches!(
            *app.state::<AppState>().license_cache.read().await,
            RuntimeLicenseCache::Failed
        )
    });
    assert!(runtime);
}

fn cache_file(dir: &std::path::Path) -> serde_json::Value {
    let text = std::fs::read_to_string(dir.join("cache")).expect("cache file is written");
    assert!(!text.contains(OLD_KEY), "cache file holds the licence key");
    assert!(
        !text.contains("license_key"),
        "cache file holds a licence key field"
    );
    serde_json::from_str(&text).unwrap()
}

#[test]
fn the_status_returned_to_the_window_carries_no_key() {
    let licensed = licensed_status(
        LicenseVerificationState::Verified,
        None,
        Some(Utc::now() + Duration::days(90)),
    );
    let payload = serde_json::to_value(&licensed).unwrap();
    assert_eq!(payload["status"], "licensed");
    assert!(payload.get("license_key").is_none());
}

#[test]
fn the_cached_status_after_activation_holds_no_key() {
    let dir = tempfile::tempdir().unwrap();
    let app = mock_app(dir.path());
    let deadline = Utc::now() + Duration::days(OFFLINE_GRACE_PERIOD_DAYS);
    cache_license_status(
        &tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap(),
        &licensed_status(LicenseVerificationState::Verified, None, Some(deadline)),
    );

    let file = cache_file(dir.path());
    let status = &file[LICENSE_CACHE_KEY]["data"]["status"];
    assert_eq!(status["status"], "licensed");
    assert_eq!(status["verification_state"], "verified");
}

#[test]
fn an_old_cache_holding_the_key_is_scrubbed_and_still_grants_the_licence() {
    let dir = tempfile::tempdir().unwrap();
    let app = mock_app(dir.path());
    let deadline = Utc::now() + Duration::days(60);
    let cached_at = Utc::now() - Duration::hours(1);
    tauri::async_runtime::block_on(LicenseCache::open(app.handle()))
        .unwrap()
        .set(
            LICENSE_CACHE_KEY,
            serde_json::json!({
                "status": {
                    "status": "licensed",
                    "trial_days_left": null,
                    "license_type": "pro",
                    "license_key": OLD_KEY,
                    "expires_at": null,
                    "verification_state": "verified",
                    "verification_expires_at": deadline,
                },
                "cached_at": cached_at,
            }),
            Some(SetItemOptions {
                ttl: Some(CACHE_TTL_HOURS * 60 * 60),
                ..Default::default()
            }),
        )
        .unwrap();
    let ttl_before = serde_json::from_str::<serde_json::Value>(
        &std::fs::read_to_string(dir.path().join("cache")).unwrap(),
    )
    .unwrap()[LICENSE_CACHE_KEY]["__meta"]
        .clone();

    let cached: CachedLicenseStatus = serde_json::from_value(
        read_license_status_cache(
            &tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap(),
        )
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(cached.status.status, LicenseState::Licensed);
    assert_eq!(
        cached.status.verification_state,
        Some(LicenseVerificationState::Verified)
    );
    assert_eq!(cached.status.verification_expires_at, Some(deadline));
    assert_eq!(cached.cached_at, cached_at);
    assert!(!cached.status.verification_window_expired(Utc::now()));

    let file = cache_file(dir.path());
    assert_eq!(file[LICENSE_CACHE_KEY]["__meta"], ttl_before);
    assert_eq!(
        file[LICENSE_CACHE_KEY]["data"]["status"]["status"],
        "licensed"
    );
}

#[test]
fn a_damaged_envelope_holding_the_key_is_scrubbed() {
    let mut cached = serde_json::json!({
        "__meta": { "cached_at": "not a time" },
        "data": { "status": { "status": "licensed", "license_key": OLD_KEY } },
    });
    assert!(strip_license_key(&mut cached));
    assert!(!cached.to_string().contains(OLD_KEY));
    assert_eq!(cached["data"]["status"]["status"], "licensed");
}

#[test]
fn provisional_cache_entry_uses_short_ttl_and_reads_back_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let app = mock_app(dir.path());
    let status = licensed_status(
        LicenseVerificationState::OfflineGrace,
        Some("89 days offline remaining".to_string()),
        Some(Utc::now() + Duration::days(89)),
    );
    let cache = tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap();
    store::cache_license_status_with_ttl(&cache, &status, startup_cap::PROVISIONAL_CACHE_TTL_SECS);
    drop(cache);

    let file = cache_file(dir.path());
    assert_eq!(
        file[LICENSE_CACHE_KEY]["__meta"]["ttl"].as_u64(),
        Some(startup_cap::PROVISIONAL_CACHE_TTL_SECS)
    );

    let cache = tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap();
    let cached: CachedLicenseStatus =
        serde_json::from_value(read_license_status_cache(&cache).unwrap().unwrap()).unwrap();
    assert_eq!(cached.status.status, LicenseState::Licensed);
    assert_eq!(
        cached.status.verification_state,
        Some(LicenseVerificationState::OfflineGrace)
    );
}

#[test]
fn external_cache_write_advances_revision_and_blocks_stale_background_apply() {
    let dir = tempfile::tempdir().unwrap();
    let app = mock_app(dir.path());
    let provisional = licensed_status(
        LicenseVerificationState::OfflineGrace,
        Some("89 days offline remaining".to_string()),
        Some(Utc::now() + Duration::days(89)),
    );
    let cache = tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap();
    store::cache_license_status_with_ttl(
        &cache,
        &provisional,
        startup_cap::PROVISIONAL_CACHE_TTL_SECS,
    );
    let provisional_revision = cache.revision();
    drop(cache);

    // Mount-time cache hit reads the provisional entry without changing the revision.
    let reader = tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap();
    assert!(read_license_status_cache(&reader).unwrap().is_some());
    assert_eq!(
        startup_cap::decide_background_settlement(1, 1, provisional_revision, reader.revision()),
        startup_cap::BackgroundSettlementAction::Apply
    );
    drop(reader);

    // Another process (e.g. CLI) writes a newer status to the shared cache file.
    let cli_writer = tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap();
    let cli_status = licensed_status(
        LicenseVerificationState::Verified,
        None,
        Some(Utc::now() + Duration::days(90)),
    );
    cache_license_status(&cli_writer, &cli_status);
    drop(cli_writer);

    // Background finisher re-opens under FileLock and must reconcile instead of overwriting.
    let finisher = tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap();
    assert_eq!(
        startup_cap::decide_background_settlement(1, 1, provisional_revision, finisher.revision()),
        startup_cap::BackgroundSettlementAction::ReconcileExternalRevision
    );
}

#[test]
fn authoritative_trial_denial_clears_all_offline_trial_anchors() {
    let dir = tempfile::tempdir().unwrap();
    let app = mock_app(dir.path());
    let cache = tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap();
    let future_expiry = (Utc::now() + Duration::days(5)).to_rfc3339();
    cache
        .set(
            state::TRIAL_EXPIRES_KEY,
            serde_json::to_value(&future_expiry).unwrap(),
            None,
        )
        .unwrap();
    cache
        .set(
            state::LAST_TRIAL_VALIDATION_KEY,
            serde_json::to_value(Utc::now()).unwrap(),
            None,
        )
        .unwrap();
    store::cache_license_status_with_ttl(
        &cache,
        &LicenseStatus {
            status: LicenseState::Trial,
            trial_days_left: Some(5),
            license_type: None,
            expires_at: Some(future_expiry),
            verification_state: None,
            verification_expires_at: None,
        },
        startup_cap::PROVISIONAL_CACHE_TTL_SECS,
    );

    outcomes::clear_trial_offline_anchors(&cache);

    assert!(cache.get(LICENSE_CACHE_KEY).unwrap().is_none());
    assert!(cache.get(state::TRIAL_EXPIRES_KEY).unwrap().is_none());
    assert!(cache
        .get(state::LAST_TRIAL_VALIDATION_KEY)
        .unwrap()
        .is_none());
}

#[test]
fn a_pre_envelope_cache_holding_the_key_is_scrubbed() {
    use tauri_plugin_store::StoreExt;
    let dir = tempfile::tempdir().unwrap();
    let app = mock_app(dir.path());
    let store = app.store("cache").unwrap();
    store.set(
        LICENSE_CACHE_KEY,
        serde_json::json!({
            "status": "licensed",
            "trial_days_left": null,
            "license_type": "pro",
            "license_key": OLD_KEY,
            "expires_at": null,
        }),
    );
    store.save().unwrap();

    let status: LicenseStatus = serde_json::from_value(
        read_license_status_cache(
            &tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap(),
        )
        .unwrap()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(status.status, LicenseState::Licensed);
    assert_eq!(
        cache_file(dir.path())[LICENSE_CACHE_KEY]["status"],
        "licensed"
    );
}

#[test]
fn local_only_keeps_the_saved_paid_grace_without_counting_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let app = mock_app(dir.path());
    let cache = tauri::async_runtime::block_on(LicenseCache::open(app.handle())).unwrap();
    let validated = Utc::now() - Duration::days(10);
    cache
        .set(
            LAST_VALIDATION_KEY,
            serde_json::to_value(validated).unwrap(),
            None,
        )
        .unwrap();

    let status = saved_paid_status(&cache).expect("grace is still running");

    assert_eq!(status.status, LicenseState::Licensed);
    assert_eq!(
        status.verification_expires_at,
        Some(validated + Duration::days(OFFLINE_GRACE_PERIOD_DAYS))
    );
    assert_eq!(consecutive_validation_failures(&cache), 0);
}

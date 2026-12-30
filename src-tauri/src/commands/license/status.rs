use super::outcomes::{
    apply_paid_validation_outcome, apply_trial_status_outcome, no_license_status,
    PaidValidationOutcome, DEFAULT_ACTIVATION_REPAIR_TIMEOUT,
};
use super::startup_cap::{
    bump_license_generation, cache_provisional_license_status, current_license_generation,
    decide_background_settlement, provisional_offline_trial_status,
    provisional_paid_offline_status, race_online_check, saved_paid_status,
    BackgroundSettlementAction, BoundedOnlineCheck, STARTUP_ONLINE_CAP,
};
use super::state::{
    format_duration, hours_to_days, Cache, CachedLicense, CachedLicenseStatus, RuntimeLicenseCache,
    LICENSE_CACHE_KEY,
};
use super::store::{preserve_paid_entitlement, read_license_status_cache};
use crate::license::{
    api_client::{LicenseApiClient, LicenseValidationError},
    device, keychain, LicenseState, LicenseStatus, LicenseValidateResponse, TrialCheckResponse,
};
use crate::simple_cache::LicenseCache;
use crate::AppState;
use chrono::Utc;
use tauri::{AppHandle, Emitter, Manager};

/// Opens the licence cache for a status check. When it can't be opened the
/// check has failed: recordings are admitted as after any failed check, not on
/// the result of an earlier one.
pub(super) async fn open_for_check<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<LicenseCache<R>, String> {
    let opened = LicenseCache::open(app).await;
    if let Err(error) = &opened {
        *app.state::<AppState>().license_cache.write().await =
            RuntimeLicenseCache::from_check(&Err(error.clone()));
    }
    opened
}

#[tauri::command]
pub async fn check_license_status(app: AppHandle) -> Result<LicenseStatus, String> {
    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
    let cache = &open_for_check(&app).await?;
    perform_license_status_check(&app, cache).await
}

/// Set at app start: the first check drops the cached status, so it asks the
/// server, keeping the last validation time that anchors paid offline grace.
static CHECK_ONLINE_FIRST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn check_online_first() {
    CHECK_ONLINE_FIRST.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// How often the app looks for licence changes made by another process.
const FOLLOW_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// The CLI shares the licence cache. When it changes the file, check again
/// (from the cache it just wrote, usually without a network call) so this
/// app admits recordings the way the file now says, and send the window that
/// result (none when the check failed) rather than have it check again.
pub(crate) fn follow_other_processes(app: AppHandle) {
    crate::simple_cache::follow(&app);
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(FOLLOW_EVERY).await;
            // Before setup has registered the app state, or while a check is
            // running (it settles the state), look again on the next tick.
            let busy = app
                .try_state::<AppState>()
                .is_none_or(|state| state.license_validation_lock.try_lock().is_err());
            if busy || !crate::simple_cache::changed_elsewhere(&app) {
                continue;
            }
            log::info!("Licence cache changed in another process; checking again");
            let result = check_license_status_from_external_change(app.clone()).await;
            let _ = app.emit("license-status-changed", result.ok());
        }
    });
}

async fn check_license_status_from_external_change(
    app: AppHandle,
) -> Result<LicenseStatus, String> {
    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
    bump_license_generation(&app.state::<AppState>());
    let cache = &open_for_check(&app).await?;
    perform_license_status_check(&app, cache).await
}

pub(super) async fn perform_license_status_check(
    app: &AppHandle,
    cache: &Cache,
) -> Result<LicenseStatus, String> {
    log::info!("Checking license status");
    let result = match crate::license::access::offline_enterprise_status() {
        Some(status) => Ok(status),
        None => check_license_status_impl(app.clone(), cache).await,
    };
    *app.state::<AppState>().license_cache.write().await = RuntimeLicenseCache::from_check(&result);
    cache.acknowledge();
    crate::menu::runtime::refresh(app);
    result
}

/// Internal implementation of license status check
async fn check_license_status_impl(app: AppHandle, cache: &Cache) -> Result<LicenseStatus, String> {
    // Local-Only Mode can't ask the server, so it keeps the cached status.
    let startup_online_first = CHECK_ONLINE_FIRST.swap(false, std::sync::atomic::Ordering::SeqCst)
        && !crate::enterprise_policy::current().local_only;
    if startup_online_first {
        let _ = cache.remove(LICENSE_CACHE_KEY);
    }

    // Try to get cached status (cleared by the app's first check)
    match read_license_status_cache(cache) {
        Ok(Some(cached_json)) => {
            log::info!("📦 Cache hit: Found cached license status");

            // Try to deserialize as new format first (with metadata)
            match serde_json::from_value::<CachedLicenseStatus>(cached_json.clone()) {
                Ok(cached_with_metadata) => {
                    let mut status = cached_with_metadata.status;
                    let cached_at = cached_with_metadata.cached_at;
                    let elapsed = Utc::now().signed_duration_since(cached_at);

                    log::info!(
                        "Cache hit: New format with metadata - cached {} ago",
                        format_duration(&elapsed)
                    );

                    // For trials, adjust days left based on elapsed time
                    if matches!(status.status, LicenseState::Trial) {
                        if let Some(original_days) = status.trial_days_left {
                            // Use ceiling for consistent day calculation (matches offline validation)
                            let hours_elapsed = elapsed.num_hours();
                            let elapsed_days = hours_to_days(hours_elapsed);
                            let current_days = (original_days - elapsed_days).max(0);

                            log::info!("Trial days adjustment: {} days cached - {} days elapsed = {} days left",
                                original_days, elapsed_days, current_days);

                            if current_days <= 0 {
                                log::warn!("Cached trial has expired - performing fresh check");
                                // Fall through to fresh check
                            } else {
                                status.trial_days_left = Some(current_days);
                                return Ok(status);
                            }
                        }
                    } else if status.verification_window_expired(Utc::now()) {
                        log::warn!(
                            "Cached offline grace has ended - performing fresh license check"
                        );
                    } else {
                        return Ok(status);
                    }
                }
                Err(_) => {
                    // Try old format (backward compatibility)
                    match serde_json::from_value::<LicenseStatus>(cached_json) {
                        Ok(cached_status) => {
                            log::info!(
                                "Cache hit: Old format (no metadata) - Type: {:?}, Days left: {:?}",
                                cached_status.status,
                                cached_status.trial_days_left
                            );

                            // For old format, we can't adjust trial days, so be conservative
                            if matches!(cached_status.status, LicenseState::Trial) {
                                if let Some(days) = cached_status.trial_days_left {
                                    if days <= 1 {
                                        log::warn!("Old format cache with low trial days - performing fresh check");
                                        // Fall through to fresh check
                                    } else {
                                        return Ok(cached_status);
                                    }
                                } else {
                                    return Ok(cached_status);
                                }
                            } else if cached_status.verification_window_expired(Utc::now()) {
                                log::warn!(
                                    "Cached offline grace has ended - performing fresh license check"
                                );
                            } else {
                                return Ok(cached_status);
                            }
                        }
                        Err(e) => {
                            log::warn!("Cache hit but failed to deserialize: {}", e);
                        }
                    }
                }
            }
        }
        Ok(None) => {
            log::info!("Cache miss: No cached license status found (fresh check after app start)");
        }
        Err(e) => {
            log::warn!("Cache error: Failed to check cache: {}", e);
        }
    }

    let check_generation = bump_license_generation(&app.state::<AppState>());

    // An unreadable saved license is a recovery error, never an absent license
    // or a reason to query trial status under a newly selected identity.
    let saved_license = keychain::get_license(&app)?;
    let device_hash = device::get_device_hash()?;
    let had_saved_license = saved_license.is_some();

    // First, check if we have a stored license
    if let Some(license_key) = saved_license {
        // No check is made, so none is counted as failed.
        if crate::enterprise_policy::current().local_only {
            return match saved_paid_status(cache) {
                Some(status) => Ok(status),
                None => preserve_paid_entitlement(cache),
            };
        }
        log::info!("Found stored license, validating...");

        // Try to validate the stored license
        let api_client = LicenseApiClient::new()?;
        let app_version = app.package_info().version.to_string();

        let started_at = std::time::Instant::now();
        let (outcome, repair_timeout) = if startup_online_first {
            if let Some(provisional) = provisional_paid_offline_status(cache) {
                let req_key = license_key.clone();
                let req_device = device_hash.clone();
                let req_version = app_version.clone();
                match race_online_check(STARTUP_ONLINE_CAP, async move {
                    api_client
                        .validate_license(&req_key, &req_device, Some(&req_version))
                        .await
                })
                .await
                {
                    BoundedOnlineCheck::Completed(result) => (
                        result,
                        STARTUP_ONLINE_CAP.saturating_sub(started_at.elapsed()),
                    ),
                    BoundedOnlineCheck::TimedOut(handle) => {
                        log::info!(
                            "Startup license validation exceeded {}ms; using saved offline grace while finishing in background",
                            STARTUP_ONLINE_CAP.as_millis()
                        );
                        cache_provisional_license_status(cache, &provisional);
                        let expected_revision = cache.revision();
                        spawn_paid_background_revalidation(
                            app.clone(),
                            check_generation,
                            expected_revision,
                            license_key,
                            device_hash,
                            handle,
                        );
                        return Ok(provisional);
                    }
                    BoundedOnlineCheck::TaskFailed(err) => {
                        log::warn!(
                            "Startup license validation task failed ({}); preserving offline access",
                            err
                        );
                        return preserve_paid_entitlement(cache);
                    }
                }
            } else {
                (
                    api_client
                        .validate_license(&license_key, &device_hash, Some(&app_version))
                        .await,
                    DEFAULT_ACTIVATION_REPAIR_TIMEOUT,
                )
            }
        } else {
            (
                api_client
                    .validate_license(&license_key, &device_hash, Some(&app_version))
                    .await,
                DEFAULT_ACTIVATION_REPAIR_TIMEOUT,
            )
        };

        match apply_paid_validation_outcome(&app, cache, &license_key, outcome, repair_timeout)
            .await
        {
            PaidValidationOutcome::Settled(result) => return result,
            PaidValidationOutcome::Revoked => {}
        }
    }

    // No valid license found, check trial status
    log::info!("Checking trial status");
    let api_client = LicenseApiClient::new()?;

    let trial_outcome = if startup_online_first && !had_saved_license {
        if let Some(provisional) = provisional_offline_trial_status(&app, cache) {
            let req_device = device_hash.clone();
            match race_online_check(STARTUP_ONLINE_CAP, async move {
                api_client.trial_status(&req_device).await
            })
            .await
            {
                BoundedOnlineCheck::Completed(result) => result,
                BoundedOnlineCheck::TimedOut(handle) => {
                    log::info!(
                        "Startup trial status check exceeded {}ms; using saved offline trial while finishing in background",
                        STARTUP_ONLINE_CAP.as_millis()
                    );
                    cache_provisional_license_status(cache, &provisional);
                    let expected_revision = cache.revision();
                    spawn_trial_background_revalidation(
                        app.clone(),
                        check_generation,
                        expected_revision,
                        handle,
                    );
                    return Ok(provisional);
                }
                BoundedOnlineCheck::TaskFailed(err) => {
                    Err(format!("Trial status task failed: {}", err))
                }
            }
        } else {
            api_client.trial_status(&device_hash).await
        }
    } else {
        api_client.trial_status(&device_hash).await
    };

    apply_trial_status_outcome(&app, cache, trial_outcome, false)
}

async fn reconcile_external_cache_change(app: &AppHandle, cache: &Cache) {
    log::info!(
        "Licence cache changed in another process during background validation; reconciling"
    );
    bump_license_generation(&app.state::<AppState>());
    let result = perform_license_status_check(app, cache).await;
    let _ = app.emit("license-status-changed", result.ok());
}

fn spawn_paid_background_revalidation(
    app: AppHandle,
    expected_generation: u64,
    expected_revision: u64,
    license_key: String,
    device_hash: String,
    handle: tokio::task::JoinHandle<Result<LicenseValidateResponse, LicenseValidationError>>,
) {
    tauri::async_runtime::spawn(async move {
        let outcome = match handle.await {
            Ok(outcome) => outcome,
            Err(err) => {
                log::warn!("Background license validation task failed: {}", err);
                Err(LicenseValidationError::unavailable(format!(
                    "Background license validation task failed: {}",
                    err
                )))
            }
        };

        let revoked_revision = {
            let validation_lock = app.state::<AppState>().license_validation_lock.clone();
            let _validation_guard = validation_lock.lock().await;
            if current_license_generation(&app.state::<AppState>()) != expected_generation {
                log::debug!("Discarding stale background license validation result");
                return;
            }
            let cache = match open_for_check(&app).await {
                Ok(cache) => cache,
                Err(err) => {
                    log::warn!(
                        "Background license validation failed to open cache: {}",
                        err
                    );
                    let _ = app.emit("license-status-changed", Option::<LicenseStatus>::None);
                    return;
                }
            };
            match decide_background_settlement(
                expected_generation,
                current_license_generation(&app.state::<AppState>()),
                expected_revision,
                cache.revision(),
            ) {
                BackgroundSettlementAction::DiscardStaleGeneration => {
                    log::debug!("Discarding stale background license validation result");
                    return;
                }
                BackgroundSettlementAction::ReconcileExternalRevision => {
                    reconcile_external_cache_change(&app, &cache).await;
                    return;
                }
                BackgroundSettlementAction::Apply => {}
            }
            match apply_paid_validation_outcome(
                &app,
                &cache,
                &license_key,
                outcome,
                DEFAULT_ACTIVATION_REPAIR_TIMEOUT,
            )
            .await
            {
                PaidValidationOutcome::Settled(result) => {
                    *app.state::<AppState>().license_cache.write().await =
                        RuntimeLicenseCache::from_check(&result);
                    cache.acknowledge();
                    let _ = app.emit("license-status-changed", result.ok());
                    crate::menu::runtime::refresh(&app);
                    None
                }
                PaidValidationOutcome::Revoked => {
                    let none = no_license_status();
                    *app.state::<AppState>().license_cache.write().await =
                        RuntimeLicenseCache::Ready(CachedLicense::new(none.clone()));
                    cache.acknowledge();
                    let _ = app.emit("license-status-changed", Some(none));
                    Some(cache.revision())
                }
            }
        };

        let Some(revoked_revision) = revoked_revision else {
            return;
        };

        let trial_outcome = match LicenseApiClient::new() {
            Ok(api_client) => api_client.trial_status(&device_hash).await,
            Err(err) => Err(err),
        };
        let validation_lock = app.state::<AppState>().license_validation_lock.clone();
        let _validation_guard = validation_lock.lock().await;
        if current_license_generation(&app.state::<AppState>()) != expected_generation {
            log::debug!("Discarding stale background post-revocation trial check");
            return;
        }
        let cache = match open_for_check(&app).await {
            Ok(cache) => cache,
            Err(err) => {
                log::warn!("Post-revocation trial check failed to open cache: {}", err);
                let _ = app.emit("license-status-changed", Option::<LicenseStatus>::None);
                return;
            }
        };
        match decide_background_settlement(
            expected_generation,
            current_license_generation(&app.state::<AppState>()),
            revoked_revision,
            cache.revision(),
        ) {
            BackgroundSettlementAction::DiscardStaleGeneration => {
                log::debug!("Discarding stale background post-revocation trial check");
                return;
            }
            BackgroundSettlementAction::ReconcileExternalRevision => {
                reconcile_external_cache_change(&app, &cache).await;
                return;
            }
            BackgroundSettlementAction::Apply => {}
        }
        let result = apply_trial_status_outcome(&app, &cache, trial_outcome, true);
        *app.state::<AppState>().license_cache.write().await =
            RuntimeLicenseCache::from_check(&result);
        cache.acknowledge();
        let _ = app.emit("license-status-changed", result.ok());
        crate::menu::runtime::refresh(&app);
    });
}

fn spawn_trial_background_revalidation(
    app: AppHandle,
    expected_generation: u64,
    expected_revision: u64,
    handle: tokio::task::JoinHandle<Result<TrialCheckResponse, String>>,
) {
    tauri::async_runtime::spawn(async move {
        let outcome = match handle.await {
            Ok(outcome) => outcome,
            Err(err) => {
                log::warn!("Background trial status task failed: {}", err);
                Err(format!("Background trial status task failed: {}", err))
            }
        };

        let validation_lock = app.state::<AppState>().license_validation_lock.clone();
        let _validation_guard = validation_lock.lock().await;
        if current_license_generation(&app.state::<AppState>()) != expected_generation {
            log::debug!("Discarding stale background trial status result");
            return;
        }
        let cache = match open_for_check(&app).await {
            Ok(cache) => cache,
            Err(err) => {
                log::warn!("Background trial status failed to open cache: {}", err);
                let _ = app.emit("license-status-changed", Option::<LicenseStatus>::None);
                return;
            }
        };
        match decide_background_settlement(
            expected_generation,
            current_license_generation(&app.state::<AppState>()),
            expected_revision,
            cache.revision(),
        ) {
            BackgroundSettlementAction::DiscardStaleGeneration => {
                log::debug!("Discarding stale background trial status result");
                return;
            }
            BackgroundSettlementAction::ReconcileExternalRevision => {
                reconcile_external_cache_change(&app, &cache).await;
                return;
            }
            BackgroundSettlementAction::Apply => {}
        }
        let result = apply_trial_status_outcome(&app, &cache, outcome, true);
        *app.state::<AppState>().license_cache.write().await =
            RuntimeLicenseCache::from_check(&result);
        cache.acknowledge();
        let _ = app.emit("license-status-changed", result.ok());
        crate::menu::runtime::refresh(&app);
    });
}

pub async fn check_license_status_internal(app: &AppHandle) -> Result<LicenseStatus, String> {
    check_license_status(app.clone()).await
}

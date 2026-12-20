use super::lifecycle::activate_license_internal;
use super::state::{
    format_duration, hours_to_days, is_within_trial_grace_period, offline_trial,
    should_delete_invalid_license, Cache, CachedLicenseStatus, OfflineTrial, RuntimeLicenseCache,
    CACHE_TTL_HOURS, LAST_TRIAL_VALIDATION_KEY, LICENSE_CACHE_KEY, LICENSE_CHECK_FAILED,
    TRIAL_EXPIRES_KEY,
};
use super::store::{
    cache_license_status, licensed_status, preserve_paid_entitlement, read_license_status_cache,
    record_successful_validation, revoke_paid_entitlement,
};
use crate::license::{
    api_client::{LicenseApiClient, LicenseValidationFailureKind},
    device, keychain, LicenseState, LicenseStatus, LicenseVerificationState,
};
use crate::simple_cache::{LicenseCache, SetItemOptions};
use crate::AppState;
use chrono::{DateTime, Duration, Utc};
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
            let result = check_license_status(app.clone()).await;
            let _ = app.emit("license-status-changed", result.ok());
        }
    });
}

pub(super) async fn perform_license_status_check(
    app: &AppHandle,
    cache: &Cache,
) -> Result<LicenseStatus, String> {
    log::info!("Checking license status");
    let result = check_license_status_impl(app.clone(), cache).await;
    *app.state::<AppState>().license_cache.write().await = RuntimeLicenseCache::from_check(&result);
    cache.acknowledge();
    result
}

/// Internal implementation of license status check
async fn check_license_status_impl(app: AppHandle, cache: &Cache) -> Result<LicenseStatus, String> {
    if CHECK_ONLINE_FIRST.swap(false, std::sync::atomic::Ordering::SeqCst) {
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

    // An unreadable saved license is a recovery error, never an absent license
    // or a reason to query trial status under a newly selected identity.
    let saved_license = keychain::get_license(&app)?;
    let device_hash = device::get_device_hash()?;

    // First, check if we have a stored license
    if let Some(license_key) = saved_license {
        log::info!("Found stored license, validating...");

        // Try to validate the stored license
        let api_client = LicenseApiClient::new()?;
        let app_version = app.package_info().version.to_string();

        match api_client
            .validate_license(&license_key, &device_hash, Some(&app_version))
            .await
        {
            Ok(response) if response.data.valid => {
                log::info!("License is valid");
                let verification_expires_at = record_successful_validation(cache);
                let status = licensed_status(
                    LicenseVerificationState::Verified,
                    None,
                    Some(verification_expires_at),
                );
                cache_license_status(cache, &status);
                return Ok(status);
            }
            Ok(response) => {
                let message = response.message.as_deref().unwrap_or_default();
                if should_delete_invalid_license(message) {
                    log::warn!("License service definitively rejected the stored license");
                    revoke_paid_entitlement(&app, cache).await;
                } else {
                    log::warn!(
                        "License could not be verified definitively; preserving paid entitlement"
                    );

                    if message.to_lowercase().contains("different device") {
                        log::info!("Attempting to repair the device activation");
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(5),
                            activate_license_internal(license_key.clone(), app.clone(), cache),
                        )
                        .await
                        {
                            Ok(Ok(status)) => return Ok(status),
                            Ok(Err(_)) => {
                                log::warn!(
                                    "Automatic device activation repair failed; preserving offline access"
                                );
                            }
                            Err(_) => {
                                log::warn!(
                                    "Automatic device activation repair timed out; preserving offline access"
                                );
                            }
                        }
                    }

                    return preserve_paid_entitlement(cache);
                }
            }
            Err(error)
                if error.kind == LicenseValidationFailureKind::Rejected
                    && should_delete_invalid_license(&error.message) =>
            {
                log::warn!("License service definitively rejected the stored license");
                revoke_paid_entitlement(&app, cache).await;
            }
            Err(_) => {
                log::warn!(
                    "License verification unavailable after bounded retries; preserving offline access"
                );
                return preserve_paid_entitlement(cache);
            }
        }
    }

    // No valid license found, check trial status
    log::info!("Checking trial status");
    let api_client = LicenseApiClient::new()?;

    match api_client.trial_status(&device_hash).await {
        Ok(response) => {
            if !response.data.started {
                // The trial starts only when the user asks for it (`start_trial`).
                log::info!("Trial not started");
                Ok(LicenseStatus {
                    status: LicenseState::None,
                    trial_days_left: None,
                    license_type: None,
                    expires_at: None,
                    verification_state: None,
                    verification_expires_at: None,
                })
            } else if response.data.is_expired {
                log::info!("Trial has expired");
                let status = LicenseStatus {
                    status: LicenseState::Expired,
                    trial_days_left: Some(0),
                    license_type: None,
                    expires_at: None,
                    verification_state: None,
                    verification_expires_at: None,
                };

                // Don't cache expired status - always check
                log::info!("Not caching expired status - will check on every call");
                Ok(status)
            } else {
                // Backend now returns daysLeft!
                let trial_days_left = response.data.days_left.unwrap_or(0).max(0);

                log::info!("Trial is active with {} days left", trial_days_left);
                let status = LicenseStatus {
                    status: LicenseState::Trial,
                    trial_days_left: Some(trial_days_left),
                    license_type: None,
                    expires_at: response.data.expires_at.clone(),
                    verification_state: None,
                    verification_expires_at: None,
                };

                // Set last successful trial validation timestamp for grace period tracking
                let validation_time = Utc::now();
                if let Err(e) = cache.set(
                    LAST_TRIAL_VALIDATION_KEY,
                    serde_json::to_value(validation_time).unwrap_or_default(),
                    None, // No TTL for validation timestamp
                ) {
                    log::warn!("Failed to set trial validation timestamp: {}", e);
                } else {
                    log::info!("Set trial validation timestamp for grace period tracking");
                }

                // Cache the trial expiry date from server for offline validation
                if let Some(expires_at) = &response.data.expires_at {
                    crate::license::trial_clock::rebase_from_server(
                        &app,
                        expires_at,
                        trial_days_left,
                    );
                    log::info!("Caching trial expiry date from server: {}", expires_at);
                    let cache_options = Some(SetItemOptions {
                        ttl: Some(CACHE_TTL_HOURS * 60 * 60), // 8 hours TTL for trial cache
                        compress: None,
                        compression_method: None,
                    });
                    match cache.set(
                        TRIAL_EXPIRES_KEY,
                        serde_json::to_value(expires_at).unwrap_or_default(),
                        cache_options,
                    ) {
                        Ok(_) => log::info!("Cached trial expiry date for offline validation"),
                        Err(e) => log::error!("Failed to cache trial expiry date: {}", e),
                    }
                } else {
                    // No expires_at means something is wrong with device/trial creation
                    // Don't provide offline support - force online validation
                    log::error!("API returned trial without expires_at - this indicates a server issue. No offline support.");
                }

                // Only cache trial status if more than 1 day remaining
                // This prevents caching a trial that's about to expire
                if trial_days_left > 1 {
                    let wrapped_status = CachedLicenseStatus {
                        status: status.clone(),
                        cached_at: Utc::now(),
                    };

                    let cache_options = Some(SetItemOptions {
                        ttl: Some(CACHE_TTL_HOURS * 60 * 60), // 8 hours in seconds
                        compress: None,
                        compression_method: None,
                    });
                    match cache.set(
                        LICENSE_CACHE_KEY,
                        serde_json::to_value(&wrapped_status).unwrap_or_default(),
                        cache_options,
                    ) {
                        Ok(_) => log::info!(
                            "Cached trial status for {} hours - {} days remaining",
                            CACHE_TTL_HOURS,
                            trial_days_left
                        ),
                        Err(e) => log::error!("Failed to cache trial status: {}", e),
                    }
                } else {
                    log::info!(
                        "Not caching trial status - only {} days remaining (expires soon)",
                        trial_days_left
                    );
                }

                Ok(status)
            }
        }
        Err(e) => {
            log::error!("Failed to check trial status: {}", e);

            // FIRST: Check if we have a cached trial expiry date
            if let Ok(Some(expires_json)) = cache.get(TRIAL_EXPIRES_KEY) {
                if let Ok(expires_at_str) = serde_json::from_value::<String>(expires_json) {
                    if let Ok(expires_at) = DateTime::parse_from_rfc3339(&expires_at_str) {
                        crate::license::trial_clock::observe(&app);
                        let cached_trial = LicenseStatus {
                            status: LicenseState::Trial,
                            trial_days_left: None,
                            license_type: None,
                            expires_at: Some(expires_at_str.clone()),
                            verification_state: None,
                            verification_expires_at: None,
                        };
                        match offline_trial(
                            crate::license::trial_clock::trial_clock(&cached_trial),
                            expires_at.with_timezone(&Utc),
                            Utc::now(),
                            is_within_trial_grace_period(cache),
                        ) {
                            OfflineTrial::Ended => {
                                log::info!("Trial has expired by the trial clock");
                                let _ = cache.remove(TRIAL_EXPIRES_KEY);
                                let _ = cache.remove(LAST_TRIAL_VALIDATION_KEY);
                                return Ok(LicenseStatus {
                                    status: LicenseState::Expired,
                                    trial_days_left: Some(0),
                                    ..cached_trial
                                });
                            }
                            OfflineTrial::Active { days_left } => {
                                log::info!("Offline trial access: {} trial days left", days_left);
                                return Ok(LicenseStatus {
                                    trial_days_left: Some(days_left),
                                    ..cached_trial
                                });
                            }
                            OfflineTrial::CheckFailed => {
                                log::error!("Trial is not past its end but needs an online check");
                                return Err(LICENSE_CHECK_FAILED.to_string());
                            }
                        }
                    } else {
                        log::warn!(
                            "Failed to parse cached trial expiry date: {}",
                            expires_at_str
                        );
                    }
                }
            } else {
                log::warn!("No cached trial expiry date found");
            }

            // No cached expiry or couldn't parse it - check grace period anyway (backward compatibility)
            if let Some(_grace_days_remaining) = is_within_trial_grace_period(cache) {
                log::warn!(
                    "No cached expiry but within grace period. This shouldn't happen normally."
                );
                return Err("Trial validation failed but grace period active. Please reconnect to internet.".to_string());
            }

            // Check if we have a cached license status to fall back on
            if let Ok(Some(cached_json)) = read_license_status_cache(cache) {
                if let Ok(cached) = serde_json::from_value::<CachedLicenseStatus>(cached_json) {
                    let age = Utc::now().signed_duration_since(cached.cached_at);

                    // Use cached status if it's less than cache TTL
                    if age < Duration::hours(CACHE_TTL_HOURS as i64) {
                        log::info!(
                            "API unavailable, using cached license status from {} ago",
                            format_duration(&age)
                        );

                        // For trial users, adjust days remaining based on cache age
                        let mut status = cached.status.clone();
                        if status.status == LicenseState::Trial {
                            if let Some(days) = status.trial_days_left {
                                // Use ceiling for consistent day calculation
                                let hours_elapsed = age.num_hours();
                                let days_elapsed = hours_to_days(hours_elapsed);
                                status.trial_days_left = Some((days - days_elapsed).max(0));
                            }
                        }

                        return Ok(status);
                    }
                }
            }

            // No cached trial data - return no license status
            log::info!("No cached trial data - returning no license status");
            let status = LicenseStatus {
                status: LicenseState::None,
                trial_days_left: None,
                license_type: None,
                expires_at: None,
                verification_state: None,
                verification_expires_at: None,
            };

            // Don't cache None status - always check
            Ok(status)
        }
    }
}

pub async fn check_license_status_internal(app: &AppHandle) -> Result<LicenseStatus, String> {
    check_license_status(app.clone()).await
}

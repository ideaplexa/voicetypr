use super::lifecycle::settle_recording_state;
use super::state::{
    format_duration, hours_to_days, is_within_trial_grace_period, offline_trial,
    should_delete_invalid_license, Cache, CachedLicenseStatus, OfflineTrial, CACHE_TTL_HOURS,
    LAST_TRIAL_VALIDATION_KEY, LICENSE_CACHE_KEY, LICENSE_CHECK_FAILED, TRIAL_EXPIRES_KEY,
};
use super::store::{
    cache_license_status, clear_license_status_cache, licensed_status, preserve_paid_entitlement,
    read_license_status_cache, record_successful_validation, revoke_paid_entitlement,
    seed_runtime_license_cache,
};
use crate::license::{
    api_client::{LicenseApiClient, LicenseValidationError, LicenseValidationFailureKind},
    device, LicenseState, LicenseStatus, LicenseValidateResponse, LicenseVerificationState,
    TrialCheckResponse,
};
use crate::simple_cache::SetItemOptions;
use crate::AppState;
use chrono::{DateTime, Duration, Utc};
use tauri::{AppHandle, Manager};

pub(super) enum PaidValidationOutcome {
    Settled(Result<LicenseStatus, String>),
    Revoked,
}

pub(super) fn no_license_status() -> LicenseStatus {
    LicenseStatus {
        status: LicenseState::None,
        trial_days_left: None,
        license_type: None,
        expires_at: None,
        verification_state: None,
        verification_expires_at: None,
    }
}

pub(super) const DEFAULT_ACTIVATION_REPAIR_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(5);

pub(super) fn clear_trial_offline_anchors<R: tauri::Runtime>(
    cache: &crate::simple_cache::LicenseCache<R>,
) {
    let _ = cache.remove(LICENSE_CACHE_KEY);
    let _ = cache.remove(TRIAL_EXPIRES_KEY);
    let _ = cache.remove(LAST_TRIAL_VALIDATION_KEY);
}

pub(super) async fn apply_paid_validation_outcome(
    app: &AppHandle,
    cache: &Cache,
    license_key: &str,
    outcome: Result<LicenseValidateResponse, LicenseValidationError>,
    repair_timeout: std::time::Duration,
) -> PaidValidationOutcome {
    match outcome {
        Ok(response) if response.data.valid => {
            log::info!("License is valid");
            let verification_expires_at = record_successful_validation(cache);
            let status = licensed_status(
                LicenseVerificationState::Verified,
                None,
                Some(verification_expires_at),
            );
            cache_license_status(cache, &status);
            PaidValidationOutcome::Settled(Ok(status))
        }
        Ok(response) => {
            let message = response.message.as_deref().unwrap_or_default();
            if should_delete_invalid_license(message) {
                log::warn!("License service definitively rejected the stored license");
                revoke_paid_entitlement(app, cache).await;
                PaidValidationOutcome::Revoked
            } else {
                log::warn!(
                    "License could not be verified definitively; preserving paid entitlement"
                );

                if message.to_lowercase().contains("different device") && !repair_timeout.is_zero()
                {
                    log::info!("Attempting to repair the device activation");
                    if let Some(status) =
                        repair_device_activation(app, cache, license_key, repair_timeout).await
                    {
                        return PaidValidationOutcome::Settled(Ok(status));
                    }
                }

                PaidValidationOutcome::Settled(preserve_paid_entitlement(cache))
            }
        }
        Err(error)
            if error.kind == LicenseValidationFailureKind::Rejected
                && should_delete_invalid_license(&error.message) =>
        {
            log::warn!("License service definitively rejected the stored license");
            revoke_paid_entitlement(app, cache).await;
            PaidValidationOutcome::Revoked
        }
        Err(_) => {
            log::warn!(
                "License verification unavailable after bounded retries; preserving offline access"
            );
            PaidValidationOutcome::Settled(preserve_paid_entitlement(cache))
        }
    }
}

/// Repair a `"different device"` mismatch for a key that is already stored in
/// secure storage. Avoids synchronous keychain writes inside the timeout so
/// secure-store lock contention cannot exceed `repair_timeout`.
async fn repair_device_activation(
    app: &AppHandle,
    cache: &Cache,
    license_key: &str,
    repair_timeout: std::time::Duration,
) -> Option<LicenseStatus> {
    // Local-Only Mode may have been switched on while validation was in flight.
    if crate::enterprise_policy::current().local_only {
        return None;
    }
    let device_hash = match device::get_device_hash() {
        Ok(hash) => hash,
        Err(_) => {
            log::warn!("Automatic device activation repair failed; preserving offline access");
            return None;
        }
    };
    let api_client = match LicenseApiClient::new() {
        Ok(client) => client,
        Err(_) => {
            log::warn!("Automatic device activation repair failed; preserving offline access");
            return None;
        }
    };
    let app_version = app.package_info().version.to_string();

    match tokio::time::timeout(
        repair_timeout,
        api_client.activate_license(license_key, &device_hash, Some(&app_version)),
    )
    .await
    {
        Ok(Ok(response)) if response.success => {
            log::info!("Device activation repaired successfully");
            clear_license_status_cache(app, cache).await;
            let verification_expires_at = record_successful_validation(cache);
            let app_state = app.state::<AppState>();
            settle_recording_state(&app_state, "after automatic device activation repair");
            let status = licensed_status(
                LicenseVerificationState::Verified,
                None,
                Some(verification_expires_at),
            );
            cache_license_status(cache, &status);
            seed_runtime_license_cache(app, cache, &status).await;
            Some(status)
        }
        Ok(Ok(_)) | Ok(Err(_)) => {
            log::warn!("Automatic device activation repair failed; preserving offline access");
            None
        }
        Err(_) => {
            log::warn!("Automatic device activation repair timed out; preserving offline access");
            None
        }
    }
}

pub(super) fn apply_trial_status_outcome(
    app: &AppHandle,
    cache: &Cache,
    outcome: Result<TrialCheckResponse, String>,
    clear_provisional_on_uncached: bool,
) -> Result<LicenseStatus, String> {
    match outcome {
        Ok(response) => {
            if !response.data.started {
                // The trial starts only when the user asks for it (`start_trial`).
                log::info!("Trial not started");
                clear_trial_offline_anchors(cache);
                Ok(no_license_status())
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

                clear_trial_offline_anchors(cache);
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
                        app,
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
                    cache_license_status(cache, &status);
                    log::info!(
                        "Cached trial status for {} hours - {} days remaining",
                        CACHE_TTL_HOURS,
                        trial_days_left
                    );
                } else {
                    if clear_provisional_on_uncached {
                        let _ = cache.remove(LICENSE_CACHE_KEY);
                    }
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
                        crate::license::trial_clock::observe(app);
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
                                if clear_provisional_on_uncached {
                                    let _ = cache.remove(LICENSE_CACHE_KEY);
                                }
                                return Ok(LicenseStatus {
                                    status: LicenseState::Expired,
                                    trial_days_left: Some(0),
                                    ..cached_trial
                                });
                            }
                            OfflineTrial::Active { days_left } => {
                                log::info!("Offline trial access: {} trial days left", days_left);
                                if clear_provisional_on_uncached {
                                    let _ = cache.remove(LICENSE_CACHE_KEY);
                                }
                                return Ok(LicenseStatus {
                                    trial_days_left: Some(days_left),
                                    ..cached_trial
                                });
                            }
                            OfflineTrial::CheckFailed => {
                                log::error!("Trial is not past its end but needs an online check");
                                if clear_provisional_on_uncached {
                                    let _ = cache.remove(LICENSE_CACHE_KEY);
                                }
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
                if clear_provisional_on_uncached {
                    let _ = cache.remove(LICENSE_CACHE_KEY);
                }
                return Err("Trial validation failed but grace period active. Please reconnect to internet.".to_string());
            }

            // Check if we have a cached license status to fall back on
            if !clear_provisional_on_uncached {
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
            } else {
                let _ = cache.remove(LICENSE_CACHE_KEY);
            }

            // No cached trial data - return no license status
            log::info!("No cached trial data - returning no license status");
            // Don't cache None status - always check
            Ok(no_license_status())
        }
    }
}

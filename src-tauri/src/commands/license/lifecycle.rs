use super::startup_cap::bump_license_generation;
use super::state::{
    reset_validation_failures, should_delete_invalid_license, Cache, CACHE_TTL_HOURS,
    ERR_INVALID_LICENSE, LAST_TRIAL_VALIDATION_KEY, LAST_VALIDATION_KEY, LICENSE_CACHE_KEY,
    TRIAL_EXPIRES_KEY,
};
use super::status::{open_for_check, perform_license_status_check};
use super::store::{
    clear_license_status_cache, licensed_status, preserve_paid_entitlement,
    record_successful_validation, revoke_paid_entitlement, seed_runtime_license_cache,
};
use crate::license::{
    api_client::{LicenseApiClient, LicenseValidationFailureKind},
    device, keychain, LicenseStatus, LicenseVerificationState,
};
use crate::simple_cache::{LicenseCache, SetItemOptions};
use crate::AppState;
use chrono::Utc;
use tauri::{AppHandle, Manager};

/// Restore a license from keychain and validate it
#[tauri::command]
pub async fn restore_license(app: AppHandle) -> Result<LicenseStatus, String> {
    log::info!("Attempting to restore license");
    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
    let cache = &LicenseCache::open(&app).await?;

    // Check if we have a stored license
    let license_key =
        keychain::get_license(&app)?.ok_or_else(|| "No license found in keychain".to_string())?;

    let device_hash = device::get_device_hash()?;
    let api_client = LicenseApiClient::new()?;
    let app_version = app.package_info().version.to_string();

    // Try to validate the license
    match api_client
        .validate_license(&license_key, &device_hash, Some(&app_version))
        .await
    {
        Ok(response) => {
            if response.data.valid {
                log::info!("License restored successfully");
                bump_license_generation(&app.state::<AppState>());

                // Clear cache when license is restored
                clear_license_status_cache(&app, cache).await;

                let verification_expires_at = record_successful_validation(cache);

                // Reset recording state when license is restored
                let app_state = app.state::<AppState>();
                settle_recording_state(&app_state, "during license restore");

                let status = licensed_status(
                    LicenseVerificationState::Verified,
                    None,
                    Some(verification_expires_at),
                );
                seed_runtime_license_cache(&app, cache, &status).await;
                Ok(status)
            } else {
                let message = response.message.as_deref().unwrap_or_default();
                if should_delete_invalid_license(message) {
                    bump_license_generation(&app.state::<AppState>());
                    revoke_paid_entitlement(&app, cache).await;
                    Err(
                        "The stored license is no longer valid. Enter a valid license key to continue."
                            .to_string(),
                    )
                } else {
                    log::info!("License not valid for this device, attempting activation");
                    activate_license_internal(license_key, app, cache).await
                }
            }
        }
        Err(error)
            if error.kind == LicenseValidationFailureKind::Rejected
                && should_delete_invalid_license(&error.message) =>
        {
            bump_license_generation(&app.state::<AppState>());
            revoke_paid_entitlement(&app, cache).await;
            Err(
                "The stored license is no longer valid. Enter a valid license key to continue."
                    .to_string(),
            )
        }
        Err(_) => {
            log::warn!("License restore verification unavailable; preserving offline access");
            let status = preserve_paid_entitlement(cache)?;
            bump_license_generation(&app.state::<AppState>());
            seed_runtime_license_cache(&app, cache, &status).await;
            let app_state = app.state::<AppState>();
            settle_recording_state(&app_state, "after offline license restore");
            Ok(status)
        }
    }
}

/// Activate a new license key
#[tauri::command]
pub async fn activate_license(
    license_key: String,
    app: AppHandle,
) -> Result<LicenseStatus, String> {
    log::info!("Activating license");

    // Validate license key format (basic validation)
    let trimmed_key = license_key.trim();
    if trimmed_key.is_empty() {
        return Err("License key cannot be empty".to_string());
    }

    // Basic format validation: alphanumeric with hyphens, reasonable length
    if trimmed_key.len() < 10 || trimmed_key.len() > 100 {
        return Err(ERR_INVALID_LICENSE.to_string());
    }

    // Check for Voicetypr license format: must start with VT and contain hyphens
    if !trimmed_key.starts_with("VT") || !trimmed_key.contains('-') {
        return Err(ERR_INVALID_LICENSE.to_string());
    }

    // Check for valid characters (alphanumeric, hyphens, underscores)
    if !trimmed_key
        .chars()
        .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return Err("License key contains invalid characters".to_string());
    }

    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
    let cache = &LicenseCache::open(&app).await?;

    // Reset recording state to Idle when activating license
    // This ensures we're not stuck in Error state from previous license issues
    let app_state = app.state::<AppState>();
    settle_recording_state(&app_state, "during license activation");

    activate_license_internal(trimmed_key.to_string(), app, cache).await
}

/// Internal function to handle license activation
pub(super) async fn activate_license_internal(
    license_key: String,
    app: AppHandle,
    cache: &Cache,
) -> Result<LicenseStatus, String> {
    let device_hash = device::get_device_hash()?;
    let api_client = LicenseApiClient::new()?;
    let app_version = app.package_info().version.to_string();

    match api_client
        .activate_license(&license_key, &device_hash, Some(&app_version))
        .await
    {
        Ok(response) => {
            if response.success {
                // Save the license to keychain
                keychain::save_license(&app, &license_key)?;

                // Immediately read it back to trigger macOS keychain permission prompt
                // This ensures the user grants permission during activation, not during first recording
                match keychain::get_license(&app)? {
                    Some(_) => log::info!("License saved and verified in keychain"),
                    None => {
                        log::error!("License was saved but could not be read back");
                        return Err("Failed to verify license storage".to_string());
                    }
                }

                log::info!("License activated successfully");
                bump_license_generation(&app.state::<AppState>());

                // Clear cache when license is activated
                clear_license_status_cache(&app, cache).await;

                let verification_expires_at = record_successful_validation(cache);

                // Reset recording state when license is successfully activated
                let app_state = app.state::<AppState>();
                settle_recording_state(&app_state, "after successful activation");

                let status = licensed_status(
                    LicenseVerificationState::Verified,
                    None,
                    Some(verification_expires_at),
                );
                seed_runtime_license_cache(&app, cache, &status).await;
                Ok(status)
            } else {
                // Return the actual error message from the API
                let error_msg = response
                    .message
                    .unwrap_or_else(|| "Failed to activate license".to_string());
                Err(error_msg)
            }
        }
        Err(e) => {
            log::error!("Failed to activate license: {}", e);
            Err(format!("Failed to activate license: {}", e))
        }
    }
}

/// Deactivate the current license
#[tauri::command]
pub async fn deactivate_license(app: AppHandle) -> Result<(), String> {
    log::info!("Deactivating license");
    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
    let cache = &LicenseCache::open(&app).await?;

    // Get the stored license
    let license_key =
        keychain::get_license(&app)?.ok_or_else(|| "No license found to deactivate".to_string())?;

    let device_hash = device::get_device_hash()?;
    let api_client = LicenseApiClient::new()?;

    match api_client
        .deactivate_license(&license_key, &device_hash)
        .await
    {
        Ok(response) => {
            if response.success {
                // Remove from keychain
                keychain::delete_license(&app)?;
                bump_license_generation(&app.state::<AppState>());

                // Clear cache when license is deactivated
                // let cache = app.cache();
                match cache.remove(LICENSE_CACHE_KEY) {
                    Ok(_) => log::info!("Cleared license cache after deactivation"),
                    Err(e) => log::warn!("Failed to clear cache after deactivation: {}", e),
                }
                // Clear validation timestamp when deactivating - this is intentional removal
                let _ = cache.remove(LAST_VALIDATION_KEY);

                // Clear our performance cache too
                clear_license_status_cache(&app, cache).await;
                reset_validation_failures(cache);

                log::info!("License deactivated successfully");

                // Reset recording state when license is deactivated
                let app_state = app.state::<AppState>();
                settle_recording_state(&app_state, "after deactivation");

                Ok(())
            } else {
                let error_msg = response
                    .message
                    .unwrap_or_else(|| "Failed to deactivate license".to_string());
                Err(error_msg)
            }
        }
        Err(e) => {
            log::error!("Failed to deactivate license: {}", e);
            // NEVER delete license on deactivation failure!
            // If deactivation fails, the server still thinks the license is active
            // User should be able to retry deactivation when they have proper connectivity
            log::warn!(
                "Deactivation failed. License remains in keychain. Please retry when connected."
            );

            // Keep cached status and last validation timestamp intact on failure so
            // a failed deactivation neither alters entitlement nor advances the
            // shared cache revision past an in-flight background revocation.

            // Reset recording state on API failure
            let app_state = app.state::<AppState>();
            settle_recording_state(&app_state, "after deactivation failure");

            Err(format!("Failed to deactivate license: {}", e))
        }
    }
}

/// Open the purchase page in the default browser
#[tauri::command]
pub async fn open_purchase_page() -> Result<(), String> {
    log::info!("Opening purchase page");

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("https://voicetypr.com/#pricing")
            .spawn()
            .map_err(|e| format!("Failed to open browser: {}", e))?;
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        std::process::Command::new("cmd")
            .args(["/C", "start", "https://voicetypr.com/#pricing"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Failed to open browser: {}", e))?;
    }

    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg("https://voicetypr.com/#pricing")
            .spawn()
            .map_err(|e| format!("Failed to open browser: {}", e))?;
    }

    Ok(())
}

#[tauri::command]
pub async fn revalidate_license(app: AppHandle) -> Result<LicenseStatus, String> {
    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
    bump_license_generation(&app.state::<AppState>());
    let cache = &open_for_check(&app).await?;
    clear_license_status_cache(&app, cache).await;
    perform_license_status_check(&app, cache).await
}

/// Start the free trial for this device with the user's name and email. Only a
/// user action calls this; the status check never starts a trial. Errors are
/// the `TrialStartError` codes; the name and email are never logged.
#[tauri::command]
pub async fn start_trial(
    app: AppHandle,
    name: String,
    email: String,
    notice_version: String,
) -> Result<LicenseStatus, String> {
    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
    let cache = &LicenseCache::open(&app).await?;
    let device_hash = device::get_device_hash()?;
    let started = match LicenseApiClient::new()?
        .start_trial(&device_hash, name.trim(), email.trim(), &notice_version)
        .await
    {
        Ok(response) => response.data,
        Err(error) => {
            log::warn!("Trial start failed: {}", error.code());
            return Err(error.code().to_string());
        }
    };
    refresh_after_trial_start(
        &app,
        cache,
        started.is_expired,
        started.expires_at.as_deref(),
    )
    .await
}

/// The same refresh for a trial started through the signed-in account.
pub(crate) async fn sync_started_trial(
    app: &AppHandle,
    is_expired: bool,
    expires_at: Option<&str>,
) -> Result<LicenseStatus, String> {
    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
    let cache = &LicenseCache::open(app).await?;
    refresh_after_trial_start(app, cache, is_expired, expires_at).await
}

/// Checks the status again after the server started a trial. A saved licence
/// is still checked first. The caller holds the validation lock.
async fn refresh_after_trial_start(
    app: &AppHandle,
    cache: &Cache,
    is_expired: bool,
    expires_at: Option<&str>,
) -> Result<LicenseStatus, String> {
    bump_license_generation(&app.state::<AppState>());
    clear_license_status_cache(app, cache).await;
    // Seed the offline trial cache from the start reply, so a failed follow-up
    // read still reports the running trial instead of "not started".
    if let (false, Some(expires_at)) = (is_expired, expires_at) {
        let _ = cache.set(
            LAST_TRIAL_VALIDATION_KEY,
            serde_json::to_value(Utc::now()).unwrap_or_default(),
            None,
        );
        let _ = cache.set(
            TRIAL_EXPIRES_KEY,
            serde_json::to_value(expires_at).unwrap_or_default(),
            Some(SetItemOptions {
                ttl: Some(CACHE_TTL_HOURS * 60 * 60),
                compress: None,
                compression_method: None,
            }),
        );
    }
    perform_license_status_check(app, cache).await
}

/// Invalidate cached license status when license state changes
#[tauri::command]
pub async fn invalidate_license_cache(app: AppHandle) -> Result<(), String> {
    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
    bump_license_generation(&app.state::<AppState>());
    let cache = &LicenseCache::open(&app).await?;
    clear_license_status_cache(&app, cache).await;
    Ok(())
}

/// A licence change never touches a live take; it only clears a settled Error.
pub(super) fn settle_recording_state(app_state: &AppState, context: &str) {
    match app_state.recording_state.reset_if_settled() {
        Ok(true) => log::info!("Reset recording state to Idle {context}"),
        Ok(false) => log::info!("Kept the live take's recording state {context}"),
        Err(e) => log::warn!("Failed to reset recording state {context}: {e}"),
    }
}

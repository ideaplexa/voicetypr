use super::state::{
    last_successful_validation, record_validation_failure, reset_validation_failures,
    validation_anchor_initialized, verification_state_for_failures, Cache, CachedLicenseStatus,
    RuntimeLicenseCache, CACHE_TTL_HOURS, LAST_VALIDATION_KEY, LICENSE_CACHE_KEY,
    OFFLINE_GRACE_PERIOD_DAYS, VALIDATION_ANCHOR_INITIALIZED_KEY,
};
use super::CachedLicense;
use crate::license::{keychain, LicenseState, LicenseStatus, LicenseVerificationState};
use crate::simple_cache::{LicenseCache, SetItemOptions};
use crate::AppState;
use chrono::{DateTime, Duration, Utc};
use tauri::{AppHandle, Manager};

/// Check the current license status
/// This checks license first (if stored), then falls back to trial
/// Forces fresh check on app start, then uses cache during session
pub(super) async fn seed_runtime_license_cache(
    app: &AppHandle,
    cache: &Cache,
    status: &LicenseStatus,
) {
    let app_state = app.state::<AppState>();
    let mut perf_cache = app_state.license_cache.write().await;
    *perf_cache = RuntimeLicenseCache::Ready(CachedLicense::new(status.clone()));
    cache.acknowledge();
    crate::menu::runtime::refresh(app);
}

pub(super) fn cache_license_status<R: tauri::Runtime>(
    cache: &LicenseCache<R>,
    status: &LicenseStatus,
) {
    cache_license_status_with_ttl(cache, status, CACHE_TTL_HOURS * 60 * 60);
}

pub(super) fn cache_license_status_with_ttl<R: tauri::Runtime>(
    cache: &LicenseCache<R>,
    status: &LicenseStatus,
    ttl_secs: u64,
) {
    let wrapped_status = CachedLicenseStatus {
        status: status.clone(),
        cached_at: Utc::now(),
    };
    let cache_options = Some(SetItemOptions {
        ttl: Some(ttl_secs),
        compress: None,
        compression_method: None,
    });
    if let Err(error) = cache.set(
        LICENSE_CACHE_KEY,
        serde_json::to_value(wrapped_status).unwrap_or_default(),
        cache_options,
    ) {
        log::warn!("Failed to cache license status: {}", error);
    }
}

/// Reads the cached status. Versions before 2.1 wrote the paid key into it;
/// any key still there is dropped from the stored entry before it is returned.
pub(super) fn read_license_status_cache<R: tauri::Runtime>(
    cache: &LicenseCache<R>,
) -> Result<Option<serde_json::Value>, String> {
    let Some(mut cached) = cache.get(LICENSE_CACHE_KEY)? else {
        return Ok(None);
    };
    if strip_license_key(&mut cached) {
        if let Err(error) = cache.replace_data(LICENSE_CACHE_KEY, cached.clone()) {
            log::warn!("Failed to scrub cached license status: {}", error);
        }
    }
    Ok(Some(cached))
}

pub(super) fn strip_license_key(cached: &mut serde_json::Value) -> bool {
    let serde_json::Value::Object(entry) = cached else {
        return false;
    };
    let mut stripped = entry.remove("license_key").is_some();
    for value in entry.values_mut() {
        stripped |= strip_license_key(value);
    }
    stripped
}

pub(super) fn licensed_status(
    verification_state: LicenseVerificationState,
    expires_at: Option<String>,
    verification_expires_at: Option<DateTime<Utc>>,
) -> LicenseStatus {
    LicenseStatus {
        status: LicenseState::Licensed,
        trial_days_left: None,
        license_type: Some("pro".to_string()),
        expires_at,
        verification_state: Some(verification_state),
        verification_expires_at,
    }
}

pub(super) fn record_successful_validation(cache: &Cache) -> DateTime<Utc> {
    let validation_time = Utc::now();
    if let Err(error) = cache.set(
        LAST_VALIDATION_KEY,
        serde_json::to_value(validation_time).unwrap_or_default(),
        None,
    ) {
        log::warn!("Failed to persist successful license validation: {}", error);
    }
    if let Err(error) = cache.set(
        VALIDATION_ANCHOR_INITIALIZED_KEY,
        serde_json::json!(true),
        None,
    ) {
        log::warn!(
            "Failed to persist license validation anchor state: {}",
            error
        );
    }
    reset_validation_failures(cache);
    validation_time + Duration::days(OFFLINE_GRACE_PERIOD_DAYS)
}

/// Maximum allowed forward clock skew on a saved validation timestamp before
/// treating the local clock as rolled back and requiring online validation.
pub(super) const MAX_CLOCK_SKEW_MINUTES: i64 = 5;

pub(super) fn validate_paid_grace_anchor(
    validation_time: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, i64), &'static str> {
    if validation_time > now + Duration::minutes(MAX_CLOCK_SKEW_MINUTES) {
        return Err(
            "Couldn't verify the license because the system clock is earlier than its last verification. Check your clock, connect to the internet, and revalidate.",
        );
    }
    let verification_expires_at = validation_time + Duration::days(OFFLINE_GRACE_PERIOD_DAYS);
    if now >= verification_expires_at {
        return Err(
            "Couldn't verify the license and the offline grace period has ended. Connect to the internet and revalidate.",
        );
    }
    let seconds_remaining = (verification_expires_at - now).num_seconds();
    let days_remaining = ((seconds_remaining + 86_399) / 86_400).max(1);
    Ok((verification_expires_at, days_remaining))
}

pub(super) fn preserve_paid_entitlement(cache: &Cache) -> Result<LicenseStatus, String> {
    let now = Utc::now();
    let validation_time = match last_successful_validation(cache) {
        Some(validation_time) => validation_time,
        None if validation_anchor_initialized(cache) => {
            return Err(
                "Couldn't verify the license because its validation history is unavailable. Connect to the internet and revalidate."
                    .to_string(),
            );
        }
        None => {
            // Versions through 2.0.4 deleted this timestamp during every startup.
            // A stored key is only written after successful activation, so seed the
            // existing entitlement once instead of locking that paid user out.
            cache
                .set(
                    LAST_VALIDATION_KEY,
                    serde_json::to_value(now).unwrap_or_default(),
                    None,
                )
                .map_err(|error| {
                    format!(
                        "Couldn't preserve offline license access after verification failed: {}",
                        error
                    )
                })?;
            cache.set(VALIDATION_ANCHOR_INITIALIZED_KEY,
                serde_json::json!(true),
                None,
            )
            .map_err(|error| {
                format!(
                    "Couldn't preserve the license validation boundary after verification failed: {}",
                    error
                )
            })?;
            now
        }
    };
    let (verification_expires_at, days_remaining) =
        validate_paid_grace_anchor(validation_time, now).map_err(str::to_string)?;
    let failures = record_validation_failure(cache);
    let status = licensed_status(
        verification_state_for_failures(failures),
        Some(format!("{} days offline remaining", days_remaining)),
        Some(verification_expires_at),
    );
    cache_license_status(cache, &status);
    Ok(status)
}

pub(super) async fn revoke_paid_entitlement(app: &AppHandle, cache: &Cache) {
    // Block recording admission immediately before keychain deletion, which
    // can wait on the secure-store lock for up to 5 seconds.
    {
        let app_state = app.state::<AppState>();
        let mut runtime_cache = app_state.license_cache.write().await;
        *runtime_cache =
            RuntimeLicenseCache::Ready(CachedLicense::new(super::outcomes::no_license_status()));
    }
    crate::menu::runtime::refresh(app);
    if keychain::delete_license(app).is_err() {
        log::warn!("Failed to remove a definitively rejected license from secure storage");
    }
    if cache
        .set(
            VALIDATION_ANCHOR_INITIALIZED_KEY,
            serde_json::json!(true),
            None,
        )
        .is_err()
    {
        log::warn!("Failed to persist the rejected license boundary");
    }
    let _ = cache.remove(LAST_VALIDATION_KEY);
    reset_validation_failures(cache);
    if let Err(error) = cache.remove(LICENSE_CACHE_KEY) {
        log::warn!("Failed to clear cached license status: {}", error);
    }
}

pub(super) async fn clear_license_status_cache(app: &AppHandle, cache: &Cache) {
    match cache.remove(LICENSE_CACHE_KEY) {
        Ok(_) => log::debug!("Cleared cached license status"),
        Err(error) => log::warn!("Failed to clear cached license status: {}", error),
    }

    let app_state = app.state::<AppState>();
    let mut runtime_cache = app_state.license_cache.write().await;
    *runtime_cache = RuntimeLicenseCache::Loading;
    crate::menu::runtime::refresh(app);
}

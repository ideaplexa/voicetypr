use crate::license::{
    api_client::{LicenseApiClient, LicenseValidationFailureKind},
    device, keychain, LicenseState, LicenseStatus, LicenseVerificationState,
};
use crate::simple_cache::{LicenseCache, SetItemOptions};

type Cache = LicenseCache<tauri::Wry>;
use crate::AppState;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager};

/// Cached license status to avoid repeated API calls
/// Cache is valid for 6 hours to balance freshness with performance
#[derive(Clone, Debug)]
pub struct CachedLicense {
    pub status: LicenseStatus,
    cached_at: Instant,
}

impl CachedLicense {
    /// Cache duration of 6 hours as requested by user
    const CACHE_DURATION: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

    pub fn new(status: LicenseStatus) -> Self {
        Self {
            status,
            cached_at: Instant::now(),
        }
    }

    /// Check if this cache entry is still valid
    pub fn is_valid(&self) -> bool {
        self.cached_at.elapsed() < Self::CACHE_DURATION
    }

    /// Get age of this cache entry for logging
    pub fn age(&self) -> std::time::Duration {
        self.cached_at.elapsed()
    }
}

// Implement UnwindSafe traits for panic testing compatibility
impl UnwindSafe for CachedLicense {}
impl RefUnwindSafe for CachedLicense {}

/// A completed failed check is not an in-flight check. Keep it distinct from
/// both a missing entitlement and a successful status so recording can direct
/// the user to recovery without falling back to an expired trial.
#[derive(Clone, Debug, Default)]
pub enum RuntimeLicenseCache {
    #[default]
    Loading,
    Ready(CachedLicense),
    Failed,
}

impl RuntimeLicenseCache {
    pub(crate) fn from_check(result: &Result<LicenseStatus, String>) -> Self {
        match result {
            Ok(status) => Self::Ready(CachedLicense::new(status.clone())),
            Err(_) => Self::Failed,
        }
    }
}

// Wrapper for cached license status with metadata
#[derive(Serialize, Deserialize, Debug)]
struct CachedLicenseStatus {
    status: LicenseStatus,
    cached_at: DateTime<Utc>,
}

// Constants for cache and grace periods
const OFFLINE_GRACE_PERIOD_DAYS: i64 = 90; // 90 days offline grace for licensed users - generous for legitimate use
const TRIAL_OFFLINE_GRACE_PERIOD_DAYS: i64 = 1; // 1 day offline grace for trial users - prevents abuse while allowing temporary outages
const CACHE_TTL_HOURS: u64 = 8; // 8-hour cache TTL for both licensed and trial users
const LICENSE_CACHE_KEY: &str = "license_status";
const LAST_VALIDATION_KEY: &str = "last_license_validation";
const VALIDATION_ANCHOR_INITIALIZED_KEY: &str = "license_validation_anchor_initialized";
const LAST_TRIAL_VALIDATION_KEY: &str = "last_trial_validation"; // Tracks when trial was last validated online
const TRIAL_EXPIRES_KEY: &str = "trial_expires_at"; // Cache key for trial expiry date
const VALIDATION_FAILURES_KEY: &str = "license_validation_failures";
const REVALIDATION_WARNING_THRESHOLD: u32 = 3;

// Error message constants for consistency
const ERR_INVALID_LICENSE: &str = "Invalid license key format";

// Helper function to format duration for logging
fn format_duration(duration: &Duration) -> String {
    let days = duration.num_days();
    let hours = duration.num_hours() % 24;
    let minutes = duration.num_minutes() % 60;

    if days > 0 {
        format!("{} days, {} hours", days, hours)
    } else if hours > 0 {
        format!("{} hours, {} minutes", hours, minutes)
    } else {
        format!("{} minutes", minutes)
    }
}

// Helper function to convert hours to days with ceiling
fn hours_to_days(hours: i64) -> i32 {
    (hours as f64 / 24.0).ceil() as i32
}

const LICENSE_CHECK_FAILED: &str = "License check failed. Connect to the internet, then recheck.";

/// What a cached trial is when the status call fails.
#[derive(Debug, PartialEq, Eq)]
enum OfflineTrial {
    /// Ended by the trial clock; only then does the app say the trial ended.
    Ended,
    /// Before its end and within the offline grace period.
    Active { days_left: i32 },
    /// Not past its end, but grace has run out or the clock can't be trusted.
    CheckFailed,
}

fn offline_trial(
    clock: crate::license::trial_clock::TrialClock,
    expires: DateTime<Utc>,
    now: DateTime<Utc>,
    grace_days_remaining: Option<i64>,
) -> OfflineTrial {
    use crate::license::trial_clock::TrialClock;
    match clock {
        TrialClock::Expired => OfflineTrial::Ended,
        TrialClock::CheckRequired => OfflineTrial::CheckFailed,
        TrialClock::Valid if grace_days_remaining.is_none() => OfflineTrial::CheckFailed,
        TrialClock::Valid => {
            let seconds_left = (expires - now).num_seconds().max(0);
            let days_left = (seconds_left + 86_399) / 86_400;
            OfflineTrial::Active {
                days_left: days_left.max(1) as i32,
            }
        }
    }
}

fn last_successful_validation(cache: &Cache) -> Option<DateTime<Utc>> {
    cache
        .get(LAST_VALIDATION_KEY)
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_value(value).ok())
}

fn validation_anchor_initialized(cache: &Cache) -> bool {
    cache
        .get(VALIDATION_ANCHOR_INITIALIZED_KEY)
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or(false)
}

// Check if we're within the trial grace period
fn is_within_trial_grace_period(cache: &Cache) -> Option<i64> {
    // let cache = app.cache();

    if let Ok(Some(timestamp_json)) = cache.get(LAST_TRIAL_VALIDATION_KEY) {
        if let Ok(last_validation) = serde_json::from_value::<DateTime<Utc>>(timestamp_json) {
            let elapsed = Utc::now().signed_duration_since(last_validation);
            let days_elapsed = elapsed.num_days();

            if days_elapsed < TRIAL_OFFLINE_GRACE_PERIOD_DAYS {
                return Some(TRIAL_OFFLINE_GRACE_PERIOD_DAYS - days_elapsed);
            }
        }
    }

    None
}

// Conservative license deletion check - only delete when absolutely certain
fn should_delete_invalid_license(error_msg: &str) -> bool {
    let msg_lower = error_msg.to_lowercase();

    // ONLY delete if the error explicitly says the license is invalid
    // Be extremely conservative - when in doubt, keep the license
    msg_lower.contains("invalid license")
        || msg_lower.contains("license not found")
        || msg_lower.contains("license expired")
        || msg_lower.contains("license revoked")
}

fn consecutive_validation_failures(cache: &Cache) -> u32 {
    cache
        .get(VALIDATION_FAILURES_KEY)
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or(0)
}

fn record_validation_failure(cache: &Cache) -> u32 {
    let failures = consecutive_validation_failures(cache).saturating_add(1);
    if let Err(error) = cache.set(
        VALIDATION_FAILURES_KEY,
        serde_json::to_value(failures).unwrap_or_default(),
        None,
    ) {
        log::warn!(
            "Failed to persist license validation failure count: {}",
            error
        );
    }
    failures
}

fn reset_validation_failures(cache: &Cache) {
    if let Err(error) = cache.remove(VALIDATION_FAILURES_KEY) {
        log::warn!(
            "Failed to reset license validation failure count: {}",
            error
        );
    }
}

fn verification_state_for_failures(failures: u32) -> LicenseVerificationState {
    if failures >= REVALIDATION_WARNING_THRESHOLD {
        LicenseVerificationState::NeedsRevalidation
    } else {
        LicenseVerificationState::OfflineGrace
    }
}

/// Check the current license status
/// This checks license first (if stored), then falls back to trial
/// Forces fresh check on app start, then uses cache during session
async fn seed_runtime_license_cache(app: &AppHandle, cache: &Cache, status: &LicenseStatus) {
    let app_state = app.state::<AppState>();
    let mut perf_cache = app_state.license_cache.write().await;
    *perf_cache = RuntimeLicenseCache::Ready(CachedLicense::new(status.clone()));
    cache.acknowledge();
}

fn cache_license_status<R: tauri::Runtime>(cache: &LicenseCache<R>, status: &LicenseStatus) {
    let wrapped_status = CachedLicenseStatus {
        status: status.clone(),
        cached_at: Utc::now(),
    };
    let cache_options = Some(SetItemOptions {
        ttl: Some(CACHE_TTL_HOURS * 60 * 60),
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
fn read_license_status_cache<R: tauri::Runtime>(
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

fn strip_license_key(cached: &mut serde_json::Value) -> bool {
    let serde_json::Value::Object(entry) = cached else {
        return false;
    };
    let mut stripped = entry.remove("license_key").is_some();
    for value in entry.values_mut() {
        stripped |= strip_license_key(value);
    }
    stripped
}

fn licensed_status(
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

fn record_successful_validation(cache: &Cache) -> DateTime<Utc> {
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

fn preserve_paid_entitlement(cache: &Cache) -> Result<LicenseStatus, String> {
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
    let verification_expires_at = validation_time + Duration::days(OFFLINE_GRACE_PERIOD_DAYS);
    if now >= verification_expires_at {
        return Err(
            "Couldn't verify the license and the offline grace period has ended. Connect to the internet and revalidate."
                .to_string(),
        );
    }

    let seconds_remaining = (verification_expires_at - now).num_seconds();
    let days_remaining = ((seconds_remaining + 86_399) / 86_400).max(1);
    let failures = record_validation_failure(cache);
    let status = licensed_status(
        verification_state_for_failures(failures),
        Some(format!("{} days offline remaining", days_remaining)),
        Some(verification_expires_at),
    );
    cache_license_status(cache, &status);
    Ok(status)
}

async fn revoke_paid_entitlement(app: &AppHandle, cache: &Cache) {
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
    clear_license_status_cache(app, cache).await;
}

/// Opens the licence cache for a status check. When it can't be opened the
/// check has failed: recordings are admitted as after any failed check, not on
/// the result of an earlier one.
async fn open_for_check<R: tauri::Runtime>(app: &AppHandle<R>) -> Result<LicenseCache<R>, String> {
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

async fn perform_license_status_check(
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
            revoke_paid_entitlement(&app, cache).await;
            Err(
                "The stored license is no longer valid. Enter a valid license key to continue."
                    .to_string(),
            )
        }
        Err(_) => {
            log::warn!("License restore verification unavailable; preserving offline access");
            let status = preserve_paid_entitlement(cache)?;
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
async fn activate_license_internal(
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

            // Clear cache even on failure
            // let cache = app.cache();
            match cache.remove(LICENSE_CACHE_KEY) {
                Ok(_) => log::info!("Cleared license cache after deactivation failure"),
                Err(e) => log::warn!("Failed to clear cache after deactivation failure: {}", e),
            }
            // Keep the last validation timestamp even on failure
            // The deactivation failed, so everything should remain as-is

            // Reset recording state even on API failure (since we removed from keychain)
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

async fn clear_license_status_cache(app: &AppHandle, cache: &Cache) {
    match cache.remove(LICENSE_CACHE_KEY) {
        Ok(_) => log::debug!("Cleared cached license status"),
        Err(error) => log::warn!("Failed to clear cached license status: {}", error),
    }

    let app_state = app.state::<AppState>();
    let mut runtime_cache = app_state.license_cache.write().await;
    *runtime_cache = RuntimeLicenseCache::Loading;
}

#[tauri::command]
pub async fn revalidate_license(app: AppHandle) -> Result<LicenseStatus, String> {
    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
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
    clear_license_status_cache(&app, cache).await;
    // Seed the offline trial cache from the start reply, so a failed follow-up
    // read still reports the running trial instead of "not started".
    if let (false, Some(expires_at)) = (started.is_expired, &started.expires_at) {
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
    perform_license_status_check(&app, cache).await
}

pub async fn check_license_status_internal(app: &AppHandle) -> Result<LicenseStatus, String> {
    check_license_status(app.clone()).await
}

/// Invalidate cached license status when license state changes
#[tauri::command]
pub async fn invalidate_license_cache(app: AppHandle) -> Result<(), String> {
    let validation_lock = app.state::<AppState>().license_validation_lock.clone();
    let _validation_guard = validation_lock.lock().await;
    let cache = &LicenseCache::open(&app).await?;
    clear_license_status_cache(&app, cache).await;
    Ok(())
}

/// A licence change never touches a live take; it only clears a settled Error.
fn settle_recording_state(app_state: &AppState, context: &str) {
    match app_state.recording_state.reset_if_settled() {
        Ok(true) => log::info!("Reset recording state to Idle {context}"),
        Ok(false) => log::info!("Kept the live take's recording state {context}"),
        Err(e) => log::warn!("Failed to reset recording state {context}: {e}"),
    }
}

#[cfg(test)]
mod tests {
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
}

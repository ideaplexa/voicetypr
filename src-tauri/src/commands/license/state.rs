use crate::license::{LicenseStatus, LicenseVerificationState};
use crate::simple_cache::LicenseCache;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::time::Instant;

pub(super) type Cache = LicenseCache<tauri::Wry>;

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
pub(super) struct CachedLicenseStatus {
    pub(super) status: LicenseStatus,
    pub(super) cached_at: DateTime<Utc>,
}

// Constants for cache and grace periods
pub(super) const OFFLINE_GRACE_PERIOD_DAYS: i64 = 90; // 90 days offline grace for licensed users - generous for legitimate use
pub(super) const TRIAL_OFFLINE_GRACE_PERIOD_DAYS: i64 = 1; // 1 day offline grace for trial users - prevents abuse while allowing temporary outages
pub(super) const CACHE_TTL_HOURS: u64 = 8; // 8-hour cache TTL for both licensed and trial users
pub(super) const LICENSE_CACHE_KEY: &str = "license_status";
pub(super) const LAST_VALIDATION_KEY: &str = "last_license_validation";
pub(super) const VALIDATION_ANCHOR_INITIALIZED_KEY: &str = "license_validation_anchor_initialized";
pub(super) const LAST_TRIAL_VALIDATION_KEY: &str = "last_trial_validation"; // Tracks when trial was last validated online
pub(super) const TRIAL_EXPIRES_KEY: &str = "trial_expires_at"; // Cache key for trial expiry date
pub(super) const VALIDATION_FAILURES_KEY: &str = "license_validation_failures";
pub(super) const REVALIDATION_WARNING_THRESHOLD: u32 = 3;

// Error message constants for consistency
pub(super) const ERR_INVALID_LICENSE: &str = "Invalid license key format";

// Helper function to format duration for logging
pub(super) fn format_duration(duration: &Duration) -> String {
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
pub(super) fn hours_to_days(hours: i64) -> i32 {
    (hours as f64 / 24.0).ceil() as i32
}

pub(super) const LICENSE_CHECK_FAILED: &str =
    "License check failed. Connect to the internet, then recheck.";

/// What a cached trial is when the status call fails.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum OfflineTrial {
    /// Ended by the trial clock; only then does the app say the trial ended.
    Ended,
    /// Before its end and within the offline grace period.
    Active { days_left: i32 },
    /// Not past its end, but grace has run out or the clock can't be trusted.
    CheckFailed,
}

pub(super) fn offline_trial(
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

pub(super) fn last_successful_validation<R: tauri::Runtime>(
    cache: &crate::simple_cache::LicenseCache<R>,
) -> Option<DateTime<Utc>> {
    cache
        .get(LAST_VALIDATION_KEY)
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_value(value).ok())
}

pub(super) fn validation_anchor_initialized(cache: &Cache) -> bool {
    cache
        .get(VALIDATION_ANCHOR_INITIALIZED_KEY)
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or(false)
}

// Check if we're within the trial grace period
pub(super) fn is_within_trial_grace_period(cache: &Cache) -> Option<i64> {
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
pub(super) fn should_delete_invalid_license(error_msg: &str) -> bool {
    let msg_lower = error_msg.to_lowercase();

    // ONLY delete if the error explicitly says the license is invalid
    // Be extremely conservative - when in doubt, keep the license
    msg_lower.contains("invalid license")
        || msg_lower.contains("license not found")
        || msg_lower.contains("license expired")
        || msg_lower.contains("license revoked")
}

pub(super) fn consecutive_validation_failures<R: tauri::Runtime>(
    cache: &crate::simple_cache::LicenseCache<R>,
) -> u32 {
    cache
        .get(VALIDATION_FAILURES_KEY)
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or(0)
}

pub(super) fn record_validation_failure(cache: &Cache) -> u32 {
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

pub(super) fn reset_validation_failures(cache: &Cache) {
    if let Err(error) = cache.remove(VALIDATION_FAILURES_KEY) {
        log::warn!(
            "Failed to reset license validation failure count: {}",
            error
        );
    }
}

pub(super) fn verification_state_for_failures(failures: u32) -> LicenseVerificationState {
    if failures >= REVALIDATION_WARNING_THRESHOLD {
        LicenseVerificationState::NeedsRevalidation
    } else {
        LicenseVerificationState::OfflineGrace
    }
}

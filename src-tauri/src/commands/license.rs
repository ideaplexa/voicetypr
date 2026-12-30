mod lifecycle;
mod outcomes;
mod startup_cap;
mod state;
mod status;
mod store;

pub(crate) use lifecycle::sync_started_trial;
pub use lifecycle::{
    activate_license, deactivate_license, invalidate_license_cache, open_purchase_page,
    restore_license, revalidate_license, start_trial,
};
pub use state::{CachedLicense, RuntimeLicenseCache};
pub use status::{check_license_status, check_license_status_internal};
pub(crate) use status::{check_online_first, follow_other_processes};

#[cfg(test)]
use crate::license::{LicenseState, LicenseStatus, LicenseVerificationState};
#[cfg(test)]
use crate::simple_cache::{LicenseCache, SetItemOptions};
#[cfg(test)]
use crate::AppState;
#[cfg(test)]
use chrono::{DateTime, Duration, Utc};
#[cfg(test)]
use lifecycle::settle_recording_state;
#[cfg(test)]
use state::{
    offline_trial, should_delete_invalid_license, verification_state_for_failures,
    CachedLicenseStatus, OfflineTrial, CACHE_TTL_HOURS, LICENSE_CACHE_KEY,
    OFFLINE_GRACE_PERIOD_DAYS,
};
#[cfg(all(test, unix))]
use status::open_for_check;
#[cfg(test)]
use store::{cache_license_status, licensed_status, read_license_status_cache, strip_license_key};
#[cfg(all(test, unix))]
use tauri::Manager;

#[cfg(test)]
use startup_cap::saved_paid_status;
#[cfg(test)]
use state::{consecutive_validation_failures, LAST_VALIDATION_KEY};

#[cfg(test)]
mod license_tests;

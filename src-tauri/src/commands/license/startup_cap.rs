use super::state::{
    consecutive_validation_failures, is_within_trial_grace_period, last_successful_validation,
    offline_trial, verification_state_for_failures, Cache, OfflineTrial, TRIAL_EXPIRES_KEY,
};
use super::store::{cache_license_status_with_ttl, licensed_status};
use crate::license::{LicenseState, LicenseStatus};
use crate::AppState;
use chrono::{DateTime, Utc};
use std::future::Future;
use std::sync::atomic::Ordering;
use tauri::AppHandle;

/// Maximum time the startup online-first check may block recording readiness
/// when a valid saved offline entitlement already exists. Kept strictly below
/// `recording_readiness::STARTUP_WAIT` (3 s) so an immediate hotkey press is
/// admitted without refusal while online validation finishes in the background.
pub(super) const STARTUP_ONLINE_CAP: std::time::Duration = std::time::Duration::from_millis(2_500);

/// Short TTL for the provisional offline entry written when startup validation
/// moves to the background. Covers worst-case background request timeouts
/// (16.5 s license / 30 s trial) so concurrent mount-time UI checks get an
/// immediate hit instead of opening a second hanging request, while expiring
/// promptly if the app exits before background revalidation completes.
pub(super) const PROVISIONAL_CACHE_TTL_SECS: u64 = 60;

pub(super) fn bump_license_generation(state: &AppState) -> u64 {
    state
        .license_check_generation
        .fetch_add(1, Ordering::SeqCst)
        + 1
}

pub(super) fn current_license_generation(state: &AppState) -> u64 {
    state.license_check_generation.load(Ordering::SeqCst)
}

pub(super) enum BoundedOnlineCheck<T> {
    Completed(T),
    TimedOut(tokio::task::JoinHandle<T>),
    TaskFailed(String),
}

pub(super) async fn race_online_check<T, F>(
    cap: std::time::Duration,
    fut: F,
) -> BoundedOnlineCheck<T>
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let mut handle = tokio::spawn(fut);
    match tokio::time::timeout(cap, &mut handle).await {
        Ok(Ok(value)) => BoundedOnlineCheck::Completed(value),
        Ok(Err(join_err)) => BoundedOnlineCheck::TaskFailed(join_err.to_string()),
        Err(_) => BoundedOnlineCheck::TimedOut(handle),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BackgroundSettlementAction {
    Apply,
    DiscardStaleGeneration,
    ReconcileExternalRevision,
}

pub(super) fn decide_background_settlement(
    expected_generation: u64,
    current_generation: u64,
    expected_revision: u64,
    current_revision: u64,
) -> BackgroundSettlementAction {
    if current_generation != expected_generation {
        BackgroundSettlementAction::DiscardStaleGeneration
    } else if current_revision != expected_revision {
        BackgroundSettlementAction::ReconcileExternalRevision
    } else {
        BackgroundSettlementAction::Apply
    }
}

pub(super) fn provisional_paid_status_from_anchor(
    last_validation: Option<DateTime<Utc>>,
    failures: u32,
    now: DateTime<Utc>,
) -> Option<LicenseStatus> {
    let validation_time = last_validation?;
    let (verification_expires_at, days_remaining) =
        super::store::validate_paid_grace_anchor(validation_time, now).ok()?;
    Some(licensed_status(
        verification_state_for_failures(failures),
        Some(format!("{} days offline remaining", days_remaining)),
        Some(verification_expires_at),
    ))
}

pub(super) fn provisional_paid_offline_status<R: tauri::Runtime>(
    cache: &crate::simple_cache::LicenseCache<R>,
) -> Option<LicenseStatus> {
    provisional_paid_status_from_anchor(
        last_successful_validation(cache),
        consecutive_validation_failures(cache),
        Utc::now(),
    )
}

/// The saved paid grace, cached like a check's result, when no check may run.
pub(super) fn saved_paid_status<R: tauri::Runtime>(
    cache: &crate::simple_cache::LicenseCache<R>,
) -> Option<LicenseStatus> {
    let status = provisional_paid_offline_status(cache)?;
    super::store::cache_license_status(cache, &status);
    Some(status)
}

pub(super) fn provisional_offline_trial_status(
    app: &AppHandle,
    cache: &Cache,
) -> Option<LicenseStatus> {
    let expires_json = cache.get(TRIAL_EXPIRES_KEY).ok().flatten()?;
    let expires_at_str = serde_json::from_value::<String>(expires_json).ok()?;
    let expires_at = DateTime::parse_from_rfc3339(&expires_at_str).ok()?;
    crate::license::trial_clock::observe(app);
    let cached_trial = LicenseStatus {
        status: LicenseState::Trial,
        trial_days_left: None,
        license_type: None,
        expires_at: Some(expires_at_str),
        verification_state: None,
        verification_expires_at: None,
    };
    match offline_trial(
        crate::license::trial_clock::trial_clock(&cached_trial),
        expires_at.with_timezone(&Utc),
        Utc::now(),
        is_within_trial_grace_period(cache),
    ) {
        OfflineTrial::Active { days_left } => Some(LicenseStatus {
            trial_days_left: Some(days_left),
            ..cached_trial
        }),
        OfflineTrial::Ended | OfflineTrial::CheckFailed => None,
    }
}

pub(super) fn cache_provisional_license_status(cache: &Cache, status: &LicenseStatus) {
    cache_license_status_with_ttl(cache, status, PROVISIONAL_CACHE_TTL_SECS);
}

#[cfg(test)]
mod tests {
    use super::super::state::OFFLINE_GRACE_PERIOD_DAYS;
    use super::super::store::{validate_paid_grace_anchor, MAX_CLOCK_SKEW_MINUTES};
    use super::*;
    use crate::license::LicenseVerificationState;
    use chrono::Duration;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    fn provisional_paid_status_requires_active_validation_anchor() {
        let now = Utc::now();
        assert!(provisional_paid_status_from_anchor(None, 0, now).is_none());

        let expired = now - Duration::days(OFFLINE_GRACE_PERIOD_DAYS);
        assert!(provisional_paid_status_from_anchor(Some(expired), 0, now).is_none());

        let clock_rolled_back = now + Duration::minutes(MAX_CLOCK_SKEW_MINUTES + 1);
        assert!(
            provisional_paid_status_from_anchor(Some(clock_rolled_back), 0, now).is_none(),
            "a future validation timestamp must not grant provisional offline grace"
        );

        let active = now - Duration::days(2);
        let status = provisional_paid_status_from_anchor(Some(active), 1, now)
            .expect("active grace should produce provisional paid status");
        assert_eq!(status.status, LicenseState::Licensed);
        assert_eq!(
            status.verification_state,
            Some(LicenseVerificationState::OfflineGrace)
        );
        assert_eq!(
            status.verification_expires_at,
            Some(active + Duration::days(OFFLINE_GRACE_PERIOD_DAYS))
        );

        let warned = provisional_paid_status_from_anchor(Some(active), 3, now)
            .expect("repeated failures still keep active grace");
        assert_eq!(
            warned.verification_state,
            Some(LicenseVerificationState::NeedsRevalidation)
        );
    }

    #[tokio::test]
    async fn fast_online_check_completes_inline_without_background_handoff() {
        let outcome =
            race_online_check(std::time::Duration::from_millis(200), async { 42usize }).await;
        match outcome {
            BoundedOnlineCheck::Completed(v) => assert_eq!(v, 42),
            _ => panic!("fast online check should finish inline"),
        }
    }

    #[tokio::test]
    async fn hanging_online_check_yields_at_cap_and_keeps_same_request_in_flight() {
        let invocations = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&invocations);
        let start = Instant::now();
        let outcome = race_online_check(std::time::Duration::from_millis(60), async move {
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(160)).await;
            "authoritative"
        })
        .await;

        assert!(
            start.elapsed() < std::time::Duration::from_millis(140),
            "cap should return before slow server finishes"
        );
        let handle = match outcome {
            BoundedOnlineCheck::TimedOut(handle) => handle,
            _ => panic!("slow check must time out at startup cap"),
        };
        assert_eq!(handle.await.unwrap(), "authoritative");
        assert_eq!(
            invocations.load(Ordering::SeqCst),
            1,
            "background continuation must reuse the single in-flight request"
        );
    }

    #[test]
    fn startup_cap_fits_inside_recording_readiness_wait_and_provisional_ttl_is_bounded() {
        assert!(
            STARTUP_ONLINE_CAP < crate::license::recording_readiness::STARTUP_WAIT,
            "startup cap must settle before wait_for_recording_license refuses the first hotkey press"
        );
        const {
            assert!(
                PROVISIONAL_CACHE_TTL_SECS >= 30,
                "provisional TTL must outlast the 30s background trial timeout"
            );
            assert!(
                PROVISIONAL_CACHE_TTL_SECS < super::super::state::CACHE_TTL_HOURS * 60 * 60,
                "provisional TTL must expire much sooner than the normal 8h cache"
            );
        }
    }

    #[test]
    fn settlement_guard_separates_apply_stale_generation_and_external_revision() {
        assert_eq!(
            decide_background_settlement(3, 3, 7, 7),
            BackgroundSettlementAction::Apply
        );
        assert_eq!(
            decide_background_settlement(3, 4, 7, 7),
            BackgroundSettlementAction::DiscardStaleGeneration
        );
        assert_eq!(
            decide_background_settlement(3, 3, 7, 8),
            BackgroundSettlementAction::ReconcileExternalRevision
        );
        assert_eq!(
            decide_background_settlement(3, 4, 7, 8),
            BackgroundSettlementAction::DiscardStaleGeneration
        );
    }

    #[test]
    fn paid_grace_anchor_rejects_future_clock_and_accepts_small_skew() {
        let now = Utc::now();
        let rolled_back = now + Duration::minutes(MAX_CLOCK_SKEW_MINUTES + 1);
        assert!(validate_paid_grace_anchor(rolled_back, now).is_err());

        let small_skew = now + Duration::minutes(MAX_CLOCK_SKEW_MINUTES);
        assert!(validate_paid_grace_anchor(small_skew, now).is_ok());

        let expired = now - Duration::days(OFFLINE_GRACE_PERIOD_DAYS + 1);
        assert!(validate_paid_grace_anchor(expired, now).is_err());
    }

    #[test]
    fn generation_guard_detects_superseding_license_operations() {
        let state = AppState::new();
        let gen1 = bump_license_generation(&state);
        assert_eq!(current_license_generation(&state), gen1);
        let gen2 = bump_license_generation(&state);
        assert_ne!(current_license_generation(&state), gen1);
        assert_eq!(current_license_generation(&state), gen2);
    }
}

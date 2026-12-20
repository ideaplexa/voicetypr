use super::should_delete_input;
use crate::transcription::request::CleanupPolicy;

const CASES: [(bool, bool); 3] = [(true, false), (false, true), (false, false)];

#[test]
fn caller_owns_never_deletes() {
    for (success, retryable) in CASES {
        assert!(!should_delete_input(
            &CleanupPolicy::CallerOwns,
            success,
            retryable
        ));
    }
}

#[test]
fn delete_after_attempt_always_deletes() {
    for (success, retryable) in CASES {
        assert!(should_delete_input(
            &CleanupPolicy::DeleteAfterAttempt,
            success,
            retryable
        ));
    }
}

#[test]
fn preserve_on_retryable_keeps_only_retryable_failures() {
    // success -> delete
    assert!(should_delete_input(
        &CleanupPolicy::PreserveOnRetryableFailure,
        true,
        false
    ));
    // non-retryable failure -> delete
    assert!(should_delete_input(
        &CleanupPolicy::PreserveOnRetryableFailure,
        false,
        false
    ));
    // retryable failure -> keep for retry
    assert!(!should_delete_input(
        &CleanupPolicy::PreserveOnRetryableFailure,
        false,
        true
    ));
}

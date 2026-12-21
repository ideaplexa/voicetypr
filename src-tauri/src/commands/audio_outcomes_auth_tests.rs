use super::{ai_auth_error_message, is_ai_auth_error};
use crate::ai::error::AiProviderError;

#[test]
fn cli_auth_required_is_a_safe_settings_notice() {
    let error = AiProviderError::CliAuthRequired("agy login");
    assert!(is_ai_auth_error(&error));
    assert_eq!(
        ai_auth_error_message(&error),
        "Sign in required — run agy login"
    );
}

#[test]
fn cli_outdated_is_a_safe_update_notice() {
    let error = AiProviderError::CliOutdated("agy update");
    assert_eq!(super::ai_failure_notice(&error), "CLI update required");
    assert_eq!(
        crate::ai::error::user_facing_message(&error),
        "Update required — run agy update"
    );
}

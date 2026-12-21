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

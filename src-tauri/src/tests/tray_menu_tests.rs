//! Tests for tray menu remote server integration
//!
//! Tests the tray menu changes for remote server selection and status display.

use crate::menu::{should_include_remote_connection_in_tray, should_mark_model_selected};
use crate::remote::settings::ConnectionStatus;

// ============================================================================
// should_mark_model_selected Tests
// ============================================================================

#[test]
fn test_mark_model_selected_when_onboarding_done_and_match() {
    let result = should_mark_model_selected(true, "base.en", "base.en");
    assert!(
        result,
        "Should be selected when onboarding done and model matches"
    );
}

#[test]
fn test_mark_model_not_selected_when_onboarding_not_done() {
    let result = should_mark_model_selected(false, "base.en", "base.en");
    assert!(!result, "Should not be selected when onboarding not done");
}

#[test]
fn test_mark_model_not_selected_when_model_mismatch() {
    let result = should_mark_model_selected(true, "base.en", "large-v3");
    assert!(!result, "Should not be selected when model doesn't match");
}

#[test]
fn test_mark_model_not_selected_when_both_false() {
    let result = should_mark_model_selected(false, "base.en", "large-v3");
    assert!(
        !result,
        "Should not be selected when onboarding false and mismatch"
    );
}

#[test]
fn test_mark_model_selected_empty_model_name() {
    let result = should_mark_model_selected(true, "", "");
    assert!(result, "Empty strings should match when onboarding done");
}

#[test]
fn test_mark_model_selected_case_sensitive() {
    let result = should_mark_model_selected(true, "Base.En", "base.en");
    assert!(!result, "Model matching should be case-sensitive");
}

#[test]
fn test_mark_model_selected_with_special_chars() {
    let result = should_mark_model_selected(true, "large-v3-turbo", "large-v3-turbo");
    assert!(result, "Should handle hyphenated model names");
}

#[test]
fn test_mark_model_selected_whitespace_mismatch() {
    let result = should_mark_model_selected(true, "base.en ", "base.en");
    assert!(!result, "Trailing whitespace should cause mismatch");
}

// ============================================================================
// Model Selection Logic Tests (simulating tray menu behavior)
// ============================================================================

mod selection_logic_tests {
    use super::*;

    /// Simulate the logic for determining if a local model is selected
    fn is_local_model_selected(
        active_remote_id: Option<&str>,
        onboarding_done: bool,
        model_name: &str,
        current_model: &str,
    ) -> bool {
        active_remote_id.is_none()
            && should_mark_model_selected(onboarding_done, model_name, current_model)
    }

    #[test]
    fn test_local_model_selected_no_remote() {
        let result = is_local_model_selected(None, true, "base.en", "base.en");
        assert!(result);
    }

    #[test]
    fn test_local_model_not_selected_when_remote_active() {
        let result = is_local_model_selected(Some("remote_1"), true, "base.en", "base.en");
        assert!(
            !result,
            "Local model should not be selected when remote is active"
        );
    }

    #[test]
    fn test_local_model_not_selected_different_model() {
        let result = is_local_model_selected(None, true, "base.en", "large-v3");
        assert!(!result);
    }
}

mod remote_connection_visibility_tests {
    use super::*;

    #[test]
    fn test_self_connection_is_hidden_from_tray() {
        assert!(!should_include_remote_connection_in_tray(
            &ConnectionStatus::SelfConnection
        ));
    }

    #[test]
    fn test_online_connection_is_shown_in_tray() {
        assert!(should_include_remote_connection_in_tray(
            &ConnectionStatus::Online
        ));
    }
}

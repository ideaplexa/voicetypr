//! Remote "paste at cursor" helpers for password-gated sharing servers.

use std::sync::atomic::{AtomicBool, Ordering};

static REMOTE_PASTE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Runtime opt-in, mirrored from `RemoteServerConfig::allow_remote_paste`.
pub fn set_remote_paste_enabled(enabled: bool) {
    REMOTE_PASTE_ENABLED.store(enabled, Ordering::SeqCst);
}

pub fn is_remote_paste_enabled() -> bool {
    REMOTE_PASTE_ENABLED.load(Ordering::SeqCst)
}

/// Fail-closed gate: the host must opt in AND require a non-empty password.
/// Keystroke injection is never allowed on a passwordless LAN host.
pub fn remote_paste_allowed(enabled: bool, password: Option<&str>) -> bool {
    enabled && password.is_some_and(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paste_allowed_requires_opt_in_and_non_empty_password() {
        assert!(!remote_paste_allowed(false, Some("secret")));
        assert!(!remote_paste_allowed(true, None));
        assert!(!remote_paste_allowed(true, Some("")));
        assert!(remote_paste_allowed(true, Some("secret")));
    }

    #[test]
    fn runtime_toggle_round_trips() {
        set_remote_paste_enabled(true);
        assert!(is_remote_paste_enabled());
        set_remote_paste_enabled(false);
        assert!(!is_remote_paste_enabled());
    }
}

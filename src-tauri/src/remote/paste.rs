//! Remote "paste at cursor" helpers for password-gated sharing servers.

use std::sync::atomic::{AtomicBool, Ordering};

pub use voicetypr_core::remote_protocol::remote_paste_allowed;

static REMOTE_PASTE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Runtime opt-in, mirrored from `RemoteServerConfig::allow_remote_paste`.
pub fn set_remote_paste_enabled(enabled: bool) {
    REMOTE_PASTE_ENABLED.store(enabled, Ordering::SeqCst);
}

pub fn is_remote_paste_enabled() -> bool {
    REMOTE_PASTE_ENABLED.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_toggle_round_trips() {
        set_remote_paste_enabled(true);
        assert!(is_remote_paste_enabled());
        set_remote_paste_enabled(false);
        assert!(!is_remote_paste_enabled());
    }
}

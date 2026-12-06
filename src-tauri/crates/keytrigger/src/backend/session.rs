//! When the Windows hook must assume it missed key-ups, and when it must be
//! reinstalled. Windows can drop a low-level hook across a lock, a secure
//! desktop or a sleep without telling the process, and the hook sees no key
//! events while another desktop has input. Pure, so it tests off Windows.

/// What the pump thread was told about the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionSignal {
    /// The input desktop switched. `ours`: input is on the hook's own desktop
    /// when the notification is handled. Notifications arrive late, so one
    /// with `ours` may stand for a whole trip away and back.
    DesktopSwitched { ours: bool },
    /// The machine is going to sleep.
    Suspending,
    /// The machine woke. `ours` as for [`SessionSignal::DesktopSwitched`].
    Resumed { ours: bool },
}

/// What the hook does about a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionAction {
    Nothing,
    /// Input left the user's desktop: any key-up from now on may be lost.
    KeyUpsLost,
    /// Input is on the hook's desktop after a switch or a wake: reinstall.
    Reinstall,
}

/// Whether input is away from the user's desktop, for one installed hook.
#[derive(Debug, Default)]
pub(crate) struct SessionWatch {
    away: bool,
}

impl SessionWatch {
    pub(crate) fn on(&mut self, signal: SessionSignal) -> SessionAction {
        match signal {
            SessionSignal::DesktopSwitched { ours: false }
            | SessionSignal::Suspending
            | SessionSignal::Resumed { ours: false } => {
                if std::mem::replace(&mut self.away, true) {
                    SessionAction::Nothing
                } else {
                    SessionAction::KeyUpsLost
                }
            }
            // Every switch is a gap in the key stream, even one whose way out
            // was never seen as such; and a wake may not have kept the hook.
            SessionSignal::DesktopSwitched { ours: true }
            | SessionSignal::Resumed { ours: true } => {
                self.away = false;
                SessionAction::Reinstall
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SessionAction::*, SessionSignal::*, *};

    fn run(signals: &[SessionSignal]) -> Vec<SessionAction> {
        let mut watch = SessionWatch::default();
        signals.iter().map(|s| watch.on(*s)).collect()
    }

    #[test]
    fn lock_then_unlock_loses_key_ups_once_then_reinstalls() {
        assert_eq!(
            run(&[
                DesktopSwitched { ours: false },
                DesktopSwitched { ours: false },
                DesktopSwitched { ours: true },
            ]),
            vec![KeyUpsLost, Nothing, Reinstall]
        );
    }

    #[test]
    fn sleep_then_wake_to_the_lock_screen_reinstalls_on_unlock() {
        assert_eq!(
            run(&[
                Suspending,
                Resumed { ours: false },
                DesktopSwitched { ours: true },
            ]),
            vec![KeyUpsLost, Nothing, Reinstall]
        );
    }

    #[test]
    fn a_wake_without_a_lock_screen_reinstalls_at_once() {
        assert_eq!(
            run(&[Suspending, Resumed { ours: true }]),
            vec![KeyUpsLost, Reinstall]
        );
        assert_eq!(run(&[Resumed { ours: true }]), vec![Reinstall]);
    }

    #[test]
    fn a_trip_away_seen_only_after_input_came_back_still_reinstalls() {
        // UAC opened and closed while the pump was busy: both late
        // notifications find input on the hook's desktop.
        assert_eq!(
            run(&[
                DesktopSwitched { ours: true },
                DesktopSwitched { ours: true }
            ]),
            vec![Reinstall, Reinstall]
        );
    }
}

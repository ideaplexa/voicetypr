//! What stands between the user and their next dictation, worked out from the
//! same gates a start uses, before one is tried. The tray shows it and "Fix…"
//! acts on it.
use super::runtime::{last_blocker, problem};
use crate::commands::audio::RecordingLicenseState;
use crate::recording::island::{BlockedKind, IslandAction};
use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fix {
    Action(IslandAction),
    /// The main window: setup, or Home's own prompt for the microphone.
    Home,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Blocker {
    pub(super) label: &'static str,
    pub(super) fix: Fix,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Readiness {
    Ready,
    /// Only the licence check is still running.
    Checking,
    Blocked(Blocker),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Microphone {
    Ready,
    /// Voicetypr has not asked for access yet.
    NotAsked,
    Off,
    /// Access is granted, but no input is connected.
    Missing,
}
impl Microphone {
    pub(super) fn new(permission: &str, has_input: bool) -> Self {
        match permission {
            "granted" if has_input => Self::Ready,
            "granted" => Self::Missing,
            "not_determined" => Self::NotAsked,
            _ => Self::Off,
        }
    }
    pub(super) async fn read() -> Self {
        let permission = crate::audio::mic_test::microphone_permission_status()
            .await
            .unwrap_or("denied");
        // Listing inputs before access is granted raises the system prompt.
        let has_input = permission == "granted"
            && (crate::audio::recorder::AudioRecorder::default_input_device_name().is_some()
                || !crate::audio::recorder::AudioRecorder::get_devices().is_empty());
        Self::new(permission, has_input)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Engine {
    Ready,
    Missing,
    CloudKeyMissing,
    RemoteOffline,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Facts {
    setup_done: bool,
    license: RecordingLicenseState,
    trial_not_started: bool,
    engine: Engine,
    microphone: Microphone,
}

fn blocked(kind: BlockedKind, action: IslandAction) -> Readiness {
    Readiness::Blocked(Blocker {
        label: problem(kind),
        fix: Fix::Action(action),
    })
}

/// The first gate that would refuse a start, in the order a start checks them.
fn evaluate(facts: Facts) -> Readiness {
    if !facts.setup_done {
        return Readiness::Blocked(Blocker {
            label: "Setup isn't finished",
            fix: Fix::Home,
        });
    }
    match facts.license {
        RecordingLicenseState::CheckFailed => {
            return blocked(
                BlockedKind::LicenseCheckFailed,
                IslandAction::RecheckLicense,
            )
        }
        RecordingLicenseState::VerificationRequired => {
            return blocked(
                BlockedKind::LicenseVerifyRequired,
                IslandAction::RecheckLicense,
            )
        }
        RecordingLicenseState::Blocked => {
            return blocked(
                if facts.trial_not_started {
                    BlockedKind::TrialNotStarted
                } else {
                    BlockedKind::TrialEnded
                },
                IslandAction::OpenLicense,
            )
        }
        RecordingLicenseState::Ready | RecordingLicenseState::Loading => {}
    }
    match facts.engine {
        Engine::Missing => return blocked(BlockedKind::NoEngine, IslandAction::OpenModels),
        Engine::CloudKeyMissing => {
            return blocked(BlockedKind::CloudKeyMissing, IslandAction::OpenCloudKeys)
        }
        Engine::RemoteOffline => {
            return Readiness::Blocked(Blocker {
                label: "Your other computer is offline",
                fix: Fix::Action(IslandAction::OpenModels),
            })
        }
        Engine::Ready => {}
    }
    match facts.microphone {
        Microphone::NotAsked => {
            return Readiness::Blocked(Blocker {
                label: "Microphone permission needed",
                fix: Fix::Home,
            })
        }
        Microphone::Off => {
            return blocked(
                BlockedKind::MicPermissionDenied,
                IslandAction::OpenMicSettings,
            )
        }
        Microphone::Missing => return blocked(BlockedKind::MicMissing, IslandAction::ChooseMic),
        Microphone::Ready => {}
    }
    if facts.license == RecordingLicenseState::Loading {
        Readiness::Checking
    } else {
        Readiness::Ready
    }
}

/// Whether [`evaluate`] would see this problem itself, so that a failed
/// dictation's blocker is dropped as soon as it is solved.
fn checked_here(kind: BlockedKind) -> bool {
    match kind {
        BlockedKind::LicenseCheckFailed
        | BlockedKind::LicenseVerifyRequired
        | BlockedKind::TrialEnded
        | BlockedKind::TrialNotStarted
        | BlockedKind::StartingUp
        | BlockedKind::NoEngine
        | BlockedKind::CloudKeyMissing
        | BlockedKind::MicPermissionDenied
        | BlockedKind::MicMissing => true,
        BlockedKind::CloudKeyRejected
        | BlockedKind::SonioxStorageFull
        | BlockedKind::DiskFull
        | BlockedKind::MicBusy
        | BlockedKind::MicFailed
        | BlockedKind::AccessibilityOff => false,
    }
}

/// Add what only a real dictation can find out.
fn with_last_failure(now: Readiness, last: Option<(BlockedKind, IslandAction)>) -> Readiness {
    match (now, last) {
        (Readiness::Ready, Some((kind, action))) if !checked_here(kind) => blocked(kind, action),
        (now, _) => now,
    }
}

pub(super) async fn now(app: &AppHandle, microphone: Microphone) -> Readiness {
    let setup_done = app
        .store("settings")
        .ok()
        .and_then(|store| store.get("onboarding_completed").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    let (license, trial_not_started) = match app.try_state::<crate::AppState>() {
        Some(state) => {
            use crate::commands::license::RuntimeLicenseCache;
            let cache = state.license_cache.read().await;
            let not_started = matches!(&*cache, RuntimeLicenseCache::Ready(cached)
                if cached.status.status == crate::license::LicenseState::None);
            (
                crate::commands::audio::recording_license_state(&cache),
                not_started,
            )
        }
        None => (RecordingLicenseState::Loading, false),
    };
    let availability = crate::recognition_availability_snapshot(app).await;
    let engine = if availability.remote_selected && !availability.remote_available {
        Engine::RemoteOffline
    } else if availability.remote_selected {
        Engine::Ready
    } else if availability.cloud_selected && !availability.cloud_ready {
        Engine::CloudKeyMissing
    } else if !availability.any_available()
        || crate::recognition::selected_model_error(app, &availability)
            .await
            .is_some()
    {
        Engine::Missing
    } else {
        Engine::Ready
    };
    with_last_failure(
        evaluate(Facts {
            setup_done,
            license,
            trial_not_started,
            engine,
            microphone,
        }),
        last_blocker(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const READY: Facts = Facts {
        setup_done: true,
        license: RecordingLicenseState::Ready,
        trial_not_started: false,
        engine: Engine::Ready,
        microphone: Microphone::Ready,
    };
    fn told(facts: Facts) -> (&'static str, Fix) {
        match evaluate(facts) {
            Readiness::Blocked(blocker) => (blocker.label, blocker.fix),
            other => panic!("expected a blocker, got {other:?}"),
        }
    }

    #[test]
    fn ready_only_when_every_gate_a_start_checks_is_open() {
        assert_eq!(evaluate(READY), Readiness::Ready);
        use IslandAction::*;
        for (facts, label, fix) in [
            (
                Facts {
                    setup_done: false,
                    ..READY
                },
                "Setup isn't finished",
                Fix::Home,
            ),
            (
                Facts {
                    license: RecordingLicenseState::Blocked,
                    trial_not_started: true,
                    ..READY
                },
                "Trial not started",
                Fix::Action(OpenLicense),
            ),
            (
                Facts {
                    license: RecordingLicenseState::Blocked,
                    ..READY
                },
                "Trial ended",
                Fix::Action(OpenLicense),
            ),
            (
                Facts {
                    license: RecordingLicenseState::CheckFailed,
                    ..READY
                },
                "License check failed",
                Fix::Action(RecheckLicense),
            ),
            (
                Facts {
                    license: RecordingLicenseState::VerificationRequired,
                    ..READY
                },
                "License verification required",
                Fix::Action(RecheckLicense),
            ),
            (
                Facts {
                    engine: Engine::Missing,
                    ..READY
                },
                "No engine available",
                Fix::Action(OpenModels),
            ),
            (
                Facts {
                    engine: Engine::CloudKeyMissing,
                    ..READY
                },
                "Cloud key missing",
                Fix::Action(OpenCloudKeys),
            ),
            (
                Facts {
                    engine: Engine::RemoteOffline,
                    ..READY
                },
                "Your other computer is offline",
                Fix::Action(OpenModels),
            ),
            (
                Facts {
                    microphone: Microphone::NotAsked,
                    ..READY
                },
                "Microphone permission needed",
                Fix::Home,
            ),
            (
                Facts {
                    microphone: Microphone::Off,
                    ..READY
                },
                "Microphone access is off",
                Fix::Action(OpenMicSettings),
            ),
            (
                Facts {
                    microphone: Microphone::Missing,
                    ..READY
                },
                "Microphone missing",
                Fix::Action(ChooseMic),
            ),
        ] {
            assert_eq!(told(facts), (label, fix), "{facts:?}");
        }
    }

    #[test]
    fn a_running_licence_check_never_hides_a_problem_that_is_already_known() {
        let checking = Facts {
            license: RecordingLicenseState::Loading,
            ..READY
        };
        assert_eq!(evaluate(checking), Readiness::Checking);
        assert_eq!(
            told(Facts {
                engine: Engine::Missing,
                ..checking
            })
            .0,
            "No engine available"
        );
    }

    #[test]
    fn microphone_access_and_input_are_told_apart() {
        assert_eq!(Microphone::new("granted", true), Microphone::Ready);
        assert_eq!(Microphone::new("granted", false), Microphone::Missing);
        assert_eq!(
            Microphone::new("not_determined", false),
            Microphone::NotAsked
        );
        for off in ["denied", "restricted"] {
            assert_eq!(Microphone::new(off, false), Microphone::Off);
        }
    }

    #[test]
    fn a_failed_dictation_adds_only_what_the_gates_cannot_see() {
        let busy = Some((BlockedKind::MicBusy, IslandAction::ChooseMic));
        assert_eq!(
            with_last_failure(Readiness::Ready, busy),
            blocked(BlockedKind::MicBusy, IslandAction::ChooseMic)
        );
        // Solved since: the trial was started, the microphone was allowed.
        for solved in [
            (BlockedKind::TrialNotStarted, IslandAction::OpenLicense),
            (
                BlockedKind::MicPermissionDenied,
                IslandAction::OpenMicSettings,
            ),
            (BlockedKind::NoEngine, IslandAction::OpenModels),
        ] {
            assert_eq!(
                with_last_failure(Readiness::Ready, Some(solved)),
                Readiness::Ready
            );
        }
        let ended = blocked(BlockedKind::TrialEnded, IslandAction::OpenLicense);
        assert_eq!(with_last_failure(ended, busy), ended);
    }
}

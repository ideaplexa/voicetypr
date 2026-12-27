//! What differs by target: the backend the worker must report, and the Windows
//! x64 CPU pilot, which has no Core ML behind it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::super::error::ParakeetError;
use super::super::messages::ParakeetResponse;
use super::{cancelled, Attempt, NanoMetal};

/// The one backend each pilot target admits. There is no other: a macOS worker
/// that reports CPU is refused, never run slower.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Backend {
    Metal,
    Cpu,
}

impl Backend {
    pub(super) fn for_target(os: &str, arch: &str) -> Option<Self> {
        match (os, arch) {
            ("macos", "aarch64") => Some(Self::Metal),
            ("windows", "x86_64") => Some(Self::Cpu),
            _ => None,
        }
    }

    /// The `backend` the worker's `ready` line must carry.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Metal => "metal",
            Self::Cpu => "cpu",
        }
    }

    /// Longest one take (at most 35 s of audio) may run before the worker
    /// counts as hung. CPU decodes several times slower than the GPU.
    pub(super) fn take_timeout(self) -> Duration {
        Duration::from_secs(match self {
            Self::Metal => 30,
            Self::Cpu => 180,
        })
    }
}

/// The Windows CPU pilot takes the same CPUs as local Parakeet (AVX2 and
/// companions): the worker runs below that, far too slowly to dictate with.
pub(super) fn cpu_admitted() -> bool {
    crate::onnx_runtime::require_cpu().is_ok()
}

impl NanoMetal {
    /// The CPU pilot's own requirements: an admitted CPU and the side-loaded
    /// worker beside the app (no installer ships it). macOS bundles its worker
    /// and keeps Core ML behind it, so nothing is asked there.
    pub(super) fn target_ready(&self) -> bool {
        match self.backend {
            Some(Backend::Metal) => true,
            Some(Backend::Cpu) => {
                cpu_admitted() && self.program.as_deref().is_some_and(Path::is_file)
            }
            None => false,
        }
    }

    /// Core ML serves the rest of the session after a failure. Without it (CPU)
    /// nothing is latched, and the next take starts a fresh worker.
    pub(super) fn retire(&self) {
        if self.backend == Some(Backend::Metal) {
            self.retired.store(true, Ordering::SeqCst);
        }
    }

    /// Startup opt-in from the store, so the catalog can list the pilot's model
    /// where no other engine lists it.
    #[cfg_attr(
        not(all(target_os = "windows", target_arch = "x86_64")),
        allow(dead_code)
    )]
    pub(crate) fn arm(&self, enabled: bool) {
        self.armed.store(enabled, Ordering::SeqCst);
    }

    /// Whether the Windows catalog shows the 8-bit Nano row.
    pub(crate) fn listed(&self) -> bool {
        self.backend == Some(Backend::Cpu)
            && self.armed.load(Ordering::SeqCst)
            && self.target_ready()
            && self.model_present()
    }

    /// A take where no other engine can run this model: every outcome that is
    /// not the worker's own is a typed error. `unload_other` frees the resident
    /// ONNX model before the worker loads.
    #[cfg_attr(
        not(all(target_os = "windows", target_arch = "x86_64")),
        allow(dead_code)
    )]
    pub(crate) async fn take_without_fallback<Unload>(
        &self,
        serving: bool,
        model: &str,
        audio: &Path,
        language: Option<&str>,
        cancel: Option<&AtomicBool>,
        unload_other: impl FnOnce() -> Unload,
    ) -> Result<ParakeetResponse, ParakeetError>
    where
        Unload: std::future::Future<Output = ()>,
    {
        let (attempt, _) = self
            .take_with_unload(serving, model, audio, language, cancel, || async {
                unload_other().await;
                Ok(true)
            })
            .await;
        match attempt {
            Attempt::Done(result) => result,
            Attempt::Off | Attempt::Fallback(_) if cancel_requested(cancel) => Err(cancelled()),
            Attempt::Off | Attempt::Fallback(_) => Err(ParakeetError::Unavailable(
                "Cohere Nano could not transcribe this take. Check its language and files, or choose another model.".into(),
            )),
        }
    }
}

fn cancel_requested(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::SeqCst))
}

#[cfg(test)]
mod tests {
    use super::super::{Pins, MODEL, PINS};
    use super::*;

    const NANO: &str = "cohere-transcribe-2-nano-8bit";

    #[test]
    fn each_target_admits_exactly_one_backend() {
        assert_eq!(
            Backend::for_target("macos", "aarch64"),
            Some(Backend::Metal)
        );
        assert_eq!(Backend::for_target("windows", "x86_64"), Some(Backend::Cpu));
        for (os, arch) in [
            ("macos", "x86_64"),
            ("windows", "aarch64"),
            ("linux", "x86_64"),
        ] {
            assert_eq!(Backend::for_target(os, arch), None, "{os} {arch}");
        }
        assert_eq!(Backend::Metal.name(), "metal");
        assert_eq!(Backend::Cpu.name(), "cpu");
    }

    /// A tiny stand-in package: presence and size are what `serves` reads.
    fn cpu_pilot(dir: &Path, model: bool, worker: bool) -> NanoMetal {
        let mut pins: Pins = PINS;
        pins.model.size = 1;
        if model {
            std::fs::write(dir.join(MODEL.name), b"m").unwrap();
        }
        let program = dir.join("cohere-worker");
        if worker {
            std::fs::write(&program, b"not a program").unwrap();
        }
        let mut pilot = NanoMetal::with(dir.to_path_buf(), Some(program), pins);
        pilot.backend = Some(Backend::Cpu);
        pilot.arm(true);
        pilot
    }

    #[tokio::test]
    async fn cpu_pilot_needs_flag_cpu_model_and_worker() {
        for (model, worker) in [(false, true), (true, false), (true, true)] {
            let dir = tempfile::tempdir().unwrap();
            let pilot = cpu_pilot(dir.path(), model, worker);
            let complete = model && worker;
            assert_eq!(pilot.serves(true, NANO, Some("en")), complete);
            assert_eq!(pilot.listed(), complete);
            assert!(!pilot.serves(false, NANO, Some("en")), "flag off");
            pilot.arm(false);
            assert!(!pilot.listed(), "flag off");
        }

        let dir = tempfile::tempdir().unwrap();
        let pilot = cpu_pilot(dir.path(), true, true);
        crate::onnx_runtime::without_cpu(|| {
            assert!(!pilot.serves(true, NANO, Some("en")));
            assert!(!pilot.listed());
        });

        // Not serving: a typed error, and nothing is unloaded or started.
        let result = pilot
            .take_without_fallback(false, NANO, dir.path(), Some("en"), None, || async {
                panic!("the resident model stays")
            })
            .await;
        assert!(matches!(result, Err(ParakeetError::Unavailable(_))));
    }

    #[test]
    fn the_mac_pilot_is_never_listed_by_the_cpu_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut pilot = cpu_pilot(dir.path(), true, true);
        pilot.backend = Some(Backend::Metal);
        assert!(!pilot.listed());
        pilot.backend = None;
        assert!(!pilot.serves(true, NANO, Some("en")));
    }
}

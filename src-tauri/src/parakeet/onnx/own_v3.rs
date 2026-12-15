#![cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    allow(dead_code)
)]

use std::path::Path;

use super::download::MODEL_ID;
use crate::parakeet::download::{self, Manifest, ModelFile, Published};

const BUNDLE: ModelFile = ModelFile {
    name: "parakeet-v3-w7-mse.bin",
    size: 683_503_278,
    sha256: "b40944502cb3c16589681aa0743f73cce8195da042cf60de7c560aaf9fcf4148",
};
const FILES: [ModelFile; 1] = [BUNDLE];
pub(super) const MODEL: &str = "parakeet-v3-own";
const LOCAL_REVISION: &str = "own-w7-mse-v1";
const SOURCE: Option<Published> = None;

fn manifest() -> Manifest<'static> {
    Manifest {
        model: MODEL,
        label: "Parakeet",
        revision: SOURCE.map_or(LOCAL_REVISION, |source| source.revision),
        files: &FILES,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Pilot {
    Off,
    TryOwn,
    Fallback(Outcome),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Outcome {
    UnsupportedCpu,
    UnverifiedPackage,
    UnverifiedComparator,
    LoadFailed,
    InferenceFailed,
    Cancelled,
    Ok,
}

#[derive(Default)]
pub(super) struct FallbackLatch(std::sync::Mutex<Option<Outcome>>);

impl FallbackLatch {
    pub(super) fn get(&self) -> Option<Outcome> {
        *self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn set(&self, outcome: Option<Outcome>) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = outcome;
    }
}

fn policy(beta: bool, model: &str, enabled: bool, supports_own: impl FnOnce() -> bool) -> Pilot {
    if !beta || model != MODEL_ID || !enabled {
        Pilot::Off
    } else if supports_own() {
        Pilot::TryOwn
    } else {
        Pilot::Fallback(Outcome::UnsupportedCpu)
    }
}

async fn verify_package(
    directory: &Path,
    manifest: &Manifest<'_>,
    stop: &std::sync::atomic::AtomicBool,
) -> bool {
    download::verify_installed(directory, manifest, Some(stop)).await
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod windows;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(super) use windows::{build_model, OwnModel};
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(crate) use windows::{candidate, enabled, report, Placement, WindowsPilot};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_v3_flag_off_keeps_ort() {
        assert_eq!(
            policy(true, MODEL_ID, false, || panic!("flag is off")),
            Pilot::Off
        );
        assert_eq!(
            policy(false, MODEL_ID, true, || panic!("stable build")),
            Pilot::Off
        );
        assert_eq!(
            policy(true, super::super::download::ULTRA_ID, true, || panic!(
                "not V3"
            )),
            Pilot::Off
        );
        assert_eq!(policy(true, MODEL_ID, true, || true), Pilot::TryOwn);
    }

    #[test]
    fn own_v3_unsupported_cpu_stays_on_ort() {
        assert_eq!(
            policy(true, MODEL_ID, true, || false),
            Pilot::Fallback(Outcome::UnsupportedCpu)
        );
    }

    #[test]
    fn own_v3_fallback_is_latched_until_explicit_reload() {
        let latch = FallbackLatch::default();
        assert_eq!(latch.get(), None);
        latch.set(Some(Outcome::LoadFailed));
        for _ in 0..3 {
            assert_eq!(latch.get(), Some(Outcome::LoadFailed));
        }
        latch.set(None);
        assert_eq!(latch.get(), None);
    }

    #[tokio::test]
    async fn own_v3_rejects_unverified_package() {
        use sha2::{Digest, Sha256};
        use std::sync::atomic::{AtomicBool, Ordering};

        let valid = b"verified fixture";
        let directory = tempfile::tempdir().unwrap();
        let hash = format!("{:x}", Sha256::digest(valid));
        let fixture = [ModelFile {
            name: BUNDLE.name,
            size: valid.len() as u64,
            sha256: Box::leak(hash.into_boxed_str()),
        }];
        let expected = Manifest {
            files: &fixture,
            ..manifest()
        };
        let bundle = directory.path().join(BUNDLE.name);
        let marker = directory.path().join(download::MARKER);
        let cancel = AtomicBool::new(false);
        std::fs::write(&bundle, valid).unwrap();
        assert!(!verify_package(directory.path(), &expected, &cancel).await);
        std::fs::write(&marker, expected.revision).unwrap();
        std::fs::write(&bundle, b"corrupt! fixture").unwrap();
        assert!(!verify_package(directory.path(), &expected, &cancel).await);
        std::fs::write(&bundle, valid).unwrap();
        assert!(verify_package(directory.path(), &expected, &cancel).await);
        cancel.store(true, Ordering::SeqCst);
        assert!(!verify_package(directory.path(), &expected, &cancel).await);
    }
}

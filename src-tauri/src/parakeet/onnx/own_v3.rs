#![cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    allow(dead_code)
)]

use std::hash::{Hash, Hasher};
use std::path::Path;

use super::download::MODEL_ID;
use crate::parakeet::download::{self, Manifest, ModelFile, Published};
use crate::parakeet::messages::ParakeetVocabularyTerm;
use crate::provider_capabilities::{parakeet_vocabulary_bias, BiasSettings, ParakeetBackend};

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

/// One take's vocabulary for the own runtime: the user's words, kept in memory
/// for this take only, the key of the trie they compile to, and the language's
/// bias settings.
pub(crate) struct BiasList {
    key: u64,
    words: Vec<String>,
    settings: BiasSettings,
}

impl BiasList {
    /// The take's list, only when the hidden flag is on, the take tries the own
    /// runtime, its language is enabled and the list is not empty.
    pub(crate) fn for_take(
        flag: bool,
        pilot: Pilot,
        language: Option<&str>,
        terms: &[ParakeetVocabularyTerm],
    ) -> Option<Self> {
        if !flag || pilot != Pilot::TryOwn || terms.is_empty() {
            return None;
        }
        let settings = parakeet_vocabulary_bias(ParakeetBackend::Own, language)?;
        let words: Vec<String> = terms.iter().map(|term| term.text.clone()).collect();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        words.hash(&mut hasher);
        Some(Self {
            key: hasher.finish(),
            words,
            settings,
        })
    }

    pub(crate) fn settings(&self) -> BiasSettings {
        self.settings
    }
}

/// The compiled list cached beside the loaded model: the list's key and its
/// compiled form (token ids), never the words.
#[derive(Debug)]
pub(crate) struct BiasCache<V> {
    entry: Option<(u64, V)>,
}

impl<V> Default for BiasCache<V> {
    fn default() -> Self {
        Self { entry: None }
    }
}

impl<V> BiasCache<V> {
    /// The last compiled form, if any.
    pub(crate) fn current(&self) -> Option<&V> {
        self.entry.as_ref().map(|(_, value)| value)
    }

    /// The compiled form of `list`, compiling only when the list changed.
    pub(crate) fn compiled(&mut self, list: &BiasList, compile: impl FnOnce(&[String]) -> V) -> &V {
        if self.entry.as_ref().is_some_and(|(key, _)| *key != list.key) {
            self.entry = None;
        }
        &self
            .entry
            .get_or_insert_with(|| (list.key, compile(&list.words)))
            .1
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
pub(crate) use windows::{bias_enabled, candidate, enabled, report, Placement, WindowsPilot};
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(super) use windows::{build_model, OwnModel};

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

    fn terms(words: &[&str]) -> Vec<ParakeetVocabularyTerm> {
        words
            .iter()
            .map(|word| ParakeetVocabularyTerm {
                text: (*word).to_owned(),
                aliases: Vec::new(),
            })
            .collect()
    }

    #[test]
    fn bias_flag_off_changes_nothing() {
        let list = terms(&["Voicetypr", "Nishat"]);
        for pilot in [
            Pilot::Off,
            Pilot::TryOwn,
            Pilot::Fallback(Outcome::LoadFailed),
        ] {
            assert!(BiasList::for_take(false, pilot, Some("en"), &list).is_none());
        }
    }

    #[test]
    fn bias_requires_own_runtime_backend() {
        let list = terms(&["Voicetypr"]);
        for pilot in [
            Pilot::Off,
            Pilot::Fallback(Outcome::UnsupportedCpu),
            Pilot::Fallback(Outcome::UnverifiedPackage),
            Pilot::Fallback(Outcome::LoadFailed),
        ] {
            assert!(BiasList::for_take(true, pilot, Some("en"), &list).is_none());
        }
        assert!(BiasList::for_take(true, Pilot::TryOwn, Some("en"), &[]).is_none());
        assert!(BiasList::for_take(true, Pilot::TryOwn, None, &list).is_none());
        assert!(BiasList::for_take(true, Pilot::TryOwn, Some("ja"), &list).is_none());
        let english = BiasList::for_take(true, Pilot::TryOwn, Some("en"), &list).unwrap();
        assert_eq!(
            Some(english.settings()),
            parakeet_vocabulary_bias(ParakeetBackend::Own, Some("en"))
        );
    }

    #[test]
    fn bias_list_change_recompiles_once() {
        let mut cache = BiasCache::default();
        let mut compiles = 0;
        let mut compile = |words: &[String]| {
            compiles += 1;
            words.len()
        };
        let first = BiasList::for_take(true, Pilot::TryOwn, Some("en"), &terms(&["Alpha", "Beta"]))
            .unwrap();
        let changed = BiasList::for_take(
            true,
            Pilot::TryOwn,
            Some("en"),
            &terms(&["Alpha", "Gamma", "Delta"]),
        )
        .unwrap();
        assert_eq!(*cache.compiled(&first, &mut compile), 2);
        assert_eq!(*cache.compiled(&first, &mut compile), 2);
        assert_eq!(*cache.compiled(&changed, &mut compile), 3);
        assert_eq!(*cache.compiled(&changed, &mut compile), 3);
        assert_eq!(*cache.compiled(&first, &mut compile), 2);
        assert_eq!(compiles, 3);
    }

    #[test]
    fn bias_cache_never_contains_plain_words() {
        let words = ["Zebulonquist", "Marrowfeld"];
        let list = BiasList::for_take(true, Pilot::TryOwn, Some("en"), &terms(&words)).unwrap();
        let mut cache = BiasCache::default();
        cache.compiled(&list, |words| {
            words
                .iter()
                .map(|word| word.len() as u32)
                .collect::<Vec<_>>()
        });
        drop(list);
        let stored = format!("{cache:?}");
        assert!(stored.contains("10"));
        for word in words {
            assert!(!stored.contains(word));
            assert!(!stored.to_lowercase().contains(&word.to_lowercase()));
        }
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

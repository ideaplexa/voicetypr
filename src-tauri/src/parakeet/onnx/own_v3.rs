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

/// Most saved words any take biases toward: the largest list size the harm
/// gate measured. Each language's cap (`BiasSettings::max_words`) is at most
/// this. Engine vocabularies are priority ordered (personal terms before pack
/// terms), so a longer list keeps its first words.
pub(crate) const MAX_BIAS_WORDS: usize = 500;

/// One take's vocabulary for the own runtime: the user's words, kept in memory
/// for this take only, the key of the trie they compile to, and the language's
/// bias settings.
pub(crate) struct BiasList {
    key: u64,
    words: Vec<String>,
    dropped: u32,
    settings: BiasSettings,
}

/// Content-free counts for one take's biasing, for the own-runtime log line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BiasReport {
    pub words: u32,
    pub dropped: u32,
    pub started: u32,
    pub accepted: u32,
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
        Self::for_backend(ParakeetBackend::Own, language, terms)
    }

    pub(crate) fn for_backend(
        backend: ParakeetBackend,
        language: Option<&str>,
        terms: &[ParakeetVocabularyTerm],
    ) -> Option<Self> {
        if terms.is_empty() {
            return None;
        }
        let settings = parakeet_vocabulary_bias(backend, language)?;
        let cap = settings.max_words.min(MAX_BIAS_WORDS);
        let dropped = terms.len().saturating_sub(cap);
        let words: Vec<String> = terms
            .iter()
            .take(cap)
            .map(|term| term.text.clone())
            .collect();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        words.hash(&mut hasher);
        Some(Self {
            key: hasher.finish(),
            words,
            dropped: u32::try_from(dropped).unwrap_or(u32::MAX),
            settings,
        })
    }

    pub(crate) fn words(&self) -> &[String] {
        &self.words
    }

    pub(crate) fn settings(&self) -> BiasSettings {
        self.settings
    }

    pub(crate) fn dropped(&self) -> u32 {
        self.dropped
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
    fn ort_uses_calibrated_languages_without_the_pilot_flag() {
        let terms = terms(&["Voicetypr"]);
        let list = |language| BiasList::for_backend(ParakeetBackend::Ort, language, &terms);
        assert_eq!(list(Some("en-US")).unwrap().words(), ["Voicetypr"]);
        assert_eq!(list(Some("es")).unwrap().settings().max_words, 100);
        assert!(list(None).is_none());
        assert!(list(Some("ja")).is_none());
    }

    #[test]
    fn pilot_bias_requires_own_runtime_backend() {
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
            words.join(" ")
        };
        let list = |words: &[&str]| {
            BiasList::for_take(true, Pilot::TryOwn, Some("en"), &terms(words)).unwrap()
        };
        let first = list(&["Alpha", "Beta"]);
        let same_length = list(&["Alpha", "Bets"]);
        let same_words_again = list(&["Alpha", "Beta"]);
        assert_eq!(cache.compiled(&first, &mut compile), "Alpha Beta");
        assert_eq!(
            cache.compiled(&same_words_again, &mut compile),
            "Alpha Beta"
        );
        assert_eq!(cache.compiled(&same_length, &mut compile), "Alpha Bets");
        assert_eq!(cache.compiled(&same_length, &mut compile), "Alpha Bets");
        assert_eq!(cache.compiled(&first, &mut compile), "Alpha Beta");
        assert_eq!(compiles, 3);
    }

    #[test]
    fn bias_list_keeps_priority_ordered_words_up_to_the_measured_size() {
        let words: Vec<String> = (0..MAX_BIAS_WORDS + 7)
            .map(|n| format!("word{n}"))
            .collect();
        let saved: Vec<&str> = words.iter().map(String::as_str).collect();
        let list = BiasList::for_take(true, Pilot::TryOwn, Some("en"), &terms(&saved)).unwrap();
        assert_eq!(list.dropped(), 7);
        assert_eq!(list.words.len(), MAX_BIAS_WORDS);
        assert_eq!(list.words.first().map(String::as_str), Some("word0"));
        let last_kept = format!("word{}", MAX_BIAS_WORDS - 1);
        assert_eq!(list.words.last(), Some(&last_kept));
        let short =
            BiasList::for_take(true, Pilot::TryOwn, Some("en"), &terms(&saved[..20])).unwrap();
        assert_eq!((short.dropped(), short.words.len()), (0, 20));
        let capped =
            BiasList::for_take(true, Pilot::TryOwn, Some("es"), &terms(&saved[..150])).unwrap();
        assert_eq!((capped.dropped(), capped.words.len()), (50, 100));
        assert_eq!(capped.words.first().map(String::as_str), Some("word0"));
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

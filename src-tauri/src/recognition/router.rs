//! Router v1: picks the engine and model for a dictation language from the
//! machine, what is downloaded and the cloud keys. Pure: no I/O, no AppHandle.
//!
//! Every row and its evidence is in the router v1 design note (MOI-1278).
//! A language with a real-speech measurement on that machine class gets the
//! measured choice; every other case keeps the order today's auto-select uses,
//! marked `Unproven`, so no default changes without a measurement.
//!
//! Callers: auto-select when nothing is selected, and the engine switch when the
//! user picks a dictation language the selected model can't do.

use std::collections::BTreeSet;

use super::whisper_small_wer::FLEURS as WHISPER_FLEURS;
use crate::whisper::manager::{MULTILINGUAL_SMALL, MULTILINGUAL_SMALL_SIZE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Machine {
    MacAppleSilicon,
    MacIntel,
    WindowsX64 { gpu: Gpu, parakeet_cpu: bool },
    Other,
}

/// Whether Whisper runs on a graphics card: `Usable` only once the GPU sidecar
/// has run on this PC and acceleration is not set to CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gpu {
    Usable,
    None,
}

pub struct Facts<'a> {
    pub machine: Machine,
    /// The dictation language, an ISO code such as "de".
    pub language: &'a str,
    /// Every language the user speaks, including `language`.
    pub spoken: &'a [&'a str],
    /// Local model ids whose files are verified.
    pub downloaded: &'a BTreeSet<String>,
    /// Cloud providers with a saved key, by id ("soniox", "deepgram", ...).
    pub cloud_keys: &'a [&'a str],
    /// Concrete cloud model ids keyed by provider id, for coverage checks that
    /// differ by model (for example Deepgram Nova 2 versus Nova 3).
    pub cloud_models: &'a [(&'a str, &'a str)],
    /// The user allows audio to leave the machine.
    pub cloud_allowed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Clearly more accurate on real speech in this language.
    MostAccurate,
    /// As accurate as the alternatives here, and faster.
    AsAccurateAndFaster,
    /// The only local engine that speaks this language fast enough.
    OnlyOption,
    /// Not measured yet: the choice the app makes today.
    TodaysChoice,
    /// A more accurate engine here is known to drop stretches of long dictations.
    KeepsLongDictations,
    /// A more accurate model here can't do the other languages you speak.
    CoversAllYourLanguages,
    /// More accurate on short takes, but known to drop stretches of long ones.
    MoreAccurateOnShortTakes,
    /// Usable now without a download.
    AlreadyDownloaded,
    /// Slower than real time on this PC: listed, never chosen.
    TooSlowHere,
    /// Does not meet the accuracy threshold for recommending it in this language.
    NotRecommendedForAccuracy,
    /// Listed for the user to pick.
    Alternative,
}

impl Reason {
    pub(super) fn allows_automatic_choice(self) -> bool {
        !matches!(self, Self::TooSlowHere | Self::NotRecommendedForAccuracy)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", content = "source", rename_all = "snake_case")]
pub enum Evidence {
    /// A real-speech measurement on this machine class, named by its report.
    Measured(&'static str),
    OnlyOption,
    Unproven,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Choice {
    pub engine: &'static str,
    pub model: &'static str,
    pub reason: Reason,
    pub evidence: Evidence,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Route {
    /// What to run with everything downloaded; `None` when nothing speaks the language.
    pub best: Option<Choice>,
    /// What to run now without a download, if anything can.
    pub ready: Option<Choice>,
    /// Everything else that speaks the language, in order.
    pub others: Vec<Choice>,
}

const FLEURS: &str = "VOIC-25 FLEURS, 3 Dec 2026";
const FLEURS_EN_V2: &str = "VOIC-25 FLEURS English with Parakeet V2, 7 Dec 2026";
/// VOIC-33 on an M4 Pro, Parakeet Ultra in Core ML int8 (FluidInference
/// parakeet-ultra-coreml at 95eaa59a), on the same 25 FLEURS clips per
/// language as the rows above, paired bootstrap. Ultra decodes a 10.6 s clip
/// in 58 ms (median) against Turbo's 0.99 s for a 15 s take, so where the two
/// are as accurate Ultra is the faster.
const FLEURS_ULTRA: &str = "VOIC-33 FLEURS with Parakeet Ultra, 8 Dec 2026";
/// VOIC-25 on the Mac, 9 Dec: Parakeet Ultra and V3 through one sidecar build
/// of this release over the 100 FLEURS clips per language behind the FLEURS
/// rows, paired against those rows' Turbo.
const FLEURS_100_ULTRA: &str = "VOIC-25 FLEURS with Parakeet Ultra, 9 Dec 2026";
const ULTRA: &str = "parakeet-ultra";
const V3: &str = "parakeet-tdt-0.6b-v3";
const V2: &str = "parakeet-tdt-0.6b-v2";
const TURBO: &str = "large-v3-turbo";
const LARGE_V3: &str = "large-v3";
/// Ryzen 7 5825U with a Radeon iGPU. Accuracy: 25 FLEURS clips per language,
/// 7 Dec. Speed: the optimised whisper.cpp build (MOI-1322), 8 Dec.
const WINDOWS_LAPTOP: &str =
    "VOIC-25 Windows laptop FLEURS, accuracy 7 Dec 2026, speed 8 Dec 2026 (MOI-1322 build)";

/// Windows x64 with Parakeet on the CPU and a proven GPU: per language, the
/// measured order. Turbo on the GPU is more accurate in each language (paired
/// bootstrap, at least 96%); Parakeet V3 on the CPU takes 0.11x the audio's
/// length against Turbo's 0.69x (median, 0.43 to 1.07x). The long-take rule
/// keeps Parakeet V3 first.
const WINDOWS_GPU_MEASURED: &[(&str, &[&str], Reason, &str)] = &[
    // WER %, Turbo on the GPU / Parakeet V3 on the CPU.
    ("en", &[TURBO, V3], Reason::MostAccurate, WINDOWS_LAPTOP), // 5.1 / 10.8
    ("de", &[TURBO, V3], Reason::MostAccurate, WINDOWS_LAPTOP), // 5.5 / 8.2
    ("es", &[TURBO, V3], Reason::MostAccurate, WINDOWS_LAPTOP), // 3.7 / 5.3
    ("pl", &[TURBO, V3], Reason::MostAccurate, WINDOWS_LAPTOP), // 5.3 / 11.6
];

/// Whisper models slower than real time when they run on the CPU on Windows:
/// Turbo takes 2.15x the audio's length on an 8-core Zen 3 with the optimised
/// build, and Large v3 runs Turbo's encoder with a larger decoder. Base
/// (English) keeps up there, at 0.14 to 0.16x.
fn too_slow(machine: Machine, engine: &str, model: &str) -> bool {
    matches!(machine, Machine::WindowsX64 { gpu: Gpu::None, .. })
        && engine == "whisper"
        && matches!(model, TURBO | LARGE_V3)
}

/// Apple Silicon: per language, the measured order and why the first wins.
/// Turbo and Parakeet V3 are within the 1.5 s stop-to-text limit; Large v3 is not.
const APPLE_SILICON_MEASURED: &[(&str, &[&str], Reason, &str)] = &[
    // Ultra sits directly ahead of V3 in en, nl and pl: VOIC-40, 10 Dec, Ultra vs V3 in one
    // ONNX export recipe with `<unk>` removed, on unseen FLEURS test speech and the
    // VoxPopuli test set, paired bootstrap per language. Turbo and V2 keep their places.
    // en, Ultra / V3 WER %: FLEURS 4.95 / 5.60 (CI -0.90 to -0.42), VoxPopuli 6.05 / 6.70
    // (-0.85 to -0.47).
    (
        "en",
        &[V2, TURBO, ULTRA, V3],
        Reason::AsAccurateAndFaster,
        FLEURS_EN_V2,
    ),
    // WER % Ultra / Turbo / V3: 3.8 / 3.4 / 9.8. No clear difference from Turbo
    // (Ultra lower in 16% of resamples, not Turbo lower in 95%); beats V3 (99.7%).
    (
        "es",
        &[ULTRA, TURBO, V3],
        Reason::AsAccurateAndFaster,
        FLEURS_ULTRA,
    ),
    // VOIC-25, 9 Dec, 100 FLEURS clips: Turbo 4.8 is ahead of Ultra 5.9 (97%).
    // nl, Ultra / V3: FLEURS 6.88 / 7.66 (CI -1.17 to -0.37), VoxPopuli 11.05 / 12.04
    // (-1.25 to -0.74).
    ("nl", &[TURBO, ULTRA, V3], Reason::MostAccurate, FLEURS),
    // pl, Ultra / V3: FLEURS 6.25 / 7.20 (CI -1.27 to -0.63), VoxPopuli 6.54 / 7.64
    // (-1.37 to -0.85).
    ("pl", &[TURBO, ULTRA, V3], Reason::MostAccurate, FLEURS),
    // 4.8 / 5.2 / 7.1. Ultra ties Turbo and beats V3 (99.6%).
    (
        "de",
        &[ULTRA, V3, TURBO],
        Reason::AsAccurateAndFaster,
        FLEURS_ULTRA,
    ),
    // 4.2 / 4.7 / 5.2. Beats V3 (99.8%); Ultra lower than Turbo in 85%.
    (
        "fr",
        &[ULTRA, V3, TURBO],
        Reason::AsAccurateAndFaster,
        FLEURS_100_ULTRA,
    ),
    // 2.2 / 2.4 / 2.8. Beats V3 (99.8%); Ultra lower than Turbo in 70%.
    (
        "it",
        &[ULTRA, V3, TURBO],
        Reason::AsAccurateAndFaster,
        FLEURS_100_ULTRA,
    ),
    // 2.8 / 3.4 / 3.6. Beats V3 (99.2%); Ultra lower than Turbo in 94.6%.
    (
        "pt",
        &[ULTRA, V3, TURBO],
        Reason::AsAccurateAndFaster,
        FLEURS_100_ULTRA,
    ),
];

/// The Whisper catalog's ranking fields (whisper/manager.rs), checked by a test:
/// (name, recommended, speed_score, accuracy_score, size).
const WHISPER: &[(&str, bool, u8, u8, u64)] = &[
    ("base.en", false, 8, 5, 147_964_211),
    (LARGE_V3, true, 2, 9, 3_095_033_483),
    (TURBO, true, 7, 9, 1_624_555_275),
    ("small.en", false, 7, 6, 487_614_201),
];

/// Cloud providers in the order they are offered; Deepgram is measured below
/// every local Whisper (VOIC-25 FLEURS), so it comes last.
const CLOUD: &[&str] = &[
    "soniox", "openai", "groq", "cohere", "gemini", "muse", "deepgram",
];

/// Engines known to drop whole stretches of dictations over 30 s (VOIC-25,
/// med-dictate, surprise 7). One is never chosen over an engine without that
/// loss until the gap guard is proven on real long takes or the router can see
/// the take's length.
const LONG_TAKE_LOSS: &[&str] = &["whisper"];
const LONG_TAKES: &str = "VOIC-25 med-dictate long dictations";

fn english_only(engine: &str, model: &str) -> bool {
    crate::menu::languages::supported(model, engine, None)
        .iter()
        .all(|(code, _)| code == "en")
}

fn speaks(engine: &str, model: &str, language: &str) -> bool {
    crate::menu::languages::supported(model, engine, None)
        .iter()
        .any(|(code, _)| code == language)
}

/// The order today's auto-select uses: Parakeet by (recommended, accuracy,
/// smaller), then Whisper by (recommended, accuracy, smaller), or by speed
/// first on a machine that runs Whisper on the CPU.
fn todays_order(machine: Machine) -> Vec<(&'static str, &'static str)> {
    let (os, arch, parakeet_cpu) = match machine {
        Machine::MacAppleSilicon => ("macos", "aarch64", true),
        Machine::MacIntel => ("macos", "x86_64", true),
        Machine::WindowsX64 { parakeet_cpu, .. } => ("windows", "x86_64", parakeet_cpu),
        Machine::Other => ("other", "other", false),
    };
    let mut parakeet = crate::parakeet::models::catalog_with_cpu(os, arch, || {
        if parakeet_cpu {
            Ok(())
        } else {
            Err("unsupported")
        }
    });
    parakeet.sort_by(|a, b| {
        b.recommended
            .cmp(&a.recommended)
            .then(b.accuracy_score.cmp(&a.accuracy_score))
            .then(a.estimated_size.cmp(&b.estimated_size))
    });
    let whisper_on_cpu = matches!(
        machine,
        Machine::MacIntel | Machine::WindowsX64 { gpu: Gpu::None, .. }
    );
    let mut whisper = WHISPER.to_vec();
    if matches!(machine, Machine::WindowsX64 { gpu: Gpu::None, .. }) {
        whisper.push((MULTILINGUAL_SMALL, false, 7, 6, MULTILINGUAL_SMALL_SIZE));
    }
    whisper.sort_by(|a, b| {
        let first = b.1.cmp(&a.1);
        let rest = if whisper_on_cpu {
            b.2.cmp(&a.2).then(b.3.cmp(&a.3))
        } else {
            b.3.cmp(&a.3)
        };
        first
            .then(rest)
            .then((a.0 == MULTILINGUAL_SMALL).cmp(&(b.0 == MULTILINGUAL_SMALL)))
            .then(a.4.cmp(&b.4))
    });
    parakeet
        .into_iter()
        .map(|m| ("parakeet", m.id))
        .chain(whisper.into_iter().map(|w| ("whisper", w.0)))
        .collect()
}

const MAX_RECOMMENDED_WER: f32 = 30.0;
const SMALL_WER_MARGIN: f32 = 9.0;

fn qualifies(wer: Option<f32>, ceiling: f32) -> bool {
    wer.is_some_and(|wer| wer <= ceiling)
}

fn whisper_wer(language: &str) -> (Option<f32>, Option<f32>) {
    WHISPER_FLEURS
        .iter()
        .find_map(|&(code, small, large_v2)| (code == language).then_some((small, large_v2)))
        .unwrap_or_default()
}

fn small_meets_cutoff(language: &str) -> bool {
    qualifies(
        whisper_wer(language).0,
        MAX_RECOMMENDED_WER - SMALL_WER_MARGIN,
    )
}

pub(super) fn small_may_be_auto_selected(machine: Machine, language: &str) -> bool {
    !matches!(machine, Machine::WindowsX64 { gpu: Gpu::None, .. }) || small_meets_cutoff(language)
}

pub fn route(facts: &Facts) -> Route {
    let language = facts.language;
    let mut ordered = Vec::new();
    let mut excluded = Vec::new();
    for (engine, model) in todays_order(facts.machine) {
        if !speaks(engine, model, language) {
            continue;
        }
        let (reason, evidence) = if too_slow(facts.machine, engine, model) {
            (Reason::TooSlowHere, Evidence::Measured(WINDOWS_LAPTOP))
        } else if model == MULTILINGUAL_SMALL
            && !small_may_be_auto_selected(facts.machine, language)
        {
            (Reason::NotRecommendedForAccuracy, Evidence::Unproven)
        } else {
            ordered.push((engine, model));
            continue;
        };
        excluded.push(Choice {
            engine,
            model,
            reason,
            evidence,
        });
    }
    let table = match facts.machine {
        Machine::MacAppleSilicon => APPLE_SILICON_MEASURED,
        Machine::WindowsX64 {
            gpu: Gpu::Usable,
            parakeet_cpu: true,
        } => WINDOWS_GPU_MEASURED,
        _ => &[],
    };
    let measured = table.iter().find(|(code, ..)| *code == language);
    // On a Windows CPU Turbo and Large v3 fall behind real time, while Parakeet V3
    // and Base (English) keep up; measured on the same laptop.
    let windows_cpu_measured = matches!(
        facts.machine,
        Machine::WindowsX64 {
            gpu: Gpu::None,
            parakeet_cpu: true,
        }
    ) && WINDOWS_GPU_MEASURED
        .iter()
        .any(|(code, ..)| *code == language);

    // The measured order first, then today's order for the rest.
    if let Some((_, ranking, ..)) = measured {
        ordered.sort_by_key(|(_, m)| ranking.iter().position(|r| r == m).unwrap_or(usize::MAX));
    }

    // An English-only model is chosen only for someone who speaks only English,
    // so changing the dictation language never needs a second model.
    let only_english = facts.spoken.iter().all(|code| *code == "en");
    let eligible = |(engine, model): &(&str, &str)| only_english || !english_only(engine, model);
    let rank = ordered
        .iter()
        .position(|c| eligible(c) && !LONG_TAKE_LOSS.contains(&c.0))
        .or_else(|| ordered.iter().position(eligible));

    let best = rank.map(|rank| {
        let (engine, model) = ordered[rank];
        let skipped = &ordered[..rank];
        let (reason, evidence) = if skipped.iter().any(|(e, _)| LONG_TAKE_LOSS.contains(e)) {
            (Reason::KeepsLongDictations, Evidence::Measured(LONG_TAKES))
        } else if !skipped.is_empty() {
            (Reason::CoversAllYourLanguages, Evidence::OnlyOption)
        } else if let Some((_, _, reason, source)) = measured {
            (*reason, Evidence::Measured(source))
        } else if windows_cpu_measured && engine == "parakeet" {
            let whisper_measured =
                |c: &(&str, &str)| LONG_TAKE_LOSS.contains(&c.0) && c.1 != MULTILINGUAL_SMALL;
            if ordered.iter().any(|c| whisper_measured(c) && eligible(c)) {
                (Reason::KeepsLongDictations, Evidence::Measured(LONG_TAKES))
            } else if ordered.iter().any(whisper_measured) {
                (Reason::CoversAllYourLanguages, Evidence::OnlyOption)
            } else if ordered.iter().any(|c| c.1 == MULTILINGUAL_SMALL) {
                (Reason::TodaysChoice, Evidence::Unproven)
            } else {
                (Reason::OnlyOption, Evidence::Measured(WINDOWS_LAPTOP))
            }
        } else if facts.machine == Machine::MacAppleSilicon && (engine, model) == ("whisper", TURBO)
        {
            // Large v3 also speaks it but is over the speed limit (VOIC-25 MOI-929).
            (Reason::OnlyOption, Evidence::OnlyOption)
        } else {
            (Reason::TodaysChoice, Evidence::Unproven)
        };
        Choice {
            engine,
            model,
            reason,
            evidence,
        }
    });

    let local_others = ordered
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != rank)
        .map(|(i, &(engine, model))| {
            let shorter = rank.is_some_and(|r| i < r) && LONG_TAKE_LOSS.contains(&engine);
            let (reason, evidence) = match measured {
                Some((_, _, _, source)) if shorter => {
                    (Reason::MoreAccurateOnShortTakes, Evidence::Measured(source))
                }
                _ => (Reason::Alternative, Evidence::Unproven),
            };
            Choice {
                engine,
                model,
                reason,
                evidence,
            }
        })
        .chain(excluded);
    let cloud = CLOUD
        .iter()
        .filter(|id| {
            facts.cloud_allowed && facts.cloud_keys.contains(id) && speaks(id, id, language)
        })
        .map(|&id| Choice {
            engine: id,
            model: id,
            reason: Reason::Alternative,
            evidence: Evidence::Unproven,
        });
    let others: Vec<Choice> = local_others.chain(cloud).collect();

    // Only a downloaded local model runs now: cloud is never the default, and the
    // long-take rule holds for what runs as it does for `best`.
    let runnable = |c: &&Choice| {
        matches!(c.engine, "parakeet" | "whisper")
            && c.reason.allows_automatic_choice()
            && facts.downloaded.contains(c.model)
            && (only_english || !english_only(c.engine, c.model))
    };
    let ready = match best {
        Some(b) if runnable(&&b) => Some(b),
        _ => others
            .iter()
            .filter(runnable)
            .find(|c| !LONG_TAKE_LOSS.contains(&c.engine))
            .or_else(|| others.iter().find(runnable))
            .map(|c| Choice {
                reason: Reason::AlreadyDownloaded,
                ..*c
            }),
    };
    Route {
        best,
        ready,
        others,
    }
}

pub(crate) fn recommendation(facts: &Facts) -> Option<Choice> {
    let ranked = route(facts);
    let small_is_fallback = ranked
        .best
        .is_some_and(|choice| choice.engine == "parakeet");
    ranked.best.into_iter().chain(ranked.others).find(|choice| {
        choice.reason.allows_automatic_choice()
            && !(small_is_fallback && choice.model == MULTILINGUAL_SMALL)
            && matches!(choice.engine, "whisper" | "parakeet")
            && facts.spoken.iter().all(|language| {
                speaks(choice.engine, choice.model, language)
                    && (choice.model != MULTILINGUAL_SMALL || small_meets_cutoff(language))
            })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LanguageDownload {
    Model(Choice),
    Cloud,
    None,
}

pub(crate) fn language_download_choice(route: &Route, language: &str) -> LanguageDownload {
    if let Some(choice) = route.best {
        return LanguageDownload::Model(choice);
    }
    let turbo = route
        .others
        .iter()
        .find(|choice| choice.model == TURBO && choice.reason == Reason::TooSlowHere);
    match turbo {
        Some(choice) if qualifies(whisper_wer(language).1, MAX_RECOMMENDED_WER) => {
            LanguageDownload::Model(*choice)
        }
        Some(_) => LanguageDownload::Cloud,
        None => LanguageDownload::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t13_each_platform_catalog_has_a_single_model_covering_the_whole_picker() {
        let all: Vec<_> = crate::whisper::languages::SUPPORTED_LANGUAGES
            .keys()
            .copied()
            .collect();
        for machine in [
            Machine::MacAppleSilicon,
            Machine::MacIntel,
            Machine::WindowsX64 {
                gpu: Gpu::None,
                parakeet_cpu: true,
            },
            Machine::WindowsX64 {
                gpu: Gpu::None,
                parakeet_cpu: false,
            },
            Machine::WindowsX64 {
                gpu: Gpu::Usable,
                parakeet_cpu: true,
            },
        ] {
            let catalog = todays_order(machine);
            assert!(
                catalog.iter().any(|(engine, model)| all
                    .iter()
                    .all(|language| speaks(engine, model, language))),
                "No single catalog model covers the picker on {machine:?}"
            );
        }
        let route = route_for(WINDOWS_CPU, "tr", &[], &[]);
        assert_eq!(
            route.best.map(|choice| choice.model),
            Some(MULTILINGUAL_SMALL)
        );
        assert_eq!(
            language_download_choice(&route, "tr"),
            LanguageDownload::Model(route.best.unwrap())
        );
    }

    fn route_for(machine: Machine, language: &str, downloaded: &[&str], cloud: &[&str]) -> Route {
        route_spoken(machine, language, &[language], downloaded, cloud)
    }

    fn route_spoken(
        machine: Machine,
        language: &str,
        spoken: &[&str],
        downloaded: &[&str],
        cloud: &[&str],
    ) -> Route {
        let downloaded = downloaded.iter().map(|s| s.to_string()).collect();
        route(&Facts {
            machine,
            language,
            spoken,
            downloaded: &downloaded,
            cloud_keys: cloud,
            cloud_models: &[],
            cloud_allowed: !cloud.is_empty(),
        })
    }

    fn best(machine: Machine, language: &str) -> (&'static str, Reason, Evidence) {
        let b = route_for(machine, language, &[], &[]).best.unwrap();
        (b.model, b.reason, b.evidence)
    }

    #[test]
    fn apple_silicon_follows_the_real_speech_measurements() {
        let mac = Machine::MacAppleSilicon;
        assert_eq!(
            best(mac, "en"),
            (
                V2,
                Reason::AsAccurateAndFaster,
                Evidence::Measured(FLEURS_EN_V2)
            )
        );
        for (language, source) in [
            ("de", FLEURS_ULTRA),
            ("es", FLEURS_ULTRA),
            ("fr", FLEURS_100_ULTRA),
            ("it", FLEURS_100_ULTRA),
            ("pt", FLEURS_100_ULTRA),
        ] {
            assert_eq!(
                best(mac, language),
                (
                    ULTRA,
                    Reason::AsAccurateAndFaster,
                    Evidence::Measured(source)
                ),
                "{language}"
            );
        }
        // English: Ultra is lower than Turbo in only 2.5% of resamples.
        assert_ne!(best(mac, "en").0, ULTRA);
        for language in ["de", "es", "fr", "it", "pt"] {
            let r = route_for(mac, language, &[], &[]);
            let others: Vec<_> = r.others.iter().map(|c| c.model).collect();
            assert!(
                others.contains(&V3) && others.contains(&TURBO),
                "{language}"
            );
            // With V3 and Turbo downloaded, the long-take rule still runs V3 now.
            let r = route_for(mac, language, &[V3, TURBO], &[]);
            assert_eq!(r.ready.unwrap().model, V3, "{language}");
        }
    }

    #[test]
    fn ultra_is_a_new_choice_only_and_a_downloaded_model_still_runs_now() {
        for language in ["de", "es", "fr", "it", "pt"] {
            let r = route_for(Machine::MacAppleSilicon, language, &[V3], &[]);
            assert_eq!(r.best.unwrap().model, ULTRA, "{language}");
            let ready = r.ready.unwrap();
            assert_eq!(
                (ready.model, ready.reason),
                (V3, Reason::AlreadyDownloaded),
                "{language}"
            );
        }
        // Swedish has no Ultra measurement.
        assert_ne!(best(Machine::MacAppleSilicon, "sv").0, ULTRA);
        // Windows has no Ultra rows yet.
        let windows = Machine::WindowsX64 {
            gpu: Gpu::None,
            parakeet_cpu: true,
        };
        assert_ne!(best(windows, "de").0, ULTRA);
    }

    #[test]
    fn ultra_takes_v3s_place_behind_turbo_and_v2_in_english_dutch_and_polish() {
        let mac = Machine::MacAppleSilicon;
        let r = route_spoken(mac, "en", &["en"], &[], &[]);
        let b = r.best.unwrap();
        assert_eq!(
            (b.model, b.reason, b.evidence),
            (
                V2,
                Reason::AsAccurateAndFaster,
                Evidence::Measured(FLEURS_EN_V2)
            )
        );
        let others: Vec<_> = r.others.iter().map(|c| c.model).collect();
        assert_eq!(others[..3], [TURBO, ULTRA, V3]);
        let multilingual_english = route_spoken(mac, "en", &["en", "de"], &[], &[]);
        for (language, r, ahead) in [
            ("en", multilingual_english, &[V2, TURBO, V3][..]),
            ("nl", route_for(mac, "nl", &[], &[]), &[TURBO, V3]),
            ("pl", route_for(mac, "pl", &[], &[]), &[TURBO, V3]),
        ] {
            let b = r.best.unwrap();
            assert_eq!(
                (b.model, b.reason),
                (ULTRA, Reason::KeepsLongDictations),
                "{language}"
            );
            let others: Vec<_> = r.others.iter().map(|c| c.model).collect();
            assert_eq!(others[..ahead.len()], *ahead, "{language}");
        }
        for (language, spoken) in [("en", &["en", "de"][..]), ("nl", &["nl"]), ("pl", &["pl"])] {
            let r = route_spoken(mac, language, spoken, &[V3], &[]);
            assert_eq!(r.best.unwrap().model, ULTRA, "{language}");
            let ready = r.ready.unwrap();
            assert_eq!(
                (ready.model, ready.reason),
                (V3, Reason::AlreadyDownloaded),
                "{language}"
            );
        }
    }

    #[test]
    fn an_engine_that_loses_long_takes_is_never_chosen_over_one_that_does_not() {
        for language in ["nl", "pl"] {
            let r = route_for(Machine::MacAppleSilicon, language, &[], &[]);
            let b = r.best.unwrap();
            assert_eq!(
                (b.model, b.reason, b.evidence),
                (
                    ULTRA,
                    Reason::KeepsLongDictations,
                    Evidence::Measured(LONG_TAKES)
                )
            );
            let turbo = r.others.iter().find(|c| c.model == TURBO).unwrap();
            assert_eq!(
                (turbo.reason, turbo.evidence),
                (Reason::MoreAccurateOnShortTakes, Evidence::Measured(FLEURS))
            );
        }
        let machines = [
            Machine::MacAppleSilicon,
            Machine::MacIntel,
            Machine::WindowsX64 {
                gpu: Gpu::Usable,
                parakeet_cpu: true,
            },
            Machine::WindowsX64 {
                gpu: Gpu::None,
                parakeet_cpu: false,
            },
        ];
        for machine in machines {
            for (code, _) in crate::menu::languages::supported(TURBO, "whisper", None) {
                let r = route_for(machine, &code, &[], &[]);
                let Some(b) = r.best else { continue };
                if LONG_TAKE_LOSS.contains(&b.engine) {
                    assert!(
                        r.others.iter().all(|c| LONG_TAKE_LOSS.contains(&c.engine)),
                        "{machine:?} {code}: {} chosen over an engine without the loss",
                        b.model
                    );
                }
            }
        }
    }

    #[test]
    fn english_only_models_are_chosen_only_for_someone_who_speaks_only_english() {
        let r = route_spoken(Machine::MacAppleSilicon, "en", &["en", "de"], &[V2], &[]);
        let b = r.best.unwrap();
        assert_eq!((b.model, b.reason), (ULTRA, Reason::KeepsLongDictations));
        assert!(
            r.ready.is_none(),
            "V2 alone never runs for someone who also speaks German"
        );
        let windows = Machine::WindowsX64 {
            gpu: Gpu::Usable,
            parakeet_cpu: false,
        };
        let r = route_spoken(windows, "en", &["en", "fr"], &[], &[]);
        assert_eq!(r.best.unwrap().model, TURBO);
    }

    #[test]
    fn an_unmeasured_language_keeps_todays_choice() {
        assert_eq!(
            best(Machine::MacAppleSilicon, "sv"),
            (V3, Reason::TodaysChoice, Evidence::Unproven)
        );
        // Nemotron speaks Japanese and today's order puts it first; unmeasured, so it stays.
        assert_eq!(best(Machine::MacAppleSilicon, "ja").2, Evidence::Unproven);
    }

    #[test]
    fn a_language_no_parakeet_speaks_gets_turbo_never_large_v3() {
        assert_eq!(
            best(Machine::MacAppleSilicon, "th"),
            (TURBO, Reason::OnlyOption, Evidence::OnlyOption)
        );
    }

    #[test]
    fn large_v3_and_nemotron_are_never_the_best_on_a_measured_language() {
        for (language, ..) in APPLE_SILICON_MEASURED {
            let model = best(Machine::MacAppleSilicon, language).0;
            assert!(
                model != "large-v3" && model != "nemotron-multilingual-1120ms",
                "{language}"
            );
        }
    }

    #[test]
    fn without_the_best_model_downloaded_the_best_downloaded_one_runs_now() {
        let r = route_for(Machine::MacAppleSilicon, "en", &[V3, TURBO], &[]);
        assert_eq!(r.best.unwrap().model, V2);
        let ready = r.ready.unwrap();
        assert_eq!(
            (ready.model, ready.reason),
            (V3, Reason::AlreadyDownloaded),
            "the long-take rule holds for what runs now"
        );
        let turbo_only = route_for(Machine::MacAppleSilicon, "en", &[TURBO], &[]);
        assert_eq!(turbo_only.ready.unwrap().model, TURBO);
        assert!(route_for(Machine::MacAppleSilicon, "en", &[], &[])
            .ready
            .is_none());
        let only_v2 = route_for(Machine::MacAppleSilicon, "de", &[V2], &[]);
        assert!(
            only_v2.ready.is_none(),
            "an English-only model never runs German"
        );
    }

    #[test]
    fn cloud_is_offered_only_when_allowed_and_never_becomes_the_default() {
        let r = route_for(Machine::MacAppleSilicon, "de", &[], &["deepgram", "soniox"]);
        assert_eq!(r.best.unwrap().engine, "parakeet");
        let cloud: Vec<_> = r
            .others
            .iter()
            .filter(|c| !matches!(c.engine, "parakeet" | "whisper"))
            .map(|c| c.engine)
            .collect();
        assert_eq!(cloud, ["soniox", "deepgram"]);
        assert!(
            r.ready.is_none(),
            "a cloud key alone never runs as the default"
        );

        let downloaded = BTreeSet::new();
        let not_allowed = route(&Facts {
            machine: Machine::MacAppleSilicon,
            language: "de",
            spoken: &["de"],
            downloaded: &downloaded,
            cloud_keys: &["soniox"],
            cloud_models: &[],
            cloud_allowed: false,
        });
        assert!(not_allowed.others.iter().all(|c| c.engine != "soniox"));
        assert!(not_allowed.ready.is_none());
    }

    #[test]
    fn windows_and_intel_keep_todays_order_until_measured() {
        let gpu = Machine::WindowsX64 {
            gpu: Gpu::Usable,
            parakeet_cpu: false,
        };
        assert_eq!(
            best(gpu, "de"),
            (TURBO, Reason::TodaysChoice, Evidence::Unproven)
        );
        let cpu_parakeet = Machine::WindowsX64 {
            gpu: Gpu::None,
            parakeet_cpu: true,
        };
        assert_eq!(
            best(cpu_parakeet, "sv"),
            (V3, Reason::TodaysChoice, Evidence::Unproven)
        );
        assert_eq!(best(Machine::MacIntel, "en").0, TURBO);
    }

    const WINDOWS_CPU: Machine = Machine::WindowsX64 {
        gpu: Gpu::None,
        parakeet_cpu: true,
    };
    const WINDOWS_GPU: Machine = Machine::WindowsX64 {
        gpu: Gpu::Usable,
        parakeet_cpu: true,
    };

    #[test]
    fn moi_1533_t2_windows_cpu_recommends_small_for_eligible_languages() {
        for language in ["ja", "tr", "ko", "zh"] {
            let r = route_for(WINDOWS_CPU, language, &["small"], &[]);
            assert_eq!(
                r.best.map(|choice| choice.model),
                Some("small"),
                "{language}"
            );
            assert_eq!(
                r.ready.map(|choice| choice.model),
                Some("small"),
                "{language}"
            );
        }
    }

    #[test]
    fn moi_1533_t3_windows_cpu_lists_small_without_recommending_it_above_cutoff() {
        for language in ["ar", "hi", "bn", "sq"] {
            let r = route_for(WINDOWS_CPU, language, &["small"], &[]);
            assert_eq!((r.best, r.ready), (None, None), "{language}");
            assert!(
                r.others
                    .iter()
                    .any(|c| c.model == "small" && c.reason == Reason::NotRecommendedForAccuracy),
                "{language}"
            );
        }
    }

    #[test]
    fn moi_1533_t4_windows_cpu_prefers_v3_with_small_also_available() {
        for language in ["de", "pl"] {
            let r = route_for(WINDOWS_CPU, language, &[V3, "small"], &[]);
            assert_eq!(r.best.map(|choice| choice.model), Some(V3), "{language}");
            assert_eq!(r.ready.map(|choice| choice.model), Some(V3), "{language}");
            assert!(r.others.iter().any(|c| c.model == "small"), "{language}");
            assert!(recommendation(&Facts {
                machine: WINDOWS_CPU,
                language,
                spoken: &[language, "ja"],
                downloaded: &BTreeSet::new(),
                cloud_keys: &[],
                cloud_models: &[],
                cloud_allowed: false,
            })
            .is_none());
        }
    }

    #[test]
    fn moi_1533_t5_windows_gpu_keeps_turbo_for_turkish() {
        let r = route_for(WINDOWS_GPU, "tr", &["small", TURBO, LARGE_V3], &[]);
        assert_eq!(r.best.map(|choice| choice.model), Some(TURBO));
        assert_eq!(r.ready.map(|choice| choice.model), Some(TURBO));
    }

    #[test]
    fn moi_1533_t6_windows_cpu_never_chooses_turbo_or_large_v3() {
        for (language, _) in crate::menu::languages::supported(TURBO, "whisper", None) {
            let r = route_for(WINDOWS_CPU, &language, &["small", TURBO, LARGE_V3], &[]);
            for choice in [r.best, r.ready].into_iter().flatten() {
                assert!(!matches!(choice.model, TURBO | LARGE_V3), "{language}");
            }
        }
    }

    #[test]
    fn moi_1533_t8_wer_data_names_every_picker_language_once() {
        let picker: BTreeSet<_> = crate::menu::languages::supported(TURBO, "whisper", None)
            .into_iter()
            .map(|(code, _)| code)
            .collect();
        let rows: BTreeSet<_> = WHISPER_FLEURS
            .iter()
            .map(|(code, ..)| code.to_string())
            .collect();
        assert_eq!(rows.len(), WHISPER_FLEURS.len(), "no duplicate WER rows");
        assert_eq!(rows, picker);
    }

    #[test]
    fn small_cutoff_uses_measured_margin() {
        let windows_without_parakeet = Machine::WindowsX64 {
            gpu: Gpu::None,
            parakeet_cpu: false,
        };
        let romanian = route_for(windows_without_parakeet, "ro", &[MULTILINGUAL_SMALL], &[]);
        assert_eq!((romanian.best, romanian.ready), (None, None));
        assert!(romanian.others.iter().any(|choice| {
            choice.model == MULTILINGUAL_SMALL && !choice.reason.allows_automatic_choice()
        }));
        for language in ["ja", "tr", "zh"] {
            let route = route_for(WINDOWS_CPU, language, &[MULTILINGUAL_SMALL], &[]);
            assert_eq!(
                route.best.map(|choice| choice.model),
                Some(MULTILINGUAL_SMALL),
                "{language}"
            );
            assert_eq!(
                route.ready.map(|choice| choice.model),
                Some(MULTILINGUAL_SMALL),
                "{language}"
            );
        }
        assert!(recommendation(&Facts {
            machine: WINDOWS_CPU,
            language: "tr",
            spoken: &["tr", "no"],
            downloaded: &BTreeSet::new(),
            cloud_keys: &[],
            cloud_models: &[],
            cloud_allowed: false,
        })
        .is_none());
    }

    #[test]
    fn catalog_coverage_preserves_explicit_downloads_after_small_margin() {
        let catalog = todays_order(WINDOWS_CPU);
        for (language, _) in crate::menu::languages::supported(TURBO, "whisper", None) {
            assert!(
                catalog
                    .iter()
                    .any(|(engine, model)| speaks(engine, model, &language)),
                "{language}"
            );
        }
        for language in ["no", "th", "tl", "vi"] {
            let route = route_for(WINDOWS_CPU, language, &[MULTILINGUAL_SMALL, TURBO], &[]);
            assert_eq!((route.best, route.ready), (None, None), "{language}");
            assert!(
                route
                    .others
                    .iter()
                    .any(|choice| choice.model == MULTILINGUAL_SMALL),
                "{language}"
            );
            assert!(
                matches!(
                    language_download_choice(&route, language),
                    LanguageDownload::Model(Choice {
                        model: TURBO,
                        reason: Reason::TooSlowHere,
                        ..
                    })
                ),
                "{language}"
            );
        }
        for language in ["fi", "ro"] {
            let route = route_for(WINDOWS_CPU, language, &[V3, MULTILINGUAL_SMALL], &[]);
            assert_eq!(
                route.best.map(|choice| choice.model),
                Some(V3),
                "{language}"
            );
        }
    }

    #[test]
    fn moi_1533_t9_no_recommendation_line_for_small_above_cutoff() {
        let downloaded = BTreeSet::from(["small".to_string()]);
        for language in ["ar", "hi", "bn"] {
            let facts = Facts {
                machine: WINDOWS_CPU,
                language,
                spoken: &[language],
                downloaded: &downloaded,
                cloud_keys: &[],
                cloud_models: &[],
                cloud_allowed: false,
            };
            assert!(recommendation(&facts).is_none(), "{language}");
            assert!(
                route(&facts).others.iter().any(|c| c.model == "small"),
                "{language}"
            );
        }
    }

    #[test]
    fn moi_1533_t10_t11_t12_language_download_offers_follow_the_windows_cpu_policy() {
        for language in ["ar", "hi"] {
            let r = route_for(WINDOWS_CPU, language, &[TURBO], &[]);
            assert!(r.ready.is_none(), "{language}");
            assert!(
                matches!(
                    language_download_choice(&r, language),
                    LanguageDownload::Model(Choice {
                        model: TURBO,
                        reason: Reason::TooSlowHere,
                        ..
                    })
                ),
                "{language}"
            );
        }
        let german = route_for(WINDOWS_CPU, "de", &[], &[]);
        assert!(matches!(
            language_download_choice(&german, "de"),
            LanguageDownload::Model(Choice { model: V3, .. })
        ));
        for language in ["bn", "sq"] {
            let r = route_for(WINDOWS_CPU, language, &[], &[]);
            assert_eq!(
                language_download_choice(&r, language),
                LanguageDownload::Cloud,
                "{language}"
            );
        }
        for machine in [Machine::MacAppleSilicon, Machine::MacIntel, WINDOWS_GPU] {
            for language in ["ar", "hi", "bn"] {
                let r = route_for(machine, language, &[], &[]);
                assert!(
                    matches!(language_download_choice(&r, language), LanguageDownload::Model(choice) if choice.reason != Reason::TooSlowHere),
                    "{machine:?} {language}"
                );
            }
        }
    }

    #[test]
    fn whisper_slower_than_real_time_on_a_windows_cpu_is_listed_but_never_chosen_or_run() {
        let cpu_only = Machine::WindowsX64 {
            gpu: Gpu::None,
            parakeet_cpu: false,
        };
        for machine in [WINDOWS_CPU, cpu_only] {
            for language in ["en", "de", "ja"] {
                let r = route_for(machine, language, &[TURBO, LARGE_V3], &[]);
                assert!(
                    r.best.is_none_or(|b| !matches!(b.model, TURBO | LARGE_V3)),
                    "{machine:?} {language}"
                );
                assert!(
                    r.ready.is_none(),
                    "{machine:?} {language}: nothing downloaded keeps up"
                );
                let slow = r.others.iter().find(|c| c.model == TURBO).unwrap();
                assert_eq!(
                    (slow.reason, slow.evidence),
                    (Reason::TooSlowHere, Evidence::Measured(WINDOWS_LAPTOP))
                );
            }
        }
        assert_eq!(
            route_for(cpu_only, "en", &["base.en", LARGE_V3], &[])
                .ready
                .unwrap()
                .model,
            "base.en"
        );
    }

    #[test]
    fn on_windows_parakeet_on_the_cpu_wins_and_turbo_on_a_proven_gpu_is_the_short_take_option() {
        for language in ["de", "es", "pl"] {
            assert_eq!(
                best(WINDOWS_CPU, language),
                (V3, Reason::TodaysChoice, Evidence::Unproven),
                "{language}"
            );
        }
        // Base (English) keeps up on the CPU too, but it is Whisper, which the
        // long-take rule ranks below Parakeet, and it can't do German.
        for (spoken, reason, evidence) in [
            (
                &["en"][..],
                Reason::KeepsLongDictations,
                Evidence::Measured(LONG_TAKES),
            ),
            (
                &["en", "de"][..],
                Reason::CoversAllYourLanguages,
                Evidence::OnlyOption,
            ),
        ] {
            for downloaded in [&["base.en"][..], &["base.en", V3][..]] {
                let r = route_spoken(WINDOWS_CPU, "en", spoken, downloaded, &[]);
                let b = r.best.unwrap();
                assert_eq!(
                    (b.model, b.reason, b.evidence),
                    (V3, reason, evidence),
                    "{spoken:?}"
                );
                if downloaded.contains(&V3) {
                    assert_eq!(r.ready, Some(b), "{spoken:?}");
                }
            }
        }
        for language in ["en", "de", "es", "pl"] {
            let r = route_for(WINDOWS_GPU, language, &[TURBO], &[]);
            let b = r.best.unwrap();
            assert_eq!(
                (b.model, b.reason),
                (V3, Reason::KeepsLongDictations),
                "{language}"
            );
            let turbo = r.others.iter().find(|c| c.model == TURBO).unwrap();
            assert_eq!(
                (turbo.reason, turbo.evidence),
                (
                    Reason::MoreAccurateOnShortTakes,
                    Evidence::Measured(WINDOWS_LAPTOP)
                )
            );
            assert_eq!(
                r.ready.unwrap().model,
                TURBO,
                "{language}: downloaded and keeps up"
            );
        }
    }

    #[test]
    fn unmeasured_parakeet_order_matches_todays_auto_select() {
        let statuses = crate::parakeet::models::AVAILABLE_MODELS
            .iter()
            .map(|m| crate::parakeet::ParakeetModelStatus {
                name: m.id.to_string(),
                display_name: String::new(),
                size: m.estimated_size,
                url: String::new(),
                sha256: String::new(),
                downloaded: true,
                speed_score: m.speed_score,
                accuracy_score: m.accuracy_score,
                recommended: m.recommended,
                engine: "parakeet".to_string(),
                supported_languages: Vec::new(),
                runtime: String::new(),
                update_size: None,
            })
            .collect();
        let today =
            crate::recognition::model_selection::pick_best_parakeet_model(statuses).unwrap();
        assert_eq!(todays_order(Machine::MacAppleSilicon)[0].1, today);
    }

    #[test]
    fn the_whisper_ranking_fields_match_the_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = crate::whisper::manager::WhisperManager::new(dir.path().to_path_buf())
            .get_models_status();
        assert_eq!(
            catalog.len() - usize::from(catalog.contains_key(MULTILINGUAL_SMALL)),
            WHISPER.len()
        );
        for (name, recommended, speed, accuracy, size) in WHISPER {
            let info = &catalog[*name];
            assert_eq!(
                (
                    info.recommended,
                    info.speed_score,
                    info.accuracy_score,
                    info.size
                ),
                (*recommended, *speed, *accuracy, *size),
                "{name}"
            );
        }
    }
}

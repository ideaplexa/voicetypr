use super::catalog::{
    english_only, qualifies, small_may_be_auto_selected, small_meets_cutoff, speaks, todays_order,
    whisper_wer, MAX_RECOMMENDED_WER,
};
use super::measurements::{
    too_slow, APPLE_SILICON_MEASURED, CLOUD, LONG_TAKES, LONG_TAKE_LOSS, TURBO,
    WINDOWS_GPU_MEASURED, WINDOWS_LAPTOP,
};
use super::types::{Choice, Evidence, Facts, Gpu, Machine, Reason, Route};
use crate::whisper::manager::MULTILINGUAL_SMALL;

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

fn tinyasr_offline_choice(language: &str) -> Option<Choice> {
    let pack = crate::tinyasr::catalog::matching(language, |_| true)?;
    Some(Choice {
        engine: "tinyasr",
        model: pack.id.as_str(),
        reason: Reason::OnlyOption,
        evidence: Evidence::OnlyOption,
    })
}

pub(crate) fn recommendation(facts: &Facts) -> Option<Choice> {
    let ranked = route(facts);
    let small_is_fallback = ranked
        .best
        .is_some_and(|choice| choice.engine == "parakeet");
    ranked
        .best
        .into_iter()
        .chain(ranked.others)
        .find(|choice| {
            choice.reason.allows_automatic_choice()
                && !(small_is_fallback && choice.model == MULTILINGUAL_SMALL)
                && matches!(choice.engine, "whisper" | "parakeet")
                && facts.spoken.iter().all(|language| {
                    speaks(choice.engine, choice.model, language)
                        && (choice.model != MULTILINGUAL_SMALL || small_meets_cutoff(language))
                })
        })
        .or_else(|| {
            // When no Whisper/Parakeet model qualifies and Whisper's own WER
            // does not meet the cutoff (e.g. Bangla / Indic on Windows CPU),
            // recommend the offline TinyASR pack if it covers all spoken languages.
            if qualifies(whisper_wer(facts.language).1, MAX_RECOMMENDED_WER) {
                return None;
            }
            let pack = crate::tinyasr::catalog::matching(facts.language, |_| true)?;
            facts
                .spoken
                .iter()
                .all(|lang| *lang == "auto" || pack.languages.iter().any(|l| l == lang))
                .then_some(Choice {
                    engine: "tinyasr",
                    model: pack.id.as_str(),
                    reason: Reason::OnlyOption,
                    evidence: Evidence::OnlyOption,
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
        Some(_) => tinyasr_offline_choice(language)
            .map(LanguageDownload::Model)
            .unwrap_or(LanguageDownload::Cloud),
        None => tinyasr_offline_choice(language)
            .map(LanguageDownload::Model)
            .unwrap_or(LanguageDownload::None),
    }
}

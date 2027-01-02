use super::catalog::{
    english_only, qualifies, retiring_order, small_may_be_auto_selected, small_meets_cutoff,
    speaks, todays_order, whisper_wer, MAX_RECOMMENDED_WER,
};
use super::measurements::{
    too_slow, APPLE_SILICON_MEASURED, CLOUD, COHERE_2B, LONG_TAKES, LONG_TAKE_LOSS, TURBO,
    WINDOWS_GPU_MEASURED, WINDOWS_LAPTOP,
};
use super::types::{
    Choice, Evidence, Facts, Gpu, Machine, Reason, Recommendation, Route, TinyAsrDownload,
};
use crate::whisper::manager::MULTILINGUAL_SMALL;

fn whisper_accurate(language: &str, model: &str) -> bool {
    if model == MULTILINGUAL_SMALL {
        small_meets_cutoff(language)
    } else {
        qualifies(whisper_wer(language).1, MAX_RECOMMENDED_WER)
    }
}

fn accurate_for(engine: &str, model: &str, language: &str) -> bool {
    engine != "whisper" || whisper_accurate(language, model)
}

/// Whisper is only a recommendation when its published WER clears the same
/// threshold for every spoken language.
fn whisper_accurate_all(language: &str, spoken: &[&str]) -> bool {
    let languages: Vec<&str> = std::iter::once(language)
        .chain(spoken.iter().copied())
        .filter(|code| *code != "auto")
        .collect();
    !languages.is_empty()
        && languages
            .iter()
            .all(|code| qualifies(whisper_wer(code).1, MAX_RECOMMENDED_WER))
}

/// TinyASR packs covering every spoken language, or `None` when a language has
/// no pack. One pack is preferred when it covers the whole set; otherwise one
/// pack per language, in the desktop priority order.
fn tinyasr_pack_set(language: &str, spoken: &[&str]) -> Option<Vec<&'static str>> {
    let mut languages: Vec<&str> = Vec::new();
    for code in std::iter::once(language).chain(spoken.iter().copied()) {
        if code != "auto" && !languages.contains(&code) {
            languages.push(code);
        }
    }
    if languages.is_empty() {
        return None;
    }
    if let Some(pack) = crate::tinyasr::catalog::matching(language, |pack| {
        languages
            .iter()
            .all(|code| pack.languages.iter().any(|packed| packed == code))
    }) {
        return Some(vec![pack.id.as_str()]);
    }
    let mut packs: Vec<&'static str> = Vec::new();
    let mut covered: Vec<&str> = Vec::new();
    for code in languages {
        if covered.contains(&code) {
            continue;
        }
        let pack = crate::tinyasr::catalog::matching(code, |_| true)?;
        if !packs.contains(&pack.id.as_str()) {
            packs.push(pack.id.as_str());
        }
        covered.extend(pack.languages.iter().map(String::as_str));
    }
    // A pack already covered by the others is redundant (bn + gu keeps the
    // shared gu-bn-pa-si-or-as pack, not a second bn pack).
    let pruned = packs
        .iter()
        .enumerate()
        .filter(|(index, id)| {
            packs.len() == 1
                || crate::tinyasr::catalog::pack(id)
                    .map(|pack| {
                        pack.languages.iter().any(|language| {
                            !packs.iter().enumerate().any(|(other, other_id)| {
                                other != *index
                                    && crate::tinyasr::catalog::pack(other_id).is_ok_and(
                                        |candidate| {
                                            candidate.languages.iter().any(|code| code == language)
                                        },
                                    )
                            })
                        })
                    })
                    .unwrap_or(true)
        })
        .map(|(_, id)| *id)
        .collect();
    Some(pruned)
}

pub fn route(facts: &Facts) -> Route {
    let language = facts.language;
    let tinyasr_packs = tinyasr_pack_set(language, facts.spoken);
    let tinyasr_wins = tinyasr_packs.is_some()
        && !(facts.machine.allows_automatic_engine("whisper")
            && whisper_accurate_all(language, facts.spoken));
    let mut ordered = Vec::new();
    let mut excluded = Vec::new();
    let mut accuracy_fallbacks = Vec::new();
    for (engine, model) in todays_order(facts.machine) {
        // Nano is the recommended download in onboarding and Settings.
        // Only promote the larger 2B when its files are already verified.
        if model == COHERE_2B && !facts.downloaded.contains(model) {
            continue;
        }
        if !speaks(engine, model, language) {
            continue;
        }
        let small_inaccurate =
            model == MULTILINGUAL_SMALL && !small_may_be_auto_selected(facts.machine, language);
        let whisper_inaccurate =
            engine == "whisper" && tinyasr_packs.is_some() && !whisper_accurate(language, model);
        let (reason, evidence) = if too_slow(facts.machine, engine, model) {
            (Reason::TooSlowHere, Evidence::Measured(WINDOWS_LAPTOP))
        } else if small_inaccurate || whisper_inaccurate {
            if whisper_inaccurate && !small_inaccurate {
                accuracy_fallbacks.push((engine, model));
            }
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
        Machine::MacAppleSilicon { .. } => APPLE_SILICON_MEASURED,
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
        } else if matches!(facts.machine, Machine::MacAppleSilicon { .. })
            && (engine, model) == ("whisper", TURBO)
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
            })
            .or_else(|| {
                // An already-downloaded Whisper that only lost its
                // recommendation still runs when nothing better is here.
                accuracy_fallbacks
                    .iter()
                    .filter(|&&(engine, model)| {
                        facts.downloaded.contains(model)
                            && (only_english || !english_only(engine, model))
                    })
                    .map(|&(engine, model)| Choice {
                        engine,
                        model,
                        reason: Reason::AlreadyDownloaded,
                        evidence: Evidence::Unproven,
                    })
                    .next()
            })
            .or_else(|| {
                // A leaving-soon or retired model that is already installed
                // still runs when nothing active is downloaded. It is never
                // recommended, listed as an alternative, or offered for
                // download.
                retiring_order(facts.machine)
                    .into_iter()
                    .filter(|&(engine, model)| {
                        facts.downloaded.contains(model)
                            && facts.machine.allows_automatic_model(engine, model)
                            && !too_slow(facts.machine, engine, model)
                            && speaks(engine, model, language)
                            && (only_english || !english_only(engine, model))
                    })
                    .map(|(engine, model)| Choice {
                        engine,
                        model,
                        reason: Reason::AlreadyDownloaded,
                        evidence: Evidence::Unproven,
                    })
                    .next()
            }),
    };
    let tinyasr_download = if tinyasr_wins {
        tinyasr_packs.map(|packs| TinyAsrDownload {
            choice: Choice {
                engine: "tinyasr",
                model: packs[0],
                reason: Reason::OnlyOption,
                evidence: Evidence::OnlyOption,
            },
            packs,
        })
    } else {
        None
    };
    let small_is_fallback = best.is_some_and(|choice| choice.engine == "parakeet");
    let recommendation = best
        .into_iter()
        .chain(others.iter().copied())
        .find(|choice| {
            choice.reason.allows_automatic_choice()
                && !(small_is_fallback && choice.model == MULTILINGUAL_SMALL)
                && matches!(choice.engine, "whisper" | "parakeet")
                && facts.spoken.iter().all(|spoken| {
                    speaks(choice.engine, choice.model, spoken)
                        && accurate_for(choice.engine, choice.model, spoken)
                })
        })
        .map(Recommendation::from_choice)
        .or_else(|| {
            tinyasr_download.as_ref().map(|download| Recommendation {
                engine: "tinyasr",
                model: download.choice.model,
                reason: download.choice.reason,
                evidence: download.choice.evidence,
                packs: download.packs.clone(),
            })
        });
    Route {
        best,
        ready,
        others,
        tinyasr_download,
        recommendation,
    }
}

pub(crate) fn recommendation(facts: &Facts) -> Option<Recommendation> {
    route(facts).recommendation
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LanguageDownload {
    Model(Choice),
    Cloud,
    None,
}

pub(crate) fn language_download_choice(route: &Route, language: &str) -> LanguageDownload {
    if route
        .recommendation
        .as_ref()
        .is_some_and(|recommendation| recommendation.engine == "tinyasr")
    {
        if let Some(download) = &route.tinyasr_download {
            return LanguageDownload::Model(download.choice);
        }
    }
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
        Some(_) => route
            .tinyasr_download
            .as_ref()
            .map(|download| LanguageDownload::Model(download.choice))
            .unwrap_or(LanguageDownload::Cloud),
        None => route
            .tinyasr_download
            .as_ref()
            .map(|download| LanguageDownload::Model(download.choice))
            .unwrap_or(LanguageDownload::None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tinyasr_intersects_every_ordered_language_pair_before_ranking() {
        let mut pairs = std::collections::BTreeSet::new();
        for pack in &crate::tinyasr::catalog::CATALOG.packs {
            for primary in &pack.languages {
                for secondary in &pack.languages {
                    if primary != secondary {
                        pairs.insert((primary.as_str(), secondary.as_str()));
                    }
                }
            }
        }
        assert_eq!(pairs.len(), 160);
        for (primary, secondary) in pairs {
            let facts = Facts {
                machine: Machine::UnsupportedX86,
                language: primary,
                spoken: &[primary, secondary, "auto"],
                downloaded: &Default::default(),
                cloud_keys: &[],
                cloud_models: &[],
                cloud_allowed: false,
            };
            let choice = recommendation(&facts)
                .unwrap_or_else(|| panic!("no pack for {primary} + {secondary}"));
            assert_eq!(choice.engine, "tinyasr");
            assert!(matches!(
                language_download_choice(&route(&facts), primary),
                LanguageDownload::Model(download)
                    if download.engine == "tinyasr" && download.model == choice.model
            ));
            let pack = crate::tinyasr::catalog::pack(choice.model).unwrap();
            for language in [primary, secondary] {
                assert!(
                    pack.languages.iter().any(|l| l == language),
                    "{primary} + {secondary}"
                );
            }
        }
        assert_eq!(
            tinyasr_pack_set("bn", &["bn", "gu"]).unwrap(),
            vec!["gu-bn-pa-si-or-as"]
        );
        assert_eq!(
            tinyasr_pack_set("en", &["auto", "en"]).unwrap(),
            vec!["en-ru-uk"]
        );
        assert_eq!(
            tinyasr_pack_set("bn", &["bn", "gu", "ja"]).unwrap(),
            vec!["gu-bn-pa-si-or-as", "ja"]
        );
        assert_eq!(
            tinyasr_pack_set("en", &["en", "bn"]).unwrap(),
            vec!["en-ru-uk", "bn"]
        );
        assert_eq!(
            tinyasr_pack_set("bn", &["bn", "en"]).unwrap(),
            vec!["bn", "en-ru-uk"]
        );
        assert!(tinyasr_pack_set("bo", &["bo"]).is_none());
    }
}

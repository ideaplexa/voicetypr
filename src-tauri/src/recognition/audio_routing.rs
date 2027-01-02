//! Front-door audio routing plan fixed at key-down.
//!
//! Pure: no I/O, no AppHandle. The plan reasons over the user's declared spoken
//! languages, the take's primary engine and the installed TinyASR packs. A local
//! take never gains a cloud target here, and a second live heavy model is never
//! planned: the only alternate engine is TinyASR.

use crate::recognition::router_v2::{covers_planned, PlannedEngine};
use crate::tinyasr::catalog::{self, Asset};

/// Which engine decodes one stretch of speech.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StretchTarget {
    Primary,
    TinyAsr,
}

/// One stretch found by the shared pause splitter and its detected language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DetectedStretch {
    pub start: usize,
    pub end: usize,
    pub speech: usize,
    pub language: String,
}

/// A detected stretch with the engine the fixed plan assigns to its language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoutedStretch {
    pub start: usize,
    pub end: usize,
    pub speech: usize,
    pub language: String,
    pub target: StretchTarget,
}

/// The take's front-door execution plan. `requested` is the user's choice
/// (`"auto"` or a concrete code), never the engine-resolved fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AudioRoutingPlan {
    pub requested: String,
    pub spoken: Vec<String>,
    pub primary: PlannedEngine,
    /// Spoken languages the primary engine covers.
    pub primary_languages: Vec<String>,
    /// Spoken languages routed to an installed TinyASR pack: `(language, pack)`.
    pub tinyasr_languages: Vec<(String, String)>,
    /// Spoken languages no planned engine covers. Still LID candidates.
    pub uncovered_languages: Vec<String>,
    /// Run audio LID before decoding (auto + 2+ spoken, cross-engine or hint).
    pub detect: bool,
    /// The plan can switch between the primary engine and TinyASR.
    pub cross_engine: bool,
}

impl AudioRoutingPlan {
    /// The engine for `language`. Uncovered languages fall back to the primary.
    pub(crate) fn target_for(&self, language: &str) -> StretchTarget {
        let language = normalized(language);
        if self
            .tinyasr_languages
            .iter()
            .any(|(candidate, _)| candidate == &language)
        {
            StretchTarget::TinyAsr
        } else {
            StretchTarget::Primary
        }
    }

    pub(crate) fn pack_for(&self, language: &str) -> Option<&str> {
        let language = normalized(language);
        self.tinyasr_languages
            .iter()
            .find(|(candidate, _)| candidate == &language)
            .map(|(_, pack)| pack.as_str())
    }

    /// Only Parakeet + TinyASR may run two live engines: the second live engine
    /// is TinyASR (CPU, small). Whisper/Cohere stay stop-path only.
    pub(crate) fn live_cross_engine(&self) -> bool {
        self.cross_engine
            && self.primary.engine == "parakeet"
            && !crate::parakeet::models::is_cohere_nano_model(&self.primary.model)
            && !crate::parakeet::models::is_cohere_2b_model(&self.primary.model)
    }

    pub(crate) fn has_tinyasr(&self) -> bool {
        !self.tinyasr_languages.is_empty()
    }

    /// The concrete language the primary engine can be given for a detected
    /// language, or `None` when it must keep its own choice. A detected
    /// language the primary does not cover is never passed to it as a hint.
    pub(crate) fn hint_for(&self, language: &str) -> Option<String> {
        let language = normalized(language);
        if language.is_empty() || language == "auto" {
            return None;
        }
        self.primary_languages
            .iter()
            .any(|candidate| candidate == &language)
            .then_some(language)
    }
}

fn is_hint_engine(engine: &str, model: &str) -> bool {
    matches!(engine, "whisper" | "cohere")
        || (engine == "parakeet"
            && (crate::parakeet::models::is_cohere_nano_model(model)
                || crate::parakeet::models::is_cohere_2b_model(model)))
}

fn normalized(code: &str) -> String {
    code.trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn normalized_spoken(requested: &str, spoken: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |code: &str| {
        let code = normalized(code);
        if !code.is_empty() && code != "auto" && !out.contains(&code) {
            out.push(code);
        }
    };
    push(requested);
    for code in spoken {
        push(code);
    }
    out
}

/// Builds the plan for one take. `installed_packs` is the TinyASR pack snapshot
/// taken at key-down; only languages the primary cannot cover are assigned to it.
pub(crate) fn plan_for_take(
    primary_engine: &str,
    primary_model: &str,
    requested: &str,
    spoken_languages: &[String],
    installed_packs: &[&'static Asset],
) -> AudioRoutingPlan {
    let requested_code = requested.trim().to_ascii_lowercase();
    let auto = requested_code == "auto";
    let spoken = normalized_spoken(&requested_code, spoken_languages);
    let model = if primary_model.trim().is_empty() && primary_engine == "tinyasr" {
        "tinyasr"
    } else {
        primary_model.trim()
    };
    let primary = PlannedEngine::runtime(primary_engine, model);
    let local = primary.compute == crate::recognition::router_v2::ComputeTarget::Local;
    let installed_ids: Vec<&str> = installed_packs.iter().map(|p| p.id.as_str()).collect();
    let pack_for = |language: &str| {
        catalog::matching(language, |pack| {
            installed_ids.iter().any(|id| *id == pack.id)
        })
    };

    let mut primary_languages = Vec::new();
    let mut tinyasr_languages = Vec::new();
    let mut uncovered_languages = Vec::new();
    if local {
        for language in &spoken {
            if primary_engine == "tinyasr" {
                if pack_for(language).is_some() {
                    primary_languages.push(language.clone());
                } else {
                    uncovered_languages.push(language.clone());
                }
            } else if covers_planned(&primary, language) {
                primary_languages.push(language.clone());
            } else if let Some(pack) = pack_for(language) {
                tinyasr_languages.push((language.clone(), pack.id.to_string()));
            } else {
                uncovered_languages.push(language.clone());
            }
        }
    } else {
        for language in &spoken {
            if covers_planned(&primary, language) {
                primary_languages.push(language.clone());
            } else {
                uncovered_languages.push(language.clone());
            }
        }
    }

    let cross_engine = local
        && primary_engine != "tinyasr"
        && !primary_languages.is_empty()
        && !tinyasr_languages.is_empty();
    let hint_engine = is_hint_engine(primary_engine, model);
    let detect =
        auto && spoken.len() >= 2 && primary_engine != "tinyasr" && (cross_engine || hint_engine);

    AudioRoutingPlan {
        requested: requested_code,
        spoken,
        primary,
        primary_languages,
        tinyasr_languages,
        uncovered_languages,
        detect,
        cross_engine,
    }
}

/// Assigns each detected stretch the fixed plan's engine.
pub(crate) fn route_stretches(
    plan: &AudioRoutingPlan,
    stretches: &[DetectedStretch],
) -> Vec<RoutedStretch> {
    stretches
        .iter()
        .map(|stretch| RoutedStretch {
            start: stretch.start,
            end: stretch.end,
            speech: stretch.speech,
            language: normalized(&stretch.language),
            target: plan.target_for(&stretch.language),
        })
        .collect()
}

/// Whether any stretch belongs to TinyASR, so the recording must be split.
pub(crate) fn needs_split(routed: &[RoutedStretch]) -> bool {
    routed
        .iter()
        .any(|stretch| stretch.target == StretchTarget::TinyAsr)
}

/// The language with the most voiced speech, first on ties.
pub(crate) fn dominant_language(routed: &[RoutedStretch]) -> Option<String> {
    let mut best: Option<(&str, usize)> = None;
    for stretch in routed {
        if stretch.language.is_empty() {
            continue;
        }
        let weight = stretch
            .speech
            .max(stretch.end.saturating_sub(stretch.start));
        match best {
            Some((_, current)) if current >= weight => {}
            _ => best = Some((stretch.language.as_str(), weight)),
        }
    }
    best.map(|(language, _)| language.to_owned())
}

/// One decoded stretch's text and provenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StretchPiece {
    pub language: String,
    pub text: String,
    pub speech: usize,
    pub engine: String,
    pub model: String,
}

/// The joined text and the dominant stretch's provenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CombinedStretches {
    pub text: String,
    pub language: String,
    pub engine: String,
    pub model: String,
    pub dominant: usize,
}

/// Joins stretch texts with one space (or newline boundaries), and reports the
/// language/engine with the most speech.
pub(crate) fn combine_pieces(pieces: &[StretchPiece]) -> Option<CombinedStretches> {
    let mut dominant = None;
    let mut text = String::new();
    for (index, piece) in pieces.iter().enumerate() {
        join_text(&mut text, &piece.text);
        if piece.language.is_empty() {
            continue;
        }
        match dominant {
            Some((_, weight)) if weight >= piece.speech => {}
            _ => dominant = Some((index, piece.speech)),
        }
    }
    let (index, _) = dominant?;
    let piece = &pieces[index];
    Some(CombinedStretches {
        text,
        language: piece.language.clone(),
        engine: piece.engine.clone(),
        model: piece.model.clone(),
        dominant: index,
    })
}

fn join_text(overall: &mut String, piece: &str) {
    let piece = piece.trim();
    if piece.is_empty() {
        return;
    }
    if !overall.is_empty() && !overall.ends_with('\n') && !piece.starts_with('\n') {
        overall.push(' ');
    }
    overall.push_str(piece);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recognition::router::{Facts, Machine};
    use crate::recognition::router_v2::ComputeTarget;
    use crate::tinyasr::catalog::pack;
    use std::collections::BTreeSet;

    fn installed(ids: &[&str]) -> Vec<&'static Asset> {
        ids.iter().map(|id| pack(id).unwrap()).collect()
    }

    fn spoken(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|c| (*c).to_owned()).collect()
    }

    #[test]
    fn parakeet_ultra_plus_bangla_pack_plans_en_primary_and_bn_tinyasr() {
        let packs = installed(&["bn"]);
        let plan = plan_for_take(
            "parakeet",
            "parakeet-ultra",
            "auto",
            &spoken(&["en", "bn"]),
            &packs,
        );
        assert_eq!(plan.primary_languages, ["en"]);
        assert_eq!(plan.tinyasr_languages, [("bn".into(), "bn".into())]);
        assert!(plan.cross_engine);
        assert!(plan.detect);
        assert!(plan.live_cross_engine());
        assert_eq!(plan.target_for("en"), StretchTarget::Primary);
        assert_eq!(plan.target_for("bn"), StretchTarget::TinyAsr);
        assert_eq!(plan.target_for("bn-BD"), StretchTarget::TinyAsr);
        assert_eq!(plan.pack_for("bn"), Some("bn"));
    }

    #[test]
    fn single_engine_plan_skips_lid_overhead() {
        // Explicit language, or Parakeet covering every ticked language.
        let packs = installed(&["bn"]);
        let explicit = plan_for_take("parakeet", "parakeet-ultra", "en", &spoken(&["en"]), &packs);
        assert!(!explicit.detect && !explicit.cross_engine);
        let covered = plan_for_take(
            "parakeet",
            "parakeet-ultra",
            "auto",
            &spoken(&["en", "de"]),
            &packs,
        );
        assert!(!covered.detect && !covered.cross_engine);
        assert!(covered.tinyasr_languages.is_empty());
        assert_eq!(covered.target_for("de"), StretchTarget::Primary);
    }

    #[test]
    fn never_pairs_two_heavy_live_models_and_local_never_routes_to_cloud() {
        // A local primary only ever gains TinyASR alternates, never another
        // heavy engine, and no cloud target.
        for (engine, model) in [
            ("parakeet", "parakeet-ultra"),
            ("whisper", "large-v3-turbo"),
            ("parakeet", "cohere-transcribe-2-nano-8bit"),
        ] {
            let packs = installed(&["bn"]);
            let plan = plan_for_take(engine, model, "auto", &spoken(&["en", "bn"]), &packs);
            assert_eq!(plan.primary.compute, ComputeTarget::Local);
            assert!(plan.tinyasr_languages.iter().all(|(_, pack)| pack == "bn"));
            assert!(plan.primary_languages.contains(&"en".to_string()));
            assert!(!plan.live_cross_engine() || engine == "parakeet" && model == "parakeet-ultra");
        }
        // No TinyASR pack installed: the local take stays on its primary model.
        let plan = plan_for_take(
            "parakeet",
            "parakeet-ultra",
            "auto",
            &spoken(&["en", "bn"]),
            &[],
        );
        assert!(!plan.cross_engine);
        assert!(plan.tinyasr_languages.is_empty());
        assert_eq!(plan.uncovered_languages, ["bn"]);
        assert_eq!(plan.target_for("bn"), StretchTarget::Primary);
    }

    #[test]
    fn whisper_and_cohere_receive_a_hint_but_never_plan_a_second_heavy_engine() {
        let packs = installed(&["bn"]);
        let whisper = plan_for_take(
            "whisper",
            "large-v3-turbo",
            "auto",
            &spoken(&["en", "de"]),
            &packs,
        );
        assert!(whisper.detect);
        assert!(!whisper.cross_engine);
        assert!(whisper.primary_languages.contains(&"de".to_string()));
        assert_eq!(whisper.hint_for("de"), Some("de".into()));

        let cohere = plan_for_take(
            "cohere",
            "cohere-transcribe-2.0",
            "auto",
            &spoken(&["en", "de"]),
            &packs,
        );
        assert!(cohere.detect);
        assert!(!cohere.cross_engine);
        assert_eq!(cohere.hint_for("de"), Some("de".into()));
        // Cloud primary never takes a local TinyASR alternate in this plan.
        assert!(cohere.tinyasr_languages.is_empty());
    }

    #[test]
    fn tinyasr_primary_keeps_its_own_multi_pack_switching() {
        let packs = installed(&["en-ru-uk", "bn"]);
        let plan = plan_for_take("tinyasr", "tinyasr", "auto", &spoken(&["en", "bn"]), &packs);
        assert!(!plan.cross_engine);
        assert!(!plan.detect);
        assert!(plan.primary_languages.contains(&"en".to_string()));
        assert!(plan.primary_languages.contains(&"bn".to_string()));
    }

    #[test]
    fn installed_pack_priority_picks_the_matching_bangla_pack() {
        let only_shared = installed(&["gu-bn-pa-si-or-as"]);
        let plan = plan_for_take(
            "parakeet",
            "parakeet-ultra",
            "auto",
            &spoken(&["en", "bn"]),
            &only_shared,
        );
        assert_eq!(
            plan.tinyasr_languages,
            [("bn".into(), "gu-bn-pa-si-or-as".into())]
        );
    }

    #[test]
    fn routes_en_stretch_to_parakeet_and_bn_stretch_to_tinyasr() {
        let packs = installed(&["bn"]);
        let plan = plan_for_take(
            "parakeet",
            "parakeet-ultra",
            "auto",
            &spoken(&["en", "bn"]),
            &packs,
        );
        let stretches = [
            DetectedStretch {
                start: 0,
                end: 16_000,
                speech: 12_000,
                language: "en".into(),
            },
            DetectedStretch {
                start: 24_000,
                end: 56_000,
                speech: 28_000,
                language: "bn".into(),
            },
        ];
        let routed = route_stretches(&plan, &stretches);
        assert_eq!(routed[0].target, StretchTarget::Primary);
        assert_eq!(routed[1].target, StretchTarget::TinyAsr);
        assert!(needs_split(&routed));
        assert_eq!(dominant_language(&routed).as_deref(), Some("bn"));

        let pieces = [
            StretchPiece {
                language: "en".into(),
                text: "hello world".into(),
                speech: 12_000,
                engine: "parakeet".into(),
                model: "parakeet-ultra".into(),
            },
            StretchPiece {
                language: "bn".into(),
                text: "আমি বাংলা বলছি".into(),
                speech: 28_000,
                engine: "tinyasr".into(),
                model: "tinyasr".into(),
            },
        ];
        let combined = combine_pieces(&pieces).unwrap();
        assert_eq!(combined.text, "hello world আমি বাংলা বলছি");
        assert_eq!(combined.language, "bn");
        assert_eq!(combined.engine, "tinyasr");
        assert_eq!(combined.dominant, 1);
    }

    #[test]
    fn single_language_take_still_uses_the_v1_cheap_facts() {
        let facts = Facts {
            machine: Machine::MacAppleSilicon { high_memory: true },
            language: "en",
            spoken: &["en"],
            downloaded: &BTreeSet::new(),
            cloud_keys: &[],
            cloud_models: &[],
            cloud_allowed: false,
        };
        let plan = crate::recognition::router_v2::plan_multilingual(&facts);
        assert!(matches!(
            plan,
            crate::recognition::router_v2::MultiLanguagePlan::SingleEngine { .. }
        ));
    }
}

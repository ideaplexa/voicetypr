use crate::recognition::router::{Choice, Evidence, Reason};

/// Takes longer than this are never redecoded automatically. The bound also
/// keeps an opted-in reroute small beside the recorder stop budget.
pub const REROUTE_MAX_AUDIO_MS: u64 = 30_000;

/// Where a planned engine would execute. Remote is part of the transport seam
/// for LAN/relay nodes; router v2 never picks one as an automatic alternate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeTarget {
    Local,
    Cloud,
    Remote,
}

/// A serializable engine choice with its transport attached. Unlike the v1
/// router's static catalog choice, runtime-selected model names can be owned
/// here without borrowing settings storage.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PlannedEngine {
    pub engine: String,
    pub model: String,
    pub compute: ComputeTarget,
    pub reason: Reason,
    pub evidence: Evidence,
}

impl PlannedEngine {
    pub fn from_choice(choice: Choice) -> Self {
        Self {
            engine: choice.engine.to_owned(),
            model: choice.model.to_owned(),
            compute: compute_target(choice.engine),
            reason: choice.reason,
            evidence: choice.evidence,
        }
    }

    pub fn runtime(engine: impl Into<String>, model: impl Into<String>) -> Self {
        let engine = engine.into();
        Self {
            compute: compute_target(&engine),
            engine,
            model: model.into(),
            reason: Reason::Alternative,
            evidence: Evidence::Unproven,
        }
    }
}

/// How the declared spoken languages are expected to be handled.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "strategy", rename_all = "snake_case")]
pub enum MultiLanguagePlan {
    /// Exactly v1 behaviour: one spoken language needs no multilingual work.
    SingleEngine { spoken: Vec<String> },
    /// The primary ready engine already covers every declared language.
    SingleMultilingualEngine {
        choice: PlannedEngine,
        spoken: Vec<String>,
    },
    /// The primary engine is kept for its normal strengths, with ready
    /// alternates available only for a bounded mismatch retry.
    PrimaryWithAlternates {
        primary: PlannedEngine,
        alternates: Vec<PlannedEngine>,
        spoken: Vec<String>,
    },
}

/// Static reason codes only. They must never carry transcript text, audio,
/// paths, window titles or other user content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RerouteReason {
    LanguageMismatch,
    ScriptMismatch,
}

impl RerouteReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::LanguageMismatch => "language_mismatch",
            Self::ScriptMismatch => "script_mismatch",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum RerouteDecision {
    Keep,
    Reroute {
        target: PlannedEngine,
        reason: RerouteReason,
        /// The explicit spoken language that matched the mismatch evidence.
        /// This is metadata needed to execute the target, never transcript text.
        language: String,
    },
}

impl RerouteDecision {
    pub fn reroute(&self) -> Option<(&PlannedEngine, RerouteReason, &str)> {
        match self {
            Self::Reroute {
                target,
                reason,
                language,
            } => Some((target, *reason, language)),
            Self::Keep => None,
        }
    }
}

pub(crate) fn compute_target(engine: &str) -> ComputeTarget {
    match engine {
        "tinyasr" | "whisper" | "whisper.cpp" | "parakeet" => ComputeTarget::Local,
        "remote" => ComputeTarget::Remote,
        _ => ComputeTarget::Cloud,
    }
}

use crate::recognition::router::{Choice, Evidence, Reason};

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
    /// local/cloud alternates recorded for coverage planning.
    PrimaryWithAlternates {
        primary: PlannedEngine,
        alternates: Vec<PlannedEngine>,
        spoken: Vec<String>,
    },
}

/// The automatic compute boundary. `bound` is the destination captured when
/// the take started. Local takes may use only local compute; cloud takes may
/// use cloud compute only when cloud was allowed for that take. Remote/unknown
/// takes are fail-closed.
pub fn automatic_target_allowed(
    bound: ComputeTarget,
    target: &PlannedEngine,
    cloud_allowed: bool,
) -> bool {
    match target.compute {
        ComputeTarget::Local => bound == ComputeTarget::Local,
        ComputeTarget::Cloud => bound == ComputeTarget::Cloud && cloud_allowed,
        ComputeTarget::Remote => false,
    }
}

pub(crate) fn compute_target(engine: &str) -> ComputeTarget {
    match engine {
        "tinyasr" | "whisper" | "whisper.cpp" | "parakeet" => ComputeTarget::Local,
        "remote" => ComputeTarget::Remote,
        _ => ComputeTarget::Cloud,
    }
}

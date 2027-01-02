//! Catalog lifecycle shared by every local model family and the UI catalog.
//!
//! One mechanism replaces the ad-hoc per-family hiding rules: `active` rows are
//! offered to everyone; `leaving_soon` and `retired` rows are hidden for new
//! users and listed only when complete files are already installed.

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelLifecycle {
    Active,
    LeavingSoon,
    Retired,
}

impl ModelLifecycle {
    /// Offered to new installs and eligible for router recommendations.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }

    /// Listed in the UI catalog: active rows for everyone, retiring rows only
    /// when complete files are already installed.
    pub fn listed(self, downloaded: bool) -> bool {
        self.is_active() || downloaded
    }
}

/// What replaces a leaving-soon model, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ModelSuccessor {
    pub model: &'static str,
    pub name: &'static str,
    pub reason: &'static str,
}

pub const PARAKEET_ULTRA_SUCCESSOR: ModelSuccessor = ModelSuccessor {
    model: "parakeet-ultra",
    name: "Parakeet Ultra",
    reason: "Parakeet Ultra is more accurate",
};

pub const WHISPER_TURBO_SUCCESSOR: ModelSuccessor = ModelSuccessor {
    model: "large-v3-turbo",
    name: "Whisper Large v3 Turbo",
    reason: "Whisper Large v3 Turbo is faster and just as accurate",
};

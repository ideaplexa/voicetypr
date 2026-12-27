//! The user's personal replacements and dictionary words.
use serde::{Deserialize, Serialize};

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TextReplacementRule {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, Hash)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TermScope {
    #[default]
    Global,
    App {
        app_name: String,
    },
    Project {
        project_name: String,
    },
}

impl TermScope {
    /// Canonical lowercase scope identity used for opaque usage keys and deduplication.
    /// Keeps existing `Global` (`""`) and `App` (`"app:..."`) keys unchanged.
    pub fn normalized_key(&self) -> String {
        match self {
            Self::Global => String::new(),
            Self::App { app_name } => format!("app:{}", app_name.trim().to_lowercase()),
            Self::Project { project_name } => {
                format!("project:{}", project_name.trim().to_lowercase())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TermSource {
    #[default]
    Manual,
    Learned,
    Imported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CustomWord {
    #[serde(default)]
    pub scope: TermScope,
    #[serde(default)]
    pub source: TermSource,
    pub phrase: String,
    #[serde(default)]
    pub spoken_form: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

impl CustomWord {
    /// Per-scope identity for additive merge/deduplication (`(scope_key, normalized_phrase)`).
    pub fn dedup_key(&self) -> (String, String) {
        (
            self.scope.normalized_key(),
            self.phrase.trim().to_lowercase(),
        )
    }
}

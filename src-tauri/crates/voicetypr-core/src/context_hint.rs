//! What the front end knows about the destination of a take.
use serde::{Deserialize, Serialize};

use crate::app_category::AppCategory;
use crate::terminal_agents::PolishDestination;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ContextHint {
    #[serde(default)]
    pub app_name: Option<String>,
    // window_title is potentially sensitive (document names, DM subjects).
    // Captured for classification but NEVER serialized — #[serde(skip)] ensures
    // it never reaches history metadata or any JSON output.
    #[serde(skip)]
    pub window_title: Option<String>,
    // Matched configured project scope names derived from window_title before
    // window_title is dropped. Never serialized to history or shown in Debug.
    #[serde(skip)]
    pub matched_projects: Vec<String>,
    // Verified active-tab host for a browser take. Ephemeral and memory-only:
    // it exists so explicit website rules can match, and serde(skip) keeps it
    // out of History, IPC, logs, analytics, and exports.
    #[serde(skip)]
    pub browser_host: Option<String>,
    #[serde(default)]
    pub process_path: Option<String>,
    #[serde(default)]
    pub category: Option<AppCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polish_destination: Option<PolishDestination>,
}

impl std::fmt::Debug for ContextHint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextHint")
            .field("category", &self.category)
            .field("polish_destination", &self.polish_destination)
            .finish_non_exhaustive()
    }
}

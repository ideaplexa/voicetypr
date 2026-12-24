//! What shapes one take's Polish prompt, in one place.
//!
//! Precedence: the user's explicit rule, then automatic destination guidance,
//! then the learned tone. An explicit rule drops the destination guidance; the
//! learned tone is only ever a trailing hint that defers to both. Both texts are
//! appended after the prompt's cacheable prefix.

use crate::ai::prompts::EnhancementPreset;
use crate::writing::app_category::UNKNOWN_TERMINAL_HINT;
use crate::writing::{
    category_label, category_prompt_hint, AppCategory, AppFormattingRule, AppRuleStyleMode,
    PolishDestination,
};

/// How the rule matching a take treats the style and the destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuleGuidance {
    /// No rule, or one following the app: global style, automatic guidance.
    Automatic,
    /// The user's chosen style, which replaces the automatic guidance.
    Explicit,
    /// A rule saved before `style_mode` and left on Clean, which new rules then
    /// started with: its style applies and the automatic guidance stays.
    LegacyClean,
}

impl RuleGuidance {
    pub(crate) fn of(rule: Option<&AppFormattingRule>) -> Self {
        let Some(rule) = rule else {
            return Self::Automatic;
        };
        match rule.style_mode {
            Some(AppRuleStyleMode::Automatic) => Self::Automatic,
            Some(AppRuleStyleMode::Custom) => Self::Explicit,
            None if rule.preset == EnhancementPreset::CleanDictation => Self::LegacyClean,
            None => Self::Explicit,
        }
    }

    pub(crate) fn overrides_destination(self) -> bool {
        self == Self::Explicit
    }

    /// The style the rule asks for; `None` leaves the global style in charge.
    pub(crate) fn rule_preset(self, rule: &AppFormattingRule) -> Option<EnhancementPreset> {
        (self != Self::Automatic).then_some(rule.preset)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DestinationProfile {
    /// `Other` when there is no destination to describe.
    pub(crate) app_category: AppCategory,
    pub(crate) destination_kind: Option<PolishDestination>,
    /// The user's usual register in this app, from `writing::tone`.
    pub(crate) learned_tone: Option<String>,
    pub(crate) explicit_rule: RuleGuidance,
}

impl DestinationProfile {
    pub(crate) fn with_learned_tone(mut self, learned_tone: Option<String>) -> Self {
        self.learned_tone = learned_tone;
        self
    }

    /// The automatic guidance for the destination, unless an explicit rule
    /// replaces it.
    pub(crate) fn destination_guidance(&self) -> Option<String> {
        if self.explicit_rule.overrides_destination() {
            return None;
        }
        let category = match (self.app_category, self.destination_kind) {
            (AppCategory::Terminal, Some(PolishDestination::AgentPrompt)) => AppCategory::AiApps,
            (category, _) => category,
        };
        let hint = match (category, self.destination_kind) {
            (AppCategory::Terminal, None) => UNKNOWN_TERMINAL_HINT,
            _ => category_prompt_hint(category)?,
        };
        Some(format!(
            "You are dictating into a {} context. {hint}",
            category_label(category)
        ))
    }
}

#[cfg(test)]
#[path = "destination_profile_tests.rs"]
mod tests;

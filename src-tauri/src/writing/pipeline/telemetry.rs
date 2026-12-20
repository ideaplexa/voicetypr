use crate::ai::prompts::EnhancementPreset;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AiFormattingOutcome {
    Disabled,
    ModeSkipped,
    LiteralPreserved,
    Applied,
    Unchanged,
    Fallback,
}

impl AiFormattingOutcome {
    fn as_log_value(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::ModeSkipped => "mode_skipped",
            Self::LiteralPreserved => "literal_preserved",
            Self::Applied => "applied",
            Self::Unchanged => "unchanged",
            Self::Fallback => "fallback",
        }
    }
}

fn preset_log_value(preset: EnhancementPreset) -> &'static str {
    match preset {
        EnhancementPreset::PersonalDictation => "personal_dictation",
        EnhancementPreset::CleanDictation => "clean_dictation",
        EnhancementPreset::Writing => "writing",
        EnhancementPreset::Notes => "notes",
        EnhancementPreset::Message => "message",
        EnhancementPreset::Code => "code",
    }
}

pub(super) fn classify_ai_formatting_outcome(
    ai_enabled: bool,
    preset: EnhancementPreset,
    literal_locked: bool,
    ai_applied: bool,
    needs_output_language_transform: bool,
    ai_failed: bool,
) -> AiFormattingOutcome {
    if !ai_enabled {
        AiFormattingOutcome::Disabled
    } else if preset == EnhancementPreset::PersonalDictation {
        AiFormattingOutcome::ModeSkipped
    } else if literal_locked {
        AiFormattingOutcome::LiteralPreserved
    } else if ai_failed || (needs_output_language_transform && !ai_applied) {
        AiFormattingOutcome::Fallback
    } else if ai_applied {
        AiFormattingOutcome::Applied
    } else {
        AiFormattingOutcome::Unchanged
    }
}

pub(super) fn log_ai_formatting_decision(
    ai_enabled: bool,
    preset: EnhancementPreset,
    attempted: bool,
    outcome: AiFormattingOutcome,
) {
    log::info!(
        "AI_FORMATTING_DECISION | enabled={}, mode={}, attempted={}, outcome={}",
        ai_enabled,
        preset_log_value(preset),
        attempted,
        outcome.as_log_value()
    );
}

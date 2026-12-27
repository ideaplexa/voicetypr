use crate::ai::prompts::EnhancementPreset;
use crate::ai::skip::should_skip;
use transcript_text::disfluency::DisfluencyPolicy;

#[test]
fn escaped_command_words_still_run_polish_after_deterministic_stages() {
    let settings = crate::writing::WritingSettings {
        editing_commands: true,
        ..Default::default()
    };
    let library = crate::writing::run_deterministic_stages(
        "Please say literal scratch that.",
        false,
        Some("en"),
        &settings,
        &mut Vec::new(),
    );
    assert_eq!(library.text, "Please say scratch that.");
    assert!(!should_skip(
        &library.text,
        EnhancementPreset::CleanDictation,
        Some("en"),
        DisfluencyPolicy::RemoveHesitations,
    ));
}

use super::*;
use crate::ai::prompts::{build_prompt_parts_with_wording, EnhancementOptions};
use crate::writing::pipeline::config::{resolve_pipeline_config, EffectiveConfig, PipelineAiState};
use crate::writing::{ContextHint, WritingSettings};

use AppRuleStyleMode::{Automatic, Custom};
use EnhancementPreset::{CleanDictation, Code, Message, Notes, PersonalDictation};

fn rule(preset: EnhancementPreset, style_mode: Option<AppRuleStyleMode>) -> AppFormattingRule {
    AppFormattingRule {
        app_name: "Claude".into(),
        preset,
        style_mode,
        enabled: true,
        press_enter: false,
        delivery_mode: Default::default(),
    }
}

fn resolve(rule: AppFormattingRule, global: EnhancementPreset) -> EffectiveConfig {
    let settings = WritingSettings {
        app_formatting_rules: vec![rule],
        ..Default::default()
    };
    let app = ContextHint {
        app_name: Some("Claude".into()),
        ..Default::default()
    };
    resolve_pipeline_config(
        &settings,
        global,
        "same_as_transcript",
        Some(&app),
        PipelineAiState::from_validated_ai_enabled(global != PersonalDictation),
    )
}

fn ai_guidance() -> String {
    DestinationProfile {
        app_category: AppCategory::AiApps,
        destination_kind: None,
        learned_tone: None,
        explicit_rule: RuleGuidance::Automatic,
    }
    .destination_guidance()
    .unwrap()
}

#[test]
fn an_automatic_rule_follows_the_global_style_and_the_app() {
    for global in [Message, Notes, Code, CleanDictation, PersonalDictation] {
        // The stored preset is only a fallback for older versions.
        for stored in [CleanDictation, Message] {
            let config = resolve(rule(stored, Some(Automatic)), global);
            assert_eq!(config.preset, global, "{global:?}");
            assert_eq!(config.prompt_guidance(), Some(ai_guidance()), "{global:?}");
        }
    }
}

#[test]
fn a_custom_rule_replaces_both_even_on_clean() {
    for preset in [CleanDictation, Message] {
        let config = resolve(rule(preset, Some(Custom)), Notes);
        assert_eq!(config.preset, preset);
        assert_eq!(config.prompt_guidance(), None, "{preset:?}");
    }
}

#[test]
fn a_legacy_rule_behaves_as_it_did_before_style_mode() {
    let clean = resolve(rule(CleanDictation, None), Notes);
    assert_eq!(clean.preset, CleanDictation);
    assert_eq!(clean.prompt_guidance(), Some(ai_guidance()));

    let message = resolve(rule(Message, None), Notes);
    assert_eq!(message.preset, Message);
    assert_eq!(message.prompt_guidance(), None);
}

#[test]
fn an_explicit_rule_outranks_the_destination_which_outranks_the_tone() {
    let profile = DestinationProfile {
        app_category: AppCategory::Terminal,
        destination_kind: Some(PolishDestination::AgentPrompt),
        learned_tone: None,
        explicit_rule: RuleGuidance::Explicit,
    }
    .with_learned_tone(Some("casual".into()));
    assert_eq!(profile.destination_guidance(), None);

    let automatic = DestinationProfile {
        explicit_rule: RuleGuidance::Automatic,
        ..profile
    };
    assert_eq!(automatic.destination_guidance(), Some(ai_guidance()));
    assert_eq!(automatic.learned_tone.as_deref(), Some("casual"));
}

#[test]
fn destination_and_tone_never_move_the_cache_boundary() {
    let assemble = |profile: &DestinationProfile| {
        build_prompt_parts_with_wording(
            Some("Voicetypr"),
            &EnhancementOptions { preset: Message },
            None,
            Some("en"),
            profile.destination_guidance().as_deref(),
            false,
        )
        .with_learned_register(profile.learned_tone.as_deref(), true)
    };
    let bare = DestinationProfile {
        app_category: AppCategory::Other,
        destination_kind: None,
        learned_tone: None,
        explicit_rule: RuleGuidance::Automatic,
    };
    let full = DestinationProfile {
        app_category: AppCategory::Email,
        ..bare.clone()
    }
    .with_learned_tone(Some("usual register: casual".into()));

    let (bare, full) = (assemble(&bare), assemble(&full));
    assert_eq!(bare.cache_prefix_len, bare.prompt.len());
    assert_eq!(full.cache_prefix_len, bare.cache_prefix_len);
    assert!(full.prompt.starts_with(&bare.prompt));
    let tail = &full.prompt[full.cache_prefix_len..];
    assert!(tail.find("Email context").unwrap() < tail.find("usual register").unwrap());
}

#[test]
fn disabled_and_unavailable_styles_keep_their_guidance_rules() {
    let disabled = AppFormattingRule {
        enabled: false,
        ..rule(Message, Some(Custom))
    };
    let config = resolve(disabled, Notes);
    assert_eq!(config.preset, Notes);
    assert_eq!(config.prompt_guidance(), Some(ai_guidance()));

    // Polish off: the style cannot run, but an explicit choice still replaces
    // the automatic guidance.
    let config = resolve(rule(Message, Some(Custom)), PersonalDictation);
    assert_eq!(config.preset, PersonalDictation);
    assert_eq!(config.prompt_guidance(), None);
}

//! Terminal-agent detection lives in `voicetypr-core`; these tests tie it to
//! the app's Polish providers and pipeline.
pub(crate) use voicetypr_core::terminal_agents::detect_terminal_agent;
pub use voicetypr_core::terminal_agents::PolishDestination;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) use voicetypr_core::terminal_agents::{agent_executable, agent_runtime_executable};

#[cfg(test)]
mod tests {
    use super::PolishDestination;
    use crate::ai::prompts::EnhancementPreset;
    use crate::writing::app_category::UNKNOWN_TERMINAL_HINT;
    use crate::writing::{
        category_prompt_hint, classify, resolve_pipeline_config, AppCategory, AppFormattingRule,
        ContextHint, PipelineAiState, WritingSettings,
    };
    use voicetypr_core::terminal_agents::agent_executable;

    #[test]
    fn every_polish_provider_binary_is_a_known_terminal_agent() {
        let specs = include_str!("../ai/agent_cli/policy/specs.rs");
        // Unique names: `opencode` has two specs and must not count twice.
        let binaries: std::collections::BTreeSet<_> = specs
            .lines()
            .filter_map(|line| line.trim().strip_prefix("binary: \"")?.split('"').next())
            .collect();
        assert!(binaries.len() >= 7, "{binaries:?}");
        for binary in binaries {
            assert!(agent_executable(binary), "{binary}");
        }
    }

    #[test]
    fn guidance_changes_only_for_automatic_terminal_polish() {
        let mut hint = ContextHint {
            app_name: Some("Terminal".into()),
            ..Default::default()
        };
        let resolve = |hint: &ContextHint, settings: &WritingSettings| {
            resolve_pipeline_config(
                settings,
                EnhancementPreset::CleanDictation,
                "auto",
                Some(hint),
                PipelineAiState {
                    stored_ai_enabled: true,
                    has_model_and_key: true,
                    builtin_polish: false,
                    local_light_ready: false,
                },
            )
        };
        let settings = WritingSettings::default();
        assert!(resolve(&hint, &settings)
            .prompt_guidance()
            .unwrap()
            .ends_with(UNKNOWN_TERMINAL_HINT));
        hint.polish_destination = Some(PolishDestination::Shell);
        assert!(resolve(&hint, &settings)
            .prompt_guidance()
            .unwrap()
            .ends_with(category_prompt_hint(AppCategory::Terminal).unwrap()));
        hint.polish_destination = Some(PolishDestination::AgentPrompt);
        assert_eq!(classify(&hint), AppCategory::Terminal);
        let config = resolve(&hint, &settings);
        assert_eq!(config.category_hint, Some(AppCategory::Terminal));
        assert!(config
            .prompt_guidance()
            .unwrap()
            .ends_with(category_prompt_hint(AppCategory::AiApps).unwrap()));
        let settings = WritingSettings {
            app_formatting_rules: vec![AppFormattingRule {
                delivery_mode: crate::writing::AppDeliveryMode::Text,
                app_name: "Terminal".into(),
                preset: EnhancementPreset::Message,
                style_mode: None,
                enabled: true,
                press_enter: false,
            }],
            ..settings
        };
        let explicit = resolve(&hint, &settings);
        assert_eq!(explicit.preset, EnhancementPreset::Message);
        assert_eq!(explicit.polish_destination, None);
        assert_eq!(explicit.prompt_guidance(), None);
    }
}

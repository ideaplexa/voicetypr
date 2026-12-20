//! Polish guidance only. The physical terminal still owns insertion policy.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolishDestination {
    AgentPrompt,
}

impl PolishDestination {
    // Drop the title before the process walk. Only the closed candidate
    // survives to be vetoed by a completed negative lookup.
    pub(crate) fn with_live_agent(self, live: Option<bool>) -> Option<Self> {
        (live != Some(false)).then_some(self)
    }
}

pub(crate) fn agent_executable(name: &str) -> bool {
    [
        "claude", "codex", "opencode", "aider", "gemini", "amp", "pi",
    ]
    .iter()
    .any(|agent| name.eq_ignore_ascii_case(agent))
}

/// Runtime interpreters that commonly host CLI agents (e.g. Claude Code, Gemini
/// CLI, Codex, Aider). Finding one as a descendant cannot prove an agent is
/// absent, so it prevents a negative veto without counting as positive evidence.
pub(crate) fn agent_runtime_executable(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    matches!(
        stem,
        "node" | "nodejs" | "bun" | "deno" | "uv" | "ruby" | "python" | "python3"
    ) || stem
        .strip_prefix("python3.")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn detect_terminal_agent(
    title: Option<&str>,
    live_agent_descendant: Option<bool>,
) -> Option<PolishDestination> {
    // Match the entire label. A token in a cwd, filename, or command isn't
    // evidence about the active tab, even with an agent in a sibling tab.
    let title = title.filter(|s| s.len() <= 128)?.trim();
    let label = title.strip_prefix('✳').unwrap_or(title).trim_start();
    (agent_executable(label)
        || label.eq_ignore_ascii_case("Claude Code")
        || label.eq_ignore_ascii_case("Gemini CLI"))
    .then_some(PolishDestination::AgentPrompt)?
    .with_live_agent(live_agent_descendant)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::prompts::EnhancementPreset;
    use crate::writing::{
        category_prompt_hint, classify, resolve_pipeline_config, AppCategory, AppFormattingRule,
        ContextHint, PipelineAiState, WritingSettings,
    };

    #[test]
    fn only_a_clean_title_with_no_negative_process_evidence_matches() {
        for title in [
            "✳ Claude Code",
            "Claude Code",
            "claude",
            "codex",
            "OpenCode",
            "aider",
            "gemini",
            "Gemini CLI",
            "amp",
            "pi",
        ] {
            for live in [None, Some(true)] {
                assert_eq!(
                    detect_terminal_agent(Some(title), live),
                    Some(PolishDestination::AgentPrompt)
                );
            }
            assert_eq!(detect_terminal_agent(Some(title), Some(false)), None);
        }
        for live in [None, Some(true), Some(false)] {
            assert_eq!(detect_terminal_agent(None, live), None);
            for title in [
                "",
                " ",
                "✳",
                "Claude Co…",
                "code",
                "codex…",
                "~/dev/codex",
                "/repos/claude",
                "vim claude.md",
                "nvim aider.py",
                "nano pi",
                "less amp",
                "cat gemini",
                "ssh prod",
                "tmux",
                "zsh",
                "bash",
                "fish",
                "pwsh",
                "cmd.exe",
            ] {
                assert_eq!(detect_terminal_agent(Some(title), live), None, "{title}");
            }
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

    #[test]
    fn runtime_interpreters_prevent_false_negative_veto() {
        for runtime in [
            "node",
            "node.exe",
            "bun",
            "deno",
            "python",
            "python3",
            "python3.12",
            "python3.12.exe",
            "uv",
            "ruby",
        ] {
            assert!(agent_runtime_executable(runtime), "{runtime}");
        }
        for shell_or_tool in [
            "zsh", "bash", "fish", "pwsh.exe", "cmd.exe", "vim", "python3.",
        ] {
            assert!(!agent_runtime_executable(shell_or_tool), "{shell_or_tool}");
        }
    }
}

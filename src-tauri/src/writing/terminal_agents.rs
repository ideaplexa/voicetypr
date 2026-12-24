//! Polish guidance only. The physical terminal still owns insertion policy.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolishDestination {
    AgentPrompt,
    Shell,
}

/// What the focused terminal is running, judged from its title. `Unknown`
/// (multiplexers, ssh, bare app or directory titles) is the absence of a
/// [`PolishDestination`] on the take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TerminalKind {
    Agent,
    Shell,
    Unknown,
}

impl PolishDestination {
    // Drop the title before the process walk. Only the closed candidate
    // survives to be vetoed by a completed negative lookup.
    //
    // Process evidence only ever vetoes. The walk covers every tab of the
    // terminal app, so finding an agent can't show the focused tab runs it:
    // it must never turn a shell or unknown title into an agent.
    pub(crate) fn with_live_agent(self, live: Option<bool>) -> Option<Self> {
        (self == Self::Shell || live != Some(false)).then_some(self)
    }
}

/// CLI agent binaries. A test keeps this a superset of the Polish providers'
/// binaries in `ai/agent_cli/policy/specs.rs`.
const AGENT_EXECUTABLES: &[&str] = &[
    "claude", "codex", "opencode", "aider", "gemini", "amp", "pi", "agy", "fx", "omp",
];

/// Product names that agents use as titles but not as binary names.
const AGENT_TITLES: &[&str] = &["claude code", "gemini cli", "t3 code", "t3-code"];

/// Short names that are also hosts or tools, so `name: …` proves nothing.
const AMBIGUOUS_BEFORE_COLON: &[&str] = &["amp", "fx", "pi"];

const SHELLS: &[&str] = &[
    "bash",
    "zsh",
    "fish",
    "sh",
    "dash",
    "ksh",
    "tcsh",
    "csh",
    "nu",
    "pwsh",
    "powershell",
    "windows powershell",
    "cmd",
    "command prompt",
];

pub(crate) fn agent_executable(name: &str) -> bool {
    AGENT_EXECUTABLES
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

/// Title prefixes of agent CLIs: Claude Code's star glyphs and title spinner
/// (`⠂⠐`), and the dot spinner frames. Other braille is meter or sparkline art.
const TASK_MARKERS: &[char] = &[
    '✳', '✻', '✽', '✶', '✢', '⠂', '⠐', '⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏',
];

/// A task marker followed by a task.
fn has_task_marker(segment: &str) -> bool {
    let mut chars = segment.chars();
    chars.next().is_some_and(|c| TASK_MARKERS.contains(&c)) && !chars.as_str().trim().is_empty()
}

fn is_agent_label(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    let named = |name: &str| agent_executable(name) || AGENT_TITLES.contains(&name);
    named(&lower)
        || lower
            .split_once(": ")
            .is_some_and(|(name, _)| named(name) && !AMBIGUOUS_BEFORE_COLON.contains(&name))
}

fn is_shell_label(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    let label = lower.strip_prefix("administrator: ").unwrap_or(&lower);
    // Consoles may title themselves with the executable's full path. A
    // relative path is left whole: a task such as `fix src/sh` is not a shell.
    let label = if label.starts_with('/') || label.ends_with(".exe") {
        label.rsplit(['/', '\\']).next().unwrap_or(label)
    } else {
        label
    };
    let label = label.strip_suffix(".exe").unwrap_or(label);
    // A leading dash marks a login shell.
    SHELLS.contains(&label.strip_prefix('-').unwrap_or(label))
}

fn is_window_size(segment: &str) -> bool {
    segment.split_once(['×', 'x']).is_some_and(|(cols, rows)| {
        [cols, rows]
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

pub(crate) fn classify_terminal_title(title: &str) -> TerminalKind {
    if title.chars().count() > 128 {
        return TerminalKind::Unknown;
    }
    // macOS Terminal titles read `directory — process ◂ parent — 80×24`, so
    // the em-dash structure is read before any other separator.
    let mut segments: Vec<_> = title.trim().split(" — ").map(str::trim).collect();
    let sized = segments.len() > 2 && segments.last().is_some_and(|s| is_window_size(s));
    if sized {
        // The directory is not evidence. A process is matched whole, so that
        // `fx data.json` or `vim - claude` proves nothing.
        segments.pop();
        segments.remove(0);
        for segment in &mut segments {
            *segment = segment.split('◂').next().unwrap_or_default().trim();
        }
    } else {
        for separator in [" – ", " - ", " | "] {
            segments = segments
                .iter()
                .flat_map(|segment| segment.split(separator))
                .map(str::trim)
                .collect();
        }
    }
    // A shell segment outranks an agent name: `claude — -zsh` is a directory.
    if segments.iter().any(|segment| is_shell_label(segment)) {
        return TerminalKind::Shell;
    }
    if segments.iter().any(|segment| has_task_marker(segment)) {
        return TerminalKind::Agent;
    }
    // Only a leading label counts. A name further along, in a path or behind
    // an editor, is not evidence about the focused tab.
    let candidates = if sized { segments.len() } else { 1 };
    if segments
        .iter()
        .take(candidates)
        .any(|segment| is_agent_label(segment))
    {
        return TerminalKind::Agent;
    }
    TerminalKind::Unknown
}

/// The destination to publish for a focused terminal title; `None` is unknown.
pub(crate) fn detect_terminal_agent(
    title: Option<&str>,
    live_agent_descendant: Option<bool>,
) -> Option<PolishDestination> {
    match classify_terminal_title(title?) {
        TerminalKind::Agent => Some(PolishDestination::AgentPrompt),
        TerminalKind::Shell => Some(PolishDestination::Shell),
        TerminalKind::Unknown => None,
    }?
    .with_live_agent(live_agent_descendant)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::prompts::EnhancementPreset;
    use crate::writing::app_category::UNKNOWN_TERMINAL_HINT;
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
            "agy",
            "fx",
            "omp",
            "t3-code",
            "✳ Fix login bug",
            "⠋ Working...",
            "claude — Fix login",
            "codex — auth",
            "codex: refactor",
            "repo — claude ◂ node — 80×24",
            "repo — ✳ Fix login bug — claude — 80×24",
            "repo — T3 Code — 80×24",
            "⠂ Fix login bug",
            "⠐ Fix login bug",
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
                "Ghostty",
                "Terminal",
                "iTerm2",
                "⠋",
                "pi: ~/repo",
                "fx data.json",
                "vim - claude",
                "claude.md - nvim",
                "moin@host: ~/claude",
                "claude — vim notes — 80×24",
                "⣿ 42%",
                "repo — fx data.json — 80×24",
                "repo — fx data.json ◂ node — 80×24",
                "repo — pi server.py — 80×24",
                "repo — amp dev — 80×24",
                "repo — vim - claude — 80×24",
                "repo — notes | aider — 80×24",
                "✳ notes — vim — 80×24",
            ] {
                assert_eq!(
                    classify_terminal_title(title),
                    TerminalKind::Unknown,
                    "{title}"
                );
                assert_eq!(detect_terminal_agent(Some(title), live), None, "{title}");
            }
            // A shell stays a shell whatever the other tabs are running.
            for title in [
                "zsh",
                "-zsh",
                "bash",
                "fish",
                "pwsh",
                "cmd.exe",
                "zsh — ~/repo",
                "claude — -zsh",
                "claude — -zsh — 80×24",
                "Administrator: Windows PowerShell",
                r"C:\Windows\System32\cmd.exe",
                "/bin/zsh",
                "/usr/bin/bash",
                "/opt/homebrew/bin/fish",
                "⠋ Building... — zsh",
                "✳ notes — -zsh — 80×24",
                "⣿ 42% — zsh",
            ] {
                assert_eq!(
                    detect_terminal_agent(Some(title), live),
                    Some(PolishDestination::Shell),
                    "{title}"
                );
            }
        }
    }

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

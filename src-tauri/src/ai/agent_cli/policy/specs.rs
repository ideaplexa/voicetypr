//! Static per-provider command contracts.

use super::{AgentCliSpec, InputMode, OutputParser, ReasoningPolicy, SystemPromptPolicy};
use crate::ai::providers::{
    PROVIDER_AGY, PROVIDER_CLAUDE_CODE, PROVIDER_CODEX, PROVIDER_FX, PROVIDER_OMP,
    PROVIDER_OPENCODE, PROVIDER_PI,
};

/// `ask` keeps OpenCode's toolset declared but auto-rejects every tool action
/// in non-interactive runs; `deny` would also work but makes OpenCode refuse
/// its free models ("free tier can only be used from within OpenCode").
pub(in crate::ai::agent_cli) const OPENCODE_ISOLATION_CONFIG: &str = r#"{"permission":"ask"}"#;
/// OpenCode 2.x has no `--pure`; the wildcard permission deny keeps tool
/// execution closed while explicit empty MCP/plugin lists keep integrations
/// unloaded. Denying `integration.use` instead blocks OpenCode's own model
/// provider integrations, so `models --standalone` returns no rows.
pub(in crate::ai::agent_cli) const OPENCODE_V2_ISOLATION_CONFIG: &str =
    r#"{"permission":{"*":"deny"},"mcp":{},"plugin":[]}"#;

pub(in crate::ai::agent_cli) const CLAUDE_CODE_SPEC: AgentCliSpec = AgentCliSpec {
    provider_id: PROVIDER_CLAUDE_CODE,
    binary: "claude",
    help_argv: &["--help"],
    version_argv: &["--version"],
    login_command: "claude auth login",
    update_command: "claude update",
    cold_argv_prefix: &["-p"],
    cold_argv_suffix: &["--output-format", "json"],
    required_isolation_args: &[
        "--tools",
        "",
        "--strict-mcp-config",
        "--no-chrome",
        "--no-session-persistence",
    ],
    required_capability_flags: &["--no-session-persistence"],
    // Sonnet 5.5: best measured Polish quality and lowest latency (plan 081 baseline, 2026-10-03).
    default_model: Some("sonnet"),
    model_flag: Some("--model"),
    model_env: None,
    reasoning: ReasoningPolicy::ClaudeEffortLowIfSupported,
    system_prompt: SystemPromptPolicy::Flag("--system-prompt"),
    input_mode: InputMode::Stdin,
    output: OutputParser::ClaudeJson,
    static_env: &[],
};

pub(in crate::ai::agent_cli) const PI_SPEC: AgentCliSpec = AgentCliSpec {
    provider_id: PROVIDER_PI,
    binary: "pi",
    help_argv: &["--help"],
    version_argv: &["--version"],
    login_command: "pi auth login <provider>",
    update_command: "pi update",
    cold_argv_prefix: &["-p"],
    cold_argv_suffix: &[],
    required_isolation_args: &[
        "--no-tools",
        "--no-session",
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
        "--no-context-files",
    ],
    required_capability_flags: &[
        "--no-tools",
        "--no-session",
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
        "--no-context-files",
        "--thinking",
    ],
    default_model: None,
    model_flag: Some("--model"),
    model_env: None,
    reasoning: ReasoningPolicy::Flag {
        flag: "--thinking",
        default: "off",
        omit_off: false,
    },
    system_prompt: SystemPromptPolicy::Flag("--system-prompt"),
    input_mode: InputMode::Stdin,
    output: OutputParser::PlainText,
    static_env: &[],
};

pub(in crate::ai::agent_cli) const OMP_SPEC: AgentCliSpec = AgentCliSpec {
    provider_id: PROVIDER_OMP,
    binary: "omp",
    help_argv: &["--help"],
    version_argv: &["--version"],
    login_command: "omp login",
    update_command: "omp update",
    cold_argv_prefix: &["-p"],
    cold_argv_suffix: &[],
    required_isolation_args: &[
        "--no-tools",
        "--no-session",
        "--no-skills",
        "--no-rules",
        "--no-extensions",
        "--no-lsp",
        "--no-title",
    ],
    required_capability_flags: &[
        "--no-tools",
        "--no-session",
        "--no-skills",
        "--no-rules",
        "--no-extensions",
        "--no-lsp",
        "--no-title",
        "--thinking",
    ],
    default_model: None,
    model_flag: Some("--model"),
    model_env: None,
    reasoning: ReasoningPolicy::Flag {
        flag: "--thinking",
        default: "off",
        omit_off: false,
    },
    system_prompt: SystemPromptPolicy::Flag("--system-prompt"),
    input_mode: InputMode::Stdin,
    output: OutputParser::PiJsonl,
    static_env: &[],
};

pub(in crate::ai::agent_cli) const CODEX_SPEC: AgentCliSpec = AgentCliSpec {
    provider_id: PROVIDER_CODEX,
    binary: "codex",
    help_argv: &["exec", "--help"],
    version_argv: &["--version"],
    login_command: "codex login",
    update_command: "codex update",
    cold_argv_prefix: &["exec"],
    cold_argv_suffix: &[],
    required_isolation_args: &[
        "--skip-git-repo-check",
        "--ephemeral",
        "--ignore-user-config",
        "--ignore-rules",
        "--sandbox",
        "read-only",
        "--color",
        "never",
        "--json",
        "--disable",
        "shell_tool",
        "--disable",
        "unified_exec",
        "--disable",
        "browser_use",
        "--disable",
        "computer_use",
        "--disable",
        "apps",
        "--disable",
        "plugins",
        "--disable",
        "multi_agent",
        "--disable",
        "image_generation",
        "--disable",
        "skill_search",
        "--disable",
        "hooks",
    ],
    required_capability_flags: &[
        "--ephemeral",
        "--ignore-user-config",
        "--ignore-rules",
        "--sandbox",
        "--json",
    ],
    default_model: Some("gpt-6-luna"),
    model_flag: Some("--model"),
    model_env: None,
    reasoning: ReasoningPolicy::CodexConfig { default: "medium" },
    system_prompt: SystemPromptPolicy::CodexConfig,
    input_mode: InputMode::Stdin,
    output: OutputParser::CodexJsonl,
    static_env: &[],
};

pub(in crate::ai::agent_cli) const OPENCODE_SPEC: AgentCliSpec = AgentCliSpec {
    provider_id: PROVIDER_OPENCODE,
    binary: "opencode",
    help_argv: &["run", "--help"],
    version_argv: &["--version"],
    login_command: "opencode auth login",
    update_command: "opencode upgrade",
    cold_argv_prefix: &["run", "--pure"],
    cold_argv_suffix: &[],
    required_isolation_args: &[],
    required_capability_flags: &["--pure", "--format", "--variant"],
    default_model: None,
    model_flag: Some("--model"),
    model_env: None,
    reasoning: ReasoningPolicy::Flag {
        flag: "--variant",
        default: "low",
        omit_off: true,
    },
    system_prompt: SystemPromptPolicy::None,
    input_mode: InputMode::Stdin,
    output: OutputParser::PlainText,
    static_env: &[("OPENCODE_CONFIG_CONTENT", OPENCODE_ISOLATION_CONFIG)],
};

/// Static instructions for fx. They are not user data, so they may occupy
/// argv; the private enhancement instructions and dictated text stay on stdin.
/// fx v0.0.7 has no per-run tool-disable or first-call tool-choice override.
/// This prompt is only a model-level instruction. The measurable boundaries
/// are `--no-save`, ask-mode permissions, one agent step, no additional saved
/// workspace directories, an empty temporary cwd, and fail-closed rejection
/// whenever fx reports tool use.
pub(in crate::ai::agent_cli) const FX_SYSTEM_PROMPT: &str = "You are a text transformation engine in a privacy-sensitive dictation pipeline. Never use tools, read files, search or fetch the web, run commands, access MCP servers, or start agents. Do not ask questions. Transform only the user-provided text according to the instructions and return only the transformed text.";

pub(in crate::ai::agent_cli) const FX_SPEC: AgentCliSpec = AgentCliSpec {
    provider_id: PROVIDER_FX,
    binary: "fx",
    // Probing the subcommand through the same global isolation flags proves
    // both halves of the invocation contract in one help run: an older fx
    // that rejects a global flag exits nonzero instead of producing help.
    help_argv: &[
        "--no-additional-dirs",
        "--context-limit",
        "project_instruction_file_bytes=0",
        "--context-limit",
        "project_instructions_total_bytes=0",
        "--context-limit",
        "mcp_server_instructions_bytes=0",
        "--context-limit",
        "skill_catalog_bytes=0",
        "ask",
        "--help",
    ],
    version_argv: &["--version"],
    login_command: "fx login",
    update_command: "fx upgrade",
    cold_argv_prefix: &[
        "--no-additional-dirs",
        "--context-limit",
        "project_instruction_file_bytes=0",
        "--context-limit",
        "project_instructions_total_bytes=0",
        "--context-limit",
        "mcp_server_instructions_bytes=0",
        "--context-limit",
        "skill_catalog_bytes=0",
        "ask",
        "--json",
        "--no-save",
        "--no-color",
        "--system",
        FX_SYSTEM_PROMPT,
    ],
    cold_argv_suffix: &[],
    required_isolation_args: &[],
    required_capability_flags: &["--system", "--json", "--no-save", "--no-color"],
    default_model: None,
    model_flag: None,
    model_env: Some("FX_MODEL"),
    reasoning: ReasoningPolicy::None,
    system_prompt: SystemPromptPolicy::None,
    input_mode: InputMode::Stdin,
    output: OutputParser::FxJson,
    static_env: &[("FX_PERMISSION_MODE", "ask"), ("FX_MAX_AGENT_STEPS", "1")],
};

/// OpenCode 2.x (`@opencode/cli`). The help probe identifies 2.x; invocation
/// uses a dedicated ACP process, not `run` or the shared background service.
pub(in crate::ai::agent_cli) const OPENCODE_V2_SPEC: AgentCliSpec = AgentCliSpec {
    provider_id: PROVIDER_OPENCODE,
    binary: "opencode",
    help_argv: &["run", "--help"],
    version_argv: &["--version"],
    login_command: "opencode auth login",
    update_command: "opencode upgrade",
    cold_argv_prefix: &["run", "--standalone"],
    cold_argv_suffix: &[],
    required_isolation_args: &[],
    required_capability_flags: &["--standalone", "--model"],
    default_model: None,
    model_flag: Some("--model"),
    model_env: None,
    reasoning: ReasoningPolicy::ModelVariantSuffix { default: "low" },
    system_prompt: SystemPromptPolicy::None,
    input_mode: InputMode::Acp,
    output: OutputParser::PlainText,
    static_env: &[("OPENCODE_CONFIG_CONTENT", OPENCODE_V2_ISOLATION_CONFIG)],
};

/// Antigravity (`agy`) print mode. The prompt is one NDJSON `user` event on
/// stdin, never argv. Plan mode is read-only, sandboxing restricts terminal
/// commands, slash-command expansion is disabled, and `--no-server` keeps the
/// run off the user's shared CLI server.
pub(in crate::ai::agent_cli) const AGY_SPEC: AgentCliSpec = AgentCliSpec {
    provider_id: PROVIDER_AGY,
    binary: "agy",
    help_argv: &["--help"],
    version_argv: &["--version"],
    login_command: "agy login",
    update_command: "agy update",
    // `--print` takes the following argv token as prompt text, so it must
    // never be used for private input. The empty `--print=` form selects
    // print mode without a command-line prompt; stream-json then carries the
    // prompt privately on stdin.
    cold_argv_prefix: &[
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--print=",
    ],
    cold_argv_suffix: &[],
    required_isolation_args: &[
        "--disable-slash-commands",
        "--sandbox",
        "--mode",
        "plan",
        "--no-server",
        "--settings",
        r#"{"toolPermission":"strict"}"#,
    ],
    required_capability_flags: &[
        "--print",
        "--input-format",
        "--output-format",
        "--disable-slash-commands",
        "--sandbox",
        "--mode",
        "--no-server",
        "--settings",
        "--model",
        "--effort",
    ],
    default_model: None,
    model_flag: Some("--model"),
    model_env: None,
    reasoning: ReasoningPolicy::AgyEffort { default: "low" },
    system_prompt: SystemPromptPolicy::None,
    input_mode: InputMode::AgyStreamJson,
    output: OutputParser::AgyStreamJson,
    static_env: &[],
};

/// True iff `command` is one of the static, curated login or update commands
/// declared by a built-in agent-CLI spec. Used to enforce an allowlist at the
/// pill's copy-command boundary so event payloads cannot inject arbitrary text.
pub(crate) fn is_curated_cli_command(command: &str) -> bool {
    [
        &CLAUDE_CODE_SPEC,
        &PI_SPEC,
        &OMP_SPEC,
        &CODEX_SPEC,
        &OPENCODE_SPEC,
        &OPENCODE_V2_SPEC,
        &FX_SPEC,
        &AGY_SPEC,
    ]
    .iter()
    .any(|spec| spec.login_command == command || spec.update_command == command)
}

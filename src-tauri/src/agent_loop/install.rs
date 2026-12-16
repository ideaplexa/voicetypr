use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use clap::{Subcommand, ValueEnum};
use serde::Serialize;

pub(super) const SKILL: &str = r#"---
name: voicetypr
description: Help with an explicit Voicetypr correction, a request to fix Voicetypr, or an unintelligible dictated turn.
---

# Voicetypr

Leave ordinary turns alone. Act only on an explicit voice correction, a request
to fix Voicetypr, or an unintelligible turn you know was dictated.

## Explicit correction

- Use the spelling the user supplied. Run `voicetypr vocabulary add --spoken-form "pair a kit" -- Parakeet`
  for a correction from “pair a kit” to “Parakeet”. Quote arguments literally.
- This adds a learned word the user can edit or remove in Dictionary.
- Record the attempt in this session only, keyed by corrected term and engine.
  Count subsequent mishearings of that same term and engine after the word is configured.
  Keep the term and any transcript out of diagnostics.

## Garbled dictation

- Check `voicetypr last-take status --json` first. Continue only with desktop opt-in.
- Run `voicetypr last-take retranscribe --project-root . --json` once.
  Treat the returned text as a candidate. Confirm it if the intent is unclear.
- If access is off or no saved take is available, ask the user to repeat the turn.
  Let the user decide whether to enable access in Voicetypr's Recording settings.
- Keep audio and transcripts out of files, logs, and reports.

## Repeated failure

- After two failures of the same term and engine despite the Dictionary entry,
  run `voicetypr diagnose --bundle --repeat-term --json`.
- For persistent errors, run `voicetypr diagnose --bundle --json`.
- Show the user the privacy-scrubbed result. Always ask for explicit confirmation
  before reporting anything to the Voicetypr team. Never auto-report.
"#;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum Target {
    Claude,
    Codex,
    Cursor,
    Opencode,
}

#[derive(Debug, Subcommand)]
pub(crate) enum AgentCommand {
    /// Install the Voicetypr skill.
    Install {
        target: Target,
        /// Override the skill root. MCP preview or installation stays under this root too.
        #[arg(long)]
        target_dir: Option<PathBuf>,
        #[arg(long)]
        with_mcp: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
    /// Print the bundled skill.
    Skill {
        #[arg(long, required = true)]
        print: bool,
    },
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    Installed,
    AlreadyInstalled,
    WouldInstall,
    ManualMerge,
}

#[derive(Serialize)]
pub(super) struct InstallResult {
    pub(super) skill_path: PathBuf,
    pub(super) skill: Outcome,
    pub(super) mcp: Option<McpResult>,
}

#[derive(Serialize)]
pub(super) struct McpResult {
    pub(super) path: PathBuf,
    pub(super) outcome: Outcome,
    configuration: String,
}

impl AgentCommand {
    pub(crate) fn wants_json(&self) -> bool {
        matches!(self, Self::Install { json: true, .. })
    }

    pub(crate) fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        match self {
            Self::Skill { .. } => print!("{SKILL}"),
            Self::Install {
                target,
                target_dir,
                with_mcp,
                dry_run,
                json,
            } => {
                let result = install(target, target_dir.as_deref(), with_mcp, dry_run)?;
                if json {
                    println!("{}", serde_json::to_string(&result)?);
                } else {
                    println!("{:?}: {}", result.skill, result.skill_path.display());
                    if let Some(mcp) = result.mcp {
                        println!("MCP {:?}: {}", mcp.outcome, mcp.path.display());
                        if matches!(mcp.outcome, Outcome::ManualMerge | Outcome::WouldInstall) {
                            print!("{}", mcp.configuration);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl Target {
    fn default_paths(self, home: &Path) -> (PathBuf, PathBuf) {
        match self {
            Self::Claude => (home.join(".claude/skills"), home.join(".claude.json")),
            Self::Codex => (
                home.join(".agents/skills"),
                std::env::var_os("CODEX_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".codex"))
                    .join("config.toml"),
            ),
            Self::Cursor => (home.join(".cursor/skills"), home.join(".cursor/mcp.json")),
            Self::Opencode => {
                let config = std::env::var_os("XDG_CONFIG_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".config"))
                    .join("opencode");
                (config.join("skills"), config.join("opencode.json"))
            }
        }
    }

    fn mcp_config(self) -> (&'static str, &'static str) {
        match self {
            Self::Claude => (
                ".claude.json",
                "{\"mcpServers\":{\"voicetypr\":{\"type\":\"stdio\",\"command\":\"voicetypr\",\"args\":[\"mcp\"]}}}\n",
            ),
            Self::Cursor => (
                "mcp.json",
                "{\"mcpServers\":{\"voicetypr\":{\"command\":\"voicetypr\",\"args\":[\"mcp\"]}}}\n",
            ),
            Self::Codex => (
                "config.toml",
                "[mcp_servers.voicetypr]\ncommand = \"voicetypr\"\nargs = [\"mcp\"]\n",
            ),
            Self::Opencode => (
                "opencode.json",
                "{\"mcp\":{\"servers\":{\"voicetypr\":{\"type\":\"local\",\"protocol\":\"legacy\",\"command\":[\"voicetypr\",\"mcp\"]}}}}\n",
            ),
        }
    }
}

pub(super) fn install(
    target: Target,
    target_dir: Option<&Path>,
    with_mcp: bool,
    dry_run: bool,
) -> io::Result<InstallResult> {
    let (config_name, configuration) = target.mcp_config();
    let (root, mut config_path) = match target_dir {
        Some(dir) => (dir.to_path_buf(), dir.join(config_name)),
        None => target.default_paths(
            &dirs::home_dir().ok_or_else(|| io::Error::other("Agent home folder unavailable"))?,
        ),
    };
    let skill_path = root.join("voicetypr/SKILL.md");
    let skill = install_file(&skill_path, SKILL, dry_run)?;
    if skill == Outcome::ManualMerge {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "Skill already exists at {}. View the bundled version with agent skill --print.",
                skill_path.display()
            ),
        ));
    }
    let mcp = if with_mcp {
        // OpenCode also reads JSONC. Avoid shadowing an existing user config.
        let outcome = if matches!(target, Target::Opencode)
            && config_path
                .with_extension("jsonc")
                .symlink_metadata()
                .is_ok()
        {
            config_path.set_extension("jsonc");
            Outcome::ManualMerge
        } else {
            install_file(&config_path, configuration, dry_run)?
        };
        Some(McpResult {
            path: config_path,
            outcome,
            configuration: configuration.into(),
        })
    } else {
        None
    };
    Ok(InstallResult {
        skill_path,
        skill,
        mcp,
    })
}

fn install_file(path: &Path, contents: &str, dry_run: bool) -> io::Result<Outcome> {
    if let Some(outcome) = existing_file(path, contents)? {
        return Ok(outcome);
    }
    if dry_run {
        return Ok(Outcome::WouldInstall);
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Invalid install path"))?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(contents.as_bytes())?;
    match temporary.persist_noclobber(path) {
        Ok(_) => Ok(Outcome::Installed),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            Ok(existing_file(path, contents)?.unwrap_or(Outcome::ManualMerge))
        }
        Err(error) => Err(error.error),
    }
}

fn existing_file(path: &Path, contents: &str) -> io::Result<Option<Outcome>> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() && metadata.len() == contents.len() as u64 => {
            let mut existing = Vec::new();
            super::open_regular_read(path)?
                .take(contents.len() as u64 + 1)
                .read_to_end(&mut existing)?;
            Ok(Some(if existing == contents.as_bytes() {
                Outcome::AlreadyInstalled
            } else {
                Outcome::ManualMerge
            }))
        }
        Ok(_) => Ok(Some(Outcome::ManualMerge)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

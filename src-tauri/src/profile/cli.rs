use clap::{Args, Subcommand, ValueEnum};
use serde_json::json;
use std::error::Error;
use std::path::PathBuf;

use super::{
    export_profile_json, import_profile_headless, inspect_profile, read_profile_file,
    write_profile_file, ImportMode,
};

#[derive(Args, Debug, Clone)]
pub struct ProfileArgs {
    #[command(subcommand)]
    pub command: ProfileSubcommand,
}

impl ProfileArgs {
    pub fn wants_json(&self) -> bool {
        match &self.command {
            ProfileSubcommand::Export(args) => args.json,
            ProfileSubcommand::Inspect(args) => args.json,
            ProfileSubcommand::Import(args) => args.json,
        }
    }
}

#[derive(Subcommand, Debug, Clone)]
pub enum ProfileSubcommand {
    /// Export portable settings and writing rules as privacy-safe JSON.
    Export(ProfileExportArgs),
    /// Show the metadata and counts in a profile without importing it.
    Inspect(ProfileInspectArgs),
    /// Import a profile, either replacing portable preferences or merging writing rules.
    Import(ProfileImportArgs),
}

#[derive(Args, Debug, Clone)]
pub struct ProfileExportArgs {
    /// Write the profile here instead of printing it to stdout.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// With --out, print the saved-path metadata as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Clone)]
pub struct ProfileInspectArgs {
    /// Profile JSON file to inspect.
    pub path: PathBuf,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Clone)]
pub struct ProfileImportArgs {
    /// Profile JSON file to import.
    pub path: PathBuf,
    /// replace: re-initialize portable preferences; merge: add dictionary entries and rules.
    #[arg(long, value_enum, default_value_t = CliImportMode::Replace)]
    pub mode: CliImportMode,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliImportMode {
    Replace,
    Merge,
}

impl From<CliImportMode> for ImportMode {
    fn from(value: CliImportMode) -> Self {
        match value {
            CliImportMode::Replace => ImportMode::Replace,
            CliImportMode::Merge => ImportMode::Merge,
        }
    }
}

pub(crate) async fn run(app: &tauri::AppHandle, args: ProfileArgs) -> Result<(), Box<dyn Error>> {
    match args.command {
        ProfileSubcommand::Export(args) => run_export(app, args).await,
        ProfileSubcommand::Inspect(args) => run_inspect(app, args),
        ProfileSubcommand::Import(args) => run_import(app, args).await,
    }
}

async fn run_export(app: &tauri::AppHandle, args: ProfileExportArgs) -> Result<(), Box<dyn Error>> {
    let raw = export_profile_json(app)?;
    if let Some(path) = args.out {
        write_profile_file(&path, &raw)?;
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "path": path,
                    "schema_version": super::PROFILE_SCHEMA_VERSION,
                    "format": "voicetypr-profile.v1.json",
                    "secrets_included": false,
                }))?
            );
        } else {
            println!("Profile exported");
        }
    } else {
        println!("{raw}");
    }
    Ok(())
}

fn run_inspect(app: &tauri::AppHandle, args: ProfileInspectArgs) -> Result<(), Box<dyn Error>> {
    let raw = read_profile_file(&args.path)?;
    let preview = inspect_profile(app, &raw)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&preview)?);
    } else {
        println!("schema version: {}", preview.schema_version);
        println!("exported by:    {}", preview.exported_by_version);
        println!("exported at:    {}", preview.exported_at_utc);
        println!("engine:         {}", preview.engine);
        println!("hotkey:         {}", preview.hotkey);
        println!(
            "hotkey changes: {}",
            if preview.hotkey_changed { "yes" } else { "no" }
        );
        println!("custom words:   {}", preview.custom_word_count);
        println!("replacements:   {}", preview.replacement_count);
        println!("snippets:       {}", preview.snippet_count);
        println!("app rules:      {}", preview.app_rule_count);
        println!("dictionary packs: {}", preview.dictionary_pack_count);
        for warning in preview.warnings {
            println!("warning:        {warning}");
        }
    }
    Ok(())
}

async fn run_import(app: &tauri::AppHandle, args: ProfileImportArgs) -> Result<(), Box<dyn Error>> {
    let raw = read_profile_file(&args.path)?;
    let result = import_profile_headless(app, &raw, args.mode.into()).await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        match result.mode {
            ImportMode::Replace => {
                println!("Profile imported; portable preferences were replaced.")
            }
            ImportMode::Merge => println!("Profile dictionary entries and rules were merged."),
        }
        for warning in result.warnings {
            println!("warning: {warning}");
        }
    }
    Ok(())
}

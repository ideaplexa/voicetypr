//! CLI adapters. Settings and keys are read through the existing app adapters.
use super::{
    polish::{self, PolishOutcome, PolishOutput, PolishRuntime, PolishTimings},
    prompts::{EnhancementOptions, EnhancementPreset},
};
use clap::{Args, ValueEnum};
use std::{error::Error, io::Read};
use tauri_plugin_store::StoreExt;

#[derive(Debug, Clone, Copy, ValueEnum, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    Off,
    Clean,
    Writing,
    Notes,
    Message,
    Code,
}
impl Style {
    pub fn preset(self) -> EnhancementPreset {
        match self {
            Self::Off => EnhancementPreset::PersonalDictation,
            Self::Clean => EnhancementPreset::CleanDictation,
            Self::Writing => EnhancementPreset::Writing,
            Self::Notes => EnhancementPreset::Notes,
            Self::Message => EnhancementPreset::Message,
            Self::Code => EnhancementPreset::Code,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    AiApps,
    Chat,
    Email,
    Docs,
    Code,
    Terminal,
    Social,
    Browser,
    Notes,
    Other,
}
impl Category {
    pub(crate) fn hint(self) -> Option<String> {
        use crate::writing::AppCategory as A;
        let category = match self {
            Self::AiApps => A::AiApps,
            Self::Chat => A::Chat,
            Self::Email => A::Email,
            Self::Docs => A::Docs,
            Self::Code => A::Code,
            Self::Terminal => A::Terminal,
            Self::Social => A::Social,
            Self::Browser => A::Browser,
            Self::Notes => A::Notes,
            Self::Other => A::Other,
        };
        crate::writing::category_prompt_hint(category).map(|hint| {
            format!(
                "You are dictating into a {} context. {}",
                crate::writing::category_label(category),
                hint
            )
        })
    }
}

// Deliberately no Debug: --text is transcript content.
#[derive(Args, Default)]
pub struct PolishArgs {
    /// Limit app-specific vocabulary to this app.
    #[arg(long)]
    pub app: Option<String>,
    #[arg(long)]
    pub text: Option<String>,
    /// Private JSON file containing before_cursor and selection; never captures the desktop.
    #[arg(long, hide = true)]
    pub reference_input: Option<std::path::PathBuf>,
    #[arg(long, value_enum)]
    pub style: Option<Style>,
    #[arg(long, value_enum)]
    pub app_category: Option<Category>,
    #[arg(long)]
    pub provider: Option<String>,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long)]
    pub language: Option<String>,
    #[arg(long)]
    pub json: bool,
    /// Keep wording; fix only punctuation, capitals, spacing, fillers and stutters.
    #[arg(long)]
    pub keep_words: bool,
}
impl std::fmt::Debug for PolishArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PolishArgs { redacted }")
    }
}

pub(crate) fn selection<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<(String, String), Box<dyn Error>> {
    let store = app
        .store("settings")
        .map_err(|_| "Cannot read Polish settings")?;
    let saved_provider = store
        .get("ai_provider")
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    let provider = provider.unwrap_or(&saved_provider).to_string();
    let saved_model = if provider == saved_provider {
        store
            .get("ai_model")
            .and_then(|v| v.as_str().map(str::to_owned))
    } else {
        store
            .get("ai_models_by_provider")
            .and_then(|v| v.get(&provider)?.as_str().map(str::to_owned))
    }
    .unwrap_or_default();
    let model = model.unwrap_or(&saved_model).to_string();
    Ok((provider, model))
}

pub(crate) fn runtime<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    provider: &str,
    model: &str,
    explicit_model: bool,
) -> Result<PolishRuntime, Box<dyn Error>> {
    if super::catalog::runtime_kind(provider).is_none() {
        return Err("Select a supported Polish provider".into());
    }
    if model.trim().is_empty() && super::catalog::runtime_kind(provider) != Some("agent_cli") {
        return Err("Select a Polish model".into());
    }
    crate::commands::ai::prepare_runtime(app, provider, model, explicit_model).map_err(|e| {
        format!(
            "Polish configuration error: {}",
            polish::error_category(&e.error)
        )
        .into()
    })
}

fn read_reference(
    path: &std::path::Path,
    local: bool,
) -> Result<super::context_reference::ContextReference, &'static str> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ReferenceInput {
        before_cursor: String,
        selection: String,
    }
    let input = std::fs::read(path).map_err(|_| "Cannot read private reference input")?;
    let input: ReferenceInput =
        serde_json::from_slice(&input).map_err(|_| "Invalid private reference input JSON")?;
    Ok(super::context_reference::ContextReference::bounded(
        &input.before_cursor,
        &input.selection,
        local,
    ))
}

pub(crate) async fn run(
    app: &tauri::AppHandle,
    mut args: PolishArgs,
) -> Result<(), Box<dyn Error>> {
    let text = match args.text.take() {
        Some(text) => text,
        None => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|_| "Cannot read UTF-8 input")?;
            text
        }
    };
    let result = polish_text(app, &text, &args, |_| {}).await?;
    if args.json {
        println!("{}", serde_json::to_string(&result)?);
    } else {
        print!("{}", result.output);
    }
    Ok(())
}

/// Shared headless path. Only the CLI adapter reads stdin or writes stdout.
pub(crate) async fn polish_text<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    text: &str,
    args: &PolishArgs,
    extend_vocabulary: impl FnOnce(&mut crate::writing::WritingSettings),
) -> Result<PolishOutput, Box<dyn Error>> {
    let store = app
        .store("settings")
        .map_err(|_| "Cannot read Polish settings")?;
    let enabled = store
        .get("ai_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let saved = store.get("enhancement_options");
    let options = match args.style {
        Some(style) => EnhancementOptions {
            preset: style.preset(),
        },
        None => super::prompts::enhancement_options_for_ai_enabled(saved.as_ref(), enabled)
            .map_err(|_| "Invalid saved Polish style")?,
    };
    let (provider, model) = selection(app, args.provider.as_deref(), args.model.as_deref())?;
    let reference = args
        .reference_input
        .as_deref()
        .map(|path| read_reference(path, provider == super::providers::PROVIDER_CUSTOM))
        .transpose()?;
    let disfluency = transcript_text::DisfluencyPolicy::from_remove_fillers(
        crate::commands::settings::transcript_remove_fillers(&store),
    );
    let result = if !options.preset.requires_ai_formatting()
        || super::skip::should_skip(text, options.preset, args.language.as_deref(), disfluency)
    {
        PolishOutput {
            output: text.to_owned(),
            outcome: PolishOutcome::Skipped,
            fallback_reason: None,
            provider,
            model,
            timings_ms: PolishTimings::default(),
        }
    } else {
        let runtime = runtime(app, &provider, &model, args.model.is_some())?;
        let mut settings = crate::writing::vocabulary_scope::load(app, None)
            .map_err(|_| "Cannot read writing settings")?;
        settings.vocabulary.context.app_name.clone_from(&args.app);
        extend_vocabulary(&mut settings);
        let context =
            crate::writing::smart_formatting_ai_context(&settings, args.language.as_deref());
        let hint = args.app_category.and_then(Category::hint);
        polish::measure(
            &runtime,
            text,
            &options,
            args.language.as_deref(),
            context.as_deref(),
            hint.as_deref(),
            super::keep_words::enabled(store.get("polish_keep_words").as_ref(), args.keep_words),
            disfluency,
            reference,
        )
        .await
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn private_reference_file_is_bounded_and_parse_errors_are_content_free() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let input = serde_json::json!({
            "before_cursor": format!("{}nearest", "界".repeat(1_100)),
            "selection": format!("selected{}", "\u{01}".repeat(1_100)),
        });
        file.write_all(input.to_string().as_bytes()).unwrap();
        for (local, chars) in [(true, 256), (false, 1_000)] {
            let reference = read_reference(file.path(), local).unwrap();
            assert_eq!(reference.before_cursor.chars().count(), chars);
            assert_eq!(reference.selection.chars().count(), chars);
            assert!(reference.before_cursor.ends_with("nearest"));
            assert!(reference.selection.starts_with("selected"));
        }
        file.as_file_mut().set_len(0).unwrap();
        file.write_all(b"PRIVATE INVALID JSON").unwrap();
        assert_eq!(
            read_reference(file.path(), false).unwrap_err(),
            "Invalid private reference input JSON"
        );
    }
}

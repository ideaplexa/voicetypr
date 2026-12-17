use std::{
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use clap::Args;
use serde::Serialize;
use tauri::Manager;

#[derive(Debug, Args)]
pub(crate) struct DiagnoseArgs {
    /// Generate a local diagnostic summary.
    #[arg(long, required = true)]
    bundle: bool,
    /// Mark a repeat failure, optionally with an opaque marker. The value is discarded.
    #[arg(long, num_args = 0..=1, default_missing_value = "true", hide_default_value = true)]
    repeat_term: Option<String>,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Default, Serialize)]
pub(super) struct ErrorCounts {
    pub(super) audio: usize,
    pub(super) transcription: usize,
    pub(super) writing: usize,
    pub(super) other: usize,
}

#[derive(Serialize)]
pub(super) struct Bundle<'a> {
    version: &'static str,
    os: &'static str,
    arch: &'static str,
    engine: Option<&'a str>,
    model: Option<&'a str>,
    pub(super) local_available: bool,
    pub(super) cloud_available: bool,
    pub(super) custom_word_count: usize,
    pub(super) replacement_count: usize,
    pub(super) snippet_count: usize,
    pub(super) dictionary_pack_count: usize,
    pub(super) tone_profile_count: usize,
    pub(super) allow_agent_audio_access: bool,
    pub(super) allow_cli_dictation: bool,
    pub(super) save_recordings: bool,
    pub(super) recent_errors: ErrorCounts,
    pub(super) repeat_failure_threshold_hit: bool,
}

impl<'a> Bundle<'a> {
    pub(super) fn new(
        engine: &str,
        model: &str,
        registry: &'a crate::commands::model::ModelStatusResponse,
        writing: &crate::writing::WritingSettings,
        recent_errors: ErrorCounts,
    ) -> Self {
        // Copy identifiers only from the compiled model registry, never from
        // settings, logs, project files or the caller's repeat marker.
        let engine = match engine {
            "whisper" | "whisper.cpp" => Some("whisper"),
            "parakeet" => Some("parakeet"),
            other => crate::cloud_stt::CloudProvider::from_id(other).map(|p| p.id()),
        };
        let cloud_model = engine
            .and_then(crate::cloud_stt::CloudProvider::from_id)
            .and_then(|provider| provider.model_by_id(model))
            .map(|entry| entry.id);
        let model = cloud_model.or_else(|| {
            registry
                .models
                .iter()
                .find(|entry| Some(entry.engine.as_str()) == engine && entry.name == model)
                .map(|entry| entry.name.as_str())
        });

        Self {
            version: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            engine,
            model,
            local_available: false,
            cloud_available: false,
            custom_word_count: writing.custom_words.len(),
            replacement_count: writing.replacements.len(),
            snippet_count: writing.snippets.len(),
            dictionary_pack_count: writing.enabled_dictionary_packs.len(),
            tone_profile_count: 0,
            allow_agent_audio_access: false,
            allow_cli_dictation: false,
            save_recordings: false,
            recent_errors,
            repeat_failure_threshold_hit: false,
        }
    }
}

impl DiagnoseArgs {
    pub(crate) async fn run(self, app: &tauri::AppHandle) -> Result<(), String> {
        let consent = super::last_take::consent_allowed(app);
        let settings = crate::commands::settings::read_settings_snapshot(app)
            .map_err(|_| "Could not read diagnostic settings.")?;
        let availability = crate::recognition::recognition_availability_snapshot(app).await;
        let models = crate::commands::model::get_model_status(app.clone())
            .await
            .map_err(|_| "Could not read model availability.")?;
        let writing = crate::writing::load_writing_settings(app).unwrap_or_default();
        let recent_errors = app
            .path()
            .app_log_dir()
            .ok()
            .map_or_else(ErrorCounts::default, |dir| {
                count_errors(&read_log_tail(&dir))
            });
        let mut bundle = Bundle::new(
            &settings.current_model_engine,
            &settings.current_model,
            &models,
            &writing,
            recent_errors,
        );
        bundle.local_available = availability.whisper_available || availability.parakeet_available;
        bundle.cloud_available = models
            .models
            .iter()
            .any(|entry| entry.kind == "cloud" && entry.downloaded);
        bundle.tone_profile_count = crate::writing::tone::list_tone_profiles(app.clone())
            .map_or(0, |profiles| profiles.len());
        bundle.allow_agent_audio_access = consent;
        bundle.allow_cli_dictation = settings.allow_cli_dictation;
        bundle.save_recordings = settings.save_recordings;
        bundle.repeat_failure_threshold_hit = self.repeat_term.is_some();

        if self.json {
            println!(
                "{}",
                serde_json::to_string(&bundle)
                    .map_err(|_| "Could not serialize diagnostic bundle.")?
            );
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(&bundle)
                    .map_err(|_| "Could not serialize diagnostic bundle.")?
            );
        }
        Ok(())
    }
}

fn read_log_tail(dir: &Path) -> Vec<u8> {
    const CAP: u64 = 64 * 1024;
    let date = chrono::Local::now().format("%Y-%m-%d");
    let path = dir.join(format!("voicetypr-{date}.log"));
    let Ok(mut file) = super::open_regular_read(&path) else {
        return Vec::new();
    };
    let Ok(metadata) = file.metadata() else {
        return Vec::new();
    };
    if file
        .seek(SeekFrom::Start(metadata.len().saturating_sub(CAP)))
        .is_err()
    {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    let _ = file.take(CAP).read_to_end(&mut bytes);
    bytes
}

pub(super) fn count_errors(bytes: &[u8]) -> ErrorCounts {
    let mut counts = ErrorCounts::default();
    for line in String::from_utf8_lossy(bytes).lines() {
        let mut fields = line.strip_prefix('[').unwrap_or_default().splitn(5, "][");
        let (Some(date), Some(time), Some(target), Some(level)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if !level.starts_with("ERROR] ")
            || chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err()
            || chrono::NaiveTime::parse_from_str(time, "%H:%M:%S").is_err()
        {
            continue;
        }
        let category = target.split("::").nth(1).unwrap_or_default();
        match category {
            "audio" | "recording" => counts.audio += 1,
            "transcription" | "whisper" | "parakeet" | "cloud_stt" | "remote" => {
                counts.transcription += 1
            }
            "writing" | "ai" => counts.writing += 1,
            _ => counts.other += 1,
        }
    }
    counts
}

use std::{error::Error, path::PathBuf, time::Instant};

use clap::Args;
use serde_json::json;
use tokio::io::AsyncReadExt;

use crate::cloud_stt::gemini::{self, Config, DEFAULT_MODEL};

const MAX_VOCAB_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Args, Debug)]
pub(super) struct GeminiArgs {
    /// Audio file (WAV, MP3, M4A, FLAC, or OGG).
    file: PathBuf,
    /// Print transcript and elapsed time as a JSON object.
    #[arg(long)]
    pub(super) json: bool,
    #[arg(long, default_value = DEFAULT_MODEL)]
    model: String,
    /// Expected BCP-47 locale, such as bn-BD.
    #[arg(long)]
    language: Option<String>,
    /// UTF-8 vocabulary file with one phrase per line.
    #[arg(long)]
    vocab_file: Option<PathBuf>,
    /// Enable Gemini's cleanup mode.
    #[arg(long)]
    cleanup: bool,
}

pub(super) async fn run(args: &GeminiArgs) -> Result<(), Box<dyn Error>> {
    let key = std::env::var("GEMINI_API_KEY")
        .map_err(|_| "Set GEMINI_API_KEY to run the Gemini transcription probe.")?;
    let vocabulary = match &args.vocab_file {
        Some(path) => {
            let metadata = tokio::fs::metadata(path)
                .await
                .map_err(|_| "Could not read the vocabulary file.")?;
            if !metadata.is_file() || metadata.len() > MAX_VOCAB_FILE_BYTES {
                return Err("Expected a vocabulary file of at most 1 MiB.".into());
            }
            let file = tokio::fs::File::open(path)
                .await
                .map_err(|_| "Could not open the vocabulary file.")?;
            let mut text = String::new();
            file.take(MAX_VOCAB_FILE_BYTES + 1)
                .read_to_string(&mut text)
                .await
                .map_err(|_| "Could not read the UTF-8 vocabulary file.")?;
            if text.len() as u64 > MAX_VOCAB_FILE_BYTES {
                return Err("Vocabulary file exceeds 1 MiB.".into());
            }
            text
        }
        None => String::new(),
    };
    let config = Config {
        model: &args.model,
        language: args.language.as_deref(),
        vocabulary: &vocabulary,
        cleanup: args.cleanup,
        ..Config::default()
    };
    let started = Instant::now();
    let text = gemini::transcribe(&args.file, &key, &config).await?;
    if args.json {
        println!(
            "{}",
            json!({
                "text": text,
                "words": [],
                "model": config.model,
                "engine": "gemini",
                "elapsed_ms": started.elapsed().as_millis() as u64,
            })
        );
    } else {
        println!("{text}");
    }
    Ok(())
}

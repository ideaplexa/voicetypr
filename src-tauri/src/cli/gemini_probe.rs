use std::{
    error::Error,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use clap::Args;
use serde_json::json;
use tokio::io::AsyncReadExt;

use crate::cloud_stt::{
    gemini::{self, Config, DEFAULT_MODEL},
    gemini_ws::{self, GeminiStreamConfig},
};

const MAX_VOCAB_FILE_BYTES: u64 = 1024 * 1024;
const MAX_WAV_FILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Args, Debug)]
pub(super) struct GeminiArgs {
    /// Audio file (WAV, MP3, M4A, FLAC, or OGG).
    file: PathBuf,
    /// Print transcript and elapsed time as a JSON object.
    #[arg(long)]
    pub(super) json: bool,
    /// Defaults to the file model, or the live model with --live.
    #[arg(long)]
    model: Option<String>,
    /// Expected BCP-47 locale, such as bn-BD.
    #[arg(long)]
    language: Option<String>,
    /// UTF-8 vocabulary file with one phrase per line.
    #[arg(long)]
    vocab_file: Option<PathBuf>,
    /// Enable Gemini's cleanup mode.
    #[arg(long, conflicts_with = "live")]
    cleanup: bool,
    /// Stream a 16-bit PCM WAV over the Live API in real time and print
    /// diagnostics as JSON, without the transcript.
    #[arg(long)]
    live: bool,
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
    if args.live {
        return run_live(args, key, &vocabulary).await;
    }
    let config = Config {
        model: args.model.as_deref().unwrap_or(DEFAULT_MODEL),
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

async fn run_live(args: &GeminiArgs, key: String, vocabulary: &str) -> Result<(), Box<dyn Error>> {
    // Tungstenite can trace raw upgrade requests and audio frames.
    log::set_max_level(log::LevelFilter::Off);
    let (samples, rate, channels) = read_wav(&args.file)?;
    let mut config = GeminiStreamConfig::new(key, rate, channels);
    if let Some(model) = &args.model {
        config.model.clone_from(model);
    }
    config.languages = args.language.iter().cloned().collect();
    config.vocabulary = vocabulary.lines().map(String::from).collect();
    let model = config.model.clone();

    let updates = Arc::new(AtomicUsize::new(0));
    let committed = Arc::new(AtomicUsize::new(0));
    let (all, finals) = (updates.clone(), committed.clone());
    let longest = AtomicUsize::new(0);
    let started = Instant::now();
    let stream = gemini_ws::open_on(
        &tokio::runtime::Handle::current(),
        config,
        move |text, _| {
            all.fetch_add(1, Ordering::Relaxed);
            if longest.fetch_max(text.len(), Ordering::Relaxed) < text.len() {
                finals.fetch_add(1, Ordering::Relaxed);
            }
        },
    );
    // 100 ms chunks at microphone pace, so latency means what it would live.
    let chunk = (rate as usize / 10).max(1) * channels as usize;
    let mut pace = tokio::time::interval(Duration::from_millis(100));
    for samples in samples.chunks(chunk) {
        pace.tick().await;
        if stream.is_closed() || stream.send_chunk(samples).is_err() {
            break;
        }
    }
    let stopped = Instant::now();
    let result = stream.finalize().await;
    let (status, code, chars) = match &result {
        Ok(text) => ("ok", None, text.chars().count()),
        Err(error) => ("error", Some(format!("{error:?}")), 0),
    };
    println!(
        "{}",
        json!({
            "status": status,
            "code": code,
            "model": model,
            "engine": "gemini-live",
            "audio_ms": samples.len() as u64 * 1000 / (u64::from(rate) * u64::from(channels)),
            "finalize_ms": stopped.elapsed().as_millis() as u64,
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "partial_updates": updates.load(Ordering::Relaxed),
            "committed_updates": committed.load(Ordering::Relaxed),
            "transcript_chars": chars,
        })
    );
    result
        .map(drop)
        .map_err(|_| "Gemini live probe failed.".into())
}

fn read_wav(path: &Path) -> Result<(Vec<i16>, u32, u16), Box<dyn Error>> {
    let metadata = std::fs::metadata(path).map_err(|_| "Could not read the WAV file.")?;
    if !metadata.is_file() || metadata.len() > MAX_WAV_FILE_BYTES {
        return Err("Expected a WAV file of at most 128 MiB.".into());
    }
    let mut reader = hound::WavReader::open(path).map_err(|_| "Could not open the WAV file.")?;
    let spec = reader.spec();
    if spec.sample_format != hound::SampleFormat::Int
        || spec.bits_per_sample != 16
        || spec.sample_rate == 0
        || spec.channels == 0
    {
        return Err("--live needs a 16-bit PCM WAV file.".into());
    }
    let samples = reader
        .samples::<i16>()
        .collect::<Result<_, _>>()
        .map_err(|_| "Could not read the WAV samples.")?;
    Ok((samples, spec.sample_rate, spec.channels))
}

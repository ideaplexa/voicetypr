//! Hidden `stop-bench`: replays recorded speech at real-time pace through the
//! engine paths the app runs while recording and at stop, and reports how long
//! the text takes once the audio ends. Developer measurement only; it writes
//! transcripts to the file named by `--out` and never logs them.

use std::collections::HashSet;
use std::error::Error;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Args;
use serde_json::json;
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{AppHandle, Manager};

use crate::commands::audio::{transcribe_audio_file_for_cli, CliTranscriptionOptions};
use crate::parakeet::ParakeetManager;
use crate::transcription::pause_spans::SAMPLE_RATE;
use crate::whisper::cache::TranscriberCache;
use crate::whisper::manager::WhisperManager;
use crate::whisper::transcriber::Transcriber;

mod preview;
mod spans;

use preview::run_preview;
use spans::run_spans;

const FRAME_SAMPLES: usize = SAMPLE_RATE / 50;
const PROMPT_CHARS: usize = 600;
/// How long the app's stop waits for the live preview before the final pass
/// starts (`STREAM_TAP_JOIN_TIMEOUT` in `audio/recorder.rs`).
const PREVIEW_JOIN_WAIT: Duration = Duration::from_millis(100);
/// Silero speech probability at or above which the audio after the last pause
/// is decoded at stop rather than trusted to be silence.
const TAIL_SPEECH_PROBABILITY: f32 = 0.35;

#[derive(Args, Debug, Clone)]
pub(crate) struct StopBenchArgs {
    /// Text file with one 16 kHz mono 16-bit WAV path per line.
    #[arg(long)]
    list: PathBuf,
    /// whisper, parakeet, or (preview only, key from SONIOX_API_KEY / DEEPGRAM_API_KEY) soniox or deepgram.
    #[arg(long)]
    engine: String,
    #[arg(long)]
    model: String,
    /// batch (regular mode), preview (live preview mode today) or spans (pause-aligned final).
    #[arg(long, default_value = "batch")]
    strategy: String,
    #[arg(long, default_value = "en")]
    language: String,
    /// JSON lines output; clips already in it are skipped.
    #[arg(long)]
    out: PathBuf,
    /// Folder for temporary span WAVs.
    #[arg(long)]
    scratch: PathBuf,
    /// Also run the batch decode after the timed stop, for agreement.
    #[arg(long)]
    compare_batch: bool,
    #[arg(long, default_value_t = 400)]
    min_pause_ms: usize,
    /// Shortest span that is committed when the engine ends a sentence there.
    #[arg(long, default_value_t = 5_000)]
    min_span_ms: usize,
    #[arg(long, default_value_t = 28_000)]
    max_span_ms: usize,
    /// Pause detector: vad (Silero, the app's shipped model) or energy.
    #[arg(long, default_value = "vad")]
    detector: String,
    /// Download the Parakeet model first when it is missing.
    #[arg(long)]
    download: bool,
}

struct Clip {
    path: PathBuf,
    pcm: Vec<i16>,
    samples: Vec<f32>,
}

impl Clip {
    fn seconds(&self) -> f64 {
        self.pcm.len() as f64 / SAMPLE_RATE as f64
    }
}

fn read_clip(path: &Path) -> Result<Clip, Box<dyn Error>> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    if spec.sample_rate as usize != SAMPLE_RATE
        || spec.channels != 1
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        return Err("stop-bench needs 16 kHz mono 16-bit WAV".into());
    }
    let pcm = reader.samples::<i16>().collect::<Result<Vec<_>, _>>()?;
    let samples = pcm.iter().map(|s| *s as f32 / 32768.0).collect();
    Ok(Clip {
        path: path.to_path_buf(),
        pcm,
        samples,
    })
}

fn load_average() -> Option<f64> {
    let output = std::process::Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .find_map(|part| part.parse::<f64>().ok())
}

fn ms(duration: Duration) -> u64 {
    duration.as_millis() as u64
}

/// When the last sample of the replayed clip was due: the user's key release.
fn audio_end(started: Instant, clip: &Clip) -> Instant {
    started + Duration::from_secs_f64(clip.seconds())
}

async fn pace(started: Instant, samples_sent: usize) {
    let due = started + Duration::from_secs_f64(samples_sent as f64 / SAMPLE_RATE as f64);
    tokio::time::sleep_until(tokio::time::Instant::from_std(due)).await;
}

async fn batch_text(
    app: &AppHandle,
    args: &StopBenchArgs,
    path: &Path,
) -> Result<String, Box<dyn Error>> {
    let writing_settings = crate::writing::load_writing_settings(app).ok();
    let result = transcribe_audio_file_for_cli(
        app.clone(),
        path.to_string_lossy().to_string(),
        args.model.clone(),
        Some(args.engine.clone()),
        Some(args.language.clone()),
        None,
        None,
        CliTranscriptionOptions {
            writing_settings,
            apply_writing: true,
            engine_vocabulary: true,
            ..CliTranscriptionOptions::default()
        },
    )
    .await?;
    Ok(result.text)
}

async fn whisper_model_path(app: &AppHandle, model: &str) -> Result<PathBuf, Box<dyn Error>> {
    Ok(app
        .state::<AsyncRwLock<WhisperManager>>()
        .read()
        .await
        .get_model_path(model)
        .ok_or("Whisper model is not downloaded")?)
}

async fn whisper_transcriber(
    app: &AppHandle,
    model: &str,
) -> Result<Arc<Transcriber>, Box<dyn Error>> {
    let model_path = whisper_model_path(app, model).await?;
    let speed_mode = crate::commands::settings::read_whisper_speed_mode(app);
    let cache = app.state::<AsyncMutex<TranscriberCache>>();
    let mut cache = cache.lock().await;
    Ok(cache.get_or_create(&model_path, speed_mode)?)
}

pub(crate) async fn run(app: &AppHandle, args: StopBenchArgs) -> Result<(), Box<dyn Error>> {
    if !matches!(
        args.engine.as_str(),
        "whisper" | "parakeet" | "soniox" | "deepgram"
    ) {
        return Err("--engine must be whisper, parakeet, soniox or deepgram".into());
    }
    if is_cloud(&args.engine) && args.strategy != "preview" {
        return Err("cloud engines run with --strategy preview (the realtime stream)".into());
    }
    if !matches!(args.strategy.as_str(), "batch" | "preview" | "spans") {
        return Err("--strategy must be batch, preview or spans".into());
    }
    if args.strategy == "spans" && args.language == "auto" {
        return Err("spans need an explicit --language: the writing pass uses it".into());
    }
    if !matches!(args.detector.as_str(), "vad" | "energy") {
        return Err("--detector must be vad or energy".into());
    }
    if crate::writing::polish_enabled(app)? {
        return Err("turn Polish off first: stop-bench times recognition and formatting, and must not send transcripts to an AI provider".into());
    }
    std::fs::create_dir_all(&args.scratch)?;
    let config = run_config(&args);
    let done: HashSet<String> = std::fs::read_to_string(&args.out)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|row| row["config"] == config)
        .filter_map(|row| row["file"].as_str().map(str::to_string))
        .collect();
    let files: Vec<PathBuf> = std::fs::read_to_string(&args.list)?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect();

    if is_cloud(&args.engine) {
        // Cloud streams load nothing locally.
    } else if args.engine == "parakeet" {
        if args.download {
            app.state::<ParakeetManager>()
                .download_model(app, &args.model, None, |_, _, _| {})
                .await?;
        }
        app.state::<ParakeetManager>()
            .load_model(app, &args.model)
            .await
            .map_err(|error| format!("Failed to load Parakeet model: {error}"))?;
    } else {
        whisper_transcriber(app, &args.model).await?;
    }
    if let Some(first) = files.first().filter(|_| !is_cloud(&args.engine)) {
        batch_text(app, &args, first).await?;
    }

    #[cfg(target_os = "windows")]
    let acceleration = crate::transcription::engines::transcription_acceleration_mode(app).await;
    #[cfg(not(target_os = "windows"))]
    let acceleration = "platform default";
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&args.out)?;
    for path in files {
        let key = path.to_string_lossy().to_string();
        if done.contains(&key) {
            continue;
        }
        let clip = read_clip(&path)?;
        let load_before = load_average();
        let mut row = match args.strategy.as_str() {
            "batch" => {
                let started = Instant::now();
                let text = batch_text(app, &args, &clip.path).await?;
                json!({ "after_end_ms": ms(started.elapsed()), "text": text })
            }
            "preview" => run_preview(app, &args, &clip).await?,
            _ => run_spans(app, &args, &clip).await?,
        };
        if args.compare_batch && args.strategy != "batch" && !is_cloud(&args.engine) {
            let started = Instant::now();
            row["batch_text"] = json!(batch_text(app, &args, &clip.path).await?);
            row["batch_ms"] = json!(ms(started.elapsed()));
        }
        row["file"] = json!(key);
        row["seconds"] = json!(clip.seconds());
        row["engine"] = json!(args.engine);
        row["model"] = json!(args.model);
        row["strategy"] = json!(args.strategy);
        row["config"] = config.clone();
        row["acceleration"] = json!(acceleration);
        row["load_before"] = json!(load_before);
        row["load_after"] = json!(load_average());
        writeln!(out, "{}", serde_json::to_string(&row)?)?;
        out.flush()?;
    }
    Ok(())
}

/// Everything that changes what a row measures; rows from another config are not reused.
fn run_config(args: &StopBenchArgs) -> serde_json::Value {
    json!({
        "engine": args.engine,
        "model": args.model,
        "strategy": args.strategy,
        "language": args.language,
        "detector": args.detector,
        "min_pause_ms": args.min_pause_ms,
        "min_span_ms": args.min_span_ms,
        "max_span_ms": args.max_span_ms,
        "compare_batch": args.compare_batch,
    })
}

fn is_cloud(engine: &str) -> bool {
    matches!(engine, "soniox" | "deepgram")
}

fn cloud_key(engine: &str) -> Result<String, Box<dyn Error>> {
    let name = if engine == "soniox" {
        "SONIOX_API_KEY"
    } else {
        "DEEPGRAM_API_KEY"
    };
    std::env::var(name).map_err(|_| Box::<dyn Error>::from(format!("{name} is not set")))
}

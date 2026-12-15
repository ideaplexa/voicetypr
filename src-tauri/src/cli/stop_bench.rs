//! Hidden `stop-bench`: replays recorded speech at real-time pace through the
//! engine paths the app runs while recording and at stop, and reports how long
//! the text takes once the audio ends. Developer measurement only; it writes
//! transcripts to the file named by `--out` and never logs them.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::Args;
use serde_json::json;
use tauri::async_runtime::{Mutex as AsyncMutex, RwLock as AsyncRwLock};
use tauri::{AppHandle, Manager};

use crate::commands::audio::{transcribe_audio_file_for_cli, CliTranscriptionOptions};
use crate::parakeet::messages::{ParakeetResponse, ParakeetStreamEngine};
use crate::parakeet::ParakeetManager;
use crate::transcription::pause_spans::{
    decode_input, PauseSpanConfig, PauseSpans, SpanEvent, SAMPLE_RATE,
};
use crate::transcription::span_result::{sample_ms, spans_result, SpanDecode};
use crate::transcription::{TranscriptionJob, TranscriptionSource, TranscriptionTask};
use crate::whisper::cache::TranscriberCache;
use crate::whisper::manager::WhisperManager;
use crate::whisper::transcriber::Transcriber;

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

fn log_partial(log: &Mutex<PreviewLog>, started: Instant, committed: String, tentative: String) {
    if let Ok(mut log) = log.lock() {
        log.partials += 1;
        log.first_partial_ms.get_or_insert(ms(started.elapsed()));
        log.committed = committed;
        log.tentative = tentative;
    }
}

async fn run_cloud_stream(
    args: &StopBenchArgs,
    clip: &Clip,
    log: Arc<Mutex<PreviewLog>>,
    started: Instant,
) -> Result<(String, Instant), Box<dyn Error>> {
    let api_key = cloud_key(&args.engine)?;
    if args.engine == "soniox" {
        let handle = crate::cloud_stt::soniox_ws::open(
            crate::cloud_stt::soniox_ws::SonioxStreamConfig {
                api_key,
                sample_rate: SAMPLE_RATE as u32,
                channels: 1,
                language_hints: vec![args.language.clone()],
                context: None,
            },
            move |partial| log_partial(&log, started, partial.committed, partial.tentative),
        );
        for (index, chunk) in clip.pcm.chunks(FRAME_SAMPLES).enumerate() {
            pace(started, index * FRAME_SAMPLES + chunk.len()).await;
            handle.send_chunk(chunk).map_err(|e| format!("{e:?}"))?;
        }
        let text = handle.finalize().await.map_err(|e| format!("{e:?}"))?;
        return Ok((text, audio_end(started, clip)));
    }
    let handle = crate::cloud_stt::deepgram_ws::open(
        crate::cloud_stt::deepgram_ws::DeepgramStreamConfig {
            api_key,
            model: args.model.clone(),
            sample_rate: SAMPLE_RATE as u32,
            channels: 1,
            language: Some(args.language.clone()),
            keyterms: Vec::new(),
        },
        move |partial| log_partial(&log, started, partial.committed, partial.tentative),
    );
    for (index, chunk) in clip.pcm.chunks(FRAME_SAMPLES).enumerate() {
        pace(started, index * FRAME_SAMPLES + chunk.len()).await;
        handle.send_chunk(chunk).map_err(|e| format!("{e:?}"))?;
    }
    let text = handle.finalize().await.map_err(|e| format!("{e:?}"))?;
    Ok((text, audio_end(started, clip)))
}

#[derive(Default)]
struct PreviewLog {
    first_partial_ms: Option<u64>,
    partials: u64,
    committed: String,
    tentative: String,
}

async fn run_preview(
    app: &AppHandle,
    args: &StopBenchArgs,
    clip: &Clip,
) -> Result<serde_json::Value, Box<dyn Error>> {
    let log = Arc::new(Mutex::new(PreviewLog::default()));
    let started = Instant::now();
    if is_cloud(&args.engine) {
        let (text, end) = run_cloud_stream(args, clip, log.clone(), started).await?;
        let after_end_ms = ms(Instant::now().saturating_duration_since(end));
        let log = log.lock().map_err(|_| "preview log poisoned")?;
        return Ok(json!({
            "after_end_ms": after_end_ms,
            "first_partial_ms": log.first_partial_ms,
            "partials": log.partials,
            "preview_text": format!("{}{}", log.committed, log.tentative),
            "text": text,
        }));
    }
    let end = audio_end(started, clip);
    let finalize: tokio::task::JoinHandle<(bool, Instant)>;
    if args.engine == "whisper" {
        let transcriber = whisper_transcriber(app, &args.model).await?;
        let callback_log = log.clone();
        let handle = crate::whisper::decode_stream::open(
            crate::whisper::decode_stream::WhisperStreamConfig {
                transcriber,
                input_sample_rate: SAMPLE_RATE as u32,
                channels: 1,
                language: Some(args.language.clone()),
            },
            move |partial| {
                log_partial(&callback_log, started, partial.committed, partial.tentative)
            },
        );
        for (index, chunk) in clip.pcm.chunks(FRAME_SAMPLES).enumerate() {
            pace(started, index * FRAME_SAMPLES + chunk.len()).await;
            handle.send_chunk(chunk);
        }
        finalize =
            tokio::task::spawn_blocking(move || (handle.finalize().is_some(), Instant::now()));
    } else {
        let manager = app.state::<ParakeetManager>();
        let engine = match args.model.as_str() {
            "parakeet-unified-640ms" => ParakeetStreamEngine::UnifiedEnglish,
            "nemotron-multilingual-1120ms" => ParakeetStreamEngine::NemotronMultilingual,
            _ => ParakeetStreamEngine::DecodeAhead,
        };
        let callback_log = log.clone();
        let handle = manager
            .open_stream(
                crate::parakeet::manager::ParakeetStreamRequest {
                    app: app.clone(),
                    model_name: &args.model,
                    language: engine
                        .accepts_language_hint()
                        .then(|| args.language.clone()),
                    sample_rate: SAMPLE_RATE as u32,
                    channels: 1,
                    engine,
                    chunk_ms: None,
                    config: None,
                },
                move |partial| {
                    if let Ok(mut log) = callback_log.lock() {
                        log.partials += 1;
                        log.first_partial_ms.get_or_insert(ms(started.elapsed()));
                        if partial.is_confirmed {
                            log.committed = partial.text;
                            log.tentative.clear();
                        } else {
                            log.tentative = partial.text;
                        }
                    }
                },
            )
            .await
            .map_err(|error| format!("Failed to open Parakeet stream: {error}"))?;
        for (index, chunk) in clip.pcm.chunks(FRAME_SAMPLES).enumerate() {
            pace(started, index * FRAME_SAMPLES + chunk.len()).await;
            handle.send_chunk(chunk).map_err(|e| format!("{e:?}"))?;
        }
        finalize = tokio::spawn(async move { (handle.finalize().await.is_ok(), Instant::now()) });
    }
    // Like the app's stop: give the preview a short join, then start the final
    // pass whether or not the preview has finished.
    let mut finalize = finalize;
    let joined = tokio::time::timeout(PREVIEW_JOIN_WAIT, &mut finalize).await;
    let preview_joined = joined.is_ok();
    let text = batch_text(app, args, &clip.path).await;
    let after_end_ms = ms(Instant::now().saturating_duration_since(end));
    let finalized = match joined {
        Ok(result) => result.ok(),
        Err(_) => finalize.await.ok(),
    };
    let text = text?;
    let (finalized, finalize_ms) = match finalized {
        Some((ok, at)) => (ok, Some(ms(at.saturating_duration_since(end)))),
        None => (false, None),
    };
    let log = log.lock().map_err(|_| "preview log poisoned")?;
    Ok(json!({
        "after_end_ms": after_end_ms,
        "preview_joined": preview_joined,
        "preview_finalized": finalized,
        "finalize_ms": finalize_ms,
        "first_partial_ms": log.first_partial_ms,
        "partials": log.partials,
        "preview_text": format!("{}{}", log.committed, log.tentative),
        "text": text,
    }))
}

#[derive(Debug)]
struct SpanJob {
    id: usize,
    end: usize,
    forced: bool,
    /// Silero heard no speech from this point to `end`: when the span starts
    /// there or later, commit it empty instead of decoding silence.
    silent_from: Option<usize>,
}

type SpanAttempt = (usize, usize, Result<SpanDecode, String>);

#[derive(Default)]
struct SpanState {
    committed_start: usize,
    committed: Vec<(usize, usize, SpanDecode)>,
    results: HashMap<usize, SpanAttempt>,
    final_id: Option<usize>,
    decode_ms: u64,
    decodes: usize,
    skipped: usize,
}

struct SpanWorker {
    jobs: tokio::sync::mpsc::UnboundedSender<SpanJob>,
    state: Arc<Mutex<SpanState>>,
    done: Arc<tokio::sync::Notify>,
}

/// A span is final when the engine itself ended the sentence there.
fn ends_sentence(text: &str) -> bool {
    text.trim_end()
        .trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}'])
        .ends_with([
            '.', '?', '!', '\u{2026}', '\u{3002}', '\u{ff1f}', '\u{ff01}',
        ])
}

fn spawn_span_worker(
    app: &AppHandle,
    args: &StopBenchArgs,
    samples: Arc<Vec<f32>>,
    whisper: Option<PathBuf>,
) -> SpanWorker {
    let (jobs, mut rx) = tokio::sync::mpsc::unbounded_channel::<SpanJob>();
    let state = Arc::new(Mutex::new(SpanState::default()));
    let done = Arc::new(tokio::sync::Notify::new());
    let worker = SpanWorker {
        jobs,
        state: state.clone(),
        done: done.clone(),
    };
    let app = app.clone();
    let model = args.model.clone();
    let language = args.language.clone();
    let scratch = args.scratch.clone();
    let min_commit = args.min_span_ms * SAMPLE_RATE / 1000;
    tauri::async_runtime::spawn(async move {
        while let Some(job) = rx.recv().await {
            let (start, prompt, skip) = {
                let Ok(state) = state.lock() else { break };
                let stale = state.final_id.is_some_and(|id| job.id < id);
                let prompt = state
                    .committed
                    .iter()
                    .map(|(_, _, span)| span.text.trim())
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                (
                    state.committed_start,
                    prompt,
                    stale || job.end <= state.committed_start,
                )
            };
            if skip {
                if let Ok(mut state) = state.lock() {
                    state.skipped += 1;
                    state
                        .results
                        .insert(job.id, (start, job.end, Ok(SpanDecode::default())));
                }
                done.notify_waiters();
                continue;
            }
            if job.silent_from.is_some_and(|from| start >= from) {
                if let Ok(mut state) = state.lock() {
                    state.skipped += 1;
                    let is_final = state.final_id == Some(job.id);
                    if !is_final && job.forced {
                        state
                            .committed
                            .push((start, job.end, SpanDecode::default()));
                        state.committed_start = job.end;
                    }
                    state
                        .results
                        .insert(job.id, (start, job.end, Ok(SpanDecode::default())));
                }
                done.notify_waiters();
                continue;
            }
            let started = Instant::now();
            let text = match tempfile::Builder::new()
                .prefix("span-")
                .suffix(".wav")
                .tempfile_in(&scratch)
            {
                Ok(file) => {
                    decode_span(
                        &app,
                        &model,
                        &language,
                        file.path(),
                        &samples[start..job.end],
                        whisper.clone(),
                        &prompt,
                    )
                    .await
                }
                Err(error) => Err(error.to_string()),
            };
            if let Ok(mut state) = state.lock() {
                state.decode_ms += ms(started.elapsed());
                state.decodes += 1;
                if let Ok(decoded) = &text {
                    let is_final = state.final_id == Some(job.id);
                    if !is_final
                        && (job.forced
                            || (job.end - start >= min_commit && ends_sentence(&decoded.text)))
                    {
                        state.committed.push((start, job.end, decoded.clone()));
                        state.committed_start = job.end;
                    }
                }
                state.results.insert(job.id, (start, job.end, text));
            }
            done.notify_waiters();
        }
    });
    worker
}

async fn decode_span(
    app: &AppHandle,
    model: &str,
    language: &str,
    path: &Path,
    samples: &[f32],
    whisper: Option<PathBuf>,
    previous: &str,
) -> Result<SpanDecode, String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for sample in decode_input(samples) {
        writer
            .write_sample((sample * 32767.0).clamp(-32768.0, 32767.0) as i16)
            .map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())?;

    if let Some(model_path) = whisper {
        let prompt: String = {
            let chars: Vec<char> = previous.chars().collect();
            chars[chars.len().saturating_sub(PROMPT_CHARS)..]
                .iter()
                .collect()
        };
        return crate::transcription::engines::transcribe_whisper_with_acceleration(
            app,
            &model_path,
            &crate::transcription::input::PreparedInput::File(path.to_owned()),
            Some(language),
            false,
            (!prompt.is_empty()).then_some(prompt.as_str()),
            None,
            None,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            None,
            || false,
        )
        .await
        .map(|output| SpanDecode {
            text: output.raw_text,
            segments: output.segments,
        });
    }
    match app
        .state::<ParakeetManager>()
        .transcribe(
            app,
            model,
            path.to_path_buf(),
            Some(language.to_string()),
            false,
            None,
        )
        .await
    {
        Ok(ParakeetResponse::Transcription { text, segments, .. }) => Ok(SpanDecode {
            text,
            segments: crate::transcription::engines::parakeet_segments_to_transcription_segments(
                segments,
            ),
        }),
        Ok(_) => Err("unexpected Parakeet response".into()),
        Err(error) => Err(error.to_string()),
    }
}

async fn run_spans(
    app: &AppHandle,
    args: &StopBenchArgs,
    clip: &Clip,
) -> Result<serde_json::Value, Box<dyn Error>> {
    let whisper = if args.engine == "whisper" {
        Some(whisper_model_path(app, &args.model).await?)
    } else {
        None
    };
    let samples = Arc::new(clip.samples.clone());
    let worker = spawn_span_worker(app, args, samples.clone(), whisper);
    // Silero is causal, so deciding every window up front gives the same answers
    // the live tap would; its cost is reported as vad_ms instead of being timed.
    let vad_started = Instant::now();
    let vad = if args.detector == "vad" {
        Some(crate::audio::silero_vad::speech_probabilities(&samples)?)
    } else {
        None
    };
    let vad_ms = ms(vad_started.elapsed());
    let frame = if vad.is_some() { 512 } else { FRAME_SAMPLES };
    let mut spans = PauseSpans::new(PauseSpanConfig {
        frame_ms: frame * 1000 / SAMPLE_RATE,
        min_pause_ms: args.min_pause_ms,
        max_span_ms: args.max_span_ms,
        ..PauseSpanConfig::default()
    });
    let silent_between = |from: usize, to: usize| {
        vad.as_ref().is_some_and(|probabilities| {
            let windows = from / frame..to.div_ceil(frame).min(probabilities.len());
            probabilities[windows]
                .iter()
                .all(|p| *p < TAIL_SPEECH_PROBABILITY)
        })
    };
    let mut events = Vec::new();
    let mut next_id = 0usize;
    let mut last_pause_job: Option<(usize, usize)> = None;
    let started = Instant::now();

    for (index, chunk) in samples.chunks(frame).enumerate() {
        pace(started, index * frame + chunk.len()).await;
        events.clear();
        match &vad {
            Some(probabilities) if chunk.len() == frame => {
                spans.push_decided_frame(probabilities[index] >= 0.5, &mut events)
            }
            Some(_) => {}
            None => spans.push(chunk, &mut events),
        }
        for event in &events {
            if let SpanEvent::Pause { start, cut, firm } = *event {
                let id = next_id;
                next_id += 1;
                worker.jobs.send(SpanJob {
                    id,
                    end: cut,
                    forced: firm,
                    silent_from: (firm && silent_between(start, cut)).then_some(start),
                })?;
                last_pause_job = Some((id, cut));
            }
        }
        let committed_start = worker.state.lock().map_err(|_| "poisoned")?.committed_start;
        spans.commit(committed_start);
    }

    let end = audio_end(started, clip);
    let stop_late_ms = ms(Instant::now().saturating_duration_since(end));
    let mut tail_job = false;
    // The last pause's decode is the final text only when Silero heard nothing
    // that could be a word after its cut; otherwise decode up to the end.
    let silent_after = |cut: usize| silent_between(cut, samples.len());
    let final_id = match (spans.pending_cut(), last_pause_job) {
        (Some(cut), Some((id, job_cut))) if cut == job_cut && silent_after(cut) => id,
        _ => {
            let id = next_id;
            tail_job = true;
            worker.jobs.send(SpanJob {
                id,
                end: samples.len(),
                forced: false,
                silent_from: None,
            })?;
            id
        }
    };
    worker.state.lock().map_err(|_| "poisoned")?.final_id = Some(final_id);
    loop {
        let notified = worker.done.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if worker
            .state
            .lock()
            .map_err(|_| "poisoned")?
            .results
            .contains_key(&final_id)
        {
            break;
        }
        notified.await;
    }
    let (result, span_log, decodes, skipped, decode_ms) = {
        let state = worker.state.lock().map_err(|_| "poisoned")?;
        let (final_start, final_end, final_result) = &state.results[&final_id];
        let final_span = final_result
            .as_ref()
            .map_err(|error| format!("span decode failed: {error}"))?;
        let spans = state
            .committed
            .iter()
            .map(|(start, end, decoded)| (*start, *end, decoded));
        let final_is_committed = state
            .committed
            .last()
            .is_some_and(|(_, e, _)| e == final_end && *final_start < *final_end);
        let tail = (!final_is_committed).then_some((*final_start, *final_end, final_span));
        let job = TranscriptionJob {
            source: TranscriptionSource::AudioFile,
            engine: args.engine.clone(),
            model: args.model.clone(),
            spoken_language: Some(args.language.clone()),
            task: TranscriptionTask::Transcribe,
        };
        let result = spans_result(&job, samples.len(), spans.clone().chain(tail));
        let mut span_log: Vec<_> = spans.map(|(start, end, decoded)| {
            json!({"start_ms": sample_ms(start), "end_ms": sample_ms(end), "text": decoded.text.trim()})
        }).collect();
        if let Some((start, end, decoded)) = tail {
            span_log.push(json!({"start_ms": sample_ms(start), "end_ms": sample_ms(end), "text": decoded.text, "final": true}));
        }
        (
            result,
            span_log,
            state.decodes,
            state.skipped,
            state.decode_ms,
        )
    };
    let text = crate::writing::process_upload_transcription_at(
        app.clone(),
        result,
        crate::commands::audio::current_recording_generation(),
        None,
        None,
    )
    .await
    .map_err(|_| "writing pass failed")?
    .final_text;
    let after_end_ms = ms(Instant::now().saturating_duration_since(end));
    Ok(json!({
        "after_end_ms": after_end_ms,
        "stop_late_ms": stop_late_ms,
        "vad_ms": vad_ms,
        "text": text,
        "jobs": next_id + usize::from(tail_job),
        "decodes": decodes,
        "skipped_jobs": skipped,
        "spans": span_log.len(),
        "tail_job": tail_job,
        "decode_ms_total": decode_ms,
        "span_log": span_log,
    }))
}

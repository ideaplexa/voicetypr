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

use crate::commands::audio::transcribe_audio_file_for_cli;
use crate::parakeet::messages::{ParakeetResponse, ParakeetStreamEngine};
use crate::parakeet::ParakeetManager;
use crate::transcription::pause_spans::{PauseSpanConfig, PauseSpans, SpanEvent, SAMPLE_RATE};
use crate::whisper::cache::TranscriberCache;
use crate::whisper::manager::WhisperManager;
use crate::whisper::transcriber::Transcriber;

const FRAME_SAMPLES: usize = SAMPLE_RATE / 50;
const PROMPT_CHARS: usize = 600;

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

async fn pace(started: Instant, samples_sent: usize) {
    let due = started + Duration::from_secs_f64(samples_sent as f64 / SAMPLE_RATE as f64);
    tokio::time::sleep_until(tokio::time::Instant::from_std(due)).await;
}

async fn batch_text(
    app: &AppHandle,
    args: &StopBenchArgs,
    path: &Path,
) -> Result<String, Box<dyn Error>> {
    let result = transcribe_audio_file_for_cli(
        app.clone(),
        path.to_string_lossy().to_string(),
        args.model.clone(),
        Some(args.engine.clone()),
        Some(args.language.clone()),
        None,
        None,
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
    std::fs::create_dir_all(&args.scratch)?;
    let done: HashSet<String> = std::fs::read_to_string(&args.out)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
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
        row["load_before"] = json!(load_before);
        row["load_after"] = json!(load_average());
        writeln!(out, "{}", serde_json::to_string(&row)?)?;
        out.flush()?;
    }
    Ok(())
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
            handle.send_chunk(chunk).map_err(|e| format!("{e:?}"))?;
            pace(started, (index + 1) * FRAME_SAMPLES).await;
        }
        let stop = Instant::now();
        return Ok((handle.finalize().await.map_err(|e| format!("{e:?}"))?, stop));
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
        handle.send_chunk(chunk).map_err(|e| format!("{e:?}"))?;
        pace(started, (index + 1) * FRAME_SAMPLES).await;
    }
    let stop = Instant::now();
    Ok((handle.finalize().await.map_err(|e| format!("{e:?}"))?, stop))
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
        let (text, stop) = run_cloud_stream(args, clip, log.clone(), started).await?;
        let after_end_ms = ms(stop.elapsed());
        let log = log.lock().map_err(|_| "preview log poisoned")?;
        return Ok(json!({
            "after_end_ms": after_end_ms,
            "first_partial_ms": log.first_partial_ms,
            "partials": log.partials,
            "preview_text": format!("{}{}", log.committed, log.tentative),
            "text": text,
        }));
    }
    let finalize_started;
    let finalize_ms;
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
            handle.send_chunk(chunk);
            pace(started, (index + 1) * FRAME_SAMPLES).await;
        }
        finalize_started = Instant::now();
        tokio::task::spawn_blocking(move || handle.finalize()).await?;
        finalize_ms = ms(finalize_started.elapsed());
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
                    language: matches!(engine, ParakeetStreamEngine::DecodeAhead)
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
            handle.send_chunk(chunk).map_err(|e| format!("{e:?}"))?;
            pace(started, (index + 1) * FRAME_SAMPLES).await;
        }
        finalize_started = Instant::now();
        let _ = handle.finalize().await;
        finalize_ms = ms(finalize_started.elapsed());
    }
    let text = batch_text(app, args, &clip.path).await?;
    let after_end_ms = ms(finalize_started.elapsed());
    let log = log.lock().map_err(|_| "preview log poisoned")?;
    Ok(json!({
        "after_end_ms": after_end_ms,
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
}

#[derive(Default)]
struct SpanState {
    committed_start: usize,
    committed: Vec<(usize, usize, String)>,
    results: HashMap<usize, (usize, usize, Result<String, String>)>,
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
                    .map(|(_, _, text)| text.as_str())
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
                        .insert(job.id, (start, job.end, Ok(String::new())));
                }
                done.notify_waiters();
                continue;
            }
            let started = Instant::now();
            let path = scratch.join(format!("span-{}-{}.wav", std::process::id(), job.id));
            let text = decode_span(
                &app,
                &model,
                &language,
                &path,
                &samples[start..job.end],
                whisper.clone(),
                &prompt,
            )
            .await;
            let _ = std::fs::remove_file(&path);
            if let Ok(mut state) = state.lock() {
                state.decode_ms += ms(started.elapsed());
                state.decodes += 1;
                if let Ok(text) = &text {
                    let is_final = state.final_id == Some(job.id);
                    if !is_final
                        && (job.forced || (job.end - start >= min_commit && ends_sentence(text)))
                    {
                        state
                            .committed
                            .push((start, job.end, text.trim().to_string()));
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
) -> Result<String, String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for sample in samples {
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
            path,
            Some(language),
            false,
            (!prompt.is_empty()).then_some(prompt.as_str()),
            None,
            None,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            || false,
        )
        .await
        .map(|output| output.raw_text);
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
        Ok(ParakeetResponse::Transcription { text, .. }) => Ok(text),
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
    let vad = if args.detector == "vad" {
        Some(crate::audio::silero_vad::speech_probabilities(&samples)?)
    } else {
        None
    };
    let frame = if vad.is_some() { 512 } else { FRAME_SAMPLES };
    let mut spans = PauseSpans::new(PauseSpanConfig {
        frame_ms: frame * 1000 / SAMPLE_RATE,
        min_pause_ms: args.min_pause_ms,
        max_span_ms: args.max_span_ms,
        ..PauseSpanConfig::default()
    });
    let mut events = Vec::new();
    let mut next_id = 0usize;
    let mut last_pause_job: Option<(usize, usize)> = None;
    let started = Instant::now();

    for (index, chunk) in samples.chunks(frame).enumerate() {
        events.clear();
        match &vad {
            Some(probabilities) if chunk.len() == frame => {
                spans.push_decided_frame(probabilities[index] >= 0.5, &mut events)
            }
            Some(_) => {}
            None => spans.push(chunk, &mut events),
        }
        for event in &events {
            if let SpanEvent::Pause { cut, firm, .. } = *event {
                let id = next_id;
                next_id += 1;
                worker.jobs.send(SpanJob {
                    id,
                    end: cut,
                    forced: firm,
                })?;
                last_pause_job = Some((id, cut));
            }
        }
        let committed_start = worker.state.lock().map_err(|_| "poisoned")?.committed_start;
        spans.commit(committed_start);
        pace(started, (index + 1) * frame).await;
    }

    let stop = Instant::now();
    let mut tail_job = false;
    let final_id = match (spans.pending_cut(), last_pause_job) {
        (Some(cut), Some((id, job_cut))) if cut == job_cut => id,
        _ => {
            let id = next_id;
            tail_job = true;
            worker.jobs.send(SpanJob {
                id,
                end: samples.len(),
                forced: false,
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
    let after_end_ms = ms(stop.elapsed());
    let state = worker.state.lock().map_err(|_| "poisoned")?;
    let (final_start, final_end, final_result) = &state.results[&final_id];
    let final_text = final_result
        .as_ref()
        .map_err(|error| format!("span decode failed: {error}"))?;
    let mut parts: Vec<String> = state.committed.iter().map(|(_, _, t)| t.clone()).collect();
    let mut span_log: Vec<serde_json::Value> = state
        .committed
        .iter()
        .map(|(s, e, t)| json!({"start_ms": s * 1000 / SAMPLE_RATE, "end_ms": e * 1000 / SAMPLE_RATE, "text": t}))
        .collect();
    let final_is_committed = state
        .committed
        .last()
        .is_some_and(|(_, e, _)| e == final_end && *final_start < *final_end);
    if !final_is_committed {
        parts.push(final_text.trim().to_string());
        span_log.push(json!({"start_ms": final_start * 1000 / SAMPLE_RATE, "end_ms": final_end * 1000 / SAMPLE_RATE, "text": final_text, "final": true}));
    }
    Ok(json!({
        "after_end_ms": after_end_ms,
        "text": parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" "),
        "jobs": next_id + usize::from(tail_job),
        "decodes": state.decodes,
        "skipped_jobs": state.skipped,
        "spans": span_log.len(),
        "tail_job": tail_job,
        "decode_ms_total": state.decode_ms,
        "span_log": span_log,
    }))
}

use std::error::Error;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use tauri::Manager;

use crate::audio::recorder::{
    wait_for_readiness, AudioRecorder, CaptureInterrupt, RecordingReadiness,
};
use crate::audio::silence_detector::{EndOfSpeech, SilenceDetectorEvent};
use crate::commands::audio::transcribe_audio_file_for_cli;
use crate::commands::settings::get_settings;
use crate::parakeet::messages::{ParakeetStreamConfig, ParakeetStreamEngine};
use crate::parakeet::ParakeetManager;

use super::transcribe::{resolve_password, transcribe_via_remote, RemoteTranscriptionOptions};
use super::writing::{add_cli_writing_payload_fields, load_cli_writing_context, CliWritingContext};
use super::{print_transcript, RecordArgs, StreamBenchArgs};

const RECORDING_CANCELLED: &str = "Recording cancelled. Nothing was saved.";
const RECORD_END_OF_SPEECH: EndOfSpeech = EndOfSpeech {
    silence_after: Duration::from_secs(2),
    no_speech_after: Duration::from_secs(30),
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum CaptureEnd {
    Silence,
    NoSpeech,
    /// The capture ended on its own: Ctrl+C, a device error or shutdown.
    Ended,
}

/// Wait for the first terminal silence event, or for the capture to end on its
/// own. The channel alone is not enough: a native audio thread can keep its
/// sender alive after the recorder thread has returned.
pub(super) fn wait_for_capture_end(
    events: &std::sync::mpsc::Receiver<SilenceDetectorEvent>,
    capture_ended: impl Fn() -> bool,
) -> CaptureEnd {
    use std::sync::mpsc::RecvTimeoutError;
    loop {
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(SilenceDetectorEvent::TimeoutWithSpeech) => return CaptureEnd::Silence,
            Ok(SilenceDetectorEvent::TimeoutNoSpeech) => return CaptureEnd::NoSpeech,
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) if capture_ended() => return CaptureEnd::Ended,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return CaptureEnd::Ended,
        }
    }
}

pub(crate) fn resolve_cli_model_selection(
    model: Option<&str>,
    engine: Option<&str>,
    settings: &crate::commands::settings::Settings,
) -> Result<(String, Option<String>), String> {
    let selected_model =
        (!settings.current_model.is_empty()).then_some(settings.current_model.as_str());
    let model = model
        .or(selected_model)
        .ok_or_else(|| "No model specified and no model is selected in the app. Pass --model <name> (run `voicetypr models` to list installed models) or choose a default model in Voicetypr settings.".to_string())?;
    // The selected engine belongs to the selected model only; another --model
    // lets the resolver infer its engine from the model name.
    let engine = engine
        .or_else(|| {
            (Some(model) == selected_model && !settings.current_model_engine.is_empty())
                .then_some(settings.current_model_engine.as_str())
        })
        .map(str::to_owned)
        // Pin the inferred provider before replacing its shorthand with an API
        // model id: the engine resolver cannot infer Soniox from stt-async-v6.
        .or_else(|| {
            crate::cloud_stt::CloudProvider::from_id(model)
                .or_else(|| {
                    crate::cloud_stt::CloudProvider::ALL
                        .iter()
                        .copied()
                        .find(|provider| provider.model_by_id(model).is_some())
                })
                .map(|p| p.id().to_string())
        });
    let provider = engine
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
        .and_then(crate::cloud_stt::CloudProvider::from_id);
    let model = provider
        .map(|provider| provider.canonical_model_id(model))
        .unwrap_or(model)
        .to_string();
    Ok((model, engine))
}

pub(super) async fn run_record(
    app: &tauri::AppHandle,
    args: RecordArgs,
) -> Result<(), Box<dyn Error>> {
    if !args.until_silence {
        return Err(
            "`record` currently supports only stop-on-silence. Re-run with --until-silence.".into(),
        );
    }
    let writing = load_cli_writing_context(
        app,
        args.apply_writing,
        args.no_polish,
        &args.pack,
        args.app.clone(),
    )
    .await?;

    let settings = get_settings(app.clone()).await?;
    let recordings_dir = crate::recording::file_jobs::cli_directory(&app.path().app_data_dir()?)?;
    let timestamp = chrono::Utc::now().format("%Y%m%d%H%M%S%3f");
    let uuid_part = uuid::Uuid::new_v4().to_string()[..8].to_string();
    let output_path = recordings_dir.join(format!("cli-recording-{}_{}.wav", timestamp, uuid_part));
    let mut recording_guard = TempRecording {
        path: output_path.clone(),
        delete_on_drop: true,
    };

    // Ctrl+C is a cancel: stop the capture now (no post-roll), keep nothing.
    // Transcription is not interrupted (native engines own their threads); a
    // cancel there is honoured when it returns. The listener lives for the rest
    // of the process because Tokio never restores the default SIGINT handler.
    let capture_interrupt = CaptureInterrupt::default();
    let cancel_requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
    tauri::async_runtime::spawn({
        let (interrupt, requested) = (capture_interrupt.clone(), cancel_requested.clone());
        async move {
            if tokio::signal::ctrl_c().await.is_err() {
                return;
            }
            requested.store(true, Ordering::SeqCst);
            interrupt.interrupt();
            eprintln!("Cancelling… press Ctrl+C again to quit now.");
            // A second Ctrl+C is the escape hatch if the cancel stalls.
            if tokio::signal::ctrl_c().await.is_ok() {
                std::process::exit(130);
            }
        }
    });

    let mut recorder = AudioRecorder::new();
    recorder.set_end_of_speech(Some(RECORD_END_OF_SPEECH));
    let readiness_interrupt = capture_interrupt.clone();
    let readiness = recorder.start_recording(
        output_path
            .to_str()
            .ok_or_else(|| "Invalid recording path".to_string())?,
        settings.selected_microphone.clone(),
        false,
        0,
        capture_interrupt,
        std::sync::Arc::new(|| false),
        None,
        std::time::Instant::now(),
    )?;
    if let Some(RecordingReadiness::Failed(error)) =
        wait_for_readiness(readiness, &readiness_interrupt).await
    {
        let _ = recorder.stop_recording();
        if cancel_requested.load(Ordering::SeqCst) {
            return Err(RECORDING_CANCELLED.into());
        }
        return Err(error.into());
    }
    eprintln!("Recording… stops when you stop speaking, or press Ctrl+C to cancel.");
    let end = recorder
        .take_silence_event_receiver()
        .map_or(CaptureEnd::Ended, |events| {
            wait_for_capture_end(&events, || {
                cancel_requested.load(Ordering::SeqCst) || recorder.capture_thread_finished()
            })
        });
    // Silence is not a user stop, so the capture ends now without post-roll.
    let capture = match end {
        CaptureEnd::Silence | CaptureEnd::NoSpeech => recorder.stop_recording(),
        CaptureEnd::Ended => recorder.wait_for_recording_end(),
    };
    if cancel_requested.load(Ordering::SeqCst) {
        return Err(RECORDING_CANCELLED.into());
    }
    let stop_message = match end {
        CaptureEnd::Silence => capture.map(|_| "Stopped after silence".to_string())?,
        // A quiet speaker may still be on the recording, so it is transcribed, not dropped.
        CaptureEnd::NoSpeech => capture.map(|_| "No speech heard in 30 seconds".to_string())?,
        CaptureEnd::Ended => capture?,
    };
    // Only finalized, usable captures are offered for retry.
    recording_guard.capture_finished()?;

    let transcription = async {
        if let Some(server) = args.server.as_deref() {
            let password = resolve_password(args.password.clone(), args.password_stdin)?;
            let mut payload = transcribe_via_remote(
                app,
                &output_path,
                server,
                RemoteTranscriptionOptions {
                    password,
                    fingerprint: args.server_fingerprint.clone(),
                    plaintext_allowed: args.server_allow_plaintext,
                    language_override: None,
                    delivery: None,
                },
                writing.as_ref(),
            )
            .await?;
            payload["stop_reason"] = json!(stop_message);
            Ok::<_, Box<dyn Error>>(payload)
        } else {
            let (model, engine) = resolve_cli_model_selection(
                args.model.as_deref(),
                args.engine.as_deref(),
                &settings,
            )?;
            let cli_options = writing
                .as_ref()
                .map(CliWritingContext::transcription_options)
                .unwrap_or_default();
            let t = transcribe_audio_file_for_cli(
                app.clone(),
                output_path.to_string_lossy().to_string(),
                model.clone(),
                engine.clone(),
                None,
                None,
                None,
                cli_options,
            )
            .await?;
            let mut payload = json!({ "text": t.text, "words": t.words, "metadata": t.metadata, "model": model, "engine": engine, "stop_reason": stop_message });
            add_cli_writing_payload_fields(
                &mut payload,
                writing.as_ref(),
                writing
                    .as_ref()
                    .is_some_and(|context| context.apply_writing),
            );
            Ok(payload)
        }
    };
    let transcribed = transcription.await;
    if cancel_requested.load(Ordering::SeqCst) {
        recording_guard.delete_on_drop = true;
        return Err(RECORDING_CANCELLED.into());
    }
    let payload = transcribed?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        print_transcript(&payload);
    }
    recording_guard.delete_on_drop = true;
    Ok(())
}

#[derive(Default)]
struct StreamBenchState {
    first_partial_ms: Option<u128>,
    first_confirmed_ms: Option<u128>,
    partials: u64,
    confirmed_partials: u64,
}

pub(super) fn resolve_stream_bench_engine(
    model: &str,
    requested_engine: &str,
) -> Result<ParakeetStreamEngine, String> {
    if matches!(
        model,
        "cohere-transcribe-2-8bit" | "cohere-transcribe-2-full"
    ) {
        return Err("Cohere Transcribe 2 Full has no live-preview stream".into());
    }
    match requested_engine {
        "auto" => match model {
            "parakeet-unified-640ms" => Ok(ParakeetStreamEngine::UnifiedEnglish),
            "nemotron-multilingual-1120ms" => Ok(ParakeetStreamEngine::NemotronMultilingual),
            "cohere-transcribe-2-nano-8bit" | "cohere-transcribe-2-nano-full" => {
                Ok(ParakeetStreamEngine::CoherePreview)
            }
            _ => Ok(ParakeetStreamEngine::DecodeAhead),
        },
        "sliding_window" => Ok(ParakeetStreamEngine::SlidingWindow),
        "eou" => Ok(ParakeetStreamEngine::Eou),
        "decode_ahead" => Ok(ParakeetStreamEngine::DecodeAhead),
        "unified_english" => Ok(ParakeetStreamEngine::UnifiedEnglish),
        "nemotron_multilingual" => Ok(ParakeetStreamEngine::NemotronMultilingual),
        "cohere_preview" => Ok(ParakeetStreamEngine::CoherePreview),
        other => Err(format!("Unsupported stream engine: {other}")),
    }
}

pub(super) async fn run_stream_bench(
    app: &tauri::AppHandle,
    args: StreamBenchArgs,
) -> Result<(), Box<dyn Error>> {
    if !args.file.exists() {
        return Err(format!("Audio file not found: {}", args.file.display()).into());
    }

    let settings = get_settings(app.clone()).await?;
    let model = args
        .model
        .clone()
        .or_else(|| (!settings.current_model.is_empty()).then_some(settings.current_model.clone()))
        .ok_or_else(|| "No model specified and no model is selected in the app.".to_string())?;

    let mut reader = hound::WavReader::open(&args.file)?;
    let spec = reader.spec();
    if spec.sample_format != hound::SampleFormat::Int || spec.bits_per_sample != 16 {
        return Err("stream-bench currently accepts only 16-bit PCM WAV input".into());
    }
    if spec.sample_rate == 0 || spec.channels == 0 {
        return Err("Invalid WAV sample rate or channel count".into());
    }
    let samples = reader.samples::<i16>().collect::<Result<Vec<_>, _>>()?;
    let total_frames = samples.len() / usize::from(spec.channels);
    let duration_ms = ((total_frames as f64 / f64::from(spec.sample_rate)) * 1000.0).round() as u64;

    let engine = resolve_stream_bench_engine(&model, &args.engine)?;
    if matches!(engine, ParakeetStreamEngine::Eou) && !matches!(args.chunk_ms, 160 | 320 | 1280) {
        return Err("--chunk-ms must be 160, 320, or 1280 for --engine eou".into());
    }

    let config = if args.preview_geometry {
        ParakeetStreamConfig::preview_geometry()
    } else if args.tuned_hypothesis_500ms {
        ParakeetStreamConfig::tuned_hypothesis_500ms()
    } else {
        ParakeetStreamConfig::streaming()
    };

    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        return Err("Parakeet CLI streaming is unavailable on Windows.".into());
    }

    let parakeet_manager = app.state::<ParakeetManager>();
    parakeet_manager
        .load_model(app, &model)
        .await
        .map_err(|error| format!("Failed to load Parakeet model: {}", error))?;
    if matches!(engine, ParakeetStreamEngine::Eou) {
        let status = parakeet_manager
            .eou_model_status(app, args.chunk_ms)
            .await
            .map_err(|error| format!("Failed to check EOU model status: {}", error))?;
        if !status.downloaded {
            parakeet_manager
                .download_eou_model(app, args.chunk_ms, |_downloaded, _total, _phase| {})
                .await
                .map_err(|error| format!("Failed to download EOU model: {}", error))?;
        }
    }

    let started = Instant::now();
    let state = Arc::new(Mutex::new(StreamBenchState::default()));
    let callback_state = state.clone();
    let callback_started = started;
    let handle = parakeet_manager
        .open_stream(
            crate::parakeet::manager::ParakeetStreamRequest {
                app: app.clone(),
                model_name: &model,
                language: None,
                sample_rate: spec.sample_rate,
                channels: spec.channels,
                engine,
                chunk_ms: matches!(engine, ParakeetStreamEngine::Eou).then_some(args.chunk_ms),
                config: (!matches!(engine, ParakeetStreamEngine::Eou)).then_some(config.clone()),
            },
            move |partial| {
                if let Ok(mut state) = callback_state.lock() {
                    state.partials += 1;
                    let elapsed = callback_started.elapsed().as_millis();
                    if state.first_partial_ms.is_none() {
                        state.first_partial_ms = Some(elapsed);
                    }
                    if partial.is_confirmed {
                        state.confirmed_partials += 1;
                        if state.first_confirmed_ms.is_none() {
                            state.first_confirmed_ms = Some(elapsed);
                        }
                    }
                }
            },
        )
        .await
        .map_err(|error| format!("Failed to open Parakeet stream: {}", error))?;

    let chunk_frames = (spec.sample_rate / 10).max(1) as usize;
    let chunk_samples = chunk_frames * usize::from(spec.channels);
    let sent_samples = AtomicU64::new(0);
    for chunk in samples.chunks(chunk_samples) {
        handle
            .send_chunk(chunk)
            .map_err(|error| format!("Failed to send stream audio chunk: {}", error))?;
        let frames = chunk.len() / usize::from(spec.channels);
        sent_samples.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs_f64(
            frames as f64 / f64::from(spec.sample_rate),
        ))
        .await;
    }

    let final_text = handle
        .finalize()
        .await
        .map_err(|error| format!("Failed to finalize Parakeet stream: {}", error))?;
    let final_ms = started.elapsed().as_millis();
    let state = state.lock().map_err(|_| "stream bench state poisoned")?;
    if state.partials == 0 && final_text.trim().is_empty() {
        return Err("stream-bench produced no partials and an empty final transcript".into());
    }

    let payload = json!({
        "model": model,
        "file": args.file,
        "engine": args.engine,
        "chunk_ms": if matches!(engine, ParakeetStreamEngine::Eou) { Some(args.chunk_ms) } else { None },
        "config": if args.preview_geometry { "preview_geometry" } else if args.tuned_hypothesis_500ms { "tuned_hypothesis_500ms" } else { "streaming" },
        "sample_rate": spec.sample_rate,
        "channels": spec.channels,
        "duration_ms": duration_ms,
        "sent_samples": sent_samples.load(Ordering::Relaxed),
        "partials": state.partials,
        "confirmed_partials": state.confirmed_partials,
        "first_partial_ms": state.first_partial_ms,
        "first_confirmed_ms": state.first_confirmed_ms,
        "final_ms": final_ms,
        "final": final_text,
    });
    println!("{}", serde_json::to_string_pretty(&payload)?);
    Ok(())
}

pub(super) struct TempRecording {
    pub(super) path: PathBuf,
    /// Delete unfinished captures and successful transcriptions. A finalized
    /// recording survives transcription errors for an advertised, bounded retry.
    pub(super) delete_on_drop: bool,
}

impl TempRecording {
    pub(super) fn capture_finished(&mut self) -> Result<(), &'static str> {
        // Another process's explicit reset may unlink an open capture on Unix.
        if !self.path.is_file() {
            return Err("Recording was removed before transcription");
        }
        self.delete_on_drop = false;
        Ok(())
    }
}

impl Drop for TempRecording {
    fn drop(&mut self) {
        if self.delete_on_drop {
            if let Err(error) = std::fs::remove_file(&self.path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("Failed to remove CLI temporary recording");
                }
            }
        } else if std::fs::metadata(&self.path).is_ok() {
            // Error path: keep the capture so the user can retry transcription
            // instead of losing a long recording to a transient failure.
            eprintln!(
                "Recording preserved for retry for up to 24 hours (or until app reset): {}",
                self.path.display()
            );
        }
    }
}

use std::error::Error;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::json;
use tauri::{AppHandle, Manager};

use crate::parakeet::messages::ParakeetStreamEngine;
use crate::parakeet::ParakeetManager;
use crate::transcription::pause_spans::SAMPLE_RATE;

use super::{
    audio_end, batch_text, cloud_key, is_cloud, ms, pace, whisper_transcriber, Clip, StopBenchArgs,
    FRAME_SAMPLES, PREVIEW_JOIN_WAIT,
};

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
    if crate::enterprise_policy::current().blocks_cloud_stt() {
        return Err(crate::enterprise_policy::CLOUD_STT_BLOCKED.into());
    }
    let api_key = cloud_key(&args.engine)?;
    let rt = tokio::runtime::Handle::current();
    if args.engine == "soniox" {
        let handle = crate::cloud_stt::soniox_ws::open_on(
            &rt,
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
    let handle = crate::cloud_stt::deepgram_ws::open_on(
        &rt,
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

pub(super) async fn run_preview(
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

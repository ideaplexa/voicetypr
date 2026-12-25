use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::json;
use tauri::{AppHandle, Manager};

use crate::parakeet::messages::ParakeetResponse;
use crate::parakeet::ParakeetManager;
use crate::transcription::pause_spans::{
    decode_input, PauseSpanConfig, PauseSpans, SpanEvent, SAMPLE_RATE,
};
use crate::transcription::span_result::{sample_ms, spans_result, SpanDecode};
use crate::transcription::{TranscriptionJob, TranscriptionSource, TranscriptionTask};

use super::{
    audio_end, ms, pace, whisper_model_path, Clip, StopBenchArgs, FRAME_SAMPLES, PROMPT_CHARS,
    TAIL_SPEECH_PROBABILITY,
};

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

pub(super) async fn run_spans(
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

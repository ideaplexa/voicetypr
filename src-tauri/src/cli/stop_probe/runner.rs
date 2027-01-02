use std::sync::Arc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use crate::audio::file_feed::FileFeed;
use crate::audio::recorder::{
    wait_for_readiness, AudioRecorder, CaptureInterrupt, RecordingReadiness, STOP_POST_ROLL,
};
use crate::utils::stop_stages;

use super::args::StopProbeArgs;
#[cfg(doc)]
use super::clip::CLIPS;
use super::clip::{read_clip, to_device_rate, Clip};
use super::engine::{download, engine_code, model_for};
use super::failed;
use super::files::{probe_file, TakeFiles};
use super::hold;
use super::paste::deliver;
use super::timeline::{append, cli_line, duration_ms, take_line, Line, Timeline};

/// A rest between takes, as between two dictations.
const BETWEEN_TAKES: Duration = Duration::from_secs(1);

pub(crate) async fn run(
    app: &AppHandle,
    args: StopProbeArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let engines = args
        .engines
        .iter()
        .map(|engine| engine_code(engine))
        .collect::<Result<Vec<_>, _>>()?;
    let mut distinct = engines.clone();
    distinct.sort_unstable();
    distinct.dedup();
    if crate::writing::polish_enabled(app).map_err(failed("settings"))? {
        return Err(
            "turn Polish off first: stop-probe must not send text to an AI provider".into(),
        );
    }
    let clip = read_clip(&args.wav)?;
    if let Some(threads) = args.onnx_threads {
        crate::parakeet::onnx::threads::set_cli_override(threads.into());
    }
    if args.download {
        for engine in &distinct {
            download(app, engine).await?;
        }
    }
    let device_samples = to_device_rate(&clip.samples);
    let hold = hold::HoldKey::start()?;
    let gap = Duration::from_millis(args.gap_ms);
    for round in 0..args.takes {
        for (index, engine) in engines.iter().enumerate() {
            let mut line = take(app, &clip, &device_samples, engine, gap, &hold).await?;
            line.engine = engine;
            line.clip = clip.code;
            line.take = round * engines.len() as u32 + index as u32 + 1;
            line.audio_ms = Some(duration_ms(clip.duration()));
            line.speech_end_ms = Some(duration_ms(clip.speech_end));
            line.gap_ms = Some(duration_ms(gap));
            line.onnx_threads = (*engine == "parakeet")
                .then(crate::parakeet::onnx::threads::used)
                .flatten()
                .map(|threads| threads as u64);
            append(&args.out, &line)?;
            tokio::time::sleep(BETWEEN_TAKES).await;
        }
    }
    if args.cli_decode {
        for engine in &distinct {
            append(&args.out, &cli_decode(app, &clip, engine).await?)?;
        }
    }
    Ok(())
}

/// The clip's decode through the CLI's file path, for the takes' ratio. It
/// decodes a private copy of the bytes that were checked against [`CLIPS`],
/// never the path again.
async fn cli_decode(app: &AppHandle, clip: &Clip, engine: &'static str) -> Result<Line, String> {
    let path = probe_file(app)?;
    let _files = TakeFiles(vec![path.clone()]);
    std::fs::write(&path, &clip.bytes).map_err(failed("clip copy"))?;
    let marks = stop_stages::Armed::new();
    crate::commands::audio::transcribe_audio_file_for_cli(
        app.clone(),
        path.to_string_lossy().into_owned(),
        model_for(engine).to_string(),
        Some(engine.to_string()),
        Some("en".to_string()),
        None,
        None,
        Default::default(),
    )
    .await
    .map_err(failed("CLI decode"))?;
    let mut line = cli_line(&marks.finish());
    line.engine = engine;
    line.clip = clip.code;
    line.audio_ms = Some(duration_ms(clip.duration()));
    Ok(line)
}

/// One take: hold the key, feed the clip, release at speech end plus the gap,
/// then the desktop stop's pieces in order.
async fn take(
    app: &AppHandle,
    clip: &Clip,
    device_samples: &[f32],
    engine: &'static str,
    gap: Duration,
    hold: &hold::HoldKey,
) -> Result<Line, String> {
    use crate::recording::queue;
    use crate::transcription::TranscriptionSource;

    let active = crate::transcription::engines::resolve_engine_for_model(
        app,
        model_for(engine),
        Some(engine),
    )
    .await
    .map_err(failed("engine selection"))?;
    let job = crate::commands::audio::build_transcription_job(
        TranscriptionSource::DesktopRecording,
        active.engine_name(),
        active.model_name(),
        Some("en".to_string()),
        false,
    );
    let state = app.state::<crate::AppState>();
    let generation = crate::commands::audio::begin_recording_generation();
    queue::claim(
        &state,
        generation,
        crate::transcription::request::CancellationToken::new(),
        crate::recording::start_source::StartSource::HoldHotkey,
    );
    let path = probe_file(app)?;
    let mut files = TakeFiles(vec![path.clone()]);

    let (input, started) = FileFeed::probe(device_samples.to_vec());
    let mut recorder = AudioRecorder::new();
    recorder.set_file_feed(input);
    let interrupt = CaptureInterrupt::default();
    let held = hold.press()?;
    let readiness = recorder
        .start_recording(
            path.to_str().ok_or("stop-probe: audio path failed")?,
            None,
            true,
            generation,
            interrupt.clone(),
            Arc::new(|| false),
            None,
            Instant::now(),
        )
        .map_err(failed("recorder start"))?;
    // A readiness timeout (None) fails the take as a failed start does.
    if !matches!(
        wait_for_readiness(readiness, &interrupt).await,
        Some(RecordingReadiness::Ready { .. })
    ) {
        let _ = recorder.stop_recording();
        return Err("stop-probe: recorder readiness failed".into());
    }
    let started = *started.get().ok_or("stop-probe: probe feed failed")?;
    tokio::time::sleep_until((started + clip.speech_end + gap).into()).await;

    let marks = stop_stages::Armed::new();
    let released = held.release();
    let stop_start = Instant::now();
    let (released, handler) = match released {
        Ok(times) => times,
        Err(error) => {
            let _ = recorder.stop_recording();
            return Err(error);
        }
    };
    let ticket = queue::stopped(app, generation);
    let stopped = recorder.stop_recording_with_post_roll(STOP_POST_ROLL);
    let recorder_stopped = Instant::now();
    stopped.map_err(failed("recorder stop"))?;

    let normalized = crate::commands::audio::prepare_local_audio(
        &path,
        engine == "whisper",
        crate::parakeet::models::is_v3_family(active.model_name()),
    )
    .await
    .map_err(|partial| {
        files.0.push(partial);
        "stop-probe: normalize failed"
    })?;
    files.0.push(normalized.path.clone());
    let normalized_at = Instant::now();

    if !queue::wait_to_transcribe(app, generation).await {
        return Err("stop-probe: queue failed".into());
    }
    let queued = Instant::now();
    let request = crate::commands::audio::build_desktop_transcription_request(
        app,
        &active,
        &job,
        crate::transcription::request::TranscriptionAudio::desktop(normalized.path, normalized.pcm),
        &[],
        generation,
    )
    .map_err(failed("transcription request"))?;
    let result = crate::audio::normalizer::TAKE_LOW_SPEECH
        .scope(
            normalized.low_speech_probability,
            crate::transcription::executor::transcribe_with_app(app, request),
        )
        .await
        .map_err(failed("engine"))?;
    let engine_done = Instant::now();
    let writing = crate::writing::process_transcription_at(
        app.clone(),
        result,
        generation,
        queue::desktop_dictation(generation),
    )
    .await
    .map_err(failed("writing"))?;
    let written = Instant::now();
    if !queue::wait_to_land(app, generation, queue::Landing::Text).await {
        return Err("stop-probe: landing failed".into());
    }
    let landed = Instant::now();
    if let Some(settle) = crate::commands::audio::focus_settle_after_hide(true) {
        tokio::time::sleep(settle).await;
    }
    let settled = Instant::now();
    let delivered = deliver(writing.final_text).await?;
    drop(ticket);
    Ok(take_line(
        &Timeline {
            released,
            handler,
            stop_start,
            recorder_stopped,
            normalized: normalized_at,
            queued,
            engine_done,
            written,
            landed,
            settled,
            pasted: delivered,
        },
        &marks.finish(),
    ))
}

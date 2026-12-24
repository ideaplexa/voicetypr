//! Shared LAN wire format. Callers keep their own origin and cancellation checks.
use super::*;
use crate::remote::client::{
    timeout_ms_for_wav_file, TranscriptionRequest as RemoteTranscriptionRequest,
};

pub(super) fn build_request(
    source: RemoteTimeoutSource,
    audio_path: &Path,
    audio_data: Vec<u8>,
    job: Option<&TranscriptionJob>,
    request_context: Option<String>,
) -> (RemoteTranscriptionRequest, u64) {
    let audio_path = audio_path.to_string_lossy();
    let timeout_ms = timeout_ms_for_wav_file(audio_path.as_ref(), source);
    let request = RemoteTranscriptionRequest::new(audio_data, source)
        .with_language_and_task(
            job.and_then(|job| job.spoken_language.clone()),
            job.map(|job| transcription_task_header_value(job.task)),
        )
        .with_context(request_context);

    (request, timeout_ms)
}

fn transcription_task_header_value(task: crate::transcription::TranscriptionTask) -> String {
    match task {
        crate::transcription::TranscriptionTask::Transcribe => "transcribe".to_string(),
        crate::transcription::TranscriptionTask::TranslateToEnglish => {
            "translate_to_english".to_string()
        }
    }
}

pub(super) fn build_remote_transcription_result(
    job: &TranscriptionJob,
    response: crate::remote::server::TranscribeResponse,
) -> TranscriptionResult {
    let mut result = TranscriptionResult::new(job, response.text)
        .with_processing_duration_ms(Some(response.duration_ms));
    result.model = response.model;
    result.transcript_language = response.transcript_language;
    result
}

pub(super) fn stream_factory(
    app: &AppHandle,
    config: &RecordingConfig,
    live: bool,
    generation: u64,
    display: crate::commands::audio_preview_display::PreviewDisplayPolicy,
) -> Option<StreamTapSinkFactory> {
    if !live || config.transcription_task != TRANSCRIPTION_TASK_TRANSCRIBE {
        return None;
    }
    let saved = app
        .state::<AsyncMutex<RemoteSettings>>()
        .try_lock()
        .ok()?
        .get_active_connection()?
        .clone();
    let language = (!config.speech_language.is_empty()).then(|| config.speech_language.clone());
    let gate = Arc::new(Mutex::new(StreamSessionGate::new(generation)));
    let target = app.clone();
    crate::remote::stream_client::factory(app, saved, generation, language, move |event| {
        if !recording_generation_is_stale(generation)
            && !target.state::<AppState>().is_take_cancelled(generation)
        {
            emit_stream_event_with_display(&target, &gate, event, &display);
        }
    })
}

/// Recheck the active peer and cancellation across the capability probe.
pub(super) async fn transcribe_live(
    app: &AppHandle,
    server_id: &str,
    server_conn: RemoteServerConnection,
    job: &TranscriptionJob,
    audio_path: &Path,
    task_generation: u64,
) -> Result<TranscriptionResult, TranscriptionFailure> {
    let stream_wait = Duration::from_millis(timeout_ms_for_wav_file(
        audio_path.to_string_lossy().as_ref(),
        RemoteTimeoutSource::LiveRecording,
    ));
    let response = crate::remote::stream_client::final_or_batch(
        task_generation,
        &server_conn,
        job,
        stream_wait,
        batch(
            app,
            server_id,
            &server_conn,
            job,
            audio_path,
            task_generation,
        ),
    )
    .await?;
    crate::recording::origin::Origin::for_take(task_generation)
        .check_peer(app, server_id, &server_conn.host, server_conn.port)
        .await
        .map_err(TranscriptionFailure::local)?;
    if app.state::<AppState>().is_take_cancelled(task_generation) {
        return Err(TranscriptionFailure::local("Dictation cancelled".into()));
    }
    Ok(build_remote_transcription_result(job, response))
}

async fn batch(
    app: &AppHandle,
    server_id: &str,
    server_conn: &RemoteServerConnection,
    job: &TranscriptionJob,
    audio_path: &Path,
    task_generation: u64,
) -> Result<crate::remote::server::TranscribeResponse, TranscriptionFailure> {
    let remote_start = std::time::Instant::now();
    let origin = crate::recording::origin::Origin::for_take(task_generation);
    let audio_data = std::fs::read(audio_path)
        .map_err(|e| TranscriptionFailure::local(format!("Failed to read audio file: {}", e)))?;

    let audio_size_kb = audio_data.len() as f64 / 1024.0;
    log::info!(
        "🌐 [Remote] Sending {:.1} KB audio (+{}ms)",
        audio_size_kb,
        remote_start.elapsed().as_millis()
    );

    origin
        .check_peer(app, server_id, &server_conn.host, server_conn.port)
        .await
        .map_err(TranscriptionFailure::local)?;
    if app.state::<AppState>().is_take_cancelled(task_generation) {
        return Err(TranscriptionFailure::local("Dictation cancelled".into()));
    }
    let request_context = crate::commands::remote::recording_request_context(
        app,
        server_id,
        job.spoken_language.as_deref(),
        Some(&origin),
    )
    .await
    .map_err(TranscriptionFailure::local)?;

    let (request, timeout_ms) = build_request(
        RemoteTimeoutSource::LiveRecording,
        audio_path,
        audio_data,
        Some(job),
        request_context,
    );
    origin
        .check_peer(app, server_id, &server_conn.host, server_conn.port)
        .await
        .map_err(TranscriptionFailure::local)?;
    if app.state::<AppState>().is_take_cancelled(task_generation) {
        return Err(TranscriptionFailure::local("Dictation cancelled".into()));
    }
    let sent = std::time::Instant::now();
    let response = client::transcribe_audio(server_conn, request, timeout_ms).await;
    crate::commands::dictation_telemetry::stage_since(
        task_generation,
        crate::commands::dictation_telemetry::Stage::Inference,
        sent,
    );
    match response {
        Ok(response) => {
            log::info!(
                "🌐 [Remote] Transcription COMPLETED: {} chars received",
                response.text.len()
            );
            Ok(response)
        }
        Err(error) => {
            log::warn!(
                "🌐 [Remote] Remote transcription FAILED after {}ms: {}",
                remote_start.elapsed().as_millis(),
                error
            );
            Err(TranscriptionFailure::Remote(error))
        }
    }
}

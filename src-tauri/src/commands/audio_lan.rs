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

/// Recheck the active peer and cancellation across the capability probe.
pub(super) async fn transcribe_live(
    app: &AppHandle,
    server_id: &str,
    server_conn: RemoteServerConnection,
    job: &TranscriptionJob,
    audio_path: &Path,
    task_generation: u64,
) -> Result<TranscriptionResult, TranscriptionFailure> {
    let remote_start = std::time::Instant::now();
    log::info!("🌐 [Remote] Starting transcription");

    let audio_data = std::fs::read(audio_path)
        .map_err(|e| TranscriptionFailure::local(format!("Failed to read audio file: {}", e)))?;

    let audio_size_kb = audio_data.len() as f64 / 1024.0;
    log::info!(
        "🌐 [Remote] Sending {:.1} KB audio (+{}ms)",
        audio_size_kb,
        remote_start.elapsed().as_millis()
    );

    let origin = crate::recording::origin::Origin::for_take(task_generation);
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
    let response = client::transcribe_audio(&server_conn, request, timeout_ms).await;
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
            Ok(build_remote_transcription_result(job, response))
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

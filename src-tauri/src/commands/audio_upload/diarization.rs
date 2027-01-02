use super::super::*;
use super::types::{group_words_into_speaker_text, join_tokens, UploadDiarizationSegment};
use crate::commands::file_transcription_cancel::{self, FILE_TRANSCRIPTION_CANCELLED};
use crate::parakeet::messages::ParakeetResponse;
use crate::transcription::executor::watchdog_budget_for;
use crate::transcription::request::CancellationToken;

fn cloud_provider_supports_diarized_words(provider: crate::cloud_stt::CloudProvider) -> bool {
    matches!(
        provider,
        crate::cloud_stt::CloudProvider::Deepgram
            | crate::cloud_stt::CloudProvider::Soniox
            | crate::cloud_stt::CloudProvider::AssemblyAi
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn maybe_return_diarized_cloud_upload(
    app: &AppHandle,
    provider: crate::cloud_stt::CloudProvider,
    model_name: &str,
    audio_path: &Path,
    language: &str,
    spoken_languages: &[String],
    transcription_job: &TranscriptionJob,
    cancellation: &CancellationToken,
) -> Result<Option<TranscriptionResult>, String> {
    if !cloud_provider_supports_diarized_words(provider) {
        return Ok(None);
    }

    let budget = watchdog_budget_for(audio_path, &TimeoutPolicy::Upload);
    let transcribe = async {
        let transcribe = provider.transcribe_diarized(
            app,
            model_name,
            audio_path,
            Some(language),
            spoken_languages,
        );
        match budget {
            Some(deadline) => tokio::time::timeout(deadline, transcribe)
                .await
                .map_err(|_| "Transcription timed out".to_string())?,
            None => transcribe.await,
        }
    };
    // Network IO: dropping the request on Cancel is safe.
    let cloud_transcript = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(FILE_TRANSCRIPTION_CANCELLED.into()),
        transcript = transcribe => transcript,
    }?;

    let result = if cloud_transcript.words.is_empty() {
        // The diarized request does not carry the translate task, so only a
        // plain transcription may be reused; translation goes to the executor.
        if transcription_job.task != crate::transcription::TranscriptionTask::Transcribe {
            return Ok(None);
        }
        TranscriptionResult::new(transcription_job, cloud_transcript.text)
    } else {
        let text = group_words_into_speaker_text(&cloud_transcript.words);
        let mut result = TranscriptionResult::new(transcription_job, text);
        result.words = Some(cloud_transcript.words);
        result
    };
    Ok(Some(result))
}

pub(super) async fn process_diarized_upload(
    app: &AppHandle,
    transcription: &TranscriptionResult,
    generation: u64,
    take: Option<TakeId>,
    overrides: Option<&crate::writing::WritingPipelineOverrides>,
) -> Result<crate::writing::WritingResult, crate::writing::WritingError> {
    let words = transcription
        .words
        .as_deref()
        .expect("diarized upload has words");
    let mut runs = Vec::new();
    let mut start = 0;
    let mut speaker = words[0].speaker_id.as_deref();
    for (index, word) in words.iter().enumerate().skip(1) {
        if let Some(next) = word.speaker_id.as_deref() {
            if Some(next) != speaker {
                runs.push((start, index, speaker));
                start = index;
                speaker = Some(next);
            }
        }
    }
    runs.push((start, words.len(), speaker));
    let mut template = transcription.clone();
    template.raw_text.clear();
    template.words = None;

    let mut combined: Option<crate::writing::WritingResult> = None;
    for (start, end, speaker) in runs {
        let run_words = &words[start..end];
        let tokens: Vec<String> = run_words.iter().map(|word| word.text.clone()).collect();
        let mut run = template.clone();
        run.raw_text = join_tokens(&tokens);
        run.words = Some(run_words.to_vec());
        let mut writing = crate::writing::process_diarized_transcription_at(
            app.clone(),
            run,
            generation,
            take,
            overrides,
        )
        .await?;
        let prefix = speaker
            .map(|speaker| format!("{speaker}: "))
            .unwrap_or_default();
        writing.final_text = format!("{prefix}{}", writing.final_text);
        if let Some(result) = combined.as_mut() {
            result.final_text.push_str("\n\n");
            result.final_text.push_str(&writing.final_text);
            result.applied_operations.extend(writing.applied_operations);
            result.warnings.extend(writing.warnings);
            result.stage_timings.deterministic_ms = result
                .stage_timings
                .deterministic_ms
                .saturating_add(writing.stage_timings.deterministic_ms);
        } else {
            combined = Some(writing);
        }
    }
    let mut result = combined.expect("diarized upload has at least one speaker run");
    result.raw_text = transcription.raw_text.clone();
    Ok(result)
}

#[tauri::command]
pub async fn diarize_audio_file(
    app: AppHandle,
    file_path: String,
    job_id: Option<String>,
) -> Result<Vec<UploadDiarizationSegment>, String> {
    // Cancellable from the dialog like the transcription before it, from
    // before its first wait.
    let job = file_transcription_cancel::FILE_TRANSCRIPTION.begin_for(job_id.as_deref());
    validate_recording_requirements(&app).await?;
    if job.cancelled_by_user() {
        return Err(FILE_TRANSCRIPTION_CANCELLED.into());
    }

    let audio_path = std::path::PathBuf::from(&file_path);
    if !audio_path.exists() {
        return Err(format!("Audio file not found: {}", file_path));
    }
    let parakeet_manager = app.state::<ParakeetManager>();
    let diarized = parakeet_manager
        .diarize(&app, audio_path, job.token().as_arc())
        .await;
    if job.cancelled_by_user() {
        return Err(FILE_TRANSCRIPTION_CANCELLED.into());
    }
    match diarized.map_err(|err| format!("Parakeet diarization failed: {}", err))? {
        ParakeetResponse::Diarization { segments } => Ok(segments
            .into_iter()
            .map(|segment| UploadDiarizationSegment {
                speaker_id: segment.speaker_id,
                start_ms: seconds_to_duration_ms(Some(segment.start)).unwrap_or_default(),
                end_ms: seconds_to_duration_ms(Some(segment.end)).unwrap_or_default(),
            })
            .collect()),
        other => Err(format!(
            "Unexpected Parakeet diarization response: {:?}",
            other
        )),
    }
}

use crate::{
    tinyasr::{engine, live, manager},
    transcription::{
        engine_priority,
        error::{TranscriptionError, TranscriptionErrorCode},
        input::PreparedInput,
        request::TranscriptionRequest,
        TranscriptionJob, TranscriptionResult, TranscriptionTask,
    },
};
use std::time::Instant;

pub(super) async fn run(
    app: &tauri::AppHandle,
    job: &TranscriptionJob,
    input: &PreparedInput<'_>,
    request: &TranscriptionRequest,
    generation: Option<u64>,
) -> Result<TranscriptionResult, TranscriptionError> {
    let source = request.source;
    let error = |msg: &'static str| {
        TranscriptionError::new(TranscriptionErrorCode::EngineFailed, source, msg)
    };
    if request.task == TranscriptionTask::TranslateToEnglish {
        return Err(error(
            "TinyASR transcribes speech only. Turn off translation or choose Whisper.",
        ));
    }
    let dir = manager::root(app).map_err(error)?;
    let path = input.path(source)?.to_owned();
    let vocabulary = request
        .context
        .local_vocabulary
        .as_deref()
        .cloned()
        .unwrap_or_else(|| {
            crate::writing::vocabulary_scope::load(app, generation).unwrap_or_default()
        });
    let language = request
        .spoken_language
        .clone()
        .unwrap_or_else(|| "auto".into());
    let spoken_languages = request.spoken_languages.clone();
    let token = request.cancellation.clone();
    let turn = engine_priority::held();
    let start = Instant::now();
    let heard = match generation {
        Some(generation) => {
            let phrases = |language: &str| engine::context_phrases(&vocabulary, language);
            live::FINALS
                .take(generation, &language, phrases, &token)
                .await
        }
        None => None,
    };
    if token.is_cancelled() {
        return Err(super::policy::cancelled(source));
    }
    if let Some(heard) = heard {
        if let Some(generation) = generation {
            let spoken = heard.language.clone();
            let revoked = heard.revoked;
            // Not awaited: a next take may be loading its pack under the lock.
            drop(tauri::async_runtime::spawn_blocking(move || {
                engine::lock().remember_language(spoken, &revoked, generation);
            }));
        }
        let audio_ms = hound::WavReader::open(&path)
            .ok()
            .map(|wav| u64::from(wav.duration()) / 16);
        let waited = start.elapsed().as_millis() as u64;
        log::info!("TinyASR live final used: waited_ms={waited}");
        return Ok(TranscriptionResult::new(job, heard.text)
            .with_transcript_language(Some(heard.language))
            .with_audio_duration_ms(audio_ms)
            .with_processing_duration_ms(Some(waited)));
    }
    let result = tauri::async_runtime::spawn_blocking(move || {
        let _turn = turn;
        let invalid = "Cannot read normalized audio";
        let reader = hound::WavReader::open(path).map_err(|_| invalid)?;
        let samples = reader
            .into_samples::<i16>()
            .map(|s| s.map(|x| x as f32 / 32768.0))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| invalid)?;
        let mut engine = engine::lock();
        let (text, language) = engine.decode(
            &dir,
            &samples,
            &language,
            &spoken_languages,
            &vocabulary,
            &token,
        )?;
        engine.note_decode_generation(generation);
        Ok::<_, &'static str>((text, language, samples.len() as u64 / 16))
    })
    .await
    .map_err(|_| error("TinyASR worker stopped"))?;
    if request.cancellation.is_cancelled() {
        return Err(super::policy::cancelled(source));
    }
    let (text, lang, ms) = result.map_err(error)?;
    Ok(TranscriptionResult::new(job, text)
        .with_transcript_language(Some(lang))
        .with_audio_duration_ms(Some(ms))
        .with_processing_duration_ms(Some(start.elapsed().as_millis() as u64)))
}

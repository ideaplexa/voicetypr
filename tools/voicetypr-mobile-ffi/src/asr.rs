//! Additive, panic-safe, zero-global-state C ABI over `voicetypr-tinyasr`
//! (quantized INT4 Zipformer + Silero VAD + optional `tinylid` + optional `tinypar`).
//!
//! Zero memory is allocated at library load: model weights live strictly inside
//! caller-owned `VoicetyprAsrHandle` instances opened in the host app or
//! Android `:speech` process, keeping the iOS keyboard extension's RSS untouched.

use std::ffi::c_char;
use std::mem::ManuallyDrop;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tinyasr::{Event, Models, Options, Session, Transcription, Word};

use crate::wav::{normalize_pcm_to_16k, read_wav_16k_mono, WavError, TARGET_SAMPLE_RATE};
use crate::{
    error_json, ffi_value, into_c_string, parse_input, success_json, to_value, ERROR_INTERNAL_PANIC,
};

const ERROR_NULL_HANDLE: &str = "null_handle";
const ERROR_INVALID_CONFIG: &str = "invalid_config";
const ERROR_MODEL_LOAD_FAILED: &str = "model_load_failed";
const ERROR_LID_LOAD_FAILED: &str = "lid_load_failed";
const ERROR_PARA_LOAD_FAILED: &str = "para_load_failed";
const ERROR_LID_NOT_LOADED: &str = "lid_not_loaded";
const ERROR_UNSUPPORTED_LANGUAGE: &str = "unsupported_language";
const ERROR_AUDIO_READ_FAILED: &str = "audio_read_failed";
const ERROR_INVALID_AUDIO: &str = "invalid_audio";
const ERROR_TRANSCRIPTION_FAILED: &str = "transcription_failed";
const ERROR_STREAM_FINISHED: &str = "stream_finished";

const DEFAULT_THREADS: usize = 2;
const MAX_THREADS: usize = 16;
const DEFAULT_BEAM_SIZE: usize = 2;
const MAX_BEAM_SIZE: usize = 8;
pub(crate) const DEFAULT_CONTEXT_SCORE: f32 = 1.8;
pub(crate) const MIN_AUTO_LID_PROB: f32 = 0.55;
/// Cap raw PCM input at ~30 minutes of 192 kHz mono to avoid accidental OOM.
const MAX_PCM_SAMPLES: usize = 30 * 60 * 192_000;

struct AsrEngine {
    models: Models,
    lid: Option<tinyasr::lid::Model>,
    default_beam: usize,
    default_phrases: Vec<String>,
    default_context_score: f32,
}

/// Opaque handle owning a loaded TinyASR model pack (and optional `tinylid`).
/// Safe to share across calls; release with [`voicetypr_asr_close`].
pub struct VoicetyprAsrHandle {
    engine: Arc<AsrEngine>,
}

/// Opaque handle owning a live streaming recognition session.
///
/// Holds an `Arc<AsrEngine>` alongside `ManuallyDrop<Session<'static>>` and
/// drops `session` strictly before `_engine` in `Drop`, so closing the parent
/// `VoicetyprAsrHandle` before closing this stream is memory-safe.
pub struct VoicetyprAsrStreamHandle {
    session: ManuallyDrop<Session<'static>>,
    committed: Vec<Word>,
    finished: bool,
    _engine: Arc<AsrEngine>,
}

impl Drop for VoicetyprAsrStreamHandle {
    fn drop(&mut self) {
        // SAFETY: `session` borrows `self._engine.models`, which lives on the
        // heap inside `Arc<AsrEngine>` and is dropped strictly after this line.
        unsafe {
            ManuallyDrop::drop(&mut self.session);
        }
    }
}

#[derive(Deserialize)]
struct OpenConfig {
    model_path: String,
    vad_path: String,
    #[serde(default)]
    lid_path: Option<String>,
    #[serde(default)]
    para_path: Option<String>,
    #[serde(default)]
    threads: Option<usize>,
    #[serde(default)]
    beam_size: Option<usize>,
    #[serde(default)]
    context_phrases: Vec<String>,
    #[serde(default)]
    context_score: Option<f32>,
}

#[derive(Serialize)]
struct OpenResult {
    languages: Vec<String>,
    chunk_ms: u32,
    has_lid: bool,
    has_para: bool,
    beam_size: usize,
    threads: usize,
}

#[derive(Deserialize)]
struct TranscribeWavRequest {
    wav_path: String,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    beam_size: Option<usize>,
    #[serde(default)]
    context_phrases: Option<Vec<String>>,
    #[serde(default)]
    context_score: Option<f32>,
    #[serde(default)]
    lid_candidates: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
struct TranscribePcmRequest {
    #[serde(default)]
    sample_rate: Option<u32>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    beam_size: Option<usize>,
    #[serde(default)]
    context_phrases: Option<Vec<String>>,
    #[serde(default)]
    context_score: Option<f32>,
    #[serde(default)]
    lid_candidates: Option<Vec<String>>,
}

#[derive(Serialize)]
struct WordTiming {
    text: String,
    start_ms: u64,
    end_ms: u64,
}

#[derive(Serialize)]
struct TranscribeOutput {
    text: String,
    language: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detected_language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detected_prob: Option<f32>,
    duration_ms: u64,
    processing_ms: u64,
    words: Vec<WordTiming>,
}

#[derive(Deserialize)]
struct DetectLanguageWavRequest {
    wav_path: String,
    #[serde(default)]
    candidates: Vec<String>,
    #[serde(default)]
    exact: bool,
}

#[derive(Serialize)]
struct LanguageProb {
    language: String,
    prob: f32,
}

#[derive(Serialize)]
struct DetectLanguageOutput {
    language: Option<String>,
    prob: Option<f32>,
    top: Vec<LanguageProb>,
    processing_ms: u64,
}

#[derive(Deserialize, Default)]
struct StreamStartConfig {
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    beam_size: Option<usize>,
    #[serde(default)]
    low_cpu: Option<bool>,
    #[serde(default)]
    context_phrases: Option<Vec<String>>,
    #[serde(default)]
    context_score: Option<f32>,
}

#[derive(Serialize)]
struct StreamFeedOutput {
    committed: String,
    partial: String,
    eou: bool,
}

#[derive(Serialize)]
struct StreamFinishOutput {
    text: String,
    committed: String,
    processing_ms: u64,
}

fn validate_beam(beam: Option<usize>, fallback: usize) -> Result<usize, &'static str> {
    let b = beam.unwrap_or(fallback);
    if (1..=MAX_BEAM_SIZE).contains(&b) {
        Ok(b)
    } else {
        Err(ERROR_INVALID_CONFIG)
    }
}

fn validate_threads(threads: Option<usize>) -> Result<usize, &'static str> {
    let t = threads.unwrap_or(DEFAULT_THREADS);
    if (1..=MAX_THREADS).contains(&t) {
        Ok(t)
    } else {
        Err(ERROR_INVALID_CONFIG)
    }
}

fn validate_score(score: Option<f32>, fallback: f32) -> Result<f32, &'static str> {
    let s = score.unwrap_or(fallback);
    if s.is_finite() && (0.0..=10.0).contains(&s) {
        Ok(s)
    } else {
        Err(ERROR_INVALID_CONFIG)
    }
}

fn sanitize_phrases(phrases: Vec<String>) -> Vec<String> {
    phrases
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn format_words(words: &[Word]) -> String {
    let mut out = String::new();
    for w in words {
        if !out.is_empty() && !w.join && !out.ends_with('\n') && !w.text.starts_with('\n') {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out.trim().to_string()
}

fn words_to_timings(words: &[Word]) -> Vec<WordTiming> {
    words
        .iter()
        .map(|w| WordTiming {
            text: w.text.clone(),
            start_ms: seconds_to_ms(w.start),
            end_ms: seconds_to_ms(w.end),
        })
        .collect()
}

fn seconds_to_ms(sec: f32) -> u64 {
    if sec.is_finite() && sec >= 0.0 {
        (sec * 1000.0).round() as u64
    } else {
        0
    }
}

const MIN_BANGLISH_BN_TOP_PROB: f32 = 0.10;

pub(crate) fn eligible_model_languages<'a>(
    model_langs: &'a [String],
    lid_candidates: Option<&[String]>,
) -> Result<Vec<&'a str>, &'static str> {
    if model_langs.is_empty() {
        return Err(ERROR_UNSUPPORTED_LANGUAGE);
    }
    let trimmed_cands: Vec<&str> = lid_candidates
        .into_iter()
        .flatten()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if trimmed_cands.is_empty() {
        return Ok(model_langs.iter().map(String::as_str).collect());
    }
    let mut eligible: Vec<&'a str> = Vec::new();
    for cand in &trimmed_cands {
        for m in model_langs.iter().map(String::as_str) {
            if tinyasr::lid::code_allows(cand, m) && !eligible.contains(&m) {
                eligible.push(m);
            }
        }
    }
    if eligible.is_empty() {
        return Err(ERROR_UNSUPPORTED_LANGUAGE);
    }
    Ok(eligible)
}

pub(crate) fn choose_auto_language(
    model_langs: &[String],
    lid_candidates: Option<&[String]>,
    detected: Option<(String, f32)>,
    top: &[(&str, f32)],
) -> Result<(String, Option<String>, Option<f32>), &'static str> {
    let eligible = eligible_model_languages(model_langs, lid_candidates)?;
    let primary = eligible[0].to_string();
    let match_eligible = |code: &str| -> Option<String> {
        eligible
            .iter()
            .copied()
            .find(|m| tinyasr::lid::code_allows(code, m))
            .map(str::to_string)
    };

    let Some((det_lang, prob)) = detected else {
        return Ok((primary, None, None));
    };
    if prob < MIN_AUTO_LID_PROB {
        // Low-confidence LID (< 0.55):
        // Prefer Bengali ONLY if `bn` is eligible in this pack+candidates AND `bn` appeared in top-3
        // (Banglish code-switching); otherwise retain the detected eligible language (so `en-ru-uk` @ 0.54
        // stays `"en"` instead of picking `"ru"`, while `bn.tzf` falls back to `"bn"`).
        if det_lang.eq_ignore_ascii_case("en") {
            if let Some(bn) = match_eligible("bn") {
                let bn_heard = top.iter().any(|(lang, p)| {
                    tinyasr::lid::code_allows("bn", lang) && *p >= MIN_BANGLISH_BN_TOP_PROB
                });
                if bn_heard {
                    return Ok((bn, None, Some(prob)));
                }
            }
        }
        let chosen = match_eligible(&det_lang).unwrap_or(primary);
        return Ok((chosen, None, Some(prob)));
    }
    let chosen = match_eligible(&det_lang).unwrap_or(primary);
    Ok((chosen, Some(det_lang), Some(prob)))
}

pub(crate) fn resolve_auto_language(
    model_langs: &[String],
    lid: Option<&tinyasr::lid::Model>,
    samples_16k: &[f32],
    lid_candidates: Option<&[String]>,
) -> Result<(String, Option<String>, Option<f32>), &'static str> {
    let eligible = eligible_model_languages(model_langs, lid_candidates)?;
    if let Some(lid) = lid {
        let cand_owned: Vec<String> = match lid_candidates {
            Some(list) => list
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            None => Vec::new(),
        };
        let cand_refs: Vec<&str> = if cand_owned.is_empty() {
            eligible.clone()
        } else {
            cand_owned.iter().map(String::as_str).collect()
        };
        let (detected, top) =
            lid.detect_with_top(samples_16k, &cand_refs, 3, tinyasr::lid::Mode::Fast);
        return choose_auto_language(model_langs, lid_candidates, detected, &top);
    }

    Ok((eligible[0].to_string(), None, None))
}

fn resolve_language(
    engine: &AsrEngine,
    requested: Option<&str>,
    samples_16k: &[f32],
    lid_candidates: Option<&[String]>,
) -> Result<(String, Option<String>, Option<f32>), &'static str> {
    let model_langs: Vec<String> = engine
        .models
        .langs()
        .into_iter()
        .map(str::to_string)
        .collect();
    if model_langs.is_empty() {
        return Err(ERROR_UNSUPPORTED_LANGUAGE);
    }

    let trimmed = requested.map(str::trim).filter(|s| !s.is_empty());
    let want_auto = trimmed.is_none() || trimmed.is_some_and(|s| s.eq_ignore_ascii_case("auto"));

    if !want_auto {
        let code = trimmed.unwrap();
        // Verify the model supports the requested language before decoding.
        return Ok((code.to_string(), None, None));
    }

    resolve_auto_language(
        &model_langs,
        engine.lid.as_ref(),
        samples_16k,
        lid_candidates,
    )
}

struct TranscribeParams<'a> {
    language: Option<&'a str>,
    beam_override: Option<usize>,
    phrases_override: Option<Vec<String>>,
    score_override: Option<f32>,
    lid_candidates: Option<&'a [String]>,
}

fn transcribe_samples(
    engine: &AsrEngine,
    samples_16k: &[f32],
    duration_ms: u64,
    params: TranscribeParams<'_>,
) -> Result<TranscribeOutput, &'static str> {
    let beam = validate_beam(params.beam_override, engine.default_beam)?;
    let score = validate_score(params.score_override, engine.default_context_score)?;
    let (chosen_lang, detected_language, detected_prob) =
        resolve_language(engine, params.language, samples_16k, params.lid_candidates)?;

    let t0 = Instant::now();
    let mut tr = Transcription::new(&engine.models, &chosen_lang, beam)
        .map_err(|_| ERROR_UNSUPPORTED_LANGUAGE)?;

    let phrases: Vec<String> = match params.phrases_override {
        Some(p) => sanitize_phrases(p),
        None => engine.default_phrases.clone(),
    };
    if !phrases.is_empty() && score > 0.0 {
        let refs: Vec<&str> = phrases.iter().map(String::as_str).collect();
        tr.set_context_phrases(&refs, score);
    }

    let mut all_words = Vec::new();
    for chunk in samples_16k.chunks(TARGET_SAMPLE_RATE as usize) {
        tr.push(chunk);
        for words in tr.by_ref() {
            all_words.extend(words);
        }
    }
    tr.finish();
    for words in tr {
        all_words.extend(words);
    }

    let processing_ms = t0.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let text = format_words(&all_words);
    let words = words_to_timings(&all_words);

    Ok(TranscribeOutput {
        text,
        language: chosen_lang,
        detected_language,
        detected_prob,
        duration_ms,
        processing_ms,
        words,
    })
}

/// Open a TinyASR engine instance from uncompressed `.tzf` + `silero_vad.onnx`
/// paths (and optional `tinylid.bin` / `tinypar.tpar`).
///
/// Always initializes `*out_handle` to NULL on error (when `out_handle` is non-NULL).
/// Caller must free the returned JSON string with `voicetypr_core_string_free()`
/// and release `*out_handle` with `voicetypr_asr_close()`.
///
/// # Safety
///
/// `config_json` must be NULL or a valid NUL-terminated UTF-8 string.
/// `out_handle` must be a valid writable pointer.
#[no_mangle]
pub unsafe extern "C" fn voicetypr_asr_open(
    config_json: *const c_char,
    out_handle: *mut *mut VoicetyprAsrHandle,
) -> *mut c_char {
    if out_handle.is_null() {
        return into_c_string(error_json(ERROR_NULL_HANDLE));
    }
    // SAFETY: caller guarantees `out_handle` is valid and writable.
    unsafe {
        *out_handle = std::ptr::null_mut();
    }

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let cfg: OpenConfig = parse_input(config_json)?;
        if cfg.model_path.trim().is_empty() || cfg.vad_path.trim().is_empty() {
            return Err(ERROR_INVALID_CONFIG);
        }
        let threads = validate_threads(cfg.threads)?;
        let default_beam = validate_beam(cfg.beam_size, DEFAULT_BEAM_SIZE)?;
        let default_context_score = validate_score(cfg.context_score, DEFAULT_CONTEXT_SCORE)?;
        let default_phrases = sanitize_phrases(cfg.context_phrases);

        let mut models = Models::load_file(Path::new(&cfg.model_path), Path::new(&cfg.vad_path))
            .map_err(|_| ERROR_MODEL_LOAD_FAILED)?;

        let mut has_para = false;
        if let Some(para_path) = cfg
            .para_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            models
                .set_para_file(Some(Path::new(para_path)))
                .map_err(|_| ERROR_PARA_LOAD_FAILED)?;
            has_para = true;
        }
        models.set_threads(threads);

        let lid = match cfg
            .lid_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(lid_path) => {
                let mut m = tinyasr::lid::Model::from_file(Path::new(lid_path))
                    .map_err(|_| ERROR_LID_LOAD_FAILED)?;
                let vad_bytes =
                    std::fs::read(Path::new(&cfg.vad_path)).map_err(|_| ERROR_LID_LOAD_FAILED)?;
                m.set_vad(&vad_bytes).map_err(|_| ERROR_LID_LOAD_FAILED)?;
                m.set_threads(threads);
                Some(m)
            }
            None => None,
        };

        let languages: Vec<String> = models.langs().into_iter().map(str::to_string).collect();
        let chunk_ms = models.chunk_ms();
        let has_lid = lid.is_some();

        let handle = Box::new(VoicetyprAsrHandle {
            engine: Arc::new(AsrEngine {
                models,
                lid,
                default_beam,
                default_phrases,
                default_context_score,
            }),
        });

        let data = to_value(&OpenResult {
            languages,
            chunk_ms,
            has_lid,
            has_para,
            beam_size: default_beam,
            threads,
        })?;
        Ok((handle, data))
    }));

    match outcome {
        Ok(Ok((handle, data))) => {
            // SAFETY: `out_handle` was checked non-NULL above.
            unsafe {
                *out_handle = Box::into_raw(handle);
            }
            into_c_string(success_json(data))
        }
        Ok(Err(code)) => into_c_string(error_json(code)),
        Err(_) => into_c_string(error_json(ERROR_INTERNAL_PANIC)),
    }
}

/// Close a [`VoicetyprAsrHandle`] and release all model weights and worker
/// threads. Passing NULL is a safe no-op. Never panics.
///
/// # Safety
///
/// `handle` must be NULL or a pointer previously returned by `voicetypr_asr_open`
/// that has not already been closed.
#[no_mangle]
pub unsafe extern "C" fn voicetypr_asr_close(handle: *mut VoicetyprAsrHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `handle` came from `Box::into_raw` in `voicetypr_asr_open`.
        drop(unsafe { Box::from_raw(handle) });
    }));
}

/// Transcribe a WAV file using an open [`VoicetyprAsrHandle`].
///
/// # Safety
///
/// `handle` must be NULL or a valid live pointer from `voicetypr_asr_open`.
/// `request_json` must be NULL or a valid NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn voicetypr_asr_transcribe_wav(
    handle: *mut VoicetyprAsrHandle,
    request_json: *const c_char,
) -> *mut c_char {
    ffi_value(|| {
        if handle.is_null() {
            return Err(ERROR_NULL_HANDLE);
        }
        // SAFETY: caller guarantees `handle` is valid for the duration of this call.
        let engine = &unsafe { &*handle }.engine;
        let req: TranscribeWavRequest = parse_input(request_json)?;
        if req.wav_path.trim().is_empty() {
            return Err(ERROR_INVALID_CONFIG);
        }

        let decoded = read_wav_16k_mono(Path::new(&req.wav_path)).map_err(|e| match e {
            WavError::ReadFailed => ERROR_AUDIO_READ_FAILED,
            WavError::InvalidAudio => ERROR_INVALID_AUDIO,
        })?;

        let out = transcribe_samples(
            engine,
            &decoded.samples_16k,
            decoded.duration_ms,
            TranscribeParams {
                language: req.language.as_deref(),
                beam_override: req.beam_size,
                phrases_override: req.context_phrases,
                score_override: req.context_score,
                lid_candidates: req.lid_candidates.as_deref(),
            },
        )?;
        to_value(&out)
    })
}

/// Transcribe a raw mono `f32` PCM buffer (`[-1.0, 1.0]`) without temp WAV I/O.
///
/// `request_json` may be NULL or `"{}"` to use the handle's defaults at 16 kHz.
///
/// # Safety
///
/// `handle` must be NULL or a valid live pointer from `voicetypr_asr_open`.
/// When `sample_count > 0`, `samples` must point to at least `sample_count`
/// readable `f32` values. `request_json` must be NULL or valid UTF-8 C string.
#[no_mangle]
pub unsafe extern "C" fn voicetypr_asr_transcribe_pcm(
    handle: *mut VoicetyprAsrHandle,
    samples: *const f32,
    sample_count: usize,
    request_json: *const c_char,
) -> *mut c_char {
    ffi_value(|| {
        if handle.is_null() {
            return Err(ERROR_NULL_HANDLE);
        }
        if sample_count > MAX_PCM_SAMPLES || (sample_count > 0 && samples.is_null()) {
            return Err(ERROR_INVALID_AUDIO);
        }
        // SAFETY: caller guarantees `handle` is valid for the duration of this call.
        let engine = &unsafe { &*handle }.engine;
        let req: TranscribePcmRequest = if request_json.is_null() {
            TranscribePcmRequest::default()
        } else {
            parse_input(request_json)?
        };
        let slice: &[f32] = if sample_count == 0 {
            &[]
        } else {
            // SAFETY: checked non-NULL and bounded above.
            unsafe { std::slice::from_raw_parts(samples, sample_count) }
        };

        let sample_rate = req.sample_rate.unwrap_or(TARGET_SAMPLE_RATE);
        let decoded = normalize_pcm_to_16k(slice, sample_rate).map_err(|_| ERROR_INVALID_AUDIO)?;
        let out = transcribe_samples(
            engine,
            &decoded.samples_16k,
            decoded.duration_ms,
            TranscribeParams {
                language: req.language.as_deref(),
                beam_override: req.beam_size,
                phrases_override: req.context_phrases,
                score_override: req.context_score,
                lid_candidates: req.lid_candidates.as_deref(),
            },
        )?;
        to_value(&out)
    })
}

/// Detect spoken language on a WAV file via `tinylid` (requires `lid_path` in
/// `voicetypr_asr_open`).
///
/// # Safety
///
/// `handle` must be NULL or a valid live pointer from `voicetypr_asr_open`.
/// `request_json` must be NULL or a valid NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn voicetypr_asr_detect_language_wav(
    handle: *mut VoicetyprAsrHandle,
    request_json: *const c_char,
) -> *mut c_char {
    ffi_value(|| {
        if handle.is_null() {
            return Err(ERROR_NULL_HANDLE);
        }
        // SAFETY: caller guarantees `handle` is valid for the duration of this call.
        let engine = &unsafe { &*handle }.engine;
        let lid = engine.lid.as_ref().ok_or(ERROR_LID_NOT_LOADED)?;
        let req: DetectLanguageWavRequest = parse_input(request_json)?;
        if req.wav_path.trim().is_empty() {
            return Err(ERROR_INVALID_CONFIG);
        }

        let decoded = read_wav_16k_mono(Path::new(&req.wav_path)).map_err(|e| match e {
            WavError::ReadFailed => ERROR_AUDIO_READ_FAILED,
            WavError::InvalidAudio => ERROR_INVALID_AUDIO,
        })?;

        let t0 = Instant::now();
        let cand_owned: Vec<String> = req
            .candidates
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let cand_refs: Vec<&str> = cand_owned.iter().map(String::as_str).collect();

        let mode = if req.exact {
            tinyasr::lid::Mode::Exact
        } else {
            tinyasr::lid::Mode::Fast
        };
        let (picked, top_pairs) = lid.detect_with_top(&decoded.samples_16k, &cand_refs, 3, mode);
        let top: Vec<LanguageProb> = top_pairs
            .into_iter()
            .map(|(l, p)| LanguageProb {
                language: l.to_string(),
                prob: p,
            })
            .collect();
        let detected = if req.exact {
            top.first().map(|item| (item.language.clone(), item.prob))
        } else {
            picked
        };
        let (language, prob) = match detected {
            Some((lang, p)) => (Some(lang), Some(p)),
            None => (None, None),
        };

        let processing_ms = t0.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        to_value(&DetectLanguageOutput {
            language,
            prob,
            top,
            processing_ms,
        })
    })
}

/// Start a live streaming recognition session (16 kHz mono PCM chunks).
///
/// The returned stream retains an internal `Arc` to the engine, so closing
/// `handle` before closing the stream is safe.
///
/// # Safety
///
/// `handle` must be NULL or a valid live pointer from `voicetypr_asr_open`.
/// `config_json` may be NULL or a valid NUL-terminated UTF-8 string.
/// `out_stream` must be a valid writable pointer.
#[no_mangle]
pub unsafe extern "C" fn voicetypr_asr_stream_start(
    handle: *mut VoicetyprAsrHandle,
    config_json: *const c_char,
    out_stream: *mut *mut VoicetyprAsrStreamHandle,
) -> *mut c_char {
    if out_stream.is_null() {
        return into_c_string(error_json(ERROR_NULL_HANDLE));
    }
    // SAFETY: caller guarantees `out_stream` is valid and writable.
    unsafe {
        *out_stream = std::ptr::null_mut();
    }

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return Err(ERROR_NULL_HANDLE);
        }
        // SAFETY: caller guarantees `handle` is valid for the duration of this call.
        let engine = Arc::clone(&unsafe { &*handle }.engine);
        let cfg: StreamStartConfig = if config_json.is_null() {
            StreamStartConfig::default()
        } else {
            parse_input(config_json)?
        };
        let beam = validate_beam(cfg.beam_size, engine.default_beam)?;
        let score = validate_score(cfg.context_score, engine.default_context_score)?;
        let low_cpu = cfg.low_cpu.unwrap_or(true);

        let chosen_lang = match cfg
            .language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(l) => l.to_string(),
            None => engine
                .models
                .langs()
                .first()
                .map(|s| (*s).to_string())
                .ok_or(ERROR_UNSUPPORTED_LANGUAGE)?,
        };

        let opts = Options {
            clock: None,
            decode_rtf: 0.08,
            beam,
            low_cpu,
        };

        // SAFETY: `engine` is moved into `VoicetyprAsrStreamHandle._engine`, so
        // `&engine.models` points to a stable heap address inside `Arc<AsrEngine>`
        // for the full lifetime of `session`, and `Drop` drops `session` first.
        let models_ref: &'static Models = unsafe { &*(&engine.models as *const Models) };
        let mut session =
            Session::new(models_ref, &chosen_lang, opts).map_err(|_| ERROR_UNSUPPORTED_LANGUAGE)?;

        let phrases = match cfg.context_phrases {
            Some(p) => sanitize_phrases(p),
            None => engine.default_phrases.clone(),
        };
        if !phrases.is_empty() && score > 0.0 {
            let refs: Vec<&str> = phrases.iter().map(String::as_str).collect();
            session.set_context_phrases(&refs, score);
        }

        let stream = Box::new(VoicetyprAsrStreamHandle {
            session: ManuallyDrop::new(session),
            committed: Vec::new(),
            finished: false,
            _engine: engine,
        });
        let data = serde_json::json!({
            "language": chosen_lang,
            "beam_size": beam,
            "low_cpu": low_cpu,
        });
        Ok((stream, data))
    }));

    match outcome {
        Ok(Ok((stream, data))) => {
            // SAFETY: `out_stream` was checked non-NULL above.
            unsafe {
                *out_stream = Box::into_raw(stream);
            }
            into_c_string(success_json(data))
        }
        Ok(Err(code)) => into_c_string(error_json(code)),
        Err(_) => into_c_string(error_json(ERROR_INTERNAL_PANIC)),
    }
}

/// Push a 16 kHz mono `f32` PCM chunk (`[-1.0, 1.0]`) into a live stream and
/// receive monotonic `committed` text + current `partial` text + `eou` flag.
///
/// # Safety
///
/// `stream` must be NULL or a valid live pointer from `voicetypr_asr_stream_start`,
/// accessed by at most one thread at a time. When `sample_count > 0`, `samples_16k`
/// must point to at least `sample_count` readable `f32` values.
#[no_mangle]
pub unsafe extern "C" fn voicetypr_asr_stream_feed(
    stream: *mut VoicetyprAsrStreamHandle,
    samples_16k: *const f32,
    sample_count: usize,
) -> *mut c_char {
    ffi_value(|| {
        if stream.is_null() {
            return Err(ERROR_NULL_HANDLE);
        }
        if sample_count > MAX_PCM_SAMPLES || (sample_count > 0 && samples_16k.is_null()) {
            return Err(ERROR_INVALID_AUDIO);
        }
        // SAFETY: caller guarantees exclusive access to `stream` during this call.
        let st = unsafe { &mut *stream };
        if st.finished {
            return Err(ERROR_STREAM_FINISHED);
        }

        let chunk: Vec<f32> = if sample_count == 0 {
            Vec::new()
        } else {
            // SAFETY: checked non-NULL and bounded above.
            unsafe { std::slice::from_raw_parts(samples_16k, sample_count) }
                .iter()
                .map(|&v| {
                    if v.is_finite() {
                        v.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    }
                })
                .collect()
        };

        let mut latest_partial: Vec<Word> = Vec::new();
        let mut saw_eou = false;
        for ev in st.session.push(&chunk) {
            match ev {
                Event::Commit(words) => st.committed.extend(words),
                Event::Replace(words) => st.committed = words,
                Event::Partial { open, tail } => {
                    latest_partial = open;
                    latest_partial.extend(tail);
                }
                Event::Eou { p, .. } => {
                    if p > 0.5 {
                        saw_eou = true;
                    }
                }
            }
        }

        to_value(&StreamFeedOutput {
            committed: format_words(&st.committed),
            partial: format_words(&latest_partial),
            eou: saw_eou,
        })
    })
}

/// Finish a live streaming session and flush the final full-context text.
/// Calling `finish` more than once returns `"stream_finished"`.
///
/// # Safety
///
/// `stream` must be NULL or a valid live pointer from `voicetypr_asr_stream_start`,
/// accessed by at most one thread at a time.
#[no_mangle]
pub unsafe extern "C" fn voicetypr_asr_stream_finish(
    stream: *mut VoicetyprAsrStreamHandle,
) -> *mut c_char {
    ffi_value(|| {
        if stream.is_null() {
            return Err(ERROR_NULL_HANDLE);
        }
        // SAFETY: caller guarantees exclusive access to `stream` during this call.
        let st = unsafe { &mut *stream };
        if st.finished {
            return Err(ERROR_STREAM_FINISHED);
        }
        st.finished = true;

        let t0 = Instant::now();
        for ev in st.session.finish() {
            match ev {
                Event::Commit(words) => st.committed.extend(words),
                Event::Replace(words) => st.committed = words,
                Event::Partial { .. } | Event::Eou { .. } => {}
            }
        }
        let processing_ms = t0.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let text = format_words(&st.committed);
        let _ = ERROR_TRANSCRIPTION_FAILED; // reserved fixed code
        to_value(&StreamFinishOutput {
            committed: text.clone(),
            text,
            processing_ms,
        })
    })
}

/// Close a [`VoicetyprAsrStreamHandle`]. Passing NULL is a safe no-op.
///
/// # Safety
///
/// `stream` must be NULL or a pointer previously returned by
/// `voicetypr_asr_stream_start` that has not already been closed.
#[no_mangle]
pub unsafe extern "C" fn voicetypr_asr_stream_close(stream: *mut VoicetyprAsrStreamHandle) {
    if stream.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `stream` came from `Box::into_raw` in `voicetypr_asr_stream_start`.
        drop(unsafe { Box::from_raw(stream) });
    }));
}

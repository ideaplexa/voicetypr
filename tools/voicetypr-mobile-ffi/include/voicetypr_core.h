/*
 * voicetypr_core.h — C99 ABI for the Voicetypr mobile / SDK core.
 *
 * Every JSON entry point accepts a NUL-terminated UTF-8 JSON string and
 * returns an owned NUL-terminated UTF-8 JSON envelope:
 *
 *   {"ok": true, "data": ...}      on success
 *   {"ok": false, "error": "..."}  on failure
 *
 * Error codes are fixed strings: "null_input", "invalid_utf8", "invalid_json",
 * "internal_error", "internal_panic", and "invalid_stamp" (HLC advance only).
 * They never contain input text or panic messages.
 *
 * Ownership: every non-NULL char * returned by a function in this header is an
 * owned string. The caller must free it with voicetypr_core_string_free();
 * never free it with free() or delete it from Swift/Kotlin. Passing NULL to
 * voicetypr_core_string_free() is a no-op.
 *
 * ABI version: VOICETYPR_CORE_ABI_VERSION (also returned at runtime by
 * voicetypr_core_abi_version()).
 */

#ifndef VOICETYPR_CORE_H
#define VOICETYPR_CORE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/** Current ABI version of the exported C surface, JSON envelope and payloads. */
#define VOICETYPR_CORE_ABI_VERSION 1u

/**
 * Returns the current ABI version (VOICETYPR_CORE_ABI_VERSION).
 * Never panics and never returns an allocated string.
 */
uint32_t voicetypr_core_abi_version(void);

/**
 * Run the offline deterministic writing facade.
 *
 * Input: JSON DeterministicInput object.
 * Output data: JSON DeterministicOutcome object.
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_core_run_deterministic(const char *input_json);

/**
 * Extract word corrections the user made between two versions of a dictation.
 *
 * Input: {"before": "...", "after": "..."}.
 * Output data: [{"heard": "...", "word": "..."}, ...].
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_core_extract_corrections(const char *before_json);

/**
 * Parse and validate a Phase 4.5 GET /api/v1/status payload.
 *
 * Input: JSON StatusResponse object.
 * Output data: {supports_streaming, supports_paste_at_cursor, protocol_version,
 * engine, model, machine_id, tls_fingerprint}.
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_core_parse_remote_status(const char *status_json);

/**
 * Parse a Phase 4.5 POST /api/v1/transcribe response.
 *
 * Input: JSON TranscribeResponse object.
 * Output data: {text, duration_ms, model, transcript_language?, delivered?}.
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_core_parse_remote_transcribe(const char *response_json);

/**
 * Return the shared Phase 4.5 wire constants so Swift/Kotlin never duplicate
 * header names, delivery values or host license refusal codes/messages.
 *
 * Output data: {protocol_version, headers, delivery, license_refusal_codes,
 * license_refusal_messages}.
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_core_remote_protocol_constants(void);

/**
 * Return the canonical supported-language table from voicetypr-core.
 *
 * Output data: [{"code": "...", "name": "..."}, ...] sorted by code.
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_core_supported_languages(void);

/**
 * Validate one sync profile record, including the secret-key canary.
 *
 * Input: JSON SyncRecord {schema_version, kind, id, payload?, hlc, tombstone}.
 * Output data: {"valid": true} or {"valid": false, "reason": "..."}; reason is
 * a fixed snake_case code (see README), never record content.
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_core_sync_validate_record(const char *record_json);

/**
 * Deterministically merge two sets of sync records (last writer wins).
 *
 * Input: {"local": [SyncRecord...], "incoming": [SyncRecord...]}.
 * Output data: {records, applied, unchanged, rejected, local_rejected}.
 * records holds only valid records: never delete a local entry because it is
 * absent, and leave entries listed in local_rejected untouched.
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_core_sync_merge_batch(const char *input_json);

/**
 * Deterministic migration ID for one local entry.
 *
 * Input: {"kind": "...", ...}, see README for the fields of each kind.
 * Output data: {"id": "..."}.
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_core_sync_entity_id(const char *input_json);

/**
 * Next Hybrid Logical Clock stamp, for a local change (no remote) or after
 * receiving a remote stamp.
 *
 * Input: {"local": Hlc, "remote": Hlc or null, "now_ms": u64,
 * "device_id": "..."} where Hlc is {wall_ms, counter, device_id}.
 * Output data: Hlc. Out-of-range stamps or a bad device id: "invalid_stamp".
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_core_sync_hlc_advance(const char *input_json);

/**
 * Free a string returned by any voicetypr_core_* or voicetypr_asr_* function.
 * Passing NULL is a safe no-op. Never pass pointers from any other allocator.
 */
void voicetypr_core_string_free(char *ptr);

/* --------------------------------------------------------------------------
 * Local on-device speech recognition (TinyASR + tinylid + Silero VAD)
 *
 * Additive to ABI v1. Zero memory is allocated at library load: weights live
 * strictly inside caller-owned VoicetyprAsrHandle instances opened in the host
 * app or Android :speech process (never inside the iOS keyboard extension).
 *
 * Fixed ASR error codes (never echo paths, transcripts, or panic messages):
 *   "null_handle", "invalid_config", "model_load_failed", "lid_load_failed",
 *   "para_load_failed", "lid_not_loaded", "unsupported_language",
 *   "audio_read_failed", "invalid_audio", "transcription_failed",
 *   "stream_finished".
 * -------------------------------------------------------------------------- */

/** Opaque handle to a loaded TinyASR model pack (and optional tinylid). */
typedef struct VoicetyprAsrHandle VoicetyprAsrHandle;

/** Opaque handle to a live streaming recognition session. */
typedef struct VoicetyprAsrStreamHandle VoicetyprAsrStreamHandle;

/**
 * Open a TinyASR engine instance from uncompressed on-disk model files.
 *
 * Input JSON:
 * {
 *   "model_path": "/abs/path/to/bn.tzf",        // required
 *   "vad_path": "/abs/path/to/silero_vad.onnx", // required (Silero VAD v5/v6)
 *   "lid_path": "/abs/path/to/tinylid.bin",     // optional
 *   "para_path": "/abs/path/to/tinypar.tpar",   // optional
 *   "threads": 2,                               // optional (default 2, 1..16)
 *   "beam_size": 2,                             // optional (default 2, 1..8)
 *   "context_phrases": ["Voicetypr", "GitHub"], // optional default hotwords
 *   "context_score": 1.8                        // optional (default 1.8, 0..10)
 * }
 *
 * On success: sets *out_handle and returns
 *   {"ok": true, "data": {languages, chunk_ms, has_lid, has_para, beam_size, threads}}.
 * On failure: sets *out_handle = NULL and returns {"ok": false, "error": "..."}.
 * Caller must free the returned JSON with voicetypr_core_string_free() and
 * release *out_handle with voicetypr_asr_close().
 */
char *voicetypr_asr_open(const char *config_json, VoicetyprAsrHandle **out_handle);

/**
 * Close a VoicetyprAsrHandle and free all model memory and worker threads.
 * Passing NULL is a safe no-op.
 */
void voicetypr_asr_close(VoicetyprAsrHandle *handle);

/**
 * Transcribe a WAV file (8-192 kHz, 1-8 ch, 8/16/24/32-bit PCM or 32-bit float;
 * downmixed and resampled to 16 kHz mono in pure Rust).
 *
 * Input JSON:
 * {
 *   "wav_path": "/abs/path/to/take.wav",        // required
 *   "language": "bn",                           // optional ("auto" or omitted -> tinylid / primary lang)
 *   "beam_size": 2,                             // optional override
 *   "context_phrases": ["..."],                 // optional override ([] clears defaults)
 *   "context_score": 1.8,                       // optional override
 *   "lid_candidates": ["en", "bn", "hi"]        // optional candidates when language is "auto"
 * }
 *
 * Output data:
 *   {text, language, detected_language?, detected_prob?, duration_ms, processing_ms,
 *    words: [{text, start_ms, end_ms}]}.
 * Caller must free a non-NULL return value with voicetypr_core_string_free().
 */
char *voicetypr_asr_transcribe_wav(VoicetyprAsrHandle *handle, const char *request_json);

/**
 * Transcribe a raw mono f32 PCM buffer in [-1.0, 1.0] directly from memory.
 *
 * request_json may be NULL or "{}" to use the handle's defaults at 16 kHz.
 * Optional fields: sample_rate (default 16000), language, beam_size,
 * context_phrases, context_score, lid_candidates.
 * Output data matches voicetypr_asr_transcribe_wav().
 */
char *voicetypr_asr_transcribe_pcm(
    VoicetyprAsrHandle *handle,
    const float *samples,
    size_t sample_count,
    const char *request_json
);

/**
 * Identify spoken language on a WAV file using tinylid (requires lid_path).
 *
 * Input JSON: { "wav_path": "...", "candidates": ["en", "bn"], "exact": false }.
 * Output data: { language, prob, top: [{language, prob}], processing_ms }.
 */
char *voicetypr_asr_detect_language_wav(VoicetyprAsrHandle *handle, const char *request_json);

/**
 * Start a live streaming session (16 kHz mono f32 PCM chunks).
 *
 * config_json may be NULL or "{}" (optional: language, beam_size, low_cpu [default true],
 * context_phrases, context_score, lid_candidates). Retains an internal reference to the
 * engine, so closing handle before closing the stream is memory-safe.
 *
 * Output data: { language, beam_size, low_cpu }. A missing, blank or "auto" language is
 * resolved as in voicetypr_asr_transcribe_wav. If that needs tinylid, language is "auto"
 * here and audio is held back until enough speech is heard (at most 10 s): feeds return
 * empty text and a null language until then, and nothing is lost.
 */
char *voicetypr_asr_stream_start(
    VoicetyprAsrHandle *handle,
    const char *config_json,
    VoicetyprAsrStreamHandle **out_stream
);

/**
 * Feed 16 kHz mono f32 PCM samples into a live stream.
 * Output data: { committed, partial, eou, language } (language: null while detecting).
 */
char *voicetypr_asr_stream_feed(
    VoicetyprAsrStreamHandle *stream,
    const float *samples_16k,
    size_t sample_count
);

/**
 * Finish a live stream and flush final full-context text.
 * Output data: { text, committed, processing_ms, language }.
 */
char *voicetypr_asr_stream_finish(VoicetyprAsrStreamHandle *stream);

/**
 * Close a VoicetyprAsrStreamHandle. Passing NULL is a safe no-op.
 */
void voicetypr_asr_stream_close(VoicetyprAsrStreamHandle *stream);

#ifdef __cplusplus
}
#endif

#endif /* VOICETYPR_CORE_H */

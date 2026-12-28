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
 * Free a string returned by any voicetypr_core_* function.
 * Passing NULL is a safe no-op. Never pass pointers from any other allocator.
 */
void voicetypr_core_string_free(char *ptr);

#ifdef __cplusplus
}
#endif

#endif /* VOICETYPR_CORE_H */

//! Panic-safe C ABI over `voicetypr-core` for mobile apps and keyboard
//! extensions. Every fallible entry point takes UTF-8 JSON and returns an
//! owned UTF-8 JSON envelope:
//!
//! `{"ok": true, "data": ...}` or `{"ok": false, "error": "<code>"}`.
//!
//! Error codes are fixed and never carry transcript text, input paths or panic
//! messages. The caller must release every non-NULL return value with
//! [`voicetypr_core_string_free`]. This crate has no logging and holds no
//! global state.

use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use voicetypr_core::corrections::corrected_words;
use voicetypr_core::deterministic::{run_deterministic, DeterministicInput};
use voicetypr_core::languages::SUPPORTED_LANGUAGES;
use voicetypr_core::remote_protocol::{
    host_license_refusal_message, StatusResponse, TranscribeResponse, AUTH_HEADER, CONTEXT_HEADER,
    DELIVERY_HEADER, DELIVERY_PASTE_AT_CURSOR, DELIVERY_RETURN_TEXT, HOST_LICENSE_REQUIRED,
    HOST_LICENSE_UNVERIFIED, REMOTE_PROTOCOL_VERSION, SPEECH_LANGUAGE_HEADER,
    TRANSCRIPTION_TASK_HEADER,
};

/// ABI version of the exported C surface, envelope and JSON payload shapes.
pub const VOICETYPR_CORE_ABI_VERSION: u32 = 1;

const ERROR_NULL_INPUT: &str = "null_input";
const ERROR_INVALID_UTF8: &str = "invalid_utf8";
const ERROR_INVALID_JSON: &str = "invalid_json";
const ERROR_INTERNAL_ERROR: &str = "internal_error";
const ERROR_INTERNAL_PANIC: &str = "internal_panic";

mod asr;
mod sync;
mod wav;
pub use asr::{
    voicetypr_asr_close, voicetypr_asr_detect_language_wav, voicetypr_asr_open,
    voicetypr_asr_stream_close, voicetypr_asr_stream_feed, voicetypr_asr_stream_finish,
    voicetypr_asr_stream_start, voicetypr_asr_transcribe_pcm, voicetypr_asr_transcribe_wav,
    VoicetyprAsrHandle, VoicetyprAsrStreamHandle,
};
pub use sync::{
    voicetypr_core_sync_entity_id, voicetypr_core_sync_hlc_advance,
    voicetypr_core_sync_merge_batch, voicetypr_core_sync_validate_record,
};

/// Input for [`voicetypr_core_extract_corrections`].
#[derive(Deserialize)]
struct ExtractCorrectionsInput {
    before: String,
    after: String,
}

/// One learned user-edit pair, ready for the mobile Dictionary UI.
#[derive(Serialize)]
struct Correction {
    heard: String,
    word: String,
}

/// Flattened Phase 4.5 `/api/v1/status` fields mobile clients act on.
#[derive(Serialize)]
struct RemoteStatusView {
    supports_streaming: bool,
    supports_paste_at_cursor: bool,
    protocol_version: u16,
    engine: Option<String>,
    model: String,
    machine_id: String,
    tls_fingerprint: Option<String>,
}

/// One row of the canonical supported-language table.
#[derive(Serialize)]
struct SupportedLanguage {
    code: &'static str,
    name: &'static str,
}

fn error_json(code: &str) -> String {
    serde_json::json!({ "ok": false, "error": code }).to_string()
}

fn success_json(data: Value) -> String {
    serde_json::json!({ "ok": true, "data": data }).to_string()
}

fn into_c_string(json: String) -> *mut c_char {
    match CString::new(json) {
        Ok(value) => value.into_raw(),
        Err(_) => CString::new(error_json(ERROR_INTERNAL_ERROR))
            .unwrap_or_default()
            .into_raw(),
    }
}

/// Run `call` behind a panic boundary and convert its result into an owned C
/// string holding the JSON envelope.
fn ffi_value(call: impl FnOnce() -> Result<Value, &'static str>) -> *mut c_char {
    let json = match catch_unwind(AssertUnwindSafe(call)) {
        Ok(Ok(data)) => success_json(data),
        Ok(Err(code)) => error_json(code),
        Err(_) => error_json(ERROR_INTERNAL_PANIC),
    };
    into_c_string(json)
}

/// Copy and validate a caller-owned NUL-terminated UTF-8 JSON string.
fn read_input(ptr: *const c_char) -> Result<String, &'static str> {
    if ptr.is_null() {
        return Err(ERROR_NULL_INPUT);
    }
    // SAFETY: the C caller guarantees `ptr` points to a NUL-terminated string
    // for the duration of this call.
    let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| ERROR_INVALID_UTF8)
}

fn parse_input<T: for<'de> Deserialize<'de>>(ptr: *const c_char) -> Result<T, &'static str> {
    let raw = read_input(ptr)?;
    serde_json::from_str(&raw).map_err(|_| ERROR_INVALID_JSON)
}

fn to_value<T: Serialize>(value: &T) -> Result<Value, &'static str> {
    serde_json::to_value(value).map_err(|_| ERROR_INTERNAL_ERROR)
}

/// Returns [`VOICETYPR_CORE_ABI_VERSION`]. Never panics.
#[no_mangle]
pub extern "C" fn voicetypr_core_abi_version() -> u32 {
    catch_unwind(|| VOICETYPR_CORE_ABI_VERSION).unwrap_or(0)
}

/// Run `voicetypr_core::deterministic::run_deterministic` on a JSON-encoded
/// `DeterministicInput` and return the JSON `DeterministicOutcome` envelope.
#[no_mangle]
pub extern "C" fn voicetypr_core_run_deterministic(input_json: *const c_char) -> *mut c_char {
    ffi_value(|| {
        let input: DeterministicInput = parse_input(input_json)?;
        let outcome = run_deterministic(&input);
        to_value(&outcome)
    })
}

/// Learn user-edit corrections from `{"before": "...", "after": "..."}` and
/// return `[{"heard": ..., "word": ...}]`.
#[no_mangle]
pub extern "C" fn voicetypr_core_extract_corrections(before_json: *const c_char) -> *mut c_char {
    ffi_value(|| {
        let input: ExtractCorrectionsInput = parse_input(before_json)?;
        let corrections: Vec<Correction> = corrected_words(&input.before, &input.after)
            .into_iter()
            .map(|item| Correction {
                heard: item.heard,
                word: item.word,
            })
            .collect();
        to_value(&corrections)
    })
}

/// Parse a Phase 4.5 `/api/v1/status` payload into the fields mobile clients
/// need: streaming and paste capabilities, protocol version, engine, model,
/// machine id and TLS fingerprint.
#[no_mangle]
pub extern "C" fn voicetypr_core_parse_remote_status(status_json: *const c_char) -> *mut c_char {
    ffi_value(|| {
        let status: StatusResponse = parse_input(status_json)?;
        let capabilities = status.capabilities.unwrap_or_default();
        to_value(&RemoteStatusView {
            supports_streaming: capabilities.supports_streaming,
            supports_paste_at_cursor: capabilities.supports_paste_at_cursor,
            protocol_version: status.protocol_version,
            engine: status.engine,
            model: status.model,
            machine_id: status.machine_id,
            tls_fingerprint: status.tls_fingerprint,
        })
    })
}

/// Parse a `/api/v1/transcribe` payload (`TranscribeResponse`). Optional
/// `transcript_language` and `delivered` fields are omitted when absent.
#[no_mangle]
pub extern "C" fn voicetypr_core_parse_remote_transcribe(
    response_json: *const c_char,
) -> *mut c_char {
    ffi_value(|| {
        let response: TranscribeResponse = parse_input(response_json)?;
        to_value(&response)
    })
}

/// Return the Phase 4.5 wire constants: protocol version, header names,
/// delivery values and host license refusal codes/messages.
#[no_mangle]
pub extern "C" fn voicetypr_core_remote_protocol_constants() -> *mut c_char {
    ffi_value(|| {
        Ok(serde_json::json!({
            "protocol_version": REMOTE_PROTOCOL_VERSION,
            "headers": {
                "auth": AUTH_HEADER,
                "context": CONTEXT_HEADER,
                "delivery": DELIVERY_HEADER,
                "speech_language": SPEECH_LANGUAGE_HEADER,
                "transcription_task": TRANSCRIPTION_TASK_HEADER,
            },
            "delivery": {
                "return_text": DELIVERY_RETURN_TEXT,
                "paste_at_cursor": DELIVERY_PASTE_AT_CURSOR,
            },
            "license_refusal_codes": {
                "required": HOST_LICENSE_REQUIRED,
                "unverified": HOST_LICENSE_UNVERIFIED,
            },
            "license_refusal_messages": {
                "required": host_license_refusal_message(HOST_LICENSE_REQUIRED).unwrap_or(""),
                "unverified": host_license_refusal_message(HOST_LICENSE_UNVERIFIED).unwrap_or(""),
            },
        }))
    })
}

/// Return the canonical `SUPPORTED_LANGUAGES` table sorted by language code as
/// `[{"code": ..., "name": ...}]`.
#[no_mangle]
pub extern "C" fn voicetypr_core_supported_languages() -> *mut c_char {
    ffi_value(|| {
        let mut languages: Vec<SupportedLanguage> = SUPPORTED_LANGUAGES
            .values()
            .map(|language| SupportedLanguage {
                code: language.code,
                name: language.name,
            })
            .collect();
        languages.sort_unstable_by(|left, right| left.code.cmp(right.code));
        to_value(&languages)
    })
}

/// Free a string returned by any `voicetypr_core_*` function. Passing NULL is
/// a no-op.
///
/// # Safety
///
/// `ptr` must be NULL or a pointer returned by one of this library's
/// functions that has not already been freed. Never pass pointers from any
/// other allocator.
#[no_mangle]
pub unsafe extern "C" fn voicetypr_core_string_free(ptr: *mut c_char) {
    if ptr.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `ptr` came from `CString::into_raw` in this library.
        drop(unsafe { CString::from_raw(ptr) });
    }));
}

#[cfg(test)]
mod asr_tests;
#[cfg(test)]
mod tests;

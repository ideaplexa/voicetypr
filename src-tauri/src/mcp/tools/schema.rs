use serde_json::{json, Map, Value};

use super::super::project_vocab::{DEFAULT_MAX_TERMS, HARD_MAX_TERMS};
use super::{
    DictateArgs, PolishArgs, ProjectVocabularyArgs, TranscribeFileArgs, ValidatedToolCall,
    DICTATE_TOOL, POLISH_TOOL, PROJECT_VOCAB_TOOL, SPEAK_TOOL, STATUS_TOOL, TRANSCRIBE_TOOL,
};

use crate::speech_out::{SpeechRequest, DEFAULT_CHARS, MAX_CHARS, MAX_INPUT_BYTES};

const MAX_POLISH_BYTES: usize = 100 * 1024;
const DEFAULT_DICTATE_SECONDS: u64 = 30;
const MAX_DICTATE_SECONDS: u64 = 120;

pub(crate) fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": STATUS_TOOL,
            "description": "Report Voicetypr version, selected speech engine/model, local readiness, and whether CLI/MCP dictation is enabled. Never returns API keys or secrets.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": TRANSCRIBE_TOOL,
            "description": "Transcribe a local audio file with the selected local speech engine. Raw recognizer output is returned unless apply_writing is true. MCP file transcription is local-only in v1.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to a non-empty .wav, .mp3, .m4a, .flac, .ogg, .webm, or .opus audio file."
                    },
                    "language": {
                        "type": "string",
                        "description": "Optional speech language code such as en, bn, or auto."
                    },
                    "apply_writing": {
                        "type": "boolean",
                        "default": false,
                        "description": "Apply Voicetypr's writing pipeline. False returns raw recognizer text."
                    },
                    "packs": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional Voicetypr dictionary pack IDs."
                    },
                    "project_root": {
                        "type": "string",
                        "description": "Optional project directory whose allowlisted manifest vocabulary biases recognition and writing."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        }),
        json!({
            "name": DICTATE_TOOL,
            "description": "Open the microphone and dictate speech into text. Invoke only when the user explicitly asks to dictate; requires Voicetypr's CLI/MCP dictation setting to be enabled.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_seconds": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 120,
                        "default": 30,
                        "description": "Hard recording duration bound in seconds."
                    },
                    "language": {
                        "type": "string",
                        "description": "Optional speech language code such as en, bn, or auto."
                    },
                    "apply_writing": {
                        "type": "boolean",
                        "default": true,
                        "description": "Apply Voicetypr's writing pipeline."
                    },
                    "project_root": {
                        "type": "string",
                        "description": "Optional project directory whose allowlisted manifest vocabulary biases recognition and writing."
                    }
                },
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            }
        }),
        json!({
            "name": PROJECT_VOCAB_TOOL,
            "description": "Extract deduplicated technical vocabulary only from allowlisted project manifests (package.json, Cargo.toml, pyproject.toml, go.mod, and a bounded README.md). Does not read source files, secrets, lockfiles, or arbitrary files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_root": {
                        "type": "string",
                        "description": "Project directory to inspect."
                    },
                    "max_terms": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "default": 100,
                        "description": "Maximum number of vocabulary terms to return."
                    }
                },
                "required": ["project_root"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": SPEAK_TOOL,
            "description": "Read a reply aloud using local system speech. Use only when asked. Dry runs prepare speech without playback. Returns metadata only.",
            "inputSchema": {
                "type": "object", "required": ["text"], "additionalProperties": false,
                "properties": {
                    "text": {"type":"string","minLength":1,"maxLength":MAX_INPUT_BYTES,"description":"Reply up to 1 MiB of UTF-8."},
                    "voice": {"type":"string","minLength":1,"maxLength":80,"description":"Installed system voice name."},
                    "rate": {"type":"integer","minimum":90,"maximum":400},
                    "max_chars": {"type":"integer","minimum":1,"maximum":MAX_CHARS,"default":DEFAULT_CHARS},
                    "dry_run": {"type":"boolean","default":false}
                }
            },
            "annotations": {"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false}
        }),
        json!({
            "name": POLISH_TOOL,
            "description": "Polish supplied text with saved Voicetypr settings. Text and optional project vocabulary may be sent to the configured AI provider. Does not paste or save history.",
            "inputSchema": {
                "type": "object", "required": ["text"], "additionalProperties": false,
                "properties": {
                    "text": {"type":"string","minLength":1,"maxLength":MAX_POLISH_BYTES,"description":"Text up to 100 KiB of UTF-8."},
                    "app_category": {"type":"string","enum":["ai_apps","chat","email","docs","code","terminal","social","notes","browser","other"]},
                    "language": {"type":"string","description":"Language code such as en or bn."},
                    "project_root": {"type":"string","description":"Optional project directory for allowlisted manifest vocabulary."}
                }
            },
            "annotations": {"readOnlyHint":true,"destructiveHint":false,"idempotentHint":false,"openWorldHint":true}
        }),
    ]
}

pub(crate) fn validate_tool_call(params: &Map<String, Value>) -> Result<ValidatedToolCall, String> {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err("tools/call params.name must be a string".to_string());
    };
    let empty = Map::new();
    let arguments = match params.get("arguments") {
        None => &empty,
        Some(Value::Object(arguments)) => arguments,
        Some(_) => return Err("tools/call params.arguments must be an object".to_string()),
    };
    match name {
        SPEAK_TOOL => {
            reject_unknown(
                arguments,
                &["text", "voice", "rate", "max_chars", "dry_run"],
            )?;
            let rate = optional_integer(arguments, "rate")?
                .map(u16::try_from)
                .transpose()
                .map_err(|_| "Invalid speech rate")?;
            let max_chars =
                optional_integer(arguments, "max_chars")?.unwrap_or(DEFAULT_CHARS.into());
            Ok(ValidatedToolCall::Speak(SpeechRequest::new(
                required_text(arguments)?,
                optional_string(arguments, "voice")?,
                rate,
                u32::try_from(max_chars).map_err(|_| "Invalid max_chars")?,
                optional_bool(arguments, "dry_run")?.unwrap_or(false),
            )?))
        }
        POLISH_TOOL => {
            reject_unknown(
                arguments,
                &["text", "app_category", "language", "project_root"],
            )?;
            let text = required_text(arguments)?;
            if text.len() > MAX_POLISH_BYTES {
                return Err("Polish input exceeds 100 KiB".into());
            }
            let app_category = optional_string(arguments, "app_category")?
                .map(|value| serde_json::from_value(Value::String(value)))
                .transpose()
                .map_err(|_| "Invalid app_category")?;
            Ok(ValidatedToolCall::Polish(PolishArgs {
                text,
                app_category,
                language: optional_string(arguments, "language")?,
                project_root: optional_string(arguments, "project_root")?,
            }))
        }
        STATUS_TOOL => {
            reject_unknown(arguments, &[])?;
            Ok(ValidatedToolCall::Status)
        }
        TRANSCRIBE_TOOL => {
            reject_unknown(
                arguments,
                &["path", "language", "apply_writing", "packs", "project_root"],
            )?;
            let path = required_string(arguments, "path")?;
            let language = optional_string(arguments, "language")?;
            let apply_writing = optional_bool(arguments, "apply_writing")?.unwrap_or(false);
            let packs = optional_string_array(arguments, "packs")?
                .into_iter()
                .map(|pack| validate_pack_id(&pack))
                .collect::<Result<Vec<_>, _>>()?;
            let project_root = optional_string(arguments, "project_root")?;
            Ok(ValidatedToolCall::TranscribeFile(TranscribeFileArgs {
                path,
                language,
                apply_writing,
                packs,
                project_root,
            }))
        }
        DICTATE_TOOL => {
            reject_unknown(
                arguments,
                &["max_seconds", "language", "apply_writing", "project_root"],
            )?;
            let max_seconds =
                optional_integer(arguments, "max_seconds")?.unwrap_or(DEFAULT_DICTATE_SECONDS);
            if !(1..=MAX_DICTATE_SECONDS).contains(&max_seconds) {
                return Err(format!(
                    "max_seconds must be between 1 and {MAX_DICTATE_SECONDS}"
                ));
            }
            Ok(ValidatedToolCall::Dictate(DictateArgs {
                max_seconds,
                language: optional_string(arguments, "language")?,
                apply_writing: optional_bool(arguments, "apply_writing")?.unwrap_or(true),
                project_root: optional_string(arguments, "project_root")?,
            }))
        }
        PROJECT_VOCAB_TOOL => {
            reject_unknown(arguments, &["project_root", "max_terms"])?;
            let max_terms =
                optional_integer(arguments, "max_terms")?.unwrap_or(DEFAULT_MAX_TERMS as u64);
            if max_terms == 0 || max_terms > HARD_MAX_TERMS as u64 {
                return Err(format!("max_terms must be between 1 and {HARD_MAX_TERMS}"));
            }
            Ok(ValidatedToolCall::ProjectVocabulary(
                ProjectVocabularyArgs {
                    project_root: required_string(arguments, "project_root")?,
                    max_terms: max_terms as usize,
                },
            ))
        }
        _ => Err(format!("Unknown tool: {name}")),
    }
}

fn reject_unknown(arguments: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    if arguments
        .keys()
        .any(|key| !allowed.iter().any(|allowed| *allowed == key))
    {
        return Err("Unexpected argument".into());
    }
    Ok(())
}

// Preserve indentation and trailing whitespace for unchanged Polish results.
fn required_text(arguments: &Map<String, Value>) -> Result<String, String> {
    arguments
        .get("text")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty() && !text.contains('\0'))
        .map(str::to_owned)
        .ok_or_else(|| "text must be a non-empty string without NUL bytes".into())
}

fn required_string(arguments: &Map<String, Value>, key: &str) -> Result<String, String> {
    let Some(value) = arguments.get(key).and_then(Value::as_str) else {
        return Err(format!("{key} is required and must be a string"));
    };
    non_empty_string(value, key)
}

fn optional_string(arguments: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match arguments.get(key) {
        None => Ok(None),
        Some(Value::String(value)) => non_empty_string(value, key).map(Some),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn non_empty_string(value: &str, key: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.contains('\0') {
        return Err(format!(
            "{key} must be a non-empty string without NUL bytes"
        ));
    }
    Ok(value.to_string())
}

fn optional_bool(arguments: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match arguments.get(key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

fn optional_integer(arguments: &Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match arguments.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be an integer")),
    }
}

fn optional_string_array(arguments: &Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    match arguments.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{key} entries must be strings"))
            })
            .collect(),
        Some(_) => Err(format!("{key} must be an array of strings")),
    }
}

fn validate_pack_id(value: &str) -> Result<String, String> {
    crate::cli::parse_cli_dictionary_pack_id(value)
        .map_err(|_| format!("Unknown dictionary pack ID: {value}"))
}

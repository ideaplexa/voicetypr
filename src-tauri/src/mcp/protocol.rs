use std::future::Future;
use std::io::{self, BufRead, ErrorKind, Write};
use std::pin::Pin;

use serde_json::{json, Value};

use super::tools::{validate_tool_call, ValidatedToolCall};
use super::write_line;

// A decoded speech byte can occupy six bytes as a JSON Unicode escape.
pub(crate) const MAX_LINE_BYTES: usize = 6 * crate::speech_out::MAX_INPUT_BYTES + 4096;
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const SERVER_NOT_INITIALIZED: i64 = -32002;
const LATEST_PROTOCOL_VERSION: &str = "2025-03-26";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2025-03-26", "2024-11-05"];

pub(crate) enum ToolExecution {
    Success(Value),
    RuntimeError(String),
}

pub(crate) trait ToolExecutor {
    fn call<'a>(
        &'a mut self,
        call: ValidatedToolCall,
    ) -> Pin<Box<dyn Future<Output = ToolExecution> + 'a>>;

    fn shutdown<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = ()> + 'a>>;

    #[cfg(test)]
    fn app_was_initialized(&self) -> bool {
        false
    }
}

pub(crate) async fn serve<R, W, E>(
    reader: &mut R,
    writer: &mut W,
    executor: &mut E,
) -> io::Result<()>
where
    R: BufRead,
    W: Write,
    E: ToolExecutor,
{
    let result = serve_frames(reader, writer, executor).await;
    executor.shutdown().await;
    result
}

async fn serve_frames<R, W, E>(reader: &mut R, writer: &mut W, executor: &mut E) -> io::Result<()>
where
    R: BufRead,
    W: Write,
    E: ToolExecutor,
{
    let mut initialized = false;
    loop {
        let mut line = Vec::new();
        match read_line_bounded(reader, &mut line, MAX_LINE_BYTES)? {
            LineRead::Eof => return Ok(()),
            LineRead::TooLong => {
                let response = error_response(
                    Value::Null,
                    INVALID_REQUEST,
                    "JSON-RPC frame exceeds the line limit",
                );
                if write_response(writer, &response)? {
                    return Ok(());
                }
                continue;
            }
            LineRead::Line => {}
        }
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            continue;
        }
        if let Some(response) = process_frame(&line, &mut initialized, executor).await {
            if write_response(writer, &response)? {
                return Ok(());
            }
        }
    }
}

/// Returns true when the peer went away (a clean MCP exit), false otherwise.
fn write_response<W: Write>(writer: &mut W, response: &Value) -> io::Result<bool> {
    match write_line(writer, response) {
        Ok(()) => Ok(false),
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(true),
        Err(error) => Err(error),
    }
}

enum LineRead {
    Line,
    Eof,
    TooLong,
}

fn read_line_bounded<R: BufRead>(
    reader: &mut R,
    output: &mut Vec<u8>,
    max_content_bytes: usize,
) -> io::Result<LineRead> {
    output.clear();
    // CRLF is not frame content; allow those two bytes above the content cap.
    let hard_limit = max_content_bytes.saturating_add(2);
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return if output.is_empty() {
                Ok(LineRead::Eof)
            } else if frame_content_len(output) > max_content_bytes {
                Ok(LineRead::TooLong)
            } else {
                Ok(LineRead::Line)
            };
        }
        let remaining = hard_limit.saturating_sub(output.len());
        if remaining == 0 {
            discard_through_newline(reader)?;
            return Ok(LineRead::TooLong);
        }
        let scan_len = available.len().min(remaining);
        if let Some(newline) = available[..scan_len].iter().position(|byte| *byte == b'\n') {
            output.extend_from_slice(&available[..=newline]);
            reader.consume(newline + 1);
            return if frame_content_len(output) > max_content_bytes {
                Ok(LineRead::TooLong)
            } else {
                Ok(LineRead::Line)
            };
        }
        output.extend_from_slice(&available[..scan_len]);
        reader.consume(scan_len);
        if output.len() >= hard_limit {
            discard_through_newline(reader)?;
            return Ok(LineRead::TooLong);
        }
    }
}

fn frame_content_len(line: &[u8]) -> usize {
    let mut len = line.len();
    if len > 0 && line[len - 1] == b'\n' {
        len -= 1;
    }
    if len > 0 && line[len - 1] == b'\r' {
        len -= 1;
    }
    len
}

fn discard_through_newline<R: BufRead>(reader: &mut R) -> io::Result<()> {
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(());
        }
        if let Some(newline) = available.iter().position(|byte| *byte == b'\n') {
            reader.consume(newline + 1);
            return Ok(());
        }
        let len = available.len();
        reader.consume(len);
    }
}

async fn process_frame<E>(line: &[u8], initialized: &mut bool, executor: &mut E) -> Option<Value>
where
    E: ToolExecutor,
{
    let Ok(frame) = serde_json::from_slice::<Value>(line) else {
        return Some(error_response(Value::Null, PARSE_ERROR, "Parse error"));
    };
    if frame.is_array() {
        return Some(error_response(
            Value::Null,
            INVALID_REQUEST,
            "Batch requests are not supported",
        ));
    }
    let Some(object) = frame.as_object() else {
        return Some(error_response(
            Value::Null,
            INVALID_REQUEST,
            "Invalid JSON-RPC request",
        ));
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error_response(
            Value::Null,
            INVALID_REQUEST,
            "Invalid JSON-RPC version",
        ));
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return Some(error_response(
            Value::Null,
            INVALID_REQUEST,
            "JSON-RPC request is missing a method",
        ));
    };
    let id = match object.get("id") {
        None => None,
        Some(value) if value.is_string() || value.is_number() || value.is_null() => {
            Some(value.clone())
        }
        Some(_) => {
            return Some(error_response(
                Value::Null,
                INVALID_REQUEST,
                "Invalid JSON-RPC id",
            ));
        }
    };
    let notification = id.is_none();

    if matches!(
        method,
        "notifications/initialized" | "notifications/cancelled"
    ) {
        return None;
    }
    if notification {
        // MCP notifications have no response. Unknown notification methods are ignored
        // by JSON-RPC convention; request methods require an id in this protocol.
        return None;
    }
    let id = id.unwrap_or(Value::Null);

    if !*initialized && !matches!(method, "initialize" | "ping") {
        return Some(error_response(
            id,
            SERVER_NOT_INITIALIZED,
            "Server not initialized",
        ));
    }

    match method {
        "initialize" => {
            let params = object.get("params");
            match initialize_result(params) {
                Ok(result) => {
                    *initialized = true;
                    Some(success_response(id, result))
                }
                Err(message) => Some(error_response(id, INVALID_PARAMS, &message)),
            }
        }
        "ping" => Some(success_response(id, json!({}))),
        "tools/list" => Some(success_response(
            id,
            json!({ "tools": super::tools::tool_definitions() }),
        )),
        "tools/call" => {
            let Some(params) = object.get("params").and_then(Value::as_object) else {
                return Some(error_response(
                    id,
                    INVALID_PARAMS,
                    "tools/call requires an object params value",
                ));
            };
            let call = match validate_tool_call(params) {
                Ok(call) => call,
                Err(message) => return Some(error_response(id, INVALID_PARAMS, &message)),
            };
            match executor.call(call).await {
                ToolExecution::Success(payload) => {
                    Some(success_response(id, tool_result(payload, false)))
                }
                ToolExecution::RuntimeError(message) => Some(success_response(
                    id,
                    tool_result(json!({ "error": message }), true),
                )),
            }
        }
        _ => Some(error_response(id, METHOD_NOT_FOUND, "Method not found")),
    }
}

fn initialize_result(params: Option<&Value>) -> Result<Value, String> {
    let mut requested = None;
    match params {
        None => {}
        Some(Value::Object(object)) => {
            if let Some(version) = object.get("protocolVersion") {
                let Some(version) = version.as_str() else {
                    return Err("initialize params.protocolVersion must be a string".to_string());
                };
                requested = Some(version);
            }
        }
        Some(_) => return Err("initialize params must be an object".to_string()),
    }
    let negotiated = requested
        .filter(|version| SUPPORTED_PROTOCOL_VERSIONS.contains(version))
        .unwrap_or(LATEST_PROTOCOL_VERSION);
    Ok(json!({
        "protocolVersion": negotiated,
        "capabilities": {
            "tools": { "listChanged": false }
        },
        "serverInfo": {
            "name": "voicetypr",
            "version": env!("CARGO_PKG_VERSION")
        }
    }))
}

fn tool_result(payload: Value, is_error: bool) -> Value {
    let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error,
    })
}

fn success_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

use std::collections::VecDeque;
use std::future::Future;
use std::io::{self, ErrorKind, Write};
use std::pin::Pin;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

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
    R: AsyncBufRead + Unpin,
    W: Write,
    E: ToolExecutor,
{
    let result = serve_frames(reader, writer, executor).await;
    executor.shutdown().await;
    result
}

async fn serve_frames<R, W, E>(reader: &mut R, writer: &mut W, executor: &mut E) -> io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: Write,
    E: ToolExecutor,
{
    let mut initialized = false;
    let mut input = Input {
        reader,
        partial: Vec::new(),
        pending: VecDeque::new(),
    };
    loop {
        let frame = match input.pending.pop_front() {
            Some(frame) => frame,
            None => input.read().await?,
        };
        let response = match frame {
            Frame::Eof => return Ok(()),
            Frame::TooLong => Some(error_response(
                Value::Null,
                INVALID_REQUEST,
                "JSON-RPC frame exceeds the line limit",
            )),
            Frame::Line(line) if line.iter().all(u8::is_ascii_whitespace) => continue,
            Frame::Line(line) => process_frame(&line, &mut initialized, executor, &mut input).await,
        };
        if let Some(response) = response {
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

enum Frame {
    Line(Vec<u8>),
    Eof,
    TooLong,
}

impl Frame {
    fn stops(&self, id: &Value) -> bool {
        match self {
            Self::Eof => true,
            Self::Line(line) => cancels_speech(line, id),
            Self::TooLong => false,
        }
    }

    fn size(&self) -> usize {
        match self {
            Self::Line(line) => line.len(),
            _ => 0,
        }
    }
}

struct Input<'a, R> {
    reader: &'a mut R,
    // Keep partial frames across select! when playback finishes mid-read.
    partial: Vec<u8>,
    pending: VecDeque<Frame>,
}

impl<R: AsyncBufRead + Unpin> Input<'_, R> {
    async fn read(&mut self) -> io::Result<Frame> {
        loop {
            let bytes = self.reader.fill_buf().await?;
            let newline = bytes.iter().position(|&b| b == b'\n');
            let count = newline.unwrap_or(bytes.len());
            let eof = bytes.is_empty();
            if eof && self.partial.is_empty() {
                return Ok(Frame::Eof);
            }
            // Keep one possible CR and a sentinel byte while draining excess.
            let keep = count.min(MAX_LINE_BYTES + 2 - self.partial.len());
            self.partial.extend_from_slice(&bytes[..keep]);
            self.reader.consume(count + usize::from(newline.is_some()));
            if eof || newline.is_some() {
                let mut line = std::mem::take(&mut self.partial);
                if newline.is_some() && line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(if line.len() > MAX_LINE_BYTES {
                    Frame::TooLong
                } else {
                    Frame::Line(line)
                });
            }
        }
    }

    async fn during_speech(
        &mut self,
        id: &Value,
        handle: crate::speech_out::SpeechHandle,
        playback: impl Future<Output = ToolExecution>,
    ) -> ToolExecution {
        tokio::pin!(playback);
        let mut queued_bytes = 0;
        for frame in &self.pending {
            if frame.stops(id) {
                handle.stop_speaking();
                return playback.await;
            }
            queued_bytes += frame.size();
        }
        loop {
            let next = tokio::select! {
                result = &mut playback => return result,
                next = self.read() => next,
            };
            let frame = next.unwrap_or(Frame::Eof);
            let stop = frame.stops(id);
            queued_bytes += frame.size();
            self.pending.push_back(frame);
            // Bound pipelined input even when a client floods a long utterance.
            if stop || self.pending.len() >= 64 || queued_bytes > MAX_LINE_BYTES {
                handle.stop_speaking();
                return playback.await;
            }
        }
    }
}

fn cancels_speech(line: &[u8], id: &Value) -> bool {
    let Ok(frame) = serde_json::from_slice::<Value>(line) else {
        return false;
    };
    frame["jsonrpc"] == "2.0"
        && match frame["method"].as_str() {
            Some("notifications/cancelled") => frame.pointer("/params/requestId") == Some(id),
            Some("shutdown" | "notifications/shutdown" | "exit") => true,
            _ => false,
        }
}

async fn process_frame<E: ToolExecutor, R: AsyncBufRead + Unpin>(
    line: &[u8],
    initialized: &mut bool,
    executor: &mut E,
    input: &mut Input<'_, R>,
) -> Option<Value> {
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
    if matches!(method, "shutdown" | "notifications/shutdown" | "exit") {
        input.pending.push_front(Frame::Eof);
        return id.map(|id| success_response(id, Value::Null));
    }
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
            let handle = match &call {
                ValidatedToolCall::Speak(request) => request.playback_handle(),
                _ => None,
            };
            let playback = executor.call(call);
            let result = match handle {
                Some(handle) => input.during_speech(&id, handle, playback).await,
                None => playback.await,
            };
            match result {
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

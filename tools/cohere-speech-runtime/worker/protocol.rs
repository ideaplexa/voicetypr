use serde_json::{Map, Value};
use std::io::BufRead;
use std::path::PathBuf;

pub const LINE_LIMIT: usize = 64 << 10;

#[derive(Debug, PartialEq)]
pub enum Command {
    Load {
        model: PathBuf,
        head: Option<(PathBuf, PathBuf)>,
    },
    Transcribe {
        language: String,
        pcm: Vec<f32>,
    },
    Cancel {
        target: u64,
    },
    Shutdown,
}

#[derive(Debug, PartialEq)]
pub struct Request {
    pub id: u64,
    pub command: Command,
}

/// A line that broke the protocol; the worker answers with `fatal` and exits
/// because it cannot tell where the next request starts.
#[derive(Debug, PartialEq)]
pub struct Fatal;

/// A well-formed request the worker refuses; the id is consumed.
#[derive(Debug, PartialEq)]
pub struct Refused {
    pub id: u64,
    pub code: &'static str,
}

pub fn id(text: &str) -> Option<u64> {
    let canonical = !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && !(text.len() > 1 && text.starts_with('0'));
    canonical
        .then(|| text.parse().ok())
        .flatten()
        .filter(|&v| v > 0)
}

fn line(reader: &mut impl BufRead) -> Result<Option<Vec<u8>>, Fatal> {
    let mut bytes = Vec::new();
    loop {
        let buf = reader.fill_buf().map_err(|_| Fatal)?;
        if buf.is_empty() {
            return if bytes.is_empty() {
                Ok(None)
            } else {
                Err(Fatal)
            };
        }
        let n = buf
            .iter()
            .position(|&b| b == b'\n')
            .map_or(buf.len(), |i| i + 1);
        if bytes.len() + n > LINE_LIMIT {
            return Err(Fatal);
        }
        let done = buf[n - 1] == b'\n';
        bytes.extend_from_slice(&buf[..n]);
        reader.consume(n);
        if done {
            bytes.pop();
            return Ok(Some(bytes));
        }
    }
}

fn only(object: &Map<String, Value>, allowed: &[&str]) -> bool {
    object
        .keys()
        .all(|k| matches!(k.as_str(), "v" | "type" | "id") || allowed.contains(&k.as_str()))
}

fn path(value: &Value) -> Option<PathBuf> {
    let text = value.as_str()?;
    let path = PathBuf::from(text);
    path.is_absolute().then_some(path)
}

/// Reads one request: a JSON line, and for `transcribe` the binary frame of
/// `samples` little-endian f32 values that follows it. `Ok(None)` is EOF.
pub fn read(
    reader: &mut impl BufRead,
    max_samples: usize,
) -> Result<Option<Result<Request, Refused>>, Fatal> {
    let Some(bytes) = line(reader)? else {
        return Ok(None);
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Fatal)?;
    let object = value.as_object().ok_or(Fatal)?;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .and_then(id)
        .ok_or(Fatal)?;
    let kind = object.get("type").and_then(Value::as_str).ok_or(Fatal)?;
    if kind == "transcribe" {
        let samples = object.get("samples").and_then(Value::as_u64).ok_or(Fatal)?;
        let samples = usize::try_from(samples).map_err(|_| Fatal)?;
        if samples > max_samples {
            return Err(Fatal);
        }
        let mut frame = vec![0u8; samples * 4];
        reader.read_exact(&mut frame).map_err(|_| Fatal)?;
        let pcm = frame
            .chunks_exact(4)
            .map(|v| f32::from_le_bytes([v[0], v[1], v[2], v[3]]))
            .collect();
        let refused = |code| Ok(Some(Err(Refused { id, code })));
        if object.get("v") != Some(&Value::from(1)) || !only(object, &["language", "samples"]) {
            return refused("invalid_request");
        }
        let Some(language) = object.get("language").and_then(Value::as_str) else {
            return refused("invalid_request");
        };
        return Ok(Some(Ok(Request {
            id,
            command: Command::Transcribe {
                language: language.to_owned(),
                pcm,
            },
        })));
    }
    let refused = Ok(Some(Err(Refused {
        id,
        code: "invalid_request",
    })));
    if object.get("v") != Some(&Value::from(1)) {
        return refused;
    }
    let command = match kind {
        "load" if only(object, &["model_path", "head_weights", "head_bias"]) => {
            let Some(model) = object.get("model_path").and_then(path) else {
                return refused;
            };
            let head = match (object.get("head_weights"), object.get("head_bias")) {
                (None, None) => None,
                (Some(w), Some(b)) => match (path(w), path(b)) {
                    (Some(w), Some(b)) => Some((w, b)),
                    _ => return refused,
                },
                _ => return refused,
            };
            Command::Load { model, head }
        }
        "cancel" if only(object, &["target_id"]) => {
            let Some(target) = object
                .get("target_id")
                .and_then(Value::as_str)
                .and_then(self::id)
            else {
                return refused;
            };
            Command::Cancel { target }
        }
        "shutdown" if only(object, &[]) => Command::Shutdown,
        _ => return refused,
    };
    Ok(Some(Ok(Request { id, command })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Result<Option<Result<Request, Refused>>, Fatal> {
        read(&mut std::io::Cursor::new(bytes.to_vec()), 4)
    }

    #[test]
    fn transcribe_reads_its_binary_frame_and_leaves_the_next_line() {
        let mut input =
            b"{\"v\":1,\"type\":\"transcribe\",\"id\":\"7\",\"language\":\"en\",\"samples\":2}\n"
                .to_vec();
        input.extend(0.5f32.to_le_bytes());
        input.extend((-1.0f32).to_le_bytes());
        input.extend(b"{\"v\":1,\"type\":\"shutdown\",\"id\":\"8\"}\n");
        let mut reader = std::io::Cursor::new(input);
        let first = read(&mut reader, 4).unwrap().unwrap().unwrap();
        assert_eq!(
            first,
            Request {
                id: 7,
                command: Command::Transcribe {
                    language: "en".into(),
                    pcm: vec![0.5, -1.0]
                }
            }
        );
        let second = read(&mut reader, 4).unwrap().unwrap().unwrap();
        assert_eq!(second.command, Command::Shutdown);
        assert_eq!(read(&mut reader, 4).unwrap(), None);
    }

    #[test]
    fn an_oversized_or_truncated_frame_is_fatal() {
        assert_eq!(
            parse(b"{\"v\":1,\"type\":\"transcribe\",\"id\":\"1\",\"language\":\"en\",\"samples\":5}\n"),
            Err(Fatal)
        );
        assert_eq!(
            parse(b"{\"v\":1,\"type\":\"transcribe\",\"id\":\"1\",\"language\":\"en\",\"samples\":2}\n\0\0"),
            Err(Fatal)
        );
    }

    #[test]
    fn ids_are_canonical_positive_decimals() {
        assert_eq!(id("12"), Some(12));
        for bad in ["0", "012", "", "-1", "1a", "99999999999999999999"] {
            assert_eq!(id(bad), None, "{bad}");
        }
        assert_eq!(
            parse(b"{\"v\":1,\"type\":\"shutdown\",\"id\":\"01\"}\n"),
            Err(Fatal)
        );
    }

    #[test]
    fn unknown_fields_and_relative_paths_are_refused_without_losing_sync() {
        let refused = |bytes: &[u8]| parse(bytes).unwrap().unwrap().unwrap_err().code;
        assert_eq!(
            refused(b"{\"v\":1,\"type\":\"shutdown\",\"id\":\"3\",\"x\":1}\n"),
            "invalid_request"
        );
        assert_eq!(
            refused(b"{\"v\":1,\"type\":\"load\",\"id\":\"3\",\"model_path\":\"m.gguf\"}\n"),
            "invalid_request"
        );
        assert_eq!(
            refused(b"{\"v\":1,\"type\":\"load\",\"id\":\"3\",\"model_path\":\"/m\",\"head_weights\":\"/w\"}\n"),
            "invalid_request"
        );
        assert_eq!(
            refused(b"{\"v\":2,\"type\":\"shutdown\",\"id\":\"3\"}\n"),
            "invalid_request"
        );
        assert_eq!(
            refused(b"{\"v\":1,\"type\":\"status\",\"id\":\"3\"}\n"),
            "invalid_request"
        );
    }

    #[test]
    fn a_line_without_an_id_or_past_the_limit_is_fatal() {
        assert_eq!(parse(b"{\"v\":1,\"type\":\"shutdown\"}\n"), Err(Fatal));
        assert_eq!(parse(b"not json\n"), Err(Fatal));
        let mut long = vec![b' '; LINE_LIMIT + 1];
        long.push(b'\n');
        assert_eq!(parse(&long), Err(Fatal));
        assert_eq!(parse(b"{\"v\":1"), Err(Fatal));
    }
}

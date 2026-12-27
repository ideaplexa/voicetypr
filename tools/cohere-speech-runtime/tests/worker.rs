//! Drives the real `cohere-worker` binary over its pipes.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const TYPES: [&str; 9] = [
    "ready",
    "loaded",
    "first_token",
    "result",
    "error",
    "cancel_ack",
    "cancelled",
    "bye",
    "fatal",
];

/// What this build's `ready` line must name.
fn expected_backend() -> Option<&'static str> {
    let cpu_forced = std::env::var("VT_COHERE_BACKEND").is_ok_and(|v| v == "cpu");
    if cfg!(feature = "metal") && !cpu_forced {
        Some("metal")
    } else if cfg!(feature = "cpu") {
        Some("cpu")
    } else {
        None
    }
}

struct Worker {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Vec<u8>>,
    next: u64,
}

impl Worker {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_cohere-worker"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout: ChildStdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = Vec::new();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let stdin = child.stdin.take();
        let mut worker = Self {
            child,
            stdin,
            lines,
            next: 0,
        };
        let ready = worker.next_line(Duration::from_secs(10));
        assert_eq!(ready["type"], "ready");
        assert_eq!(ready["backend"], json!(expected_backend()));
        worker
    }

    /// Every stdout line must be one protocol object: JSON, `v:1`, a known type.
    fn next_line(&mut self, timeout: Duration) -> Value {
        let line = self.lines.recv_timeout(timeout).expect("worker line");
        assert_eq!(line.last(), Some(&b'\n'));
        let value: Value = serde_json::from_slice(&line).expect("stdout line is JSON");
        assert_eq!(value["v"], 1, "stdout line without v:1");
        let kind = value["type"].as_str().expect("type");
        assert!(TYPES.contains(&kind), "unknown stdout line type {kind}");
        value
    }

    fn send(&mut self, mut request: Value, frame: &[u8]) -> String {
        self.next += 1;
        let id = self.next.to_string();
        request["v"] = json!(1);
        request["id"] = json!(id);
        let stdin = self.stdin.as_mut().unwrap();
        let mut bytes = serde_json::to_vec(&request).unwrap();
        bytes.push(b'\n');
        bytes.extend_from_slice(frame);
        stdin.write_all(&bytes).unwrap();
        stdin.flush().unwrap();
        id
    }

    fn wait_exit(&mut self, timeout: Duration) -> Option<i32> {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Some(status.code().unwrap_or(-1));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn frame(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[test]
fn worker_never_writes_non_protocol_stdout() {
    let mut w = Worker::start();
    let id = w.send(
        json!({"type": "transcribe", "language": "en", "samples": 2}),
        &frame(&[0.0, 0.0]),
    );
    let refused = w.next_line(Duration::from_secs(5));
    assert_eq!(
        (refused["id"].as_str(), refused["code"].as_str()),
        (Some(id.as_str()), Some("model_not_loaded"))
    );
    let id = w.send(
        json!({"type": "load", "model_path": "/nonexistent/nano-decoder-q4.gguf"}),
        &[],
    );
    let failed = w.next_line(Duration::from_secs(30));
    assert_eq!(failed["id"], json!(id));
    assert_eq!(failed["type"], "error");
    assert!(
        !failed.to_string().contains("nonexistent"),
        "a path reached stdout"
    );
    let id = w.send(json!({"type": "cancel", "target_id": "99"}), &[]);
    let ack = w.next_line(Duration::from_secs(5));
    assert_eq!(
        (ack["id"].clone(), ack["draining"].clone()),
        (json!(id), json!(false))
    );
    w.send(json!({"type": "nope"}), &[]);
    assert_eq!(
        w.next_line(Duration::from_secs(5))["code"],
        "invalid_request"
    );
    w.send(json!({"type": "shutdown"}), &[]);
    assert_eq!(w.next_line(Duration::from_secs(5))["type"], "bye");
    assert_eq!(w.wait_exit(Duration::from_secs(5)), Some(0));
    let mut rest = Vec::new();
    while let Ok(line) = w.lines.recv_timeout(Duration::from_millis(200)) {
        rest.extend(line);
    }
    assert!(rest.is_empty(), "bytes after bye");
}

#[test]
fn worker_exits_when_its_stdin_closes() {
    let mut w = Worker::start();
    drop(w.stdin.take());
    assert_eq!(w.wait_exit(Duration::from_secs(2)), Some(0));
    // Stdin already at EOF: `ready` still goes out before the exit.
    for _ in 0..20 {
        let out = Command::new(env!("CARGO_BIN_EXE_cohere-worker"))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        let ready: Value = serde_json::from_slice(&out.stdout).expect("one ready line");
        assert_eq!(ready["type"], "ready");
    }
}

#[test]
fn a_protocol_violation_is_fatal_and_exits() {
    let mut w = Worker::start();
    w.stdin.as_mut().unwrap().write_all(b"not json\n").unwrap();
    assert_eq!(w.next_line(Duration::from_secs(5))["type"], "fatal");
    assert_eq!(w.wait_exit(Duration::from_secs(2)), Some(65));
}

fn real_model() -> Option<(PathBuf, PathBuf)> {
    Some((
        PathBuf::from(std::env::var_os("VT_NANO_MODEL")?),
        PathBuf::from(std::env::var_os("VT_NANO_CLIPS")?),
    ))
}

fn read_clip(path: PathBuf) -> Vec<u8> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

/// With the side-loaded model (see tests/golden.rs for the variables): a real
/// take keeps stdout clean; a cancel sent before or after the first token is
/// acknowledged within 100 ms, a running take then ends `cancelled`, and the
/// worker stays usable.
#[test]
#[ignore = "needs the side-loaded Nano model and FLEURS clips"]
fn real_takes_keep_stdout_clean_and_cancel_acks_within_100ms() {
    let (model, clips) = real_model().expect("VT_NANO_MODEL and VT_NANO_CLIPS");
    let mut w = Worker::start();
    w.send(
        json!({
            "type": "load",
            "model_path": model.join("nano-decoder-q4.gguf"),
            "head_weights": model.join("drafter-v1/ctc_head_w_f16_16385x1024.bin"),
            "head_bias": model.join("drafter-v1/ctc_head_b_f32_16385.bin"),
        }),
        &[],
    );
    let loaded = w.next_line(Duration::from_secs(120));
    assert_eq!(
        (loaded["type"].clone(), loaded["spec"].clone()),
        (json!("loaded"), json!(expected_backend() == Some("metal")))
    );
    let pcm = read_clip(clips.join("ja_jp/17808260654685775088.f32le"));
    let samples = json!(pcm.len() / 4);
    w.send(
        json!({"type": "transcribe", "language": "ja", "samples": samples}),
        &pcm,
    );
    assert_eq!(w.next_line(Duration::from_secs(30))["type"], "first_token");
    assert_eq!(w.next_line(Duration::from_secs(30))["type"], "result");
    let mut worst = Duration::ZERO;
    let mut drained = 0;
    // Half the cancels land while the frontend or encoder runs, half after
    // the first token, inside the decoder (or just after the result).
    for round in 0..6 {
        let take = w.send(
            json!({"type": "transcribe", "language": "ja", "samples": samples}),
            &pcm,
        );
        if round % 2 == 1 {
            assert_eq!(w.next_line(Duration::from_secs(30))["type"], "first_token");
        }
        let sent = Instant::now();
        let cancel = w.send(json!({"type": "cancel", "target_id": take}), &[]);
        let mut finished = false;
        let ack = loop {
            let line = w.next_line(Duration::from_secs(5));
            if line["id"] == json!(cancel) {
                break line;
            }
            assert_eq!(line["id"], json!(take));
            finished |= line["type"] == "result";
        };
        worst = worst.max(sent.elapsed());
        assert_eq!(ack["type"], "cancel_ack");
        if ack["draining"] == true {
            let end = w.next_line(Duration::from_secs(30));
            assert_eq!(
                (end["type"].clone(), end["id"].clone()),
                (json!("cancelled"), json!(take))
            );
            drained += 1;
        } else {
            assert!(
                finished,
                "a cancel that found nothing running must follow the result"
            );
        }
    }
    assert!(drained >= 3, "too few cancels landed while the take ran");
    assert!(
        worst < Duration::from_millis(100),
        "cancel ack took {worst:?}"
    );
    let again = w.send(
        json!({"type": "transcribe", "language": "ja", "samples": samples}),
        &pcm,
    );
    assert_eq!(w.next_line(Duration::from_secs(30))["type"], "first_token");
    let result = w.next_line(Duration::from_secs(30));
    assert_eq!(
        (result["type"].clone(), result["id"].clone()),
        (json!("result"), json!(again))
    );
}

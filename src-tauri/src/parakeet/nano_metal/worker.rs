//! Client for the `cohere-worker` child (protocol in
//! tools/cohere-speech-runtime/README.md). Stderr is discarded; protocol
//! lines are never logged.

use std::borrow::Cow;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;
use tokio::time::{timeout, Instant};

use super::platform::Backend;

pub(super) const READY_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const LOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// A cancel the worker does not acknowledge within this is a hung worker.
pub(super) const CANCEL_ACK: Duration = Duration::from_millis(100);
const CANCEL_DRAIN: Duration = Duration::from_millis(500);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);
/// A killed worker is waited for this long; past it the drop reaps it.
const KILL_WAIT: Duration = Duration::from_secs(1);
const CANCEL_POLL: Duration = Duration::from_millis(50);
const MAX_LINE: usize = 1 << 20;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Stats {
    pub frames: u64,
    pub tokens: u64,
    pub passes: u64,
    pub accepted: u64,
    pub spec: bool,
    pub encode_us: u64,
    pub decode_us: u64,
}

#[derive(Debug)]
pub(super) struct Output {
    pub text: String,
    pub stats: Stats,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Failure {
    /// The worker refused or failed the take with a protocol error code.
    Error {
        code: String,
        first_token: bool,
    },
    /// The process died, hung or broke the protocol; it has been killed.
    Lost {
        first_token: bool,
    },
    Cancelled,
}

impl Failure {
    pub(super) fn first_token(&self) -> bool {
        match self {
            Self::Error { first_token, .. } | Self::Lost { first_token } => *first_token,
            Self::Cancelled => false,
        }
    }
}

pub(super) struct Worker {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<Value>,
    next: u64,
    take_timeout: Duration,
    /// Killed by us: never reused, even if the kernel has not let it go yet.
    killed: bool,
}

/// View `f32` PCM samples as IEEE-754 little-endian bytes with zero allocation
/// and zero copy on little-endian targets (x86_64, aarch64).
fn pcm_f32_le_bytes(pcm: &[f32]) -> Cow<'_, [u8]> {
    #[cfg(target_endian = "little")]
    {
        // SAFETY: `f32` has no padding, `u8` has alignment 1 and accepts all bit
        // patterns, and on little-endian targets `f32` is already in LE byte order.
        let bytes = unsafe {
            std::slice::from_raw_parts(pcm.as_ptr().cast::<u8>(), std::mem::size_of_val(pcm))
        };
        Cow::Borrowed(bytes)
    }
    #[cfg(not(target_endian = "little"))]
    {
        let mut bytes = Vec::with_capacity(std::mem::size_of_val(pcm));
        for &sample in pcm {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        Cow::Owned(bytes)
    }
}

impl Worker {
    /// Starts the child and waits for `ready` with exactly `backend`.
    pub(super) async fn spawn(program: &Path, backend: Backend) -> Option<Self> {
        let mut command = Command::new(program);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // CREATE_NO_WINDOW: no console flashes over the user's app.
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut child = command.spawn().ok()?;
        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        let (tx, lines) = mpsc::channel(64);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                line.clear();
                match (&mut reader)
                    .take(MAX_LINE as u64 + 1)
                    .read_until(b'\n', &mut line)
                    .await
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) if line.len() > MAX_LINE || line.last() != Some(&b'\n') => break,
                    Ok(_) => match serde_json::from_slice::<Value>(&line) {
                        Ok(value) if value["v"] == 1 => {
                            if tx.send(value).await.is_err() {
                                break;
                            }
                        }
                        _ => break,
                    },
                }
            }
        });
        let mut worker = Self {
            child,
            stdin,
            lines,
            next: 0,
            take_timeout: backend.take_timeout(),
            killed: false,
        };
        let ready = timeout(READY_TIMEOUT, worker.lines.recv())
            .await
            .ok()
            .flatten();
        if ready.is_some_and(|r| r["type"] == "ready" && r["backend"] == backend.name()) {
            Some(worker)
        } else {
            worker.kill().await;
            None
        }
    }

    /// Writes one request. A worker that stops reading stdin fails the write
    /// at `deadline`; the stream is then out of step and the caller kills it.
    async fn send(
        &mut self,
        mut request: Value,
        frame: &[u8],
        deadline: Instant,
    ) -> std::io::Result<String> {
        self.next += 1;
        let id = self.next.to_string();
        request["v"] = json!(1);
        request["id"] = json!(id);
        let mut bytes = serde_json::to_vec(&request)?;
        bytes.push(b'\n');
        let stdin = &mut self.stdin;
        let write = async {
            stdin.write_all(&bytes).await?;
            if !frame.is_empty() {
                stdin.write_all(frame).await?;
            }
            stdin.flush().await
        };
        tokio::time::timeout_at(deadline, write)
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        Ok(id)
    }

    /// Next line for `id`; `None` when the worker is gone or the deadline passed.
    async fn line_for(&mut self, id: &str, deadline: Instant) -> Option<Value> {
        loop {
            let line = tokio::time::timeout_at(deadline, self.lines.recv())
                .await
                .ok()??;
            if line["id"] == id {
                return Some(line);
            }
            if line["type"] == "fatal" {
                return None;
            }
        }
    }

    /// Loads the admitted files; `Some(spec)` reports whether the draft head loaded.
    pub(super) async fn load(
        &mut self,
        model: &Path,
        head: Option<(&Path, &Path)>,
    ) -> Option<bool> {
        let mut request = json!({"type": "load", "model_path": model});
        if let Some((weights, bias)) = head {
            request["head_weights"] = json!(weights);
            request["head_bias"] = json!(bias);
        }
        let deadline = Instant::now() + LOAD_TIMEOUT;
        let id = self.send(request, &[], deadline).await.ok()?;
        let line = self.line_for(&id, deadline).await?;
        (line["type"] == "loaded").then(|| line["spec"] == true)
    }

    pub(super) async fn transcribe(
        &mut self,
        pcm: &[f32],
        language: &str,
        stop: impl Fn() -> bool,
    ) -> Result<Output, Failure> {
        let frame = pcm_f32_le_bytes(pcm);
        let request = json!({"type": "transcribe", "language": language, "samples": pcm.len()});
        let lost = |first_token| Failure::Lost { first_token };
        let deadline = Instant::now() + self.take_timeout;
        // A stop while the frame is still going in gives the worker
        // `CANCEL_DRAIN` to take the rest before it is killed.
        let mut give_up = deadline;
        let sent = {
            let send = self.send(request, &frame, deadline);
            tokio::pin!(send);
            let mut poll = tokio::time::interval(CANCEL_POLL);
            poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            poll.tick().await;
            loop {
                tokio::select! {
                    sent = &mut send => break sent.ok(),
                    _ = poll.tick() => {
                        let now = Instant::now();
                        if now >= give_up {
                            break None;
                        }
                        if stop() {
                            give_up = give_up.min(now + CANCEL_DRAIN);
                        }
                    }
                }
            }
        };
        drop(frame);
        let Some(id) = sent else {
            self.kill().await;
            return Err(if stop() {
                Failure::Cancelled
            } else {
                lost(false)
            });
        };
        let mut first_token = false;
        let mut poll = tokio::time::interval(CANCEL_POLL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        poll.tick().await;
        let deadline_sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(deadline_sleep);
        loop {
            if stop() {
                return Err(self.cancel(&id).await);
            }
            let line = tokio::select! {
                biased;
                line = self.lines.recv() => match line {
                    Some(line) => line,
                    None => return Err(lost(first_token)),
                },
                () = &mut deadline_sleep => return Err(lost(first_token)),
                _ = poll.tick() => continue,
            };
            if line["type"] == "fatal" {
                return Err(lost(first_token));
            }
            if line["id"] != id.as_str() {
                continue;
            }
            match line["type"].as_str() {
                Some("first_token") => first_token = true,
                Some("result") => {
                    let Some(text) = line["text"].as_str() else {
                        return Err(lost(first_token));
                    };
                    let s = &line["stats"];
                    let n = |k: &str| s[k].as_u64().unwrap_or(0);
                    return Ok(Output {
                        text: text.to_owned(),
                        stats: Stats {
                            frames: n("frames"),
                            tokens: n("tokens"),
                            passes: n("passes"),
                            accepted: n("accepted"),
                            spec: s["spec"] == true,
                            encode_us: n("encode_us"),
                            decode_us: n("decode_us"),
                        },
                    });
                }
                Some("error") => {
                    return Err(Failure::Error {
                        code: line["code"].as_str().unwrap_or("decode_failed").to_owned(),
                        first_token: first_token || line["first_token"] == true,
                    })
                }
                Some("cancelled") => return Err(Failure::Cancelled),
                _ => return Err(lost(first_token)),
            }
        }
    }

    /// Asks the worker to drop the take. Without an acknowledgement inside
    /// `CANCEL_ACK`, or a drained take inside `CANCEL_DRAIN`, it is killed.
    async fn cancel(&mut self, target: &str) -> Failure {
        let sent = self
            .send(
                json!({"type": "cancel", "target_id": target}),
                &[],
                Instant::now() + CANCEL_ACK,
            )
            .await;
        let Ok(id) = sent else {
            self.kill().await;
            return Failure::Cancelled;
        };
        let ack = self.line_for(&id, Instant::now() + CANCEL_ACK).await;
        let drained = match ack {
            Some(ack) if ack["type"] == "cancel_ack" => {
                ack["draining"] != true
                    || self
                        .line_for(target, Instant::now() + CANCEL_DRAIN)
                        .await
                        .is_some_and(|end| {
                            matches!(end["type"].as_str(), Some("cancelled" | "result" | "error"))
                        })
            }
            _ => false,
        };
        if !drained {
            self.kill().await;
        }
        Failure::Cancelled
    }

    pub(super) fn alive(&mut self) -> bool {
        !self.killed && matches!(self.child.try_wait(), Ok(None))
    }

    pub(super) async fn kill(&mut self) {
        self.killed = true;
        let _ = self.child.start_kill();
        let _ = timeout(KILL_WAIT, self.child.wait()).await;
    }

    /// Asks for `bye` and waits briefly for the exit; kills the child otherwise.
    pub(super) async fn shutdown(mut self) {
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        if self
            .send(json!({"type": "shutdown"}), &[], deadline)
            .await
            .is_ok()
            && tokio::time::timeout_at(deadline, self.child.wait())
                .await
                .is_ok()
        {
            return;
        }
        self.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::pcm_f32_le_bytes;

    #[test]
    fn pcm_f32_le_bytes_matches_explicit_le_encoding() {
        let samples = [-1.0_f32, -0.25, 0.0, 0.125, 0.5, 1.0];
        let expected: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
        let actual = pcm_f32_le_bytes(&samples);
        assert_eq!(actual.as_ref(), expected.as_slice());
        #[cfg(target_endian = "little")]
        assert!(matches!(actual, std::borrow::Cow::Borrowed(_)));
    }
}

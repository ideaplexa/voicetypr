//! `cohere-worker`: Cohere Transcribe 2 Nano on Metal as a warm child process.
//! The wire protocol is in README.md. Stdout carries protocol lines only: the
//! original descriptor is kept for the writer thread and descriptor 1 is
//! pointed at stderr before any native code runs.

mod protocol;

use cohere_speech_runtime::{Decode, Failure, Runtime, MAX_SAMPLES};
use protocol::{Command, Fatal, Refused, Request};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::os::fd::{FromRawFd, RawFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

extern "C" {
    fn dup(fd: i32) -> i32;
    fn dup2(old: i32, new: i32) -> i32;
    fn _exit(code: i32) -> !;
}

/// Leaves without running C++ static destructors, so no Metal teardown races
/// the exit; the OS reclaims the GPU allocations.
fn leave(code: i32) -> ! {
    unsafe { _exit(code) }
}

const OUTPUT_QUEUE: usize = 64;
const EXIT_PROTOCOL: i32 = 65;
const EXIT_OUTPUT: i32 = 74;
const EXIT_INTERNAL: i32 = 70;

struct Line {
    bytes: Vec<u8>,
    exit: Option<i32>,
}

struct Active {
    id: u64,
    cancel: Arc<AtomicU32>,
    abandoned: bool,
}

#[derive(Default)]
struct State {
    active: Option<Active>,
    loaded: bool,
    high: u64,
    closing: bool,
}

struct Shared {
    state: Mutex<State>,
    out: SyncSender<Line>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|_| leave(EXIT_INTERNAL))
    }

    fn emit(&self, id: Option<u64>, mut value: Value, exit: Option<i32>) {
        value["v"] = json!(1);
        if let Some(id) = id {
            value["id"] = json!(id.to_string());
        }
        let mut bytes = serde_json::to_vec(&value).unwrap_or_else(|_| leave(EXIT_INTERNAL));
        bytes.push(b'\n');
        if self.out.try_send(Line { bytes, exit }).is_err() {
            leave(EXIT_OUTPUT)
        }
    }

    /// Publishes a heavy operation's terminal line unless a cancel won first.
    fn finish(&self, id: u64, value: Value, loaded: Option<bool>) -> bool {
        let mut state = self.lock();
        let abandoned = state
            .active
            .as_ref()
            .is_some_and(|a| a.id == id && a.abandoned);
        if let Some(loaded) = loaded {
            state.loaded = loaded && !abandoned;
        }
        state.active = None;
        let value = if abandoned {
            json!({"type": "cancelled"})
        } else {
            value
        };
        self.emit(Some(id), value, None);
        abandoned
    }
}

enum Work {
    Load {
        id: u64,
        model: PathBuf,
        head: Option<(PathBuf, PathBuf)>,
    },
    Transcribe {
        id: u64,
        language: String,
        pcm: Vec<f32>,
        cancel: Arc<AtomicU32>,
    },
}

fn error(code: &str, first_token: bool) -> Value {
    json!({"type": "error", "code": code, "first_token": first_token})
}

fn engine(shared: Arc<Shared>, work: Receiver<Work>) {
    let mut runtime: Option<Runtime> = None;
    for job in work {
        match job {
            Work::Load { id, model, head } => {
                let start = Instant::now();
                let loaded = std::panic::catch_unwind(|| -> Result<Runtime, Failure> {
                    let mut runtime = Runtime::load(
                        &model,
                        head.as_ref().map(|(w, b)| (w.as_path(), b.as_path())),
                    )?;
                    runtime.warm()?;
                    Ok(runtime)
                })
                // As in a take: after a panic the runtime's state is unknown.
                .unwrap_or_else(|_| leave(EXIT_INTERNAL));
                let value = match &loaded {
                    Ok(r) => json!({
                        "type": "loaded",
                        "spec": r.spec(),
                        "load_us": start.elapsed().as_micros() as u64,
                    }),
                    Err(f) => error(f.code(), false),
                };
                runtime = loaded.ok();
                if shared.finish(id, value, Some(runtime.is_some())) {
                    runtime = None;
                }
            }
            Work::Transcribe {
                id,
                language,
                pcm,
                cancel,
            } => {
                let Some(rt) = runtime.as_mut() else {
                    shared.finish(id, error("model_not_loaded", false), None);
                    continue;
                };
                let start = Instant::now();
                let first = shared.clone();
                let mut on_first_token = move || {
                    let state = first.lock();
                    if state
                        .active
                        .as_ref()
                        .is_some_and(|a| a.id == id && !a.abandoned)
                    {
                        first.emit(Some(id), json!({"type": "first_token"}), None);
                    }
                };
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    rt.transcribe(&pcm, &language, Decode::Auto, &cancel, &mut on_first_token)
                }));
                drop(pcm);
                let value = match outcome {
                    Ok(Ok(take)) => json!({
                        "type": "result",
                        "text": take.text,
                        "stats": {
                            "frames": take.stats.frames,
                            "tokens": take.stats.tokens,
                            "passes": take.stats.passes,
                            "accepted": take.stats.accepted,
                            "spec": take.stats.spec != 0,
                            "frontend_us": take.frontend_us,
                            "encode_us": take.stats.encode_us,
                            "decode_us": take.stats.decode_us,
                            "total_us": start.elapsed().as_micros() as u64,
                        },
                    }),
                    Ok(Err(e)) => error(e.failure.code(), e.first_token),
                    // The runtime's state is unknown after a panic: exit, so the
                    // app sees a lost worker rather than a loaded one that fails.
                    Err(_) => leave(EXIT_INTERNAL),
                };
                shared.finish(id, value, None);
            }
        }
    }
}

fn admit(shared: &Shared, work: &SyncSender<Work>, request: Request) {
    let mut state = shared.lock();
    let Request { id, command } = request;
    match command {
        Command::Cancel { target } => {
            let draining = match state.active.as_mut().filter(|a| a.id == target) {
                Some(active) => {
                    active.abandoned = true;
                    active.cancel.store(1, Ordering::Release);
                    true
                }
                None => false,
            };
            shared.emit(
                Some(id),
                json!({"type": "cancel_ack", "target_id": target.to_string(), "draining": draining}),
                None,
            );
        }
        Command::Shutdown => {
            state.closing = true;
            if let Some(active) = state.active.as_mut() {
                active.abandoned = true;
                active.cancel.store(1, Ordering::Release);
            }
            shared.emit(Some(id), json!({"type": "bye"}), Some(0));
        }
        command => {
            let refusal = if state.closing {
                Some("shutting_down")
            } else if state.active.is_some() {
                Some("busy")
            } else {
                match &command {
                    Command::Load { .. } if state.loaded => Some("model_loaded"),
                    Command::Transcribe { .. } if !state.loaded => Some("model_not_loaded"),
                    _ => None,
                }
            };
            if let Some(code) = refusal {
                shared.emit(Some(id), error(code, false), None);
                return;
            }
            let cancel = Arc::new(AtomicU32::new(0));
            let job = match command {
                Command::Load { model, head } => Work::Load { id, model, head },
                Command::Transcribe { language, pcm } => Work::Transcribe {
                    id,
                    language,
                    pcm,
                    cancel: cancel.clone(),
                },
                Command::Cancel { .. } | Command::Shutdown => unreachable!(),
            };
            state.active = Some(Active {
                id,
                cancel,
                abandoned: false,
            });
            if work.try_send(job).is_err() {
                leave(EXIT_INTERNAL)
            }
        }
    }
}

fn protocol_stdout() -> File {
    let fd: RawFd = unsafe { dup(1) };
    if fd < 0 || unsafe { dup2(2, 1) } < 0 {
        leave(EXIT_OUTPUT)
    }
    unsafe { File::from_raw_fd(fd) }
}

fn worker_id() -> String {
    let mut random = [0u8; 8];
    if File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut random))
        .is_err()
    {
        leave(EXIT_INTERNAL)
    }
    random.iter().map(|v| format!("{v:02x}")).collect()
}

fn main() {
    let mut output = protocol_stdout();
    let (out, lines) = mpsc::sync_channel::<Line>(OUTPUT_QUEUE);
    std::thread::spawn(move || {
        for line in lines {
            if output
                .write_all(&line.bytes)
                .and_then(|_| output.flush())
                .is_err()
            {
                leave(EXIT_OUTPUT)
            }
            if let Some(code) = line.exit {
                leave(code)
            }
        }
    });
    let shared = Arc::new(Shared {
        state: Mutex::new(State::default()),
        out,
    });
    shared.emit(
        None,
        json!({
            "type": "ready",
            "protocol": 1,
            "worker_id": worker_id(),
            "backend": cohere_speech_runtime::native_available().then_some("metal"),
        }),
        None,
    );
    let (work, jobs) = mpsc::sync_channel(1);
    let native = shared.clone();
    std::thread::spawn(move || engine(native, jobs));
    let mut input = BufReader::with_capacity(1 << 16, std::io::stdin().lock());
    loop {
        match protocol::read(&mut input, MAX_SAMPLES) {
            Ok(None) => {
                // EOF: the app is gone. Exit after the lines already queued.
                if shared
                    .out
                    .try_send(Line {
                        bytes: Vec::new(),
                        exit: Some(0),
                    })
                    .is_err()
                {
                    leave(0)
                }
                park();
            }
            Ok(Some(request)) => {
                let id = match &request {
                    Ok(r) => r.id,
                    Err(r) => r.id,
                };
                {
                    let mut state = shared.lock();
                    if id <= state.high {
                        drop(state);
                        shared.emit(
                            None,
                            json!({"type": "fatal", "code": "invalid_request"}),
                            Some(EXIT_PROTOCOL),
                        );
                        park();
                    }
                    state.high = id;
                }
                match request {
                    Ok(request) => {
                        let shutdown = matches!(request.command, Command::Shutdown);
                        admit(&shared, &work, request);
                        if shutdown {
                            park();
                        }
                    }
                    Err(Refused { id, code }) => shared.emit(Some(id), error(code, false), None),
                }
            }
            Err(Fatal) => {
                shared.emit(
                    None,
                    json!({"type": "fatal", "code": "invalid_request"}),
                    Some(EXIT_PROTOCOL),
                );
                park();
            }
        }
    }
}

/// Waits for the writer to publish a terminal line and exit the process.
fn park() -> ! {
    loop {
        std::thread::park();
    }
}

//! `voicetypr dictate take`: a file played as the microphone through the
//! running app's own start, stop and transcription path, headless (see
//! `recording::headless`). The command line decodes the file and sends the
//! samples on the reply connection, so the app never opens a path it was given.
//! The app answers "send" (or a refusal) before it reads any samples, then one
//! line with the take's text, engine and stage timings.
//! It logs the take id and outcome kind only.
use super::{reply_line, Reply};
use crate::audio::file_feed::{FileFeed, FEED_RATE};
use crate::commands::audio::RecorderState;
use crate::recording::{headless, start_source::StartSource};
use crate::{AppState, RecordingState};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

/// The longest take the app accepts.
pub(crate) const MAX_TAKE: Duration = Duration::from_secs(15 * 60);
/// After the stop, how long a take may take to settle before it is cancelled,
/// on top of the take's own length.
pub(crate) const SETTLE_TIMEOUT: Duration = Duration::from_secs(120);
const RECEIVE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_HEADER_BYTES: u64 = 4096;
const POLL: Duration = Duration::from_millis(10);
pub(crate) const TAKE: &str = "take";
/// The app's go-ahead for the samples; anything else on that line is a refusal.
pub(crate) const SEND: &str = "send";
/// One take is received or run at a time.
static BUSY: AtomicBool = AtomicBool::new(false);

/// The line the command line sends after the app accepted, then
/// `samples` little-endian f32 mono samples at [`FEED_RATE`].
#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct TakeRequest {
    pub samples: u64,
    pub engine: Option<String>,
    pub model: Option<String>,
    pub cancel_after_ms: Option<u64>,
    pub tail_ms: u64,
    pub stall_ms: Option<u64>,
    #[serde(default)]
    pub faults: headless::Faults,
    #[serde(default)]
    pub persist: bool,
}

impl TakeRequest {
    fn admissible(&self) -> bool {
        let max_ms = MAX_TAKE.as_millis() as u64;
        self.samples > 0
            && self.samples <= MAX_TAKE.as_secs() * u64::from(FEED_RATE)
            && self.tail_ms <= max_ms
            && self.cancel_after_ms.is_none_or(|ms| ms <= max_ms)
            && self.stall_ms.is_none_or(|ms| ms <= max_ms)
    }
}

/// How a take ended, as the command line reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Ended {
    /// The take returned text.
    Text,
    /// The take settled without text (nothing heard, a failure, a refusal).
    NoText,
    /// Cancelled as the command asked.
    Cancelled,
    /// It did not settle in time and was cancelled.
    TimedOut,
}

pub(crate) fn take_line(token: &str, result: &serde_json::Value) -> String {
    format!("{token} {TAKE} {result}\n")
}

pub(crate) fn send_line(token: &str) -> String {
    format!("{token} {SEND}\n")
}

struct Busy;

impl Busy {
    fn claim() -> Option<Self> {
        (!BUSY.swap(true, Ordering::AcqRel)).then_some(Self)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

/// Serve one take on the connection the command line is waiting on. A refusal
/// is answered before the samples are asked for.
pub(super) async fn serve(app: &AppHandle, stream: &mut TcpStream, token: &str) -> String {
    let Some(_busy) = Busy::claim() else {
        return reply_line(token, Reply::StillFinishing);
    };
    if let Err(reply) = admit(app) {
        return reply_line(token, reply);
    }
    if stream.write_all(send_line(token).as_bytes()).await.is_err() {
        return reply_line(token, Reply::Failed);
    }
    let (request, samples) = match receive(stream).await {
        Some(received) => received,
        None => return reply_line(token, Reply::Failed),
    };
    match run(app, request, samples).await {
        Ok(result) => take_line(token, &result),
        Err(reply) => reply_line(token, reply),
    }
}

/// The app is idle with nothing still finishing.
fn admit(app: &AppHandle) -> Result<(), Reply> {
    let state = app.state::<AppState>();
    match state.get_current_state() {
        RecordingState::Idle | RecordingState::Error => {}
        RecordingState::Starting | RecordingState::Recording => {
            return Err(Reply::AlreadyRecording)
        }
        RecordingState::Stopping | RecordingState::Transcribing => {
            return Err(Reply::StillFinishing)
        }
    }
    if crate::recording::queue::unfinished_takes(&state) > 0 {
        return Err(Reply::StillFinishing);
    }
    Ok(())
}

async fn receive(stream: &mut TcpStream) -> Option<(TakeRequest, Vec<f32>)> {
    let read = async {
        let mut reader = BufReader::new(stream);
        let mut header = String::new();
        (&mut reader)
            .take(MAX_HEADER_BYTES)
            .read_line(&mut header)
            .await
            .ok()?;
        let request: TakeRequest = serde_json::from_str(header.trim_end()).ok()?;
        if !request.admissible() {
            return None;
        }
        let mut bytes = vec![0u8; request.samples as usize * 4];
        reader.read_exact(&mut bytes).await.ok()?;
        let samples = bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .map(|sample| if sample.is_finite() { sample } else { 0.0 })
            .collect();
        Some((request, samples))
    };
    tokio::time::timeout(RECEIVE_TIMEOUT, read)
        .await
        .ok()
        .flatten()
}

async fn run(
    app: &AppHandle,
    request: TakeRequest,
    samples: Vec<f32>,
) -> Result<serde_json::Value, Reply> {
    let state = app.state::<AppState>();
    admit(app)?;
    let feed = FileFeed::new(samples);
    let test_profile = cfg!(debug_assertions) && app.config().identifier == headless::RC_PROFILE;
    let Some(mut armed) = headless::arm(headless::Spec {
        feed: feed.clone(),
        engine: request.engine.clone(),
        model: request.model.clone(),
        stall_ms: request.stall_ms,
        faults: if test_profile {
            request.faults
        } else {
            Default::default()
        },
        persist: test_profile && request.persist,
    }) else {
        return Err(Reply::StillFinishing);
    };
    let wall = Instant::now();
    let (started, shown) =
        crate::outcome::capture(headless::start(crate::commands::audio::start_recording(
            app.clone(),
            app.state::<RecorderState>(),
            Some(StartSource::FileTake),
        )))
        .await;
    headless::disarm();
    let Some(generation) = armed.generation() else {
        if test_profile && request.faults.capture_open {
            let outcomes: Vec<_> = shown.iter().map(headless::kind).collect();
            if outcomes.iter().any(|k| k == "refused.disk_full") {
                return Ok(serde_json::json!({
                    "ended": Ended::NoText,
                    "outcomes": outcomes,
                    "deliveries": 0,
                }));
            }
        }
        let performed = started
            .map(|started| super::app::start_performed(started, state.get_current_state()))
            .map_err(|_| super::app::Failed::Start);
        return Err(super::app::reply_for(performed, &shown));
    };
    if !matches!(started, Ok(true)) {
        // Published, then the start gave up: let the take settle as it does.
        wait_settled(
            app,
            generation,
            &mut armed.settled,
            Instant::now() + SETTLE_TIMEOUT,
        )
        .await;
        let report = headless::release(generation)
            .map(|(report, _)| report)
            .unwrap_or_default();
        log::info!("dictate CLI: take {generation} did not start");
        return Ok(result(Ended::NoText, generation, report, wall));
    }
    let recording_started = Instant::now();
    headless::stage(
        generation,
        "start_ms",
        recording_started.duration_since(wall).as_millis() as u64,
    );

    let cancel_at = request
        .cancel_after_ms
        .map(|ms| recording_started + Duration::from_millis(ms));
    let tail = Duration::from_millis(request.tail_ms);
    let current = || {
        state.get_current_state() == RecordingState::Recording
            && !crate::commands::audio::recording_generation_is_stale(generation)
    };
    let mut played_at = None;
    let mut cancelled = loop {
        if !current() {
            // Stopped elsewhere: a shortcut, Escape, or the long-silence stop.
            break false;
        }
        if cancel_at.is_some_and(|at| Instant::now() >= at) {
            break true;
        }
        if feed.played() {
            let at = *played_at.get_or_insert_with(Instant::now);
            if at.elapsed() >= tail {
                break false;
            }
        }
        tokio::time::sleep(POLL).await;
    };
    let stop_requested = Instant::now();
    if cancelled {
        cancelled = crate::commands::audio::cancel_file_take(app.clone(), generation).await;
    } else if current() {
        let _ = crate::commands::audio::stop_recording_with_mode(
            app.clone(),
            app.state::<RecorderState>(),
            crate::audio::recorder::STOP_POST_ROLL,
            Some(generation),
        )
        .await;
    }
    let audio = Duration::from_millis(request.samples * 1000 / u64::from(FEED_RATE));
    let deadline = stop_requested + SETTLE_TIMEOUT + audio;
    // A cancel due after the stop lands while the take finishes, as Escape
    // during Transcribing does.
    if let Some(at) = cancel_at.filter(|at| !cancelled && *at < deadline) {
        if !wait_settled(app, generation, &mut armed.settled, at).await {
            cancelled = crate::commands::audio::cancel_file_take(app.clone(), generation).await;
        }
    }
    let in_time = wait_settled(app, generation, &mut armed.settled, deadline).await;
    if !in_time {
        if !cancelled {
            crate::commands::audio::cancel_file_take(app.clone(), generation).await;
        }
        wait_settled(
            app,
            generation,
            &mut armed.settled,
            Instant::now() + Duration::from_secs(10),
        )
        .await;
    }
    // A take that has not settled stays headless, so it can never paste or save.
    let report = headless::release(generation)
        .map(|(report, _)| report)
        .unwrap_or_default();
    let ended = match (in_time, cancelled, report.text.is_some()) {
        (false, _, _) => Ended::TimedOut,
        (true, _, true) => Ended::Text,
        (true, true, false) => Ended::Cancelled,
        (true, false, false) => Ended::NoText,
    };
    log::info!("dictate CLI: take {generation} ended {ended:?}");
    Ok(result(ended, generation, report, wall))
}

/// The take left the queue, or never entered it and the app is idle again.
async fn wait_settled(
    app: &AppHandle,
    generation: u64,
    settled: &mut tokio::sync::watch::Receiver<bool>,
    deadline: Instant,
) -> bool {
    let state = app.state::<AppState>();
    loop {
        if *settled.borrow() {
            return true;
        }
        let recording = app
            .state::<RecorderState>()
            .0
            .lock()
            .map(|recorder| recorder.is_recording())
            .unwrap_or(true);
        if matches!(
            state.get_current_state(),
            RecordingState::Idle | RecordingState::Error
        ) && !recording
            && !crate::recording::queue::is_alive(generation)
            && !crate::recording::queue::waits_for_older(generation)
            && crate::recording::queue::unfinished_takes(&state) == 0
        {
            // Ended without a queue ticket (cancelled, or the start failed):
            // nothing else will mark it settled.
            crate::recording::headless::settled(generation);
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        let _ = tokio::time::timeout(POLL, settled.changed()).await;
    }
}

fn result(
    ended: Ended,
    generation: u64,
    report: headless::Report,
    wall: Instant,
) -> serde_json::Value {
    serde_json::json!({
        "ended": ended,
        "take": generation,
        "engine": report.engine,
        "model": report.model,
        "text": report.text,
        "deliveries": report.deliveries,
        "stages": report.stages,
        "outcomes": report.outcomes,
        "preview_events": report.preview_events,
        "wall_ms": wall.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_names_a_bounded_take() {
        let request = TakeRequest {
            samples: u64::from(FEED_RATE),
            engine: Some("whisper".into()),
            tail_ms: 300,
            ..Default::default()
        };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<TakeRequest>(&line).unwrap(), request);
        assert!(request.admissible());
        assert!(!TakeRequest::default().admissible());
        assert!(!TakeRequest {
            samples: MAX_TAKE.as_secs() * u64::from(FEED_RATE) + 1,
            ..Default::default()
        }
        .admissible());
        let too_long = MAX_TAKE.as_millis() as u64 + 1;
        for bad in [
            TakeRequest {
                tail_ms: too_long,
                ..request_of(1)
            },
            TakeRequest {
                cancel_after_ms: Some(u64::MAX),
                ..request_of(1)
            },
            TakeRequest {
                stall_ms: Some(too_long),
                ..request_of(1)
            },
        ] {
            assert!(!bad.admissible(), "{bad:?}");
        }
    }

    fn request_of(samples: u64) -> TakeRequest {
        TakeRequest {
            samples,
            ..Default::default()
        }
    }
}

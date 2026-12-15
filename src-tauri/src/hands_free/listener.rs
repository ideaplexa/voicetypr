//! The listener thread: drains the ring, resamples to 16 kHz, scores Silero
//! windows and feeds the shadow detector. It holds a native VAD lease, so quit
//! drains it with the rest of the VAD work (invariant 5).
use super::capture::{self, Capture};
use super::detector::{self, Blocks, Counts, Detector, PreRoll, RATE};
use crate::audio::resampler::StreamingResampler;
use crate::audio::silero_vad::StreamingVad;
use crate::audio::vad_shadow::NativeLease;
use crate::{AppState, RecordingState};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

const POLL: Duration = Duration::from_millis(20);
const REOPEN_AFTER: Duration = Duration::from_secs(5);
const SAVE_EVERY: Duration = Duration::from_secs(60);
const LOG_EVERY: Duration = Duration::from_secs(600);

/// How a listening session ended. Codes only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Quit,
    VadUnavailable,
}

impl End {
    fn code(self) -> &'static str {
        match self {
            Self::Quit => "quit",
            Self::VadUnavailable => "vad_unavailable",
        }
    }
}

pub(super) fn spawn(app: AppHandle, dir: PathBuf) {
    let Some(lease) = crate::audio::vad_shadow::admit_native() else {
        log::info!("HANDS_FREE_SHADOW not_started reason=vad_admission");
        return;
    };
    let started = std::thread::Builder::new()
        .name("hands-free-shadow".into())
        .spawn(move || {
            log::info!("HANDS_FREE_SHADOW armed");
            let end = run(&app, &dir, lease);
            log::info!("HANDS_FREE_SHADOW ended reason={}", end.code());
        });
    if started.is_err() {
        log::warn!("HANDS_FREE_SHADOW not_started reason=thread");
    }
}

fn stopping() -> bool {
    crate::audio::vad_shadow::native_stopping()
}

/// A real take owns the microphone from its start until its text is out.
fn take_running(app: &AppHandle) -> bool {
    app.try_state::<AppState>().is_some_and(|state| {
        matches!(
            state.get_current_state(),
            RecordingState::Starting
                | RecordingState::Recording
                | RecordingState::Stopping
                | RecordingState::Transcribing
        )
    })
}

fn selected_microphone(app: &AppHandle) -> Option<String> {
    use tauri_plugin_store::StoreExt;
    app.store("settings")
        .ok()?
        .get("selected_microphone")?
        .as_str()
        .map(str::to_owned)
}

/// An open microphone and what turns its audio into 16 kHz.
struct Listening {
    capture: Capture,
    ring: rtrb::Consumer<f32>,
    resampler: Option<StreamingResampler>,
    microphone: Option<String>,
}

fn open(app: &AppHandle, dropped: &Arc<AtomicU64>) -> Result<Listening, &'static str> {
    let microphone = selected_microphone(app);
    let (capture, ring) =
        capture::open(microphone.as_deref(), dropped.clone()).map_err(|error| error.code())?;
    let resampler = match capture.rate {
        RATE => None,
        rate => Some(StreamingResampler::new(rate).map_err(|_| "unsupported_rate")?),
    };
    Ok(Listening {
        capture,
        ring,
        resampler,
        microphone,
    })
}

/// Everything held about the audio so far. Cleared at every gap, so no audio
/// outlives a take, a reconnect or a lost chunk.
struct Stream {
    scratch: Vec<f32>,
    pre_roll: PreRoll,
    blocks: Blocks,
    detector: Detector,
}

impl Stream {
    fn gap(&mut self) {
        self.scratch.clear();
        self.pre_roll.clear();
        self.blocks = Blocks::new();
        self.detector.rearm();
    }
}

fn run(app: &AppHandle, dir: &Path, lease: NativeLease) -> End {
    let Ok(mut vad) = StreamingVad::new() else {
        return End::VadUnavailable;
    };
    let mut counts = load_counts(dir);
    counts.sessions += 1;
    let dropped = Arc::new(AtomicU64::new(0));
    let mut stream = Stream {
        scratch: Vec::new(),
        pre_roll: PreRoll::new(),
        blocks: Blocks::new(),
        detector: Detector::new(),
    };
    let mut listening: Option<Listening> = None;
    let mut reopen_at = Instant::now();
    let mut last_error: Option<&'static str> = None;
    let mut last_tick = Instant::now();
    let mut last_save = Instant::now();
    let mut last_log = Instant::now();
    while !stopping() {
        let now = Instant::now();
        let tick = now.duration_since(last_tick);
        last_tick = now;
        if take_running(app) {
            // Close the shadow microphone for the take; nothing is counted.
            if listening.take().is_some() {
                stream.gap();
            }
            counts.paused_ms += tick.as_millis() as u64;
            std::thread::sleep(POLL);
        } else if let Some(open) = listening.as_mut() {
            if open.capture.failed.load(Ordering::Relaxed) {
                counts.stream_restarts += 1;
                listening = None;
                stream.gap();
                reopen_at = now + REOPEN_AFTER;
                continue;
            }
            let ready = open.ring.slots();
            if ready == 0 {
                std::thread::sleep(POLL);
            } else if let Ok(chunk) = open.ring.read_chunk(ready) {
                // A full ring drops what comes after the audio it holds, so the
                // gap falls after this chunk.
                let lost = dropped.swap(0, Ordering::Relaxed);
                let (first, second) = chunk.as_slices();
                stream.scratch.clear();
                stream.scratch.extend_from_slice(first);
                stream.scratch.extend_from_slice(second);
                chunk.commit_all();
                let samples = match open.resampler.as_mut() {
                    None => std::mem::take(&mut stream.scratch),
                    Some(resampler) => match resampler.push(&stream.scratch) {
                        Ok(samples) => samples,
                        Err(_) => {
                            counts.vad_errors += 1;
                            stream.gap();
                            Vec::new()
                        }
                    },
                };
                stream.pre_roll.push(&samples);
                stream.blocks.push(&samples);
                if open.resampler.is_none() {
                    stream.scratch = samples;
                }
                while !stopping() && !take_running(app) {
                    let Some(block) = stream.blocks.next_block() else {
                        break;
                    };
                    match vad.score(block) {
                        Ok(probabilities) => {
                            for &probability in detector::hop_probabilities(probabilities) {
                                stream.detector.window(probability, &mut counts);
                            }
                        }
                        Err(_) => {
                            counts.vad_errors += 1;
                            stream.detector.rearm();
                        }
                    }
                }
                if lost > 0 {
                    counts.dropped_chunks += lost;
                    stream.gap();
                    if let Some(resampler) = open.resampler.as_mut() {
                        if let Ok(fresh) = StreamingResampler::new(open.capture.rate) {
                            *resampler = fresh;
                        }
                    }
                }
            }
            if last_save.elapsed() >= SAVE_EVERY {
                let moved = selected_microphone(app) != open.microphone;
                if moved {
                    // Follow the dictation microphone when the setting changes.
                    listening = None;
                    stream.gap();
                }
            }
        } else if now >= reopen_at {
            match open(app, &dropped) {
                Ok(opened) => {
                    listening = Some(opened);
                    last_error = None;
                }
                Err(code) => {
                    if last_error != Some(code) {
                        log::info!("HANDS_FREE_SHADOW mic_unavailable reason={code}");
                        last_error = Some(code);
                    }
                    reopen_at = now + REOPEN_AFTER;
                }
            }
        } else {
            std::thread::sleep(POLL);
        }
        if last_save.elapsed() >= SAVE_EVERY {
            save_counts(dir, &counts);
            last_save = Instant::now();
        }
        if last_log.elapsed() >= LOG_EVERY {
            log_counts(&counts);
            last_log = Instant::now();
        }
    }
    // Release native VAD and save the counts (one small file) before the
    // lease, so quit's 250 ms drain never waits on the microphone teardown.
    drop(vad);
    drop(stream);
    save_counts(dir, &counts);
    drop(lease);
    drop(listening);
    log_counts(&counts);
    End::Quit
}

fn log_counts(counts: &Counts) {
    log::info!(
        "HANDS_FREE_SHADOW counts {}",
        serde_json::to_string(counts).unwrap_or_default()
    );
}

pub(crate) fn load_counts(dir: &Path) -> Counts {
    std::fs::read(dir.join(super::COUNTS_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(crate) fn save_counts(dir: &Path, counts: &Counts) {
    let Ok(json) = serde_json::to_vec(counts) else {
        return;
    };
    let path = dir.join(super::COUNTS_FILE);
    let temporary = path.with_extension("json.tmp");
    if std::fs::write(&temporary, json).is_err() || std::fs::rename(&temporary, &path).is_err() {
        log::warn!("HANDS_FREE_SHADOW counts_not_saved");
    }
}

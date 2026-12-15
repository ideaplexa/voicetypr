//! Headless takes (`voicetypr dictate take`): a file played as the microphone
//! through the hotkey's own start, stop and transcription path.
//!
//! Everything a take does at the user's desk is skipped for a headless take:
//! the pill and its notices, sounds, pausing media, reading the focused app,
//! voice-command keys, paste and clipboard, History, saved and kept
//! recordings, and analytics. Its text and stage timings come back to the
//! command line instead. Only take ids, stage names and numbers are logged.
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::audio::file_feed::FileFeed;

/// What the command line asked for.
pub(crate) struct Spec {
    pub feed: Arc<FileFeed>,
    /// Engine and model for this take only; the user's selection otherwise.
    pub engine: Option<String>,
    pub model: Option<String>,
    /// Debug builds only; see [`injected_stall`].
    pub stall_ms: Option<u64>,
    /// Debug builds only: failures to simulate (fault rows).
    pub faults: Faults,
    /// History, saved and kept audio run for real (in a test profile).
    pub persist: bool,
}

/// Failures a debug build simulates for one headless take, so the check runner
/// can prove the stop path survives them. Release builds ignore them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Faults {
    /// The capture file cannot be created: the disk is full.
    pub capture_open: bool,
    /// The disk fills after this much audio reached the capture file.
    pub capture_write_after_ms: Option<u64>,
    /// Writes fail with a plain I/O error (not a full disk) after this much
    /// audio, and the file still finalizes.
    pub capture_io_after_ms: Option<u64>,
    /// The capture file cannot be finalized.
    pub capture_finalize: bool,
    /// The History write fails.
    pub history_write: bool,
    /// The engine fails, so the audio is kept for Retry.
    pub engine_fail: bool,
}

/// What came back from one take. `text` is returned to the command line and
/// never logged.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Report {
    pub text: Option<String>,
    pub deliveries: u64,
    pub engine: Option<String>,
    pub model: Option<String>,
    /// Outcome kinds the take would have shown, in order (`refused.no_source`).
    pub outcomes: Vec<String>,
    /// Stage name -> milliseconds.
    pub stages: BTreeMap<&'static str, u64>,
    pub preview_events: u64,
}

struct Take {
    log_failures_at_start: u64,
    spec: Spec,
    bound: Arc<AtomicU64>,
    feed_taken: bool,
    /// Its command gave up waiting; it is dropped once it settles.
    orphaned: bool,
    report: Report,
    settled: watch::Sender<bool>,
}

tokio::task_local! {
    static STARTING: ();
}

static PENDING: Mutex<Option<Take>> = Mutex::new(None);
static TAKES: Mutex<BTreeMap<u64, Take>> = Mutex::new(BTreeMap::new());
/// Bound takes, so every check costs one atomic load while none runs.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
/// Finished takes, so work that outlives a take (a late analytics guard, a
/// cleanup) still treats it as headless. Generations only grow.
static FINISHED: Mutex<VecDeque<u64>> = Mutex::new(VecDeque::new());
const FINISHED_KEPT: usize = 256;
static LOG_FAILURES: AtomicU64 = AtomicU64::new(0);
pub(crate) const RC_PROFILE: &str = "com.ideaplexa.voicetypr.rccheck";
/// No take was ever bound, so every check is one atomic load.
static EVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// An armed take: its generation once a start binds it, and whether it settled.
pub(crate) struct Armed {
    pub settled: watch::Receiver<bool>,
    bound: Arc<AtomicU64>,
}

impl Armed {
    /// The generation the take was published as; None before (or without) a bind.
    pub(crate) fn generation(&self) -> Option<u64> {
        Some(self.bound.load(Ordering::Acquire)).filter(|g| *g != 0)
    }
}

fn takes() -> std::sync::MutexGuard<'static, BTreeMap<u64, Take>> {
    TAKES.lock().unwrap_or_else(|e| e.into_inner())
}

fn with<T>(generation: u64, work: impl FnOnce(&mut Take) -> T) -> Option<T> {
    if ACTIVE.load(Ordering::Acquire) == 0 {
        return None;
    }
    takes().get_mut(&generation).map(work)
}

/// The next take started with [`StartSource::FileTake`] plays this spec.
/// Returns None while another headless take is armed.
///
/// [`StartSource::FileTake`]: crate::recording::start_source::StartSource::FileTake
pub(crate) fn arm(spec: Spec) -> Option<Armed> {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if pending.is_some() {
        return None;
    }
    let (settled, receiver) = watch::channel(false);
    let bound = Arc::new(AtomicU64::new(0));
    *pending = Some(Take {
        log_failures_at_start: LOG_FAILURES.load(Ordering::Relaxed),
        spec,
        bound: bound.clone(),
        feed_taken: false,
        orphaned: false,
        report: Report::default(),
        settled,
    });
    Some(Armed {
        settled: receiver,
        bound,
    })
}

/// The armed spec was not started; forget it.
pub(crate) fn disarm() {
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
}

/// Run a headless take's start: what it would show is only captured.
pub(crate) async fn start<F: std::future::Future>(work: F) -> F::Output {
    STARTING.scope((), work).await
}

/// Inside [`start`].
pub(crate) fn starting() -> bool {
    STARTING.try_with(|_| ()).is_ok()
}

/// A FileTake start was published as `generation`.
pub(crate) fn bind(generation: u64) {
    let Some(take) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    take.bound.store(generation, Ordering::Release);
    EVER.store(true, Ordering::Release);
    if takes().insert(generation, take).is_none() {
        ACTIVE.fetch_add(1, Ordering::AcqRel);
    }
}

/// Whether this take is (or was) headless.
pub(crate) fn is(generation: u64) -> bool {
    if !EVER.load(Ordering::Acquire) {
        return false;
    }
    with(generation, |_| ()).is_some()
        || FINISHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&generation)
}

/// The file to capture from, once, for the recorder.
pub(crate) fn take_feed(generation: u64) -> Option<Arc<FileFeed>> {
    with(generation, |take| {
        (!std::mem::replace(&mut take.feed_taken, true)).then(|| take.spec.feed.clone())
    })
    .flatten()
}

/// Apply the take's own engine and model to the recording config it reads.
pub(crate) fn apply(generation: u64, config: &mut crate::commands::audio::RecordingConfig) {
    with(generation, |take| {
        if let Some(engine) = &take.spec.engine {
            config.current_engine = engine.clone();
        }
        if let Some(model) = &take.spec.model {
            config.current_model = model.clone();
        }
    });
}

pub(crate) fn stage(generation: u64, name: &'static str, ms: u64) {
    with(generation, |take| {
        take.report.stages.insert(name, ms);
    });
}

pub(crate) fn since(generation: u64, name: &'static str, started: Instant) {
    stage(generation, name, started.elapsed().as_millis() as u64);
}

/// The capture ended: its length and how long the stop took.
pub(crate) fn capture(
    generation: u64,
    stop_requested: Instant,
    metrics: Option<crate::audio::recorder::CaptureAudioMetrics>,
) {
    with(generation, |take| {
        let stages = &mut take.report.stages;
        stages.insert("stop_ms", stop_requested.elapsed().as_millis() as u64);
        if let Some(metrics) = metrics {
            stages.insert("audio_ms", metrics.duration_ms);
            if let Some(first) = metrics.start_to_first_audio_ms {
                stages.insert("first_audio_ms", first);
            }
        }
    });
}

pub(crate) fn engine(generation: u64, engine: &str, model: &str) {
    with(generation, |take| {
        take.report.engine = Some(engine.to_owned());
        take.report.model = Some(model.to_owned());
    });
}

/// Count a headless take's live-preview updates; true when `event` belongs
/// to one, so it is not sent to the pill.
pub(crate) fn preview_event(
    event: &crate::transcription::stream::TranscriptionStreamEvent,
) -> bool {
    use crate::transcription::stream::TranscriptionStreamEvent as Event;
    let partial = matches!(event, Event::Partial { .. });
    with(event.session_id(), |take| {
        if partial {
            take.report.preview_events += 1;
        }
    })
    .is_some()
}

/// The take's simulated failures; none in release builds.
pub(crate) fn faults(generation: u64) -> Faults {
    if !cfg!(debug_assertions) {
        return Faults::default();
    }
    with(generation, |take| take.spec.faults).unwrap_or_default()
}

/// The capture file's disk faults, in bytes of this capture's format.
pub(crate) fn disk_faults(
    generation: u64,
    spec: &hound::WavSpec,
) -> crate::audio::capture_file::DiskFaults {
    let faults = faults(generation);
    let bytes_per_ms = u64::from(spec.sample_rate)
        * u64::from(spec.channels)
        * u64::from(spec.bits_per_sample / 8);
    crate::audio::capture_file::DiskFaults {
        open: faults.capture_open,
        write_after_bytes: faults
            .capture_write_after_ms
            .or(faults.capture_io_after_ms)
            .map(|ms| ms.saturating_mul(bytes_per_ms) / 1000),
        io_error: faults.capture_write_after_ms.is_none() && faults.capture_io_after_ms.is_some(),
        finalize: faults.capture_finalize,
    }
}

struct FullLog;

pub(crate) fn full_log() -> tauri_plugin_log::fern::Dispatch {
    let writer: Box<dyn std::io::Write + Send> = Box::new(FullLog);
    tauri_plugin_log::fern::Dispatch::new()
        .format(|out, _, _| out.finish(format_args!("rc-check")))
        .chain(writer)
}

impl std::io::Write for FullLog {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        LOG_FAILURES.fetch_add(1, Ordering::Relaxed);
        Err(crate::audio::capture_file::disk_full())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// History, saved and kept audio run for real for this headless take (debug
/// builds only, for the fault rows).
pub(crate) fn persists(generation: u64) -> bool {
    cfg!(debug_assertions) && with(generation, |take| take.spec.persist).unwrap_or(false)
}

pub(crate) fn file_audio(generation: u64, path: &std::path::Path) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Some(feed) = with(generation, |take| take.spec.feed.clone()) else {
        return;
    };
    if let Some((fed, written, matched)) = feed.coverage(path) {
        with(generation, |take| {
            let stages = &mut take.report.stages;
            stages.insert("fed_samples", fed);
            stages.insert("file_samples", written);
            stages.insert("matched_samples", matched);
            stages.insert(
                "file_audio_ms",
                written * 1000 / u64::from(crate::audio::file_feed::FEED_RATE),
            );
        });
    }
}

/// Debug builds only: a stall the command line asked for, inside the engine
/// stage, so the check runner can prove it catches one. Release builds ignore it.
pub(crate) async fn injected_stall(generation: u64) {
    let stall = with(generation, |take| take.spec.stall_ms).flatten();
    if let Some(ms) = stall.filter(|_| cfg!(debug_assertions)) {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

/// The take's finished text, in place of a paste.
pub(crate) fn deliver(generation: u64, text: &str) -> bool {
    with(generation, |take| {
        take.report.deliveries += 1;
        take.report.text = Some(text.to_owned());
    })
    .is_some()
}

/// Record what the take would have shown, by kind only.
pub(crate) fn outcome(generation: u64, outcome: &crate::outcome::Outcome) -> bool {
    with(generation, |take| take.report.outcomes.push(kind(outcome))).is_some()
}

pub(crate) fn note(generation: u64, what: String) {
    with(generation, |take| take.report.outcomes.push(what));
}

/// The take left the dictation queue on some path.
pub(crate) fn settled(generation: u64) {
    let orphaned = with(generation, |take| {
        let _ = take.settled.send(true);
        take.orphaned
    });
    if orphaned == Some(true) {
        finish(generation);
    }
}

/// The command is done with the take: a settled take is removed, one that has
/// not settled stays headless until it does. Returns what it reported, and
/// whether it had settled.
pub(crate) fn release(generation: u64) -> Option<(Report, bool)> {
    let mut takes = takes();
    let take = takes.get_mut(&generation)?;
    let failures = LOG_FAILURES.load(Ordering::Relaxed) - take.log_failures_at_start;
    if failures != 0 {
        take.report.stages.insert("log_write_errors", failures);
    }
    if !*take.settled.borrow() {
        take.orphaned = true;
        return Some((take.report.clone(), false));
    }
    remember(generation);
    let take = takes.remove(&generation)?;
    drop(takes);
    ACTIVE.fetch_sub(1, Ordering::AcqRel);
    Some((take.report, true))
}

/// Remove the take and return what it reported.
pub(crate) fn finish(generation: u64) -> Option<Report> {
    let mut takes = takes();
    if !takes.contains_key(&generation) {
        return None;
    }
    remember(generation);
    let take = takes.remove(&generation)?;
    drop(takes);
    ACTIVE.fetch_sub(1, Ordering::AcqRel);
    Some(take.report)
}

/// Kept finished before the take leaves `TAKES`, so [`is`] never sees a gap.
fn remember(generation: u64) {
    let mut finished = FINISHED.lock().unwrap_or_else(|e| e.into_inner());
    if finished.len() == FINISHED_KEPT {
        finished.pop_front();
    }
    finished.push_back(generation);
}

/// `Refused(NoSource { .. })` -> `refused.no_source`: variant names only,
/// never a field, so no message or path reaches the report.
///
/// An incomplete kept take (`RecoveryKind::Incomplete`) is the single card that
/// tells the user the recording was cut short by a full disk or write error;
/// distinguish the two causes (`kept.incomplete.disk_full` vs
/// `kept.incomplete.write_failed`) while keeping the `kept.` terminal class.
pub(crate) fn kind(outcome: &crate::outcome::Outcome) -> String {
    if let crate::outcome::Outcome::Kept(recovery) = outcome {
        if recovery.kind() == crate::recording::island::RecoveryKind::Incomplete {
            return if recovery.partial.is_some_and(|p| p.disk_full) {
                "kept.incomplete.disk_full".to_string()
            } else {
                "kept.incomplete.write_failed".to_string()
            };
        }
    }
    let debug = format!("{outcome:?}");
    let names = debug.split(['"', '\'']).next().unwrap_or_default();
    names
        .split(|c: char| !c.is_ascii_alphanumeric())
        .take_while(|part| part.is_empty() || part.starts_with(|c: char| c.is_ascii_uppercase()))
        .filter(|part| !part.is_empty())
        .take(3)
        .map(snake)
        .fold(Vec::<String>::new(), |mut names, name| {
            if names.last() != Some(&name) {
                names.push(name);
            }
            names
        })
        .join(".")
}

fn snake(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outcome::{NothingHeard, Outcome};

    #[test]
    fn outcome_kinds_carry_variant_names_only() {
        assert_eq!(
            kind(&Outcome::NothingHeard(NothingHeard::NoSpeech)),
            "nothing_heard.no_speech"
        );
    }

    #[test]
    fn incomplete_kept_recovery_distinguishes_disk_full_from_write_failed() {
        let make =
            |kind_name: &str, partial: serde_json::Value| -> crate::recording::kept::Recovery {
                serde_json::from_value(serde_json::json!({
                    "generation": 7,
                    "id": "rec-1",
                    "kind": kind_name,
                    "engine_short": "Whisper",
                    "alt_engine_short": null,
                    "alt_engine_id": null,
                    "expires_in_ms": 60000,
                    "retry_ready": true,
                    "partial": partial,
                }))
                .expect("valid recovery fixture")
            };
        let disk_full = make(
            "incomplete",
            serde_json::json!({ "captured_ms": 15000, "disk_full": true }),
        );
        let write_failed = make(
            "incomplete",
            serde_json::json!({ "captured_ms": 15000, "disk_full": false }),
        );
        let integrity = make("integrity", serde_json::Value::Null);

        assert_eq!(
            kind(&Outcome::Kept(Box::new(disk_full))),
            "kept.incomplete.disk_full"
        );
        assert_eq!(
            kind(&Outcome::Kept(Box::new(write_failed))),
            "kept.incomplete.write_failed"
        );
        assert_eq!(kind(&Outcome::Kept(Box::new(integrity))), "kept.recovery");
    }

    #[test]
    #[serial_test::serial(headless_arm)]
    fn a_bound_take_reports_once_and_others_are_untouched() {
        let armed = arm(Spec {
            feed: FileFeed::new(vec![0.0; 4]),
            engine: Some("whisper".into()),
            model: None,
            stall_ms: None,
            faults: Faults::default(),
            persist: false,
        })
        .unwrap();
        assert!(arm(Spec {
            feed: FileFeed::new(Vec::new()),
            engine: None,
            model: None,
            stall_ms: None,
            faults: Faults::default(),
            persist: false,
        })
        .is_none());
        let generation = u64::MAX - 7;
        assert_eq!(armed.generation(), None);
        bind(generation);
        assert_eq!(armed.generation(), Some(generation));
        assert!(is(generation));
        assert!(!is(generation - 1));
        assert!(take_feed(generation).is_some());
        assert!(take_feed(generation).is_none());
        stage(generation, "inference_ms", 42);
        assert!(deliver(generation, "words"));
        assert!(!deliver(generation - 1, "words"));
        settled(generation);
        assert!(*armed.settled.borrow());
        let (report, was_settled) = release(generation).unwrap();
        assert!(was_settled);
        assert_eq!(report.stages.get("inference_ms"), Some(&42));
        assert_eq!(report.text.as_deref(), Some("words"));
        assert!(release(generation).is_none());
        assert!(
            is(generation),
            "a finished take stays headless for late work"
        );
        assert!(!deliver(generation, "words"));
    }

    #[test]
    #[serial_test::serial(headless_arm)]
    fn a_take_released_before_it_settles_is_finished_by_its_settle() {
        let armed = arm(Spec {
            feed: FileFeed::new(vec![0.0; 4]),
            engine: None,
            model: None,
            stall_ms: None,
            faults: Faults::default(),
            persist: false,
        })
        .unwrap();
        let generation = u64::MAX - 11;
        bind(generation);
        let (_, was_settled) = release(generation).unwrap();
        assert!(!was_settled);
        assert!(
            take_feed(generation).is_some(),
            "still headless until it settles"
        );
        settled(generation);
        assert!(*armed.settled.borrow());
        assert!(release(generation).is_none(), "its settle removed it");
        assert!(is(generation));
    }
}

//! Recorder lifecycle control, separate from the real-time audio callback.
use super::metrics::{CaptureAudioMetrics, CaptureMetricsAccumulator};
use crate::audio::silence_detector::SilenceDetectorEvent;
use cpal::traits::StreamTrait;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, Notify};

/// One capture's monotonic stop latch. It never targets a later generation and
/// does not need the recorder mutex, including while that mutex joins a worker.
#[derive(Clone, Default)]
pub struct CaptureInterrupt(Arc<InterruptState>);

#[derive(Default)]
struct InterruptState {
    interrupted: AtomicBool,
    stop_tx: Mutex<Option<mpsc::Sender<RecorderCommand>>>,
    wake: Notify,
    wav_opened: Notify,
}

impl CaptureInterrupt {
    /// Only the atomic load is used by the real-time callback.
    pub(crate) fn is_interrupted(&self) -> bool {
        self.0.interrupted.load(Ordering::SeqCst)
    }

    pub(crate) fn interrupt(&self) {
        if self.0.interrupted.swap(true, Ordering::SeqCst) {
            return;
        }
        self.0.wake.notify_waiters();
        if let Some(tx) = self
            .0
            .stop_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.send(RecorderCommand::Stop {
                post_roll: Duration::ZERO,
            });
        }
    }

    pub(super) fn wav_opened(&self) {
        self.0.wav_opened.notify_one();
    }

    pub(super) fn attach(&self, tx: mpsc::Sender<RecorderCommand>) {
        let mut sender = self.0.stop_tx.lock().unwrap_or_else(|e| e.into_inner());
        // An interruption during settings work wins even before a worker exists.
        if self.is_interrupted() {
            let _ = tx.send(RecorderCommand::Stop {
                post_roll: Duration::ZERO,
            });
        }
        *sender = Some(tx);
    }

    /// Native initialization may already be in flight, but it must not proceed
    /// to the next phase (especially play) once the capture is interrupted.
    pub(super) fn run_if_active<T, E>(
        &self,
        operation: impl FnOnce() -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        if self.is_interrupted() {
            Ok(None)
        } else {
            operation().map(Some)
        }
    }

    pub(crate) async fn wait(&self) {
        let notified = self.0.wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !self.is_interrupted() {
            notified.await;
        }
    }
}

pub(crate) async fn wait_for_readiness(
    readiness: oneshot::Receiver<RecordingReadiness>,
    interrupt: &CaptureInterrupt,
) -> Option<RecordingReadiness> {
    tokio::select! {
        biased;
        _ = interrupt.wait() => Some(RecordingReadiness::Failed(
            "Recording interrupted before microphone readiness".to_string(),
        )),
        result = readiness => Some(result.unwrap_or_else(|_| RecordingReadiness::Failed(
            "Recorder stopped before reporting microphone readiness".to_string(),
        ))),
        opened = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            tokio::time::timeout(Duration::from_secs(2), interrupt.0.wav_opened.notified()).await
        } => opened.err().map(|_| RecordingReadiness::Failed(
            format!("{}capture file did not open in time", super::writer::WRITE_FAILED)
        )),
    }
}

#[derive(Debug)]
pub enum RecordingReadiness {
    Ready { first_audio_ms: u64 },
    Failed(String),
}

pub(super) struct ReadinessReporter {
    pub(super) tx: Option<oneshot::Sender<RecordingReadiness>>,
}

impl ReadinessReporter {
    pub(super) fn stopped_before_ready(
        &mut self,
        first_callback: &AtomicBool,
        started_at: Instant,
    ) {
        if report_first_callback(first_callback, &mut self.tx, started_at).is_none() {
            report_start_failure(
                &mut self.tx,
                "Recording stopped before first audio callback",
            );
        }
    }

    pub(super) fn wav_open_failed(&mut self, error: hound::Error) -> String {
        let reason = match error {
            hound::Error::IoError(io) if super::writer::disk_full(&io) => {
                format!("{}could not create the recording", super::writer::DISK_FULL)
            }
            _ => format!(
                "{}could not create the recording",
                super::writer::WRITE_FAILED
            ),
        };
        report_start_failure(&mut self.tx, &reason);
        reason
    }
}

#[cfg(test)]
impl super::AudioRecorder {
    pub(crate) fn inject_wav_open_failure(
        &mut self,
        error: hound::Error,
    ) -> oneshot::Receiver<RecordingReadiness> {
        let (tx, rx) = oneshot::channel();
        let (stop_tx, _stop_rx) = mpsc::channel();
        let thread_handle = super::spawn_worker(move |_| {
            let mut reporter = ReadinessReporter { tx: Some(tx) };
            Err(reporter.wav_open_failed(error))
        });
        *self.recording_handle.lock().unwrap() = Some(super::RecordingHandle {
            generation: 0,
            stop_tx,
            thread_handle,
            capture_metrics: self.last_capture_metrics.clone(),
            interrupt: None,
        });
        rx
    }
}

impl Drop for ReadinessReporter {
    fn drop(&mut self) {
        report_start_failure(&mut self.tx, "Microphone initialization failed");
    }
}

pub(super) fn report_first_callback(
    callback_seen: &AtomicBool,
    ready_tx: &mut Option<oneshot::Sender<RecordingReadiness>>,
    started_at: Instant,
) -> Option<u64> {
    if !callback_seen.load(Ordering::SeqCst) {
        return None;
    }
    let first_audio_ms = started_at.elapsed().as_millis() as u64;
    if let Some(tx) = ready_tx.take() {
        let _ = tx.send(RecordingReadiness::Ready { first_audio_ms });
    }
    Some(first_audio_ms)
}

pub(super) fn report_start_failure(
    ready_tx: &mut Option<oneshot::Sender<RecordingReadiness>>,
    error: &str,
) {
    if let Some(tx) = ready_tx.take() {
        let _ = tx.send(RecordingReadiness::Failed(error.to_string()));
    }
}

#[derive(Debug)]
pub(super) enum RecorderCommand {
    Stop { post_roll: Duration },
}

pub(super) struct StopOnWriterPanic<'a>(pub(super) &'a mpsc::Sender<RecorderCommand>);

impl Drop for StopOnWriterPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = self.0.send(RecorderCommand::Stop {
                post_roll: Duration::ZERO,
            });
        }
    }
}

pub(super) fn stop_after_post_roll(
    command: Option<&RecorderCommand>,
    stop_rx: &mpsc::Receiver<RecorderCommand>,
    capture_metrics: &CaptureMetricsAccumulator,
    stop_requested: &AtomicBool,
) {
    stop_with_post_roll_wait(command, capture_metrics, stop_requested, |post_roll| {
        stop_rx.recv_timeout(post_roll)
    });
}

pub(super) fn stop_with_post_roll_wait(
    command: Option<&RecorderCommand>,
    capture_metrics: &CaptureMetricsAccumulator,
    stop_requested: &AtomicBool,
    wait: impl FnOnce(Duration) -> Result<RecorderCommand, mpsc::RecvTimeoutError>,
) {
    let post_roll = match command {
        Some(RecorderCommand::Stop { post_roll }) => *post_roll,
        None => Duration::ZERO,
    };
    capture_metrics.samples_at_post_roll_start.store(
        capture_metrics.sample_count.load(Ordering::SeqCst),
        Ordering::SeqCst,
    );
    capture_metrics
        .post_roll_ms
        .store(post_roll.as_millis() as u64, Ordering::SeqCst);
    if !post_roll.is_zero() {
        capture_metrics
            .post_roll_active
            .store(true, Ordering::SeqCst);
        match wait(post_roll) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(RecorderCommand::Stop { .. }) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                capture_metrics
                    .post_roll_interrupted
                    .store(true, Ordering::SeqCst);
            }
        }
        capture_metrics
            .post_roll_active
            .store(false, Ordering::SeqCst);
    }
    stop_requested.store(true, Ordering::SeqCst);
}

/// A recording hands its result over before it releases its stream, so the next
/// capture waits for that release first (it takes ~35 ms; the bound leaves most
/// of the 2 s readiness budget to the new device).
const PREVIOUS_CAPTURE_RELEASE_TIMEOUT: Duration = Duration::from_millis(500);
static PREVIOUS_CAPTURE: Mutex<Option<mpsc::Receiver<()>>> = Mutex::new(None);

/// Registers a new capture. The returned sender lives as long as its recording
/// thread; the receiver, if any, is the previous capture's.
pub(super) fn claim_capture() -> (mpsc::Sender<()>, Option<mpsc::Receiver<()>>) {
    let (released_tx, released_rx) = mpsc::channel();
    let previous = PREVIOUS_CAPTURE
        .lock()
        .ok()
        .and_then(|mut slot| slot.replace(released_rx));
    (released_tx, previous)
}

pub(super) fn wait_for_previous_capture(previous: Option<mpsc::Receiver<()>>) {
    if let Some(Err(mpsc::RecvTimeoutError::Timeout)) =
        previous.map(|previous| previous.recv_timeout(PREVIOUS_CAPTURE_RELEASE_TIMEOUT))
    {
        log::warn!("Previous capture stream is still being released; starting anyway");
    }
}

/// Pauses and drops the capture stream on the recording thread (cpal's macOS
/// stream is not `Send`). On Windows some USB/wireless WASAPI devices hang in
/// `Stream::drop()`, so the drop runs on a helper thread bounded to 3 seconds;
/// past that the resources are reclaimed on process exit.
pub(super) fn teardown_stream(stream: Option<crate::audio::file_feed::CaptureStream>) {
    use crate::audio::file_feed::CaptureStream;
    let stream = match stream {
        None => return,
        Some(CaptureStream::File(pump)) => return drop(pump),
        Some(CaptureStream::Device(stream)) => stream,
    };
    if let Err(e) = stream.pause() {
        log::warn!("Failed to pause audio stream: {}", e);
    }

    #[cfg(target_os = "windows")]
    {
        let stream_drop_result = std::sync::mpsc::channel::<()>();
        let (drop_tx, drop_rx) = stream_drop_result;
        // Move stream into a thread so drop doesn't block the recording thread
        std::thread::spawn(move || {
            drop(stream);
            let _ = drop_tx.send(());
        });
        match drop_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(()) => log::info!("Audio stream stopped and cleaned up"),
            Err(_) => log::warn!(
                "Audio stream drop timed out (3s). Stream resources will be reclaimed on process exit."
            ),
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        drop(stream);
        log::info!("Audio stream stopped and cleaned up");
    }
}

impl super::AudioRecorder {
    pub fn new() -> Self {
        Self {
            recording_handle: Arc::new(Mutex::new(None)),
            in_flight_stop: Arc::new(Mutex::new(None)),
            audio_level_receiver: Arc::new(Mutex::new(None)),
            silence_event_receiver: Arc::new(Mutex::new(None)),
            last_capture_metrics: Arc::new(Mutex::new(None)),
            end_of_speech: None,
            file_feed: None,
            audio_observed: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Make the next capture play this file instead of opening an input device.
    pub(crate) fn set_file_feed(&mut self, feed: Arc<super::FileFeed>) {
        self.file_feed = Some(feed);
    }

    /// Make the next capture report a terminal silence event when the speaker
    /// stops talking. Read the events with take_silence_event_receiver.
    pub fn set_end_of_speech(&mut self, end_of_speech: Option<super::EndOfSpeech>) {
        self.end_of_speech = end_of_speech;
    }

    #[allow(dead_code)]
    pub fn take_last_capture_metrics(&self) -> Option<CaptureAudioMetrics> {
        self.last_capture_metrics
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
    }

    pub fn wait_for_recording_end(&mut self) -> Result<String, String> {
        let handle = self
            .recording_handle
            .lock()
            .map_err(|e| format!("Failed to acquire lock: {}", e))?
            .take();

        if let Some(handle) = handle {
            match handle.thread_handle.join() {
                Ok(Ok(msg)) => Ok(msg),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("Recording thread panicked".to_string()),
            }
        } else {
            Err("Not recording".to_string())
        }
    }

    pub(crate) fn idle_for_update(&self) -> bool {
        self.in_flight_stop
            .try_lock()
            .is_ok_and(|guard| guard.is_none())
            && self.recording_handle.try_lock().is_ok_and(|guard| {
                guard
                    .as_ref()
                    .is_none_or(|handle| handle.thread_handle.is_finished())
            })
    }

    /// Whether the capture thread has returned (or never started).
    pub fn capture_thread_finished(&self) -> bool {
        !self.has_in_flight_stop()
            && self
                .recording_handle
                .lock()
                .map(|guard| {
                    guard
                        .as_ref()
                        .is_none_or(|handle| handle.thread_handle.is_finished())
                })
                .unwrap_or(true)
    }

    pub fn take_silence_event_receiver(&mut self) -> Option<mpsc::Receiver<SilenceDetectorEvent>> {
        self.silence_event_receiver
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
    }

    /// Whether the running take has heard real audio or voice yet (sticky for
    /// this take's atomic). False means dead/silent mic so far or no take.
    pub fn audio_observed(&self) -> bool {
        self.audio_observed.load(Ordering::SeqCst)
    }

    pub fn is_recording(&self) -> bool {
        self.recording_handle
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false)
    }

    /// Returns true if a recording worker exists but its thread has already
    /// finished. Non-consuming: the join handle stays stored so the normal
    /// stop path can still take and join it.
    pub fn recording_thread_finished(&self) -> bool {
        self.recording_handle
            .lock()
            .map(|guard| {
                guard
                    .as_ref()
                    .map(|handle| handle.thread_handle.is_finished())
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    pub fn take_audio_level_receiver(&mut self) -> Option<mpsc::Receiver<f64>> {
        self.audio_level_receiver
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "real receiver deadline check; use the injected wait test in CI"]
    fn production_post_roll_waits_for_the_receiver_deadline() {
        let post_roll = Duration::from_millis(60);
        let (_send, receive) = mpsc::channel();
        let metrics = CaptureMetricsAccumulator::default();
        let stop_requested = AtomicBool::new(false);
        let started = Instant::now();
        stop_after_post_roll(
            Some(&RecorderCommand::Stop { post_roll }),
            &receive,
            &metrics,
            &stop_requested,
        );
        assert!(started.elapsed() >= post_roll);
        assert!(stop_requested.load(Ordering::SeqCst));
    }

    #[test]
    fn interruption_before_worker_registration_is_latched_without_constructing_capture() {
        let interrupt = CaptureInterrupt::default();
        interrupt.interrupt();
        let (tx, rx) = mpsc::channel();
        interrupt.attach(tx);
        assert!(matches!(rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            RecorderCommand::Stop { post_roll } if post_roll.is_zero()));
        let result: Result<Option<()>, ()> =
            interrupt.run_if_active(|| panic!("must not construct capture"));
        assert_eq!(result, Ok(None));
    }

    #[test]
    fn interruption_during_native_build_prevents_play() {
        let interrupt = CaptureInterrupt::default();
        let worker_interrupt = interrupt.clone();
        let (built_tx, built_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let built: Result<Option<()>, ()> = worker_interrupt.run_if_active(|| {
                built_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                Ok(())
            });
            assert_eq!(built, Ok(Some(())));
            let played: Result<Option<()>, ()> =
                worker_interrupt.run_if_active(|| panic!("must not play"));
            assert_eq!(played, Ok(None));
        });
        built_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        interrupt.interrupt();
        release_tx.send(()).unwrap();
        worker.join().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_microphone_may_continue_only_after_the_capture_file_opens() {
        let opened = CaptureInterrupt::default();
        opened.wav_opened();
        let (_waiting_for_audio, first) = oneshot::channel();
        let pending = CaptureInterrupt::default();
        let (failure, second) = oneshot::channel();
        let report = async move {
            tokio::time::sleep(Duration::from_millis(2100)).await;
            let mut reporter = ReadinessReporter { tx: Some(failure) };
            let io = std::io::Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 });
            reporter.wav_open_failed(hound::Error::IoError(io))
        };
        let (slow, failed, reason) = tokio::join!(
            wait_for_readiness(first, &opened),
            wait_for_readiness(second, &pending),
            report
        );
        assert!(slow.is_none());
        assert!(super::super::stop_error_is_disk_full(&reason));
        assert!(matches!(failed, Some(RecordingReadiness::Failed(error)) if error == reason));
    }

    #[tokio::test(start_paused = true)]
    async fn interruption_wakes_readiness_instead_of_waiting_for_its_two_second_timeout() {
        let interrupt = CaptureInterrupt::default();
        let (ready_tx, ready_rx) = oneshot::channel();
        let mut waiter = std::pin::pin!(wait_for_readiness(ready_rx, &interrupt));
        assert!(futures_util::poll!(&mut waiter).is_pending());
        interrupt.interrupt();
        let readiness = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .unwrap();
        assert!(matches!(readiness, Some(RecordingReadiness::Failed(_))));
        drop(ready_tx);
    }

    #[test]
    fn secure_input_entry_cuts_in_progress_post_roll_without_discarding_or_retargeting() {
        use crate::recording::secure_input::{interrupt_capture, post_roll};
        let state = crate::AppState::new();
        for phase in [
            crate::RecordingState::Starting,
            crate::RecordingState::Recording,
            crate::RecordingState::Stopping,
        ] {
            state.transition_recording_state(phase).unwrap();
        }
        let generation = 7;
        let interrupt = state.capture_interrupts.begin(generation);
        let (tx, rx) = mpsc::channel();
        interrupt.attach(tx);
        let metrics = Arc::new(CaptureMetricsAccumulator::new(48_000, 1));
        let worker_metrics = metrics.clone();
        let stop_requested = Arc::new(AtomicBool::new(false));
        let worker_stop = stop_requested.clone();
        let (waiting_tx, waiting_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let user_stop = RecorderCommand::Stop {
                post_roll: Duration::from_secs(5),
            };
            stop_with_post_roll_wait(Some(&user_stop), &worker_metrics, &worker_stop, |_| {
                waiting_tx.send(()).unwrap();
                resume_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                rx.recv_timeout(Duration::ZERO)
            });
        });
        waiting_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(metrics.post_roll_active.load(Ordering::SeqCst));
        let signalled = interrupt_capture(&state, generation, true, false);
        resume_tx.send(()).unwrap();
        worker.join().unwrap();
        assert!(signalled);
        assert!(stop_requested.load(Ordering::SeqCst));
        assert!(metrics.post_roll_interrupted.load(Ordering::SeqCst));
        assert_eq!(state.get_current_state(), crate::RecordingState::Stopping);
        assert!(
            !state.is_cancellation_requested(),
            "keep the captured prefix for its existing transcription"
        );
        assert!(state.pending_stop_requested.lock().unwrap().is_none());
        let next = state.capture_interrupts.begin(generation + 1);
        let (next_tx, next_rx) = mpsc::channel();
        next.attach(next_tx);
        interrupt_capture(&state, generation, true, false);
        assert!(!next.is_interrupted());
        assert!(matches!(next_rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert_eq!(
            post_roll(&state, generation + 1, Duration::from_millis(250)),
            Duration::from_millis(250)
        );
    }
}

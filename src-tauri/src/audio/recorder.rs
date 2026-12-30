use crate::utils::stop_stages::{self, Mark};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

use super::file_feed::{FileFeed, FRAME_SAMPLES};
use super::level_meter::AudioLevelMeter;
use super::silence_detector::{EndOfSpeech, SilenceDetector, SilenceDetectorEvent};
use super::stream_tap::{self, StreamTapRt, StreamTapSinkFactory};
use super::worker::{spawn_worker, Worker};

#[path = "recorder_metrics.rs"]
mod metrics;
#[path = "recorder_stream.rs"]
mod stream;
#[path = "recorder_writer.rs"]
mod writer;

pub use metrics::CaptureAudioMetrics;
use metrics::{finish_capture, CaptureMetricsAccumulator};
pub(super) use writer::f32_to_i16;
pub use writer::RecordingSize;
use writer::{
    chunk_capacity_for, drain_final_callback, enqueue_writer_chunk, finish_writer,
    join_stream_tap_bounded, join_writer_bounded, max_callback_samples, next_writer_action,
    write_block_or_stop, writer_pool_capacities, WriterAction, WriterMsg, STREAM_TAP_JOIN_TIMEOUT,
    WRITER_JOIN_TIMEOUT,
};
pub(crate) use writer::{
    find_input_device, stop_error_is_disk_full, stop_error_is_incomplete,
    stop_error_is_integrity_failure, stop_error_is_unfinalized,
};

/// Outer budget [`AudioRecorder::stop_recording`] gives the whole recording
/// thread to tear down during stop. It must cover every internal sub-budget —
/// post-roll (250ms) + drain window (~200ms) + platform stream drop (≤3s on Windows) + writer
/// finalize ([`WRITER_JOIN_TIMEOUT`]) + stream-tap observation
/// ([`STREAM_TAP_JOIN_TIMEOUT`]) — plus a finalize margin. It is
/// intentionally larger than their sum so the outer join never preempts the
/// worker while it is still finalizing the WAV; the old independent 5s poll
/// raced the (then-unbounded) writer join and timed out mid-finalize, leaving
/// an unfinalized WAV that the command layer then deleted.
pub(crate) const STOP_JOIN_TIMEOUT: Duration = Duration::from_secs(8);

/// Keep capturing the end of a word after a user stops recording.
pub const STOP_POST_ROLL: Duration = Duration::from_millis(250);

pub struct AudioRecorder {
    recording_handle: Arc<Mutex<Option<RecordingHandle>>>,
    /// Number of stops taken out of `recording_handle` whose worker join is
    /// still in flight outside the recorder mutex.
    active_stops: Arc<AtomicUsize>,
    audio_level_receiver: Arc<Mutex<Option<mpsc::Receiver<f64>>>>,
    silence_event_receiver: Arc<Mutex<Option<mpsc::Receiver<SilenceDetectorEvent>>>>,
    last_capture_metrics: Arc<Mutex<Option<CaptureAudioMetrics>>>,
    end_of_speech: Option<EndOfSpeech>,
    file_feed: Option<Arc<FileFeed>>,
    /// Sticky for one take once real audio or voice has been observed; a fresh
    /// atomic is allocated per start outside the RT callback so a timed-out
    /// prior capture thread can never taint the next take.
    audio_observed: Arc<AtomicBool>,
}

#[path = "recorder_control.rs"]
mod control;
pub(crate) use control::wait_for_readiness;
use control::{
    claim_capture, report_first_callback, stop_after_post_roll, teardown_stream,
    wait_for_previous_capture, ReadinessReporter, RecorderCommand,
};
pub use control::{CaptureInterrupt, RecordingReadiness};

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        // Ensure cleanup on drop
        if let Ok(mut handle_guard) = self.recording_handle.lock() {
            if let Some(handle) = handle_guard.take() {
                // Send stop signal
                if let Err(e) = handle.stop_tx.send(RecorderCommand::Stop {
                    post_roll: Duration::ZERO,
                }) {
                    log::warn!("Failed to send stop signal during drop: {:?}", e);
                }
                // Don't wait for thread in Drop - let it clean up in background
            }
        } else {
            log::error!("Failed to acquire recording handle lock during drop");
        }

        // Clear audio level receiver

        // Clear silence event receiver
        if let Ok(mut receiver_guard) = self.silence_event_receiver.lock() {
            receiver_guard.take();
        } else {
            log::error!("Failed to acquire silence event receiver lock during drop");
        }
        if let Ok(mut receiver_guard) = self.audio_level_receiver.lock() {
            receiver_guard.take();
        } else {
            log::error!("Failed to acquire audio level receiver lock during drop");
        }
    }
}

struct RecordingHandle {
    stop_tx: mpsc::Sender<RecorderCommand>,
    thread_handle: Worker<Result<String, String>>,
    capture_metrics: Arc<Mutex<Option<CaptureAudioMetrics>>>,
}

/// Active recording handle detached from `AudioRecorder` so callers can release
/// `RecorderState`'s mutex before waiting on post-roll, drain, and WAV finalize.
pub struct PendingRecordingStop {
    handle: Option<RecordingHandle>,
    active_stops: Arc<AtomicUsize>,
}

impl Drop for PendingRecordingStop {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.stop_tx.send(RecorderCommand::Stop {
                post_roll: Duration::ZERO,
            });
        }
        self.active_stops.fetch_sub(1, Ordering::AcqRel);
    }
}

impl PendingRecordingStop {
    /// Send the stop command and block until the capture thread finishes or
    /// `STOP_JOIN_TIMEOUT` elapses, returning both the stop result and this
    /// take's capture metrics.
    pub fn stop_blocking(
        mut self,
        post_roll: Duration,
    ) -> (Result<String, String>, Option<CaptureAudioMetrics>) {
        let Some(handle) = self.handle.take() else {
            return (Err("Not recording".to_string()), None);
        };
        let result = Self::join_handle(handle.stop_tx, handle.thread_handle, post_roll);
        let metrics = handle
            .capture_metrics
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        (result, metrics)
    }

    fn stop_blocking_preserving_metrics(mut self, post_roll: Duration) -> Result<String, String> {
        let Some(handle) = self.handle.take() else {
            return Err("Not recording".to_string());
        };
        Self::join_handle(handle.stop_tx, handle.thread_handle, post_roll)
    }

    fn join_handle(
        stop_tx: mpsc::Sender<RecorderCommand>,
        thread_handle: Worker<Result<String, String>>,
        post_roll: Duration,
    ) -> Result<String, String> {
        stop_tx.send(RecorderCommand::Stop { post_roll }).ok();
        match thread_handle.join_within(STOP_JOIN_TIMEOUT) {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err("Recording thread panicked".to_string()),
            None => Err("Recording thread failed to stop within timeout".to_string()),
        }
    }

    /// Run the blocking stop-and-join off the Tokio worker pool.
    pub async fn stop_recording_with_post_roll(
        self,
        post_roll: Duration,
    ) -> (Result<String, String>, Option<CaptureAudioMetrics>) {
        match tokio::task::spawn_blocking(move || self.stop_blocking(post_roll)).await {
            Ok(outcome) => outcome,
            Err(err) => (Err(format!("Recording stop task failed: {err}")), None),
        }
    }
}

impl AudioRecorder {
    #[allow(clippy::too_many_arguments)]
    pub fn start_recording(
        &mut self,
        output_path: &str,
        device_name: Option<String>,
        streaming_tap_enabled: bool,
        recording_generation: u64,
        capture_interrupt: CaptureInterrupt,
        stream_cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
        stream_sink_factory: Option<StreamTapSinkFactory>,
        started_at: Instant,
    ) -> Result<oneshot::Receiver<RecordingReadiness>, String> {
        log::info!("AudioRecorder::start_recording called");
        let mut file_feed = self.file_feed.take();

        // Acquire lock once and hold it through the entire initialization
        let mut handle_guard = self
            .recording_handle
            .lock()
            .map_err(|e| format!("Failed to acquire lock: {}", e))?;

        // Check if already recording
        if handle_guard.is_some() {
            return Err("Already recording".to_string());
        }

        // Clear any leftover side-channel receivers from previous recordings
        if let Ok(mut guard) = self.audio_level_receiver.lock() {
            guard.take();
        }
        if let Ok(mut guard) = self.silence_event_receiver.lock() {
            guard.take();
        }
        // Allocate fresh per-take atomics/metrics slots outside the RT callback
        // so a concurrent stop from a previous take can never clobber or read
        // the next take's state.
        let take_capture_metrics = Arc::new(Mutex::new(None));
        self.last_capture_metrics = take_capture_metrics.clone();
        self.audio_observed = Arc::new(AtomicBool::new(false));

        let output_path = PathBuf::from(output_path);
        let (stop_tx, stop_rx) = mpsc::channel();
        capture_interrupt.attach(stop_tx.clone());
        let (ready_tx, ready_rx) = oneshot::channel();
        let stop_tx_clone = stop_tx.clone();
        let last_capture_metrics = take_capture_metrics.clone();
        let end_of_speech = self.end_of_speech;
        let audio_observed = self.audio_observed.clone();

        // Create audio level channel (f64 for EBU R128 loudness values)
        let (audio_level_tx, audio_level_rx) = mpsc::sync_channel::<f64>(8);
        let (silence_event_tx, silence_event_rx) = mpsc::sync_channel::<SilenceDetectorEvent>(8);
        let (capture_released, previous_capture) = claim_capture();
        let capture_worker = crate::commands::updater::UpdateBlocker::begin();
        let thread_handle = spawn_worker(move |early_result| -> Result<String, String> {
            let _capture_worker = capture_worker;
            let _capture_released = capture_released;
            wait_for_previous_capture(previous_capture);
            let mut readiness_reporter = ReadinessReporter { tx: Some(ready_tx) };
            if capture_interrupt.is_interrupted() {
                return Ok("Recording interrupted".to_string());
            }
            let (device, config) = stream::input_device_config(file_feed.as_ref(), device_name)?;

            // Derive the largest callback payload (in i16 samples) this stream can
            // ever deliver, so every preallocated chunk and scratch conversion
            // buffer is sized to hold it without growing on the real-time thread.
            let chunk_capacity = match &device {
                Some(device) => max_callback_samples(device, &config),
                None => chunk_capacity_for(FRAME_SAMPLES, 1),
            };

            // Initialize silence detector and level meter
            let silence_detector = Arc::new(Mutex::new(
                SilenceDetector::new().with_end_of_speech(end_of_speech),
            ));
            let audio_observed = audio_observed.clone();
            let capture_metrics = Arc::new(CaptureMetricsAccumulator::new(
                config.sample_rate().0,
                config.channels(),
            ));
            let level_meter = Arc::new(Mutex::new(
                AudioLevelMeter::new(
                    config.sample_rate().0,
                    config.channels() as u32,
                    audio_level_tx.clone(),
                )
                .map_err(|e| format!("Failed to create level meter: {}", e))?,
            ));

            // Record with native settings, Whisper will handle resampling
            let spec = hound::WavSpec {
                channels: config.channels(),
                sample_rate: config.sample_rate().0,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };

            if capture_interrupt.is_interrupted() {
                return Ok("Recording interrupted".to_string());
            }
            let writer = super::capture_file::create(
                &output_path,
                spec,
                crate::recording::headless::disk_faults(recording_generation, &spec),
            )
            .map_err(|error| readiness_reporter.wav_open_failed(error))?;
            capture_interrupt.wav_opened();

            let (writer_queue_capacity, recycle_capacity) = writer_pool_capacities(chunk_capacity);
            let (writer_tx, writer_rx) = mpsc::sync_channel::<WriterMsg>(writer_queue_capacity);
            // Bounded so returning a buffer is alloc-free (fixed ring buffer; no
            // per-send heap node like an unbounded channel) and, by conservation
            // (`recycle_capacity == writer_queue_capacity + CHUNK_POOL_SLACK`),
            // never blocks the real-time thread.
            let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Vec<i16>>(recycle_capacity);
            let recycle_tx_for_drop = recycle_tx.clone();
            // Preallocate the bounded chunk pool BEFORE the stream starts so the
            // real-time audio callback reuses existing buffers and never
            // allocates on the audio thread (plan 008: lock-free, no-alloc path).
            for _ in 0..recycle_capacity {
                let _ = recycle_tx.send(Vec::with_capacity(chunk_capacity));
            }
            let bytes_written = Arc::new(AtomicU64::new(0));
            let dropped_chunks = Arc::new(AtomicU64::new(0));
            let writer_bytes = bytes_written.clone();
            let writer_dropped = dropped_chunks.clone();
            let stop_tx_for_size = stop_tx_clone.clone();
            let (play_tx, play_rx) = mpsc::channel();
            let (stream_tap_rt, stream_tap_finalizer) = if let Some(handle) =
                stream_tap::maybe_spawn_noop_worker_after_play(
                    streaming_tap_enabled,
                    recording_generation,
                    chunk_capacity,
                    stream_cancelled,
                    stream_sink_factory,
                    config.sample_rate().0,
                    config.channels(),
                    play_rx,
                ) {
                let (rt, finalizer) = handle.into_rt();
                (Some(rt), Some(finalizer))
            } else {
                (None, None)
            };
            // Disconnect-independent finalize signal. The RT callback holds a
            // `writer_tx` clone that can outlive stop on the Windows
            // stream-drop-timeout path, so neither a `Full` `Finalize` send nor
            // a channel disconnect is guaranteed. This flag makes the writer
            // worker always exit and finalize the WAV.
            let finalize_flag = Arc::new(AtomicBool::new(false));
            let writer_finalize_flag = finalize_flag.clone();
            let writer_worker = crate::commands::updater::UpdateBlocker::begin();
            let writer_guard = crate::recording::storage::CaptureFiles::attach_writer(&output_path);
            let writer_handle = spawn_worker(move |_| -> Result<(), String> {
                let _writer_worker = writer_worker;
                let _writer_guard = writer_guard;
                let mut writer = writer;
                let _stop_on_panic = control::StopOnWriterPanic(&stop_tx_for_size);
                let mut write_error = None::<String>;

                loop {
                    let mut samples = match next_writer_action(
                        writer_rx.recv_timeout(Duration::from_millis(100)),
                        writer_finalize_flag.load(Ordering::SeqCst),
                    ) {
                        WriterAction::Write(samples) => samples,
                        WriterAction::Stop => break,
                        WriterAction::Idle => continue,
                    };
                    let sample_bytes = (samples.len() * 2) as u64;
                    // Block write: hound's monomorphized i16 sample writer
                    // buffers the whole chunk in a recycled internal buffer and
                    // flushes it with a single `write_all`, instead of calling
                    // `WavWriter::write_sample` (per-sample format dispatch +
                    // BufWriter interaction) once per sample. This is hound's
                    // documented fast path and keeps the writer from
                    // backlogging under stop — that backlog was the root cause
                    // of the old "failed to stop within timeout" →
                    // unfinalized-WAV → deleted-recording chain.
                    // `SampleWriter16::flush` panics only if fewer than
                    // `samples.len()` samples were written; we write exactly
                    // that many, so it cannot panic here.
                    // Nothing more can be kept after the first failed block:
                    // end the take now, not when the user stops talking into a
                    // file that no longer grows.
                    if let Err(error) =
                        write_block_or_stop(&mut writer, &samples, &stop_tx_for_size)
                    {
                        write_error = Some(error);
                        break;
                    }

                    let new_total =
                        writer_bytes.fetch_add(sample_bytes, Ordering::SeqCst) + sample_bytes;
                    if RecordingSize::check(new_total).is_err() {
                        let _ = stop_tx_for_size.send(RecorderCommand::Stop {
                            post_roll: Duration::ZERO,
                        });
                    }

                    samples.clear();
                    let _ = recycle_tx.send(samples);
                }

                finish_writer(writer, write_error)?;

                let dropped = writer_dropped.load(Ordering::SeqCst);
                if dropped > 0 {
                    log::warn!(
                        "Dropped {} audio chunks because the writer queue was full",
                        dropped
                    );
                    return Err(format!(
                        "Recording integrity failure: dropped {dropped} audio chunks before WAV finalization"
                    ));
                }

                Ok(())
            });

            // Error callback that triggers stop on device errors (e.g., disconnection)
            let stop_tx_for_error = stop_tx_clone.clone();
            let error_occurred = Arc::new(Mutex::new(None::<String>));
            let error_occurred_for_callback = error_occurred.clone();

            let err_fn = move |err: cpal::StreamError| {
                // Detailed logging for audio device errors
                log::error!("═══════════════════════════════════════════════════════");
                log::error!("🔴 AUDIO DEVICE ERROR DETECTED");
                log::error!("═══════════════════════════════════════════════════════");
                log::error!("Error type: {:?}", err);
                log::error!("Error message: {}", err);
                log::error!("Action: Triggering graceful recording stop");
                log::error!("═══════════════════════════════════════════════════════");

                // Store the error
                if let Ok(mut guard) = error_occurred_for_callback.lock() {
                    *guard = Some(format!("Audio device error: {}", err));
                }
                // Signal the recording thread to stop
                let _ = stop_tx_for_error.send(RecorderCommand::Stop {
                    post_roll: Duration::ZERO,
                });
            };

            // Drain barrier flags shared between callback and stop path
            let stop_requested = Arc::new(AtomicBool::new(false));
            let callback_drained = Arc::new(AtomicBool::new(false));
            let first_callback = Arc::new(AtomicBool::new(false));

            // Common audio processing closure
            let process_audio = {
                let writer_tx_clone: SyncSender<WriterMsg> = writer_tx.clone();
                let dropped_chunks_clone = dropped_chunks.clone();
                let recycle_tx_for_drop = recycle_tx_for_drop.clone();
                let silence_event_tx_clone = silence_event_tx.clone();
                let silence_detector_clone = silence_detector.clone();
                let level_meter_clone = level_meter.clone();
                let audio_observed_rt = audio_observed.clone();
                let stop_requested_clone = stop_requested.clone();
                let callback_drained_clone = callback_drained.clone();
                let stream_tap_rt: Option<StreamTapRt> = stream_tap_rt;
                let capture_metrics_clone = capture_metrics.clone();
                let first_callback_clone = first_callback.clone();
                let capture_interrupt_rt = capture_interrupt.clone();

                move |f32_samples: &[f32], i16_samples: &[i16]| {
                    if capture_interrupt_rt.is_interrupted() {
                        callback_drained_clone.store(true, Ordering::SeqCst);
                        return;
                    }
                    first_callback_clone.store(true, Ordering::SeqCst);
                    // A panic in this real-time path would unwind into CPAL's
                    // `extern "C"` WASAPI callback (CPAL wraps it in no catch_unwind)
                    // and ABORT the whole process. Catch it and drop this buffer
                    // instead of crashing — covers both the recording and the
                    // stop/drain-window callbacks (the silent Windows stop crash).
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        // Drain barrier: if stop was requested, handle final write then exit
                        if stop_requested_clone.load(Ordering::SeqCst) {
                            // Only write on the first callback after stop; skip all subsequent ones
                            if !callback_drained_clone.load(Ordering::SeqCst) {
                                // Plan 060.1: the final buffer contributes capture
                                // speech evidence (no second scan, no allocation) and
                                // an unwritable final buffer is counted as dropped so
                                // the integrity check — not the no-speech gate — owns
                                // the outcome.
                                drain_final_callback(
                                    f32_samples,
                                    i16_samples,
                                    &capture_metrics_clone,
                                    &recycle_rx,
                                    &writer_tx_clone,
                                    &recycle_tx_for_drop,
                                    &dropped_chunks_clone,
                                    stream_tap_rt.as_ref(),
                                );
                                callback_drained_clone.store(true, Ordering::SeqCst);
                            }
                            return;
                        }
                        // Reuse one traversal for callback RMS and recording-wide metrics.
                        let rms = capture_metrics_clone.observe(f32_samples);

                        // Process with level meter
                        if let Ok(mut meter) = level_meter_clone.try_lock() {
                            let _ = meter.process_samples(f32_samples);
                        }

                        // Emit sparse silence detector events over a bounded side channel.
                        if let Ok(mut detector) = silence_detector_clone.try_lock() {
                            if let Some(event) = detector.update(rms) {
                                let _ = silence_event_tx_clone.try_send(event);
                            }
                            if detector.audio_observed() {
                                audio_observed_rt.store(true, Ordering::Relaxed);
                            }
                        }

                        enqueue_writer_chunk(
                            i16_samples,
                            &recycle_rx,
                            &writer_tx_clone,
                            &recycle_tx_for_drop,
                            &dropped_chunks_clone,
                            false,
                        );
                        if let Some(tap) = stream_tap_rt.as_ref() {
                            stream_tap::enqueue_frame_rt(tap, i16_samples);
                        }
                    }));
                }
            };

            let build_start = Instant::now();
            let stream = capture_interrupt.run_if_active(|| {
                stream::build_capture_stream(
                    &device,
                    &config,
                    &mut file_feed,
                    process_audio,
                    err_fn,
                    chunk_capacity,
                )
            })?;
            log::debug!(
                "⏱️ [REC TIMING] build_input_stream={}ms (+{}ms)",
                build_start.elapsed().as_millis(),
                started_at.elapsed().as_millis()
            );

            let play_start = Instant::now();
            if let Some(stream) = stream.as_ref() {
                if capture_interrupt
                    .run_if_active(|| {
                        stream.play().inspect_err(|e| {
                            log::error!("Failed to start audio stream: {}", e);
                        })
                    })?
                    .is_some()
                {
                    // Create the preview sink only after play. Cold sink setup
                    // must not delay frames reaching the WAV writer.
                    let _ = play_tx.send(());
                    log::info!("Audio stream started successfully");
                }
            }
            log::debug!(
                "⏱️ [REC TIMING] stream.play={}ms (+{}ms)",
                play_start.elapsed().as_millis(),
                started_at.elapsed().as_millis()
            );
            // Wait for stop signal
            let stop_reason = loop {
                if let Some(first_audio_ms) =
                    report_first_callback(&first_callback, &mut readiness_reporter.tx, started_at)
                {
                    capture_metrics
                        .start_to_first_audio_ms
                        .store(first_audio_ms, Ordering::Relaxed);
                    log::debug!("⏱️ [REC TIMING] first callback (+{}ms)", first_audio_ms);
                    break stop_rx.recv().ok();
                }
                match stop_rx.recv_timeout(Duration::from_millis(2)) {
                    Ok(reason) => {
                        readiness_reporter.stopped_before_ready(&first_callback, started_at);
                        break Some(reason);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                }
            };

            // Drain barrier: signal callback to drain and wait for acknowledgment
            stop_stages::mark(Mark::StopReceived);
            stop_after_post_roll(
                stop_reason.as_ref(),
                &stop_rx,
                &capture_metrics,
                &stop_requested,
            );
            stop_stages::mark(Mark::PostRollDone);
            let drain_start = Instant::now();
            let mut drain_timed_out = false;
            while !callback_drained.load(Ordering::SeqCst) && !capture_interrupt.is_interrupted() {
                if drain_start.elapsed() > Duration::from_millis(200) {
                    log::warn!(
                        "Drain timeout: proceeding with finalization after {}ms",
                        drain_start.elapsed().as_millis()
                    );
                    callback_drained.store(true, Ordering::SeqCst);
                    drain_timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            stop_stages::mark(Mark::DrainDone);
            let drain_acknowledged = callback_drained.load(Ordering::SeqCst) && !drain_timed_out;
            if drain_acknowledged {
                log::info!("Drain complete: callback acknowledged stop");
            }

            // A callback that acknowledged the drain sends nothing more, so the
            // stream is torn down after the result is handed over, off the path
            // to text. Otherwise it must stop before the writer finalizes.
            let stream = if drain_acknowledged {
                stream
            } else {
                teardown_stream(stream);
                None
            };

            // Signal the writer to finalize, NON-blockingly. A blocking
            // `send(Finalize)` could stall teardown if the queue were full or
            // the writer were blocked on a slow/hung filesystem. `try_send`
            // cannot block; if the message does not fit, the following
            // `drop(writer_tx)` disconnects the channel and the writer's recv
            // loop exits anyway, so finalize still runs either way. (No new
            // Chunks can arrive: the callback acknowledged the drain or the
            // stream was already dropped above.)
            // Signal finalize via the flag BEFORE the best-effort message, so a
            // full queue or a still-alive callback sender (Windows stream-drop
            // timeout) cannot prevent the writer from finalizing.
            finalize_flag.store(true, Ordering::SeqCst);
            let _ = writer_tx.try_send(WriterMsg::Finalize);
            drop(writer_tx);
            let stream_tap_worker = stream_tap_finalizer.map(|finalizer| finalizer.finalize());

            // Bound the writer join so a slow/hung writer cannot block teardown
            // indefinitely. On timeout the worker is detached — hound's
            // `WavWriter::drop` finalizes the header when it eventually exits —
            // so a normally-terminating worker never leaves the file
            // unfinalized-but-alive. See [`WRITER_JOIN_TIMEOUT`] and
            // [`join_writer_bounded`].
            let writer_result = join_writer_bounded(writer_handle, WRITER_JOIN_TIMEOUT);
            if let Some(worker) = stream_tap_worker {
                let _ = join_stream_tap_bounded(worker, STREAM_TAP_JOIN_TIMEOUT);
            }
            stop_stages::mark(Mark::WriterTapJoined);
            let speech_detected = silence_detector
                .lock()
                .map(|detector| detector.speech_detected())
                .unwrap_or(false);
            let metrics = capture_metrics.snapshot(
                config.sample_rate().0,
                config.channels(),
                speech_detected,
            );
            let device_error = error_occurred.lock().ok().and_then(|guard| guard.clone());
            let message = match stop_reason {
                Some(RecorderCommand::Stop { .. }) => "Recording stopped by user",
                None => "Recording stopped",
            };
            let result =
                finish_capture(&last_capture_metrics, metrics, writer_result, device_error)
                    .map(|()| message.to_string());
            let _ = early_result.send(result.clone());
            teardown_stream(stream);
            result
        });

        // Set the handle using the guard we already have
        *handle_guard = Some(RecordingHandle {
            stop_tx,
            thread_handle,
            capture_metrics: take_capture_metrics,
        });

        // Store the audio level receiver

        // Store the silence event receiver
        *self
            .silence_event_receiver
            .lock()
            .map_err(|e| format!("Failed to acquire lock: {}", e))? = Some(silence_event_rx);
        *self
            .audio_level_receiver
            .lock()
            .map_err(|e| format!("Failed to acquire lock: {}", e))? = Some(audio_level_rx);

        Ok(ready_rx)
    }

    /// Detach the active recording handle and clear side-channel receivers
    /// under a short lock so the caller can release `RecorderState`'s mutex
    /// before waiting for post-roll, drain, and WAV finalization.
    pub fn take_pending_stop(&mut self) -> Result<Option<PendingRecordingStop>, String> {
        let handle = self
            .recording_handle
            .lock()
            .map_err(|e| format!("Failed to acquire lock: {}", e))?
            .take();

        if let Ok(mut guard) = self.silence_event_receiver.lock() {
            guard.take();
        }
        if let Ok(mut guard) = self.audio_level_receiver.lock() {
            guard.take();
        }

        Ok(handle.map(|handle| {
            self.active_stops.fetch_add(1, Ordering::AcqRel);
            PendingRecordingStop {
                handle: Some(handle),
                active_stops: self.active_stops.clone(),
            }
        }))
    }

    pub fn stop_recording(&mut self) -> Result<String, String> {
        self.stop_recording_with_post_roll(Duration::ZERO)
    }

    pub fn stop_recording_with_post_roll(&mut self, post_roll: Duration) -> Result<String, String> {
        let Some(pending) = self.take_pending_stop()? else {
            return Err("Not recording".to_string());
        };
        pending.stop_blocking_preserving_metrics(post_roll)
    }
}

#[cfg(test)]
#[path = "recorder_stop_tests.rs"]
mod stop_tests;
#[cfg(test)]
#[path = "recorder_tests.rs"]
mod tests;

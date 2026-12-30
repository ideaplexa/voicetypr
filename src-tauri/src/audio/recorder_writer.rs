use super::control::RecorderCommand;
use super::metrics::CaptureMetricsAccumulator;
use crate::audio::stream_tap::{self, StreamTapRt, StreamTapWorkerSummary};
use crate::audio::worker::Worker;
use cpal::traits::{DeviceTrait, HostTrait};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::time::Duration;

// Type-safe recording size limits
pub struct RecordingSize;

impl RecordingSize {
    const MAX_RECORDING_SIZE: u64 = 500 * 1024 * 1024; // 500MB max for recordings

    pub fn check(size: u64) -> Result<(), String> {
        if size > Self::MAX_RECORDING_SIZE {
            return Err(format!(
                "Recording size {} bytes ({:.1}MB) exceeds maximum of 500MB",
                size,
                size as f64 / 1024.0 / 1024.0
            ));
        }
        Ok(())
    }
}
pub(super) const WRITER_QUEUE_CAPACITY: usize = 128; // Bounded memory; multi-second disk-stall slack.

// Hard cap on preallocated WAV-writer chunk pool memory per recording start.
// Keeps per-start pool memory bounded to ~2–3 MiB even on hosts that advertise
// large max buffer sizes (e.g. 65536 stereo frames = 256 KiB/chunk), while
// preserving multi-second disk-stall headroom.
pub(super) const WRITER_POOL_MAX_BYTES: usize = 2 * 1024 * 1024;
pub(super) const WRITER_POOL_MIN_QUEUE: usize = 8;

// Minimum capacity (in i16 samples) of each recycled chunk and each scratch
// conversion buffer. Real audio devices never deliver per-callback buffers this
// large, so this floor guarantees a reused buffer can swallow any realistic
// callback payload without growing — growing would allocate on the real-time
// audio thread and glitch the capture.
pub(super) const CHUNK_CAPACITY_MIN: usize = 8192;
// Fallback per-callback frame bound used when a host reports no buffer-size
// range for its default input config (some ALSA/OSS setups). 8192 frames
// comfortably exceeds the largest buffer real input devices expose.
pub(super) const CHUNK_FALLBACK_FRAMES: usize = 8192;
// Buffers preallocated beyond the writer-queue depth so one is always free while
// another is being written and a third is being assembled in the callback. By
// conservation this guarantees the recycle channel is never empty during capture:
// the RT callback only ever reuses a buffer — it never allocates (plan 008).
pub(super) const CHUNK_POOL_SLACK: usize = 4;
// Capacity of the recycle (free-pool) channel. It must hold the ENTIRE
// preallocated pool so returning a buffer never blocks and never heap-allocates:
// a bounded `sync_channel` is backed by a fixed ring buffer (no per-send node,
// unlike an unbounded `channel`), keeping the RT callback's queue-full drop path
// alloc-free. By conservation the channel can never contain more than
// `WRITER_QUEUE_CAPACITY + CHUNK_POOL_SLACK` buffers at once, so this exact bound
// makes `try_send` on the real-time thread always succeed without blocking.
pub(super) const RECYCLE_CHANNEL_CAPACITY: usize = WRITER_QUEUE_CAPACITY + CHUNK_POOL_SLACK;

/// Derive bounded `(writer_queue_capacity, recycle_pool_capacity)` for a given
/// per-chunk sample capacity so total preallocated memory stays within
/// [`WRITER_POOL_MAX_BYTES`] (with a floor of [`WRITER_POOL_MIN_QUEUE`] queue
/// slots) while maintaining exact conservation (`recycle == queue + slack`).
pub(super) fn writer_pool_capacities(chunk_capacity: usize) -> (usize, usize) {
    let bytes_per_chunk = chunk_capacity
        .max(1)
        .saturating_mul(std::mem::size_of::<i16>());
    let total_chunks = (WRITER_POOL_MAX_BYTES / bytes_per_chunk).clamp(
        WRITER_POOL_MIN_QUEUE + CHUNK_POOL_SLACK,
        RECYCLE_CHANNEL_CAPACITY,
    );
    let queue_capacity = total_chunks.saturating_sub(CHUNK_POOL_SLACK).max(1);
    (queue_capacity, queue_capacity + CHUNK_POOL_SLACK)
}

/// Hard deadline the recording thread gives the WAV writer worker to drain its
/// bounded queue and finalize during stop. With the block-write fast path the
/// writer finishes in microseconds; this is pure defense against a writer
/// stalled on a pathological filesystem. Must stay small enough that
/// [`STOP_JOIN_TIMEOUT`] comfortably covers it plus the drain + platform
/// stream-drop budgets.
pub(super) const WRITER_JOIN_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const STREAM_TAP_JOIN_TIMEOUT: Duration = Duration::from_millis(100);

pub(super) enum WriterMsg {
    Chunk(Vec<i16>),
    Finalize,
}

/// One writer-loop step, factored out so the disconnect-independent finalize
/// path is unit-testable.
#[derive(Debug)]
pub(super) enum WriterAction {
    Write(Vec<i16>),
    Stop,
    Idle,
}

/// Maps a `recv_timeout` outcome + the finalize flag to the writer's next step.
/// The `Timeout + finalize_requested => Stop` arm is the disconnect-independent
/// finalize: it fires even when a callback `writer_tx` clone keeps the channel
/// alive (Windows stream-drop timeout) so a `Full` `Finalize` never arrives and
/// the channel never disconnects.
pub(super) fn next_writer_action(
    recv: Result<WriterMsg, mpsc::RecvTimeoutError>,
    finalize_requested: bool,
) -> WriterAction {
    match recv {
        Ok(WriterMsg::Chunk(samples)) => WriterAction::Write(samples),
        Ok(WriterMsg::Finalize) => WriterAction::Stop,
        Err(mpsc::RecvTimeoutError::Disconnected) => WriterAction::Stop,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            if finalize_requested {
                WriterAction::Stop
            } else {
                WriterAction::Idle
            }
        }
    }
}

fn send_chunk_or_drop(
    chunk: Vec<i16>,
    writer_tx: &SyncSender<WriterMsg>,
    recycle_tx: &SyncSender<Vec<i16>>,
    dropped_chunks: &AtomicU64,
    count_disconnected: bool,
) {
    match writer_tx.try_send(WriterMsg::Chunk(chunk)) {
        Ok(()) => {}
        Err(TrySendError::Full(WriterMsg::Chunk(mut chunk))) => {
            dropped_chunks.fetch_add(1, Ordering::SeqCst);
            chunk.clear();
            // try_send: never blocks or allocates on the RT thread. By
            // conservation the recycle channel always has room.
            let _ = recycle_tx.try_send(chunk);
        }
        Err(TrySendError::Full(WriterMsg::Finalize)) => {
            if count_disconnected {
                dropped_chunks.fetch_add(1, Ordering::SeqCst);
            }
        }
        Err(TrySendError::Disconnected(_)) => {
            if count_disconnected {
                dropped_chunks.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}

/// Real-time-safe chunk enqueue: reuses preallocated pool buffers and NEVER
/// heap-reallocates on the audio callback thread (Invariant 1). If a host
/// delivers more samples than a single recycled chunk's capacity, splits across
/// preallocated chunks and counts any sub-chunk that cannot be enqueued as
/// dropped.
pub(super) fn enqueue_writer_chunk(
    i16_samples: &[i16],
    recycle_rx: &mpsc::Receiver<Vec<i16>>,
    writer_tx: &SyncSender<WriterMsg>,
    recycle_tx: &SyncSender<Vec<i16>>,
    dropped_chunks: &AtomicU64,
    count_disconnected: bool,
) {
    let Ok(mut chunk) = recycle_rx.try_recv() else {
        dropped_chunks.fetch_add(1, Ordering::SeqCst);
        return;
    };
    chunk.clear();
    let cap = chunk.capacity();
    if i16_samples.len() <= cap {
        chunk.extend_from_slice(i16_samples);
        send_chunk_or_drop(
            chunk,
            writer_tx,
            recycle_tx,
            dropped_chunks,
            count_disconnected,
        );
        return;
    }
    if cap == 0 {
        dropped_chunks.fetch_add(1, Ordering::SeqCst);
        let _ = recycle_tx.try_send(chunk);
        return;
    }
    let mut parts = i16_samples.chunks(cap);
    if let Some(first) = parts.next() {
        chunk.extend_from_slice(first);
        send_chunk_or_drop(
            chunk,
            writer_tx,
            recycle_tx,
            dropped_chunks,
            count_disconnected,
        );
    }
    for part in parts {
        let Ok(mut next) = recycle_rx.try_recv() else {
            dropped_chunks.fetch_add(1, Ordering::SeqCst);
            continue;
        };
        next.clear();
        if part.len() > next.capacity() {
            dropped_chunks.fetch_add(1, Ordering::SeqCst);
            let _ = recycle_tx.try_send(next);
            continue;
        }
        next.extend_from_slice(part);
        send_chunk_or_drop(
            next,
            writer_tx,
            recycle_tx,
            dropped_chunks,
            count_disconnected,
        );
    }
}

/// One final-callback drain step (plan 060.1), factored out so the evidence +
/// integrity guarantees are unit-testable.
///
/// The stop boundary usually lands right after the last word, so the final
/// buffer MUST feed the shared capture speech evidence — otherwise the
/// no-speech gate can delete a recording whose speech the metrics never saw.
/// And a final buffer that cannot reach the writer must be COUNTED as
/// dropped, so the writer's integrity check fails the recording instead of
/// presenting a silently truncated WAV (with clean-looking evidence) as
/// complete. Single traversal, atomics only, no allocation — runs on the
/// real-time callback thread.
#[allow(clippy::too_many_arguments)]
pub(super) fn drain_final_callback(
    f32_samples: &[f32],
    i16_samples: &[i16],
    capture_metrics: &CaptureMetricsAccumulator,
    recycle_rx: &mpsc::Receiver<Vec<i16>>,
    writer_tx: &SyncSender<WriterMsg>,
    recycle_tx: &SyncSender<Vec<i16>>,
    dropped_chunks: &AtomicU64,
    stream_tap_rt: Option<&StreamTapRt>,
) {
    // Evidence contribution shares the steady-state path's single traversal.
    // Level meter / silence detector stay steady-state-only: they drive live
    // UI, not evidence, and the stream is closing anyway.
    capture_metrics.observe(f32_samples);
    if let Some(tap) = stream_tap_rt {
        stream_tap::enqueue_frame_rt(tap, i16_samples);
    }

    enqueue_writer_chunk(
        i16_samples,
        recycle_rx,
        writer_tx,
        recycle_tx,
        dropped_chunks,
        true,
    );
}

pub(in crate::audio) fn f32_to_i16(sample: f32) -> i16 {
    let clamped = sample.clamp(-1.0, 1.0);
    (clamped * 32767.0) as i16
}

pub(super) fn i16_to_f32(sample: i16) -> f32 {
    sample as f32 / i16::MAX as f32
}

pub(super) fn u16_to_f32(sample: u16) -> f32 {
    (sample as f32 - 32768.0) / 32768.0
}

pub(super) fn u16_to_i16(sample: u16) -> i16 {
    (sample as i32 - 32768) as i16
}

/// Upper bound on a *plausible* per-callback frame count. CPAL's WASAPI backend
/// reports `SupportedBufferSize::Range { max: u32::MAX }` for the normal software
/// audio stack (its `GetBufferSizeLimits` only succeeds for hardware-offloaded
/// audio). Trusting that value made the chunk-pool preallocation below request
/// terabytes of RAM and ABORT the process on Windows (silent crash, no panic).
/// Real input callbacks deliver at most a few thousand frames, so any reported
/// max above this ceiling is treated as "unknown" and falls back to a safe default.
pub(super) const MAX_REASONABLE_CALLBACK_FRAMES: usize = 1 << 16; // 65536 frames (~1.3s @ 48kHz)

/// Sanitizes a device-reported max buffer size (in frames) into a trustworthy
/// bound, rejecting bogus/unbounded values (0, or above
/// [`MAX_REASONABLE_CALLBACK_FRAMES`]) so the chunk pool never preallocates from a
/// garbage size. Returns `None` (→ caller falls back) for rejected values.
pub(super) fn sane_max_frames(reported_max: u32) -> Option<usize> {
    let frames = reported_max as usize;
    (1..=MAX_REASONABLE_CALLBACK_FRAMES)
        .contains(&frames)
        .then_some(frames)
}

/// Finds the named input device. The system default is checked first: the chosen
/// mic usually is the default, and that skips walking the device list. Only
/// devices with that name are probed for input: on macOS each probe builds a
/// HAL AudioUnit.
pub(crate) fn find_input_device(
    host: &cpal::Host,
    name: &str,
) -> Result<Option<cpal::Device>, cpal::DevicesError> {
    let named = |device: &cpal::Device| device.name().is_ok_and(|n| n == name);
    if let Some(device) = host.default_input_device().filter(named) {
        return Ok(Some(device));
    }
    // On macOS, filter by name before probing `supports_input()` so non-matching
    // devices skip HAL AudioUnit creation. Keep `input_devices()` on other OSes
    // (on Windows WASAPI, `supports_input()` filters out render endpoints before
    // opening their property stores).
    #[cfg(target_os = "macos")]
    {
        Ok(host
            .devices()?
            .filter(named)
            .find(DeviceTrait::supports_input))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(host.input_devices()?.find(named))
    }
}

/// Largest callback payload (in i16 samples) a CPAL input stream built from
/// `config` could ever deliver on the real-time thread.
///
/// CPAL always delivers exactly one buffer per callback, and the host can only
/// pick a frame count inside the device's supported buffer-size range, so the
/// range maximum (times the channel count) bounds every callback's sample count.
/// Sizing every preallocated chunk — and the scratch conversion buffers — to this
/// bound means `extend_from_slice` on the real-time thread never reallocates.
pub(super) fn max_callback_samples(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
) -> usize {
    let channels = config.channels() as usize;
    let format = config.sample_format();
    let max_frames = device
        .supported_input_configs()
        .ok()
        .into_iter()
        .flatten()
        .filter(|c| c.channels() == config.channels() && c.sample_format() == format)
        .filter_map(|c| match c.buffer_size() {
            cpal::SupportedBufferSize::Range { max, .. } => sane_max_frames(*max),
            cpal::SupportedBufferSize::Unknown => None,
        })
        .max()
        .unwrap_or(CHUNK_FALLBACK_FRAMES);
    chunk_capacity_for(max_frames, channels)
}

/// Pure core of [`max_callback_samples`]: the capacity (in i16 samples) needed so
/// a reused buffer never grows for a callback delivering `max_frames` frames
/// across `channels`. Floored at [`CHUNK_CAPACITY_MIN`] so a device that
/// under-reports its range still leaves headroom.
pub(super) fn chunk_capacity_for(max_frames: usize, channels: usize) -> usize {
    max_frames.saturating_mul(channels).max(CHUNK_CAPACITY_MIN)
}

/// Joins the WAV writer worker with a hard deadline.
///
/// The writer's exit wakes the join at once (see [`Worker`]). With the
/// block-write fast path the writer drains its bounded queue in microseconds;
/// the deadline is pure defense against a writer stalled on a pathological
/// filesystem.
///
/// On timeout the handle is dropped (the worker is detached) and we return an
/// error that [`stop_error_is_unfinalized`] classifies as "do not transcribe".
/// hound's `WavWriter::drop` updates the WAV header when the detached worker
/// eventually exits, so the file is never left unfinalized-but-alive by a
/// normally-terminating worker — only a worker that is *hung forever* (e.g. an
/// unresponsive network filesystem) can leave the header stale, and in that
/// case the command layer refuses to transcribe AND refuses to delete the file
/// (see the `stop_unfinalized` branch in the `stop_recording` command), so no
/// half-written file is ever fed to the model or torn out from under the worker.
pub(super) fn join_writer_bounded(
    handle: Worker<Result<(), String>>,
    deadline: Duration,
) -> Result<(), String> {
    match handle.join_within(deadline) {
        Some(Ok(result)) => result,
        Some(Err(_)) => Err("Writer thread panicked".to_string()),
        None => {
            log::error!(
                "Writer did not finalize within {}ms; detaching worker (hound Drop will finalize on exit)",
                deadline.as_millis()
            );
            Err("Writer thread failed to finalize within timeout".to_string())
        }
    }
}

pub(super) fn join_stream_tap_bounded(
    handle: Worker<StreamTapWorkerSummary>,
    deadline: Duration,
) -> Option<StreamTapWorkerSummary> {
    match handle.join_within(deadline) {
        Some(Ok(summary)) => Some(summary),
        Some(Err(_)) => {
            log::warn!("Stream tap worker panicked after WAV finalization");
            None
        }
        None => {
            log::warn!(
                "Stream tap worker did not finish within {}ms; detaching so preview finalization cannot block the WAV stop path",
                deadline.as_millis()
            );
            None
        }
    }
}

/// Prefixes of a stop error whose capture lost audio after it started: the
/// file holds only what was written before the failure. A full disk is named
/// apart so the user knows what to fix.
pub(super) const DISK_FULL: &str = "Recording disk full: ";
pub(super) const WRITE_FAILED: &str = "Recording write failed: ";

pub(super) fn disk_full(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{QuotaExceeded, StorageFull};
    // ENOSPC and EDQUOT; Windows ERROR_HANDLE_DISK_FULL and ERROR_DISK_FULL.
    // Some Unix targets still report EDQUOT as an unknown raw OS error, so the
    // libc constants are authoritative where ErrorKind is not precise enough.
    if matches!(error.kind(), StorageFull | QuotaExceeded) {
        return true;
    }
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(39 | 112)) {
        return true;
    }
    #[cfg(unix)]
    if error
        .raw_os_error()
        .is_some_and(|code| code == libc::ENOSPC || code == libc::EDQUOT)
    {
        return true;
    }
    false
}

/// One chunk through hound's block writer; see the writer worker.
pub(super) fn write_block<W: std::io::Write + std::io::Seek>(
    writer: &mut hound::WavWriter<W>,
    samples: &[i16],
) -> Result<(), String> {
    let mut sample_writer = writer.get_i16_writer(samples.len() as u32);
    for &sample in samples {
        sample_writer.write_sample(sample);
    }
    sample_writer.flush().map_err(|e| write_failure(&e))
}

/// Write one chunk; the first failure asks the capture to stop without
/// post-roll, because audio after that point cannot reach the disk.
pub(super) fn write_block_or_stop<W: std::io::Write + std::io::Seek>(
    writer: &mut hound::WavWriter<W>,
    samples: &[i16],
    stop_tx: &mpsc::Sender<RecorderCommand>,
) -> Result<(), String> {
    if let Err(error) = write_block(writer, samples) {
        let _ = stop_tx.send(RecorderCommand::Stop {
            post_roll: Duration::ZERO,
        });
        return Err(error);
    }
    Ok(())
}

/// Write the header's sizes. A failed write names the cause better than the
/// finalize that follows it on the same disk. A finalize that fails may also
/// have lost buffered samples, so it is a write failure too.
pub(super) fn finish_writer<W: std::io::Write + std::io::Seek>(
    writer: hound::WavWriter<W>,
    write_error: Option<String>,
) -> Result<(), String> {
    let finalized = writer.finalize();
    if let Some(error) = write_error {
        return Err(error);
    }
    finalized.map_err(|e| match &e {
        hound::Error::IoError(io) if disk_full(io) => write_failure(&e),
        _ => format!("{WRITE_FAILED}WAV finalize failed: {e}"),
    })
}

pub(super) fn write_failure(error: &hound::Error) -> String {
    match error {
        hound::Error::IoError(io) if disk_full(io) => format!("{DISK_FULL}{error}"),
        _ => format!("{WRITE_FAILED}{error}"),
    }
}

/// Audio stopped reaching the disk partway through the take, for any reason:
/// the capture is incomplete, and is never delivered as if it were whole.
pub(crate) fn stop_error_is_incomplete(error: &str) -> bool {
    error.starts_with(DISK_FULL)
        || error.starts_with(WRITE_FAILED)
        || error.contains("thread panicked")
        || error.contains("within timeout")
}

/// The capture stopped because the disk was full: the samples written before
/// that are on disk, and the take ended there.
pub(crate) fn stop_error_is_disk_full(error: &str) -> bool {
    error.starts_with(DISK_FULL)
}

/// Classifies an error returned by [`AudioRecorder::stop_recording`]. Returns true when the
/// recording worker did NOT finish, or the WAV writer could not finalize the file, so the
/// capture must not be transcribed. A worker that finishes with an error (e.g. a CPAL device
/// error) finalizes the WAV first, so those return false and the captured audio can still be
/// recovered.
pub(crate) fn stop_error_is_unfinalized(error: &str) -> bool {
    error.contains("failed to stop within timeout")
        || error.contains("failed to finalize within timeout")
        || error.contains("panicked")
        || error.contains("WAV finalize failed:")
}

pub(crate) fn stop_error_is_integrity_failure(error: &str) -> bool {
    error.starts_with("Recording integrity failure:")
}

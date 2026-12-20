use super::coverage::{StreamCoverage, StreamEnd};
use super::protocol::encode_i16_le_base64;
use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetCommand, ParakeetStreamConfig, ParakeetStreamEngine};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::AppHandle;

pub(super) const STREAM_INACTIVITY_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const STREAM_FINALIZE_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const STREAM_OPEN_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const STREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// Bounded queue for cosmetic preview PCM only. Chunks typically arrive every
/// ~100–320 ms (see `chunk_ms` / preview cadence); capacity 64 keeps ~6–20 s of
/// preview backlog without unbounded RAM growth while the sidecar drains stdin.
pub(super) const STREAM_PREVIEW_CHUNK_CHANNEL_CAPACITY: usize = 64;
/// Terminal finalize/cancel signals use a separate channel so they are not stuck
/// behind a full preview chunk queue.
pub(super) const STREAM_TERMINAL_CONTROL_CHANNEL_CAPACITY: usize = 8;

#[derive(Debug, Clone)]
pub struct ParakeetStreamPartial {
    pub text: String,
    pub is_confirmed: bool,
    pub confidence: Option<f32>,
}

/// Ack for one `stream_warm`: the warm's ms, or `None` when it did not run.
pub(super) type StreamWarmAck = tokio::sync::oneshot::Sender<Option<u64>>;
pub(in crate::parakeet) type StreamActive = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct ParakeetStreamHandle {
    pub(super) coverage: StreamCoverage,
    pub(super) chunk_tx: tokio::sync::mpsc::Sender<Vec<i16>>,
    pub(super) terminal_tx: tokio::sync::mpsc::Sender<StreamTerminalControl>,
    pub(super) warm_tx: tokio::sync::mpsc::Sender<StreamWarmAck>,
    pub(super) stream_finalizing: Arc<AtomicBool>,
    pub(super) final_rx: tokio::sync::Mutex<
        Option<tokio::sync::oneshot::Receiver<Result<StreamEnd, ParakeetError>>>,
    >,
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
#[derive(Clone)]
pub(crate) struct StreamWarmer {
    pub(super) warm_tx: tokio::sync::mpsc::Sender<StreamWarmAck>,
    pub(super) stream_finalizing: Arc<AtomicBool>,
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
impl StreamWarmer {
    /// The stream still takes audio: not finalizing, cancelled or ended.
    pub(crate) fn open(&self) -> bool {
        !self.stream_finalizing.load(Ordering::SeqCst) && !self.warm_tx.is_closed()
    }

    /// Resolves when the sidecar ran the warm, skipped it, or the stream ended.
    pub(crate) async fn warm(&self) -> Option<u64> {
        let (ack, done) = tokio::sync::oneshot::channel();
        self.warm_tx.try_send(ack).ok()?;
        done.await.ok().flatten()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum StreamTerminalControl {
    Finalize,
    Cancel,
}

pub struct ParakeetStreamOpenRequest {
    pub app: AppHandle,
    pub model_id: String,
    pub model_version: Option<String>,
    pub language: Option<String>,
    pub sample_rate: u32,
    pub channels: u16,
    pub engine: ParakeetStreamEngine,
    pub chunk_ms: Option<u16>,
    pub config: Option<ParakeetStreamConfig>,
    pub warm: bool,
    pub(in crate::parakeet) active: Option<StreamActive>,
}

impl ParakeetStreamHandle {
    pub fn send_chunk(&self, samples: &[i16]) -> Result<(), ParakeetError> {
        use tokio::sync::mpsc::error::TrySendError;

        let count = samples.len() as u64;
        let terminated = if self.stream_finalizing.load(Ordering::SeqCst) {
            true
        } else {
            match self.chunk_tx.try_send(samples.to_vec()) {
                Ok(()) => {
                    self.coverage
                        .accepted_samples
                        .fetch_add(count, Ordering::Relaxed);
                    return Ok(());
                }
                Err(TrySendError::Full(_)) => false,
                Err(TrySendError::Closed(_)) => true,
            }
        };
        self.coverage.dropped_chunks.fetch_add(1, Ordering::Relaxed);
        self.coverage
            .dropped_samples
            .fetch_add(count, Ordering::Relaxed);
        if terminated {
            Err(ParakeetError::Terminated)
        } else {
            // Preview remains usable; the final report invalidates coverage.
            Ok(())
        }
    }

    /// Asks the sidecar for one keep-warm between this stream's live decodes.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    pub(crate) fn warmer(&self) -> StreamWarmer {
        StreamWarmer {
            warm_tx: self.warm_tx.clone(),
            stream_finalizing: self.stream_finalizing.clone(),
        }
    }

    pub async fn finalize(&self) -> Result<String, ParakeetError> {
        self.finish().await.map(|end| end.text)
    }

    pub(super) async fn finish(&self) -> Result<StreamEnd, ParakeetError> {
        let Some(rx) = self.final_rx.lock().await.take() else {
            return Err(ParakeetError::SidecarError {
                code: "stream_already_finalized".to_string(),
                message: "Stream finalization was already requested".to_string(),
            });
        };
        self.stream_finalizing.store(true, Ordering::SeqCst);
        self.terminal_tx
            .send(StreamTerminalControl::Finalize)
            .await
            .map_err(|_| ParakeetError::Terminated)?;
        match tokio::time::timeout(STREAM_FINALIZE_TIMEOUT, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ParakeetError::Terminated),
            Err(_) => Err(ParakeetError::Timeout {
                operation: "finalize_stream".to_string(),
                timeout_secs: STREAM_FINALIZE_TIMEOUT.as_secs(),
            }),
        }
    }

    pub fn cancel(&self) {
        self.stream_finalizing.store(true, Ordering::SeqCst);
        let _ = self.terminal_tx.try_send(StreamTerminalControl::Cancel);
    }
}

impl Drop for ParakeetStreamHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Every preview chunk already accepted into the bounded queue, in FIFO order,
/// before `FinalizeStream` is written to the sidecar.
pub(super) fn drain_buffered_preview_chunks(
    chunk_rx: &mut tokio::sync::mpsc::Receiver<Vec<i16>>,
) -> Vec<Vec<i16>> {
    let mut drained = Vec::new();
    while let Ok(samples) = chunk_rx.try_recv() {
        drained.push(samples);
    }
    drained
}

/// Sidecar writes for a finalize terminal signal: all buffered preview chunks, then finalize.
pub(super) fn finalize_terminal_command_sequence(
    chunk_rx: &mut tokio::sync::mpsc::Receiver<Vec<i16>>,
) -> Vec<ParakeetCommand> {
    drain_buffered_preview_chunks(chunk_rx)
        .into_iter()
        .map(|samples| ParakeetCommand::AudioChunk {
            pcm_b64: encode_i16_le_base64(&samples),
        })
        .chain(std::iter::once(ParakeetCommand::FinalizeStream {}))
        .collect()
}

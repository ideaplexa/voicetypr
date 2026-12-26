//! Bounded bridge from the synchronous tap worker to a single provider task.
//! A dropped handle, overflow or drain timeout must disconnect, not leave a
//! billable stream running. Only the provider can prove its final is complete.
use super::common::SttError;
use super::ws_audio::Control;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio_tungstenite::{tungstenite::handshake::client::Request, MaybeTlsStream, WebSocketStream};

const FINALIZE_TIMEOUT: Duration = Duration::from_secs(3);
/// Ten seconds absorbs brief network hiccups without retaining a long recording.
const AUDIO_BUFFER_SECONDS: usize = 10;
/// Slot count only: the tap delivers one chunk per audio callback (about 10 ms),
/// so this must hold more than `AUDIO_BUFFER_SECONDS` of chunks. The sample
/// budget above is the real memory bound.
const AUDIO_QUEUE_CAPACITY: usize = 2048;

/// Sync handle over the async WS task. Mirrors `ParakeetStreamHandle`.
pub struct StreamHandle {
    tx: mpsc::Sender<Control>,
    queued_samples: Arc<AtomicUsize>,
    max_samples: usize,
    failed: AtomicBool,
    task: tokio::task::JoinHandle<()>,
    final_rx: Mutex<Option<oneshot::Receiver<Result<String, SttError>>>>,
}

impl StreamHandle {
    /// Enqueue a PCM chunk. Non-blocking: never waits on the socket.
    pub fn send_chunk(&self, samples: &[i16]) -> Result<(), SttError> {
        // Report the first failure only; finalize still rejects the entire stream.
        if self.failed.load(Ordering::Relaxed) {
            return Ok(());
        }
        if self
            .queued_samples
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |queued| {
                queued
                    .checked_add(samples.len())
                    .filter(|&total| total <= self.max_samples)
            })
            .is_err()
        {
            self.failed.store(true, Ordering::Relaxed);
            self.task.abort();
            return Err(SttError::Network);
        }
        if self.tx.try_send(Control::Chunk(samples.to_vec())).is_err() {
            self.queued_samples
                .fetch_sub(samples.len(), Ordering::Relaxed);
            self.failed.store(true, Ordering::Relaxed);
            self.task.abort();
            return Err(SttError::Network);
        }
        Ok(())
    }

    /// Request end-of-stream and await the final committed text, bounded by
    /// [`FINALIZE_TIMEOUT`]. On timeout/transport error returns `Err` so the caller
    /// falls back to REST-on-WAV.
    pub async fn finalize(&self) -> Result<String, SttError> {
        if self.failed.load(Ordering::Relaxed) {
            return Err(SttError::Network);
        }
        let Some(rx) = self.final_rx.lock().await.take() else {
            return Err(SttError::BadResponse);
        };
        let result = tokio::time::timeout(FINALIZE_TIMEOUT, async {
            // A send error means the provider task has already finished and
            // resolved (or dropped) `final_tx`; waiting for the receiver preserves
            // its classified error instead of masking it as a channel failure.
            let _ = self.tx.send(Control::Finalize).await;
            rx.await.map_err(|_| SttError::Network)?
        })
        .await;
        match result {
            Ok(result) => result,
            Err(_) => {
                self.task.abort();
                Err(SttError::Timeout)
            }
        }
    }

    /// The provider task is gone; `finalize` still reports why.
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    pub fn cancel(&self) {
        self.task.abort();
    }
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct AudioQueue {
    pub control: mpsc::Receiver<Control>,
    pub queued_samples: Arc<AtomicUsize>,
}

pub(super) fn spawn_on<F>(
    runtime: &tokio::runtime::Handle,
    sample_rate: u32,
    channels: u16,
    run: impl FnOnce(AudioQueue) -> F,
) -> StreamHandle
where
    F: Future<Output = Result<String, SttError>> + Send + 'static,
{
    let max_samples = sample_rate as usize * channels as usize * AUDIO_BUFFER_SECONDS;
    let queued_samples = Arc::new(AtomicUsize::new(0));
    let (tx, control) = mpsc::channel(AUDIO_QUEUE_CAPACITY);
    let (final_tx, final_rx) = oneshot::channel();
    let session = run(AudioQueue {
        control,
        queued_samples: queued_samples.clone(),
    });
    let task = runtime.spawn(async move {
        let _ = final_tx.send(session.await);
    });
    StreamHandle {
        tx,
        queued_samples,
        max_samples,
        failed: AtomicBool::new(false),
        task,
        final_rx: Mutex::new(Some(final_rx)),
    }
}

#[cfg(test)]
pub(super) fn spawn<F>(
    sample_rate: u32,
    channels: u16,
    run: impl FnOnce(AudioQueue) -> F,
) -> StreamHandle
where
    F: Future<Output = Result<String, SttError>> + Send + 'static,
{
    spawn_on(
        &tokio::runtime::Handle::current(),
        sample_rate,
        channels,
        run,
    )
}

pub(super) async fn connect(
    request: Request,
    provider: &'static str,
) -> Result<WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>, SttError> {
    let connector = crate::tls::websocket_connector().map_err(|_| {
        log::warn!("provider={provider} status=unknown code=tls_configuration");
        SttError::Network
    })?;
    tokio_tungstenite::connect_async_tls_with_config(request, None, false, Some(connector))
        .await
        .map(|(stream, _)| stream)
        .map_err(|_| {
            log::warn!("provider={provider} status=unknown code=network");
            SttError::Network
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn finalize_resolves_exactly_once_after_audio() {
        let stream = spawn(16_000, 1, |mut audio| async move {
            assert!(matches!(
                audio.control.recv().await,
                Some(Control::Chunk(_))
            ));
            assert!(matches!(
                audio.control.recv().await,
                Some(Control::Finalize)
            ));
            Ok("done".into())
        });
        stream.send_chunk(&[1]).unwrap();
        assert_eq!(stream.finalize().await.unwrap(), "done");
        assert!(matches!(
            stream.finalize().await,
            Err(SttError::BadResponse)
        ));
    }

    async fn stalled(_audio: AudioQueue) -> Result<String, SttError> {
        std::future::pending().await
    }

    #[tokio::test]
    async fn sample_or_slot_overflow_invalidates_whole_session() {
        for (rate, count) in [(1, AUDIO_BUFFER_SECONDS), (16_000, AUDIO_QUEUE_CAPACITY)] {
            let stream = spawn(rate, 1, stalled);
            for _ in 0..count {
                stream.send_chunk(&[0]).unwrap();
            }
            assert!(matches!(stream.send_chunk(&[0]), Err(SttError::Network)));
            assert_eq!(stream.queued_samples.load(Ordering::Relaxed), count);
            stream.send_chunk(&[0]).unwrap(); // only report once
            assert!(matches!(stream.finalize().await, Err(SttError::Network)));
            stream.tx.closed().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_aborts_even_if_the_finalize_message_cannot_be_queued() {
        let stream = spawn(16_000, 1, stalled);
        for _ in 0..AUDIO_QUEUE_CAPACITY {
            stream.send_chunk(&[0]).unwrap();
        }
        assert!(matches!(stream.finalize().await, Err(SttError::Timeout)));
        stream.tx.closed().await;
    }

    #[tokio::test]
    async fn finalize_preserves_a_provider_error_after_the_task_has_exited() {
        let stream = spawn(16_000, 1, |_audio| async { Err(SttError::Auth) });
        stream.tx.closed().await;
        assert!(matches!(stream.finalize().await, Err(SttError::Auth)));
    }

    #[tokio::test]
    async fn cancel_and_drop_both_disconnect() {
        let stream = spawn(16_000, 1, stalled);
        stream.cancel();
        stream.tx.closed().await;
        assert!(matches!(stream.finalize().await, Err(SttError::Network)));
        let stream = spawn(16_000, 1, stalled);
        let tx = stream.tx.clone();
        drop(stream);
        tx.closed().await;
    }

    #[test]
    fn spawn_on_works_from_plain_std_thread_outside_tokio_context() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let handle = runtime.handle().clone();

        // Recorder tap callbacks open streams on a non-Tokio thread; spawning
        // with an explicit Handle must deliver chunks, finalize, and cancel.
        let stream = std::thread::spawn(move || {
            let stream = spawn_on(&handle, 16_000, 1, |mut audio| async move {
                let Some(Control::Chunk(chunk)) = audio.control.recv().await else {
                    return Err(SttError::BadResponse);
                };
                assert_eq!(chunk, vec![42]);
                let Some(Control::Finalize) = audio.control.recv().await else {
                    return Err(SttError::BadResponse);
                };
                Ok("from-std-thread".into())
            });
            stream.send_chunk(&[42]).unwrap();
            stream
        })
        .join()
        .unwrap();
        assert_eq!(
            runtime.block_on(stream.finalize()).unwrap(),
            "from-std-thread"
        );

        let handle = runtime.handle().clone();
        let cancel_stream = std::thread::spawn(move || {
            let stream = spawn_on(&handle, 16_000, 1, stalled);
            stream.cancel();
            stream
        })
        .join()
        .unwrap();
        runtime.block_on(async {
            cancel_stream.tx.closed().await;
            assert!(matches!(
                cancel_stream.finalize().await,
                Err(SttError::Network)
            ));
        });
    }
}

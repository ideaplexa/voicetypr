use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::ws_session::AudioQueue;
use futures_util::{Sink, SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::common::{samples_to_le_bytes, SttError};

pub(super) enum Control {
    Chunk(Vec<i16>),
    Finalize,
}

pub(super) enum Frame<'a> {
    Text(&'a str),
    Closed,
}

/// Holds leading exact-zero input so a muted or dead mic never uploads dead
/// air or bills cloud turn processing. Once any non-zero sample arrives the
/// stream starts and everything after it — including mid-speech pauses — is
/// sent normally. Input samples are 16-bit PCM; a chunk with any non-zero
/// sample starts the stream as a whole.
pub(super) struct LeadingZeroHold {
    audio_started: bool,
}

impl LeadingZeroHold {
    pub(super) fn new() -> Self {
        Self {
            audio_started: false,
        }
    }

    /// True while this chunk must be held back. The first chunk containing a
    /// non-zero sample flips the stream live and is itself sent.
    pub(super) fn hold(&mut self, samples: &[i16]) -> bool {
        if self.audio_started {
            return false;
        }
        if samples.iter().any(|&sample| sample != 0) {
            self.audio_started = true;
            return false;
        }
        true
    }

    pub(super) fn started(&self) -> bool {
        self.audio_started
    }
}

/// Keep reading while writes are blocked. Only a *successful* end-frame write
/// enables finalization. A buffered premature terminal frame wins the tie.
pub(super) async fn drive<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: tokio_tungstenite::WebSocketStream<S>,
    audio: AudioQueue,
    interval: Duration,
    keepalive: &'static str,
    end: &'static str,
    mut receive: impl FnMut(Frame<'_>, bool) -> Result<Option<String>, SttError>,
) -> Result<String, SttError> {
    let (write, mut read) = stream.split();
    let sender = send_audio(
        write,
        audio.control,
        &audio.queued_samples,
        interval,
        keepalive,
        end,
    );
    tokio::pin!(sender);
    let mut finalizing = false;
    loop {
        tokio::select! {
            biased;
            incoming = read.next() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    if let Some(result) = receive(Frame::Text(text.as_str()), finalizing)? {
                        return Ok(result);
                    }
                }
                Some(Ok(Message::Close(_))) | None => {
                    return receive(Frame::Closed, finalizing)?.ok_or(SttError::Network);
                }
                Some(Ok(_)) => {}
                Some(Err(_)) => return Err(SttError::Network),
            },
            sent = &mut sender, if !finalizing => {
                sent?;
                finalizing = true;
            }
        }
    }
}

async fn send_audio(
    mut write: impl Sink<Message> + Unpin,
    mut control: mpsc::Receiver<Control>,
    queued_samples: &AtomicUsize,
    interval: Duration,
    keepalive: &'static str,
    end: &'static str,
) -> Result<(), SttError> {
    let mut timer = tokio::time::interval(interval);
    timer.tick().await;
    let mut hold = LeadingZeroHold::new();
    loop {
        tokio::select! {
            command = control.recv() => match command {
                Some(Control::Chunk(samples)) => {
                    let held = hold.hold(&samples);
                    if held {
                        queued_samples.fetch_sub(samples.len(), Ordering::Relaxed);
                        continue;
                    }
                    let sent = write.send(Message::binary(samples_to_le_bytes(&samples))).await;
                    queued_samples.fetch_sub(samples.len(), Ordering::Relaxed);
                    sent.map_err(|_| SttError::Network)?;
                }
                Some(Control::Finalize) => {
                    if !hold.started() {
                        // A fully digital-zero take never billed a turn: close
                        // without an end frame so the stop path's dead-input
                        // recovery owns the outcome.
                        let _ = write.send(Message::Close(None)).await;
                        return Err(SttError::Network);
                    }
                    return write.send(Message::text(end)).await.map_err(|_| SttError::Network);
                }
                None => {
                    let _ = write.send(Message::Close(None)).await;
                    return Err(SttError::Network);
                }
            },
            _ = timer.tick() => {
                write.send(Message::text(keepalive)).await.map_err(|_| SttError::Network)?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_stt::{deepgram_ws, soniox_ws};
    use std::sync::Arc;
    use tokio_tungstenite::{tungstenite::protocol::Role, WebSocketStream};

    enum Flush {
        Complete,
        Damaged,
        Premature,
    }

    async fn drain(soniox: bool, flush: Flush) -> Result<String, SttError> {
        let samples = 2044;
        let (a, b) = tokio::io::duplex(samples * 2 + 8);
        let client = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
        let mut peer = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
        let (tx, rx) = mpsc::channel(2);
        tx.try_send(Control::Chunk(vec![1; samples])).unwrap();
        tx.try_send(Control::Finalize).unwrap();
        let queued = Arc::new(AtomicUsize::new(samples));
        let audio = AudioQueue {
            control: rx,
            queued_samples: queued.clone(),
        };
        let task = async {
            if soniox {
                soniox_ws::run_connected(client, audio, |_| {}).await
            } else {
                deepgram_ws::run_connected(client, audio, |_| {}).await
            }
        };
        let server = async {
            let window = |text: Option<&str>| {
                let frame = if soniox {
                    serde_json::json!({"tokens":[{"is_final":true,"text":text}]})
                } else {
                    serde_json::json!({"type":"Results","is_final":true,
                        "channel":{"alternatives":[{"transcript":text}]}})
                };
                Message::text(frame.to_string())
            };
            let terminal = if soniox {
                r#"{"finished":true}"#
            } else {
                r#"{"type":"Metadata"}"#
            };
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert_eq!(queued.load(Ordering::Relaxed), 0);
            peer.send(window(Some("A"))).await.unwrap();
            if matches!(flush, Flush::Premature) {
                peer.send(Message::text(terminal)).await.unwrap();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert!(peer.next().await.unwrap().unwrap().is_binary());
            if soniox && matches!(flush, Flush::Premature) {
                return;
            }
            let end = peer.next().await.unwrap().unwrap().into_text().unwrap();
            assert_eq!(
                end,
                if soniox {
                    ""
                } else {
                    r#"{"type":"CloseStream"}"#
                }
            );
            if !matches!(flush, Flush::Premature) {
                if matches!(flush, Flush::Damaged) {
                    peer.send(window(None)).await.unwrap();
                }
                peer.send(window(Some(" B"))).await.unwrap();
                peer.send(Message::text(terminal)).await.unwrap();
            }
            if !soniox {
                peer.send(Message::Close(None)).await.unwrap();
            }
        };
        tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(task, server) })
            .await
            .unwrap()
            .0
    }

    #[test]
    fn leading_zero_hold_holds_zeros_then_streams_everything() {
        let mut hold = LeadingZeroHold::new();
        assert!(hold.hold(&[0, 0, 0]));
        assert!(hold.hold(&[]));
        assert!(!hold.started());
        assert!(!hold.hold(&[0, 7, 0]));
        assert!(hold.started());
        // Mid-speech pauses stream normally once audio has started.
        assert!(!hold.hold(&[0, 0, 0]));
    }

    #[tokio::test(start_paused = true)]
    async fn leading_zero_chunks_are_never_uploaded() {
        let samples = 256;
        let (a, b) = tokio::io::duplex(samples * 8 + 64);
        let client = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
        let mut peer = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
        let (tx, rx) = mpsc::channel(8);
        tx.try_send(Control::Chunk(vec![0; samples])).unwrap();
        tx.try_send(Control::Chunk(vec![0; samples])).unwrap();
        tx.try_send(Control::Chunk(vec![1; samples])).unwrap();
        tx.try_send(Control::Chunk(vec![0; samples])).unwrap();
        tx.try_send(Control::Finalize).unwrap();
        let queued = Arc::new(AtomicUsize::new(samples * 4));
        let audio = AudioQueue {
            control: rx,
            queued_samples: queued.clone(),
        };
        let task = async { soniox_ws::run_connected(client, audio, |_| {}).await };
        let server = async {
            // Exactly two binary frames: the first non-zero chunk and the
            // zero pause after it. The leading zeros never upload.
            for _ in 0..2 {
                assert!(peer.next().await.unwrap().unwrap().is_binary());
            }
            let end = peer.next().await.unwrap().unwrap().into_text().unwrap();
            assert_eq!(end, "");
            peer.send(Message::text(
                r#"{"tokens":[{"is_final":true,"text":"hi"}]}"#,
            ))
            .await
            .unwrap();
            peer.send(Message::text(r#"{"finished":true}"#))
                .await
                .unwrap();
        };
        let (result, _) =
            tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(task, server) })
                .await
                .unwrap();
        assert_eq!(result.unwrap(), "hi");
        assert_eq!(queued.load(Ordering::Relaxed), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn finalize_without_any_nonzero_audio_errors_without_end_frame() {
        let samples = 256;
        let (a, b) = tokio::io::duplex(samples * 4 + 64);
        let client = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
        let mut peer = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
        let (tx, rx) = mpsc::channel(8);
        tx.try_send(Control::Chunk(vec![0; samples])).unwrap();
        tx.try_send(Control::Finalize).unwrap();
        let queued = Arc::new(AtomicUsize::new(samples));
        let audio = AudioQueue {
            control: rx,
            queued_samples: queued.clone(),
        };
        let task = async { soniox_ws::run_connected(client, audio, |_| {}).await };
        let server = async {
            // No binary audio and no end frame may arrive: only the close.
            match peer.next().await {
                Some(Ok(Message::Close(_))) | None => {}
                other => panic!("expected close without audio, got {other:?}"),
            }
        };
        let (result, _) =
            tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(task, server) })
                .await
                .unwrap();
        assert!(matches!(result, Err(SttError::Network)));
        assert_eq!(queued.load(Ordering::Relaxed), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_complete_flush_after_the_audio_can_supply_the_result() {
        for soniox in [true, false] {
            assert_eq!(drain(soniox, Flush::Complete).await.unwrap(), "A B");
            assert!(matches!(
                drain(soniox, Flush::Damaged).await,
                Err(SttError::BadResponse)
            ));
            assert!(matches!(
                drain(soniox, Flush::Premature).await,
                Err(SttError::Network)
            ));
        }
    }
}

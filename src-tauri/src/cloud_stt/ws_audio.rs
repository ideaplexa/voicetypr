use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::{Sink, SinkExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::common::{samples_to_le_bytes, SttError};

pub(super) enum Control {
    Chunk(Vec<i16>),
    Finalize,
}

pub(super) async fn send_audio(
    mut write: impl Sink<Message> + Unpin,
    mut control: mpsc::Receiver<Control>,
    queued_samples: &AtomicUsize,
    interval: Duration,
    keepalive: &'static str,
    end: &'static str,
) -> Result<(), SttError> {
    let mut timer = tokio::time::interval(interval);
    timer.tick().await;
    loop {
        tokio::select! {
            command = control.recv() => match command {
                Some(Control::Chunk(samples)) => {
                    let sent = write.send(Message::binary(samples_to_le_bytes(&samples))).await;
                    queued_samples.fetch_sub(samples.len(), Ordering::Relaxed);
                    sent.map_err(|_| SttError::Network)?;
                }
                Some(Control::Finalize) => {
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
    use futures_util::StreamExt;
    use std::sync::Arc;
    use tokio::sync::oneshot;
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
        tx.try_send(Control::Chunk(vec![0; samples])).unwrap();
        tx.try_send(Control::Finalize).unwrap();
        let queued = Arc::new(AtomicUsize::new(samples));
        let (result, answer) = oneshot::channel();
        let task = async {
            if soniox {
                soniox_ws::run_connected(client, rx, Some(result), |_| {}, queued.clone()).await;
            } else {
                deepgram_ws::run_connected(client, rx, Some(result), |_| {}, queued.clone()).await;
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
            .unwrap();
        answer.await.unwrap()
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

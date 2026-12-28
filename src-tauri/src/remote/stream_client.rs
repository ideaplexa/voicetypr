//! Best-effort preview on the detached tap worker. A missing result always leaves
//! the recording's complete WAV in charge.
use super::{
    client::RemoteServerConnection as Peer,
    server::TranscribeResponse,
    settings::SavedConnection,
    stream::{Control, CHUNK},
};
use crate::{
    audio::stream_tap::{StreamTapFinal, StreamTapSink, StreamTapSinkFactory},
    transcription::stream::{Admit, StreamSessionGate, TranscriptionStreamEvent as Event},
};
use futures_util::{SinkExt, StreamExt};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_tungstenite::{
    connect_async_tls_with_config,
    tungstenite::{client::IntoClientRequest, Message},
    Connector,
};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
pub(super) async fn connect(peer: &Peer) -> Option<Socket> {
    if crate::enterprise_policy::current().blocks_network_sharing() {
        return None;
    }
    let config = crate::tls::sharing::pinned(peer.fingerprint.as_deref()?).ok()?;
    rustls::pki_types::ServerName::try_from(peer.host.as_str()).ok()?;
    let url = peer.transcribe_url();
    let mut request = format!("wss://{}/stream", url.strip_prefix("https://")?)
        .into_client_request()
        .ok()?;
    if let Some(key) = &peer.password {
        request
            .headers_mut()
            .insert("X-Voicetypr-Key", key.parse().ok()?);
    }
    let (ws, _) = connect_async_tls_with_config(
        request,
        None,
        true,
        Some(Connector::Rustls(Arc::new(config))),
    )
    .await
    .ok()?;
    Some(ws)
}

struct Pending {
    peer: Peer,
    language: Option<String>,
    result: oneshot::Receiver<TranscribeResponse>,
}
static PENDING: LazyLock<Mutex<HashMap<u64, Pending>>> = LazyLock::new(Default::default);
pub(crate) fn discard(id: u64) {
    if let Ok(mut map) = PENDING.lock() {
        map.remove(&id);
    }
}

/// Keep the batch future lazy: it reads the WAV and probes the peer only on fallback.
pub(crate) async fn final_or_batch<E>(
    id: u64,
    peer: &Peer,
    job: &crate::transcription::TranscriptionJob,
    wait: Duration,
    batch: impl std::future::Future<Output = Result<TranscribeResponse, E>>,
) -> Result<TranscribeResponse, E> {
    match take(id, peer, job, wait).await {
        Some(response) => Ok(response),
        None => batch.await,
    }
}

async fn take(
    id: u64,
    peer: &Peer,
    job: &crate::transcription::TranscriptionJob,
    wait: Duration,
) -> Option<TranscribeResponse> {
    let pending = PENDING.lock().ok()?.remove(&id)?;
    if &pending.peer != peer
        || pending.language != job.spoken_language
        || job.task != crate::transcription::TranscriptionTask::Transcribe
    {
        return None;
    }
    timeout(wait, pending.result).await.ok()?.ok()
}

pub(crate) fn eligible(saved: &SavedConnection) -> bool {
    saved.tls.is_some()
        && saved
            .capabilities
            .as_ref()
            .is_some_and(|c| c.supports_streaming)
}

pub(crate) fn factory(
    app: &tauri::AppHandle,
    saved: SavedConnection,
    id: u64,
    language: Option<String>,
    publish: impl Fn(Event) + Send + Sync + 'static,
) -> Option<StreamTapSinkFactory> {
    if !eligible(&saved) {
        return None;
    }
    let app = app.clone();
    let peer = Peer::from_saved(&saved);
    let (tx, result) = oneshot::channel();
    {
        let mut map = PENDING.lock().ok()?;
        map.retain(|&older, _| older >= id || !crate::recording::take::abandoned(older));
        map.insert(
            id,
            Pending {
                peer: peer.clone(),
                language: language.clone(),
                result,
            },
        );
    }
    let sender = Mutex::new(Some(tx));
    let revoked = crate::enterprise_policy::egress_token();
    let publish = Arc::new(publish);
    Some(Arc::new(move |sample_rate, channels| {
        let mut tx = sender.lock().ok()?.take()?;
        let (audio, rx) = mpsc::channel(128);
        let revoked = revoked.clone();
        let (app, saved, peer, language, publish) = (
            app.clone(),
            saved.clone(),
            peer.clone(),
            language.clone(),
            publish.clone(),
        );
        tauri::async_runtime::spawn(async move {
            use tauri::Manager;
            let cancellation = app.state::<crate::AppState>().cancellation_for(id);
            let run = async {
                let origin = crate::recording::origin::Origin::for_take(id);
                origin
                    .check_peer(&app, &saved.id, &peer.host, peer.port)
                    .await
                    .ok()?;
                let status = super::client::test_connection(&peer).await.ok()?;
                origin
                    .verify_probe(crate::recording::origin::peer(&saved, &status.machine_id))
                    .ok()?;
                let caps = status.capabilities?;
                if !caps.supports_streaming {
                    return None;
                }
                let context = if caps.accepts_request_context
                    && caps.supports_initial_prompt
                    && caps.max_context_bytes > 0
                {
                    crate::commands::audio::compile_remote_request_context(
                        &app,
                        language.as_deref(),
                    )
                } else {
                    None
                };
                let ws = timeout(Duration::from_secs(5), connect(&peer))
                    .await
                    .ok()??;
                origin
                    .check_peer(&app, &saved.id, &peer.host, peer.port)
                    .await
                    .ok()?;
                exchange(
                    ws,
                    Control::Start {
                        session_id: id,
                        sample_rate,
                        channels,
                        language,
                        context,
                    },
                    rx,
                    |e| publish(e),
                )
                .await
            };
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => {},
                _ = tx.closed() => {},
                // Local-Only Mode switched on: drop the socket and queued audio.
                result = crate::enterprise_policy::unless_revoked(&revoked, run) => if let Some(response) = result.flatten() {
                    let _ = tx.send(response);
                }
            }
        });
        Some(Box::new(Tap {
            audio: Some(audio),
            id,
        }))
    }))
}

enum Input {
    Audio(Vec<u8>),
    Stop,
}
struct Tap {
    audio: Option<mpsc::Sender<Input>>,
    id: u64,
}
impl StreamTapSink for Tap {
    fn send_frame(&mut self, samples: &[i16]) {
        for chunk in samples.chunks(CHUNK / 2) {
            let Some(tx) = &self.audio else { return };
            let bytes = chunk.iter().flat_map(|x| x.to_le_bytes()).collect();
            if tx.try_send(Input::Audio(bytes)).is_err() {
                self.cancel();
                return;
            }
        }
    }
    fn finalize(&mut self, dropped: u64) -> Option<StreamTapFinal> {
        if let Some(tx) = self.audio.take() {
            if dropped != 0 || tx.try_send(Input::Stop).is_err() {
                discard(self.id);
            }
        }
        None
    }
    fn cancel(&mut self) {
        self.audio = None;
        discard(self.id);
    }
}

async fn exchange(
    mut ws: Socket,
    start: Control,
    mut audio: mpsc::Receiver<Input>,
    publish: impl Fn(Event),
) -> Option<TranscribeResponse> {
    let Control::Start { session_id, .. } = start else {
        return None;
    };
    let mut gate = StreamSessionGate::new(session_id);
    let mut started = false;
    let mut stopped = false;
    let mut committed = String::new();
    let json = |c: &Control| serde_json::to_string(c).ok().map(Message::text);
    ws.send(json(&start)?).await.ok()?;
    loop {
        tokio::select! {
            next = audio.recv(), if started && !stopped => match next {
                Some(Input::Audio(data)) => ws.send(Message::binary(data)).await.ok()?,
                Some(Input::Stop) => {
                    ws.send(json(&Control::Stop)?).await.ok()?;
                    stopped = true;
                }
                None => {
                    let _ = ws.send(json(&Control::Cancel)?).await;
                    return None;
                }
            },
            next = ws.next() => match next?.ok()? {
                Message::Ping(_) => ws.flush().await.ok()?,
                Message::Pong(_) => {}
                Message::Text(payload) => {
                    let e: Event = serde_json::from_str(&payload).ok()?;
                    if gate.admit(&e) != Admit::Accept {
                        continue;
                    }
                    match &e {
                        Event::Started { .. } if !started => started = true,
                        Event::Partial {
                            committed: prefix, ..
                        } if started && prefix.starts_with(&committed) => {
                            committed.clone_from(prefix)
                        }
                        Event::Final {
                            text,
                            model: Some(model),
                            duration_ms: Some(duration_ms),
                            transcript_language,
                            ..
                        } if stopped && !text.trim().is_empty() => {
                            let result = TranscribeResponse {
                                text: text.clone(),
                                model: model.clone(),
                                duration_ms: *duration_ms,
                                transcript_language: transcript_language.clone(),
                                delivered: None,
                            };
                            publish(e);
                            return Some(result);
                        }
                        _ => return None,
                    }
                    publish(e)
                }
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;

//! One pinned LAN connection carries one take. Only the complete WAV can yield Final.
use super::{
    http::{self, ServerContext},
    upload::UploadLimits,
};
use crate::{
    provider_capabilities::ProviderEngine,
    transcription::stream::{EngineStreamCapabilities, TranscriptionStreamEvent as Event},
};
use futures_util::{SinkExt, StreamExt};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    sync::Semaphore,
    time::{timeout, Instant},
};
use warp::{
    ws::{Message, WebSocket},
    Filter, Reply,
};

pub(super) const CHUNK: usize = 64 * 1024;
const HEADER: usize = 44;
pub(super) fn supported(engine: &str, model: &str, tls: bool) -> bool {
    supported_for_target(
        engine,
        model,
        tls,
        std::env::consts::OS,
        std::env::consts::ARCH,
        crate::provider_capabilities::parakeet_preview_admitted(
            std::env::consts::OS,
            std::env::consts::ARCH,
            crate::onnx_runtime::require_cpu,
        ),
    )
}

/// Pure platform capability answer for LAN full-duplex streaming.
/// macOS decodes Parakeet in its sidecar; Windows x64 decodes only its ONNX
/// models on an admitted CPU (`parakeet_cpu_admitted`). Whisper streams
/// everywhere its provider allows. Callers pass the runtime facts so this can
/// be tested for every platform from any build.
pub(super) fn supported_for_target(
    engine: &str,
    model: &str,
    tls: bool,
    os: &str,
    arch: &str,
    parakeet_cpu_admitted: bool,
) -> bool {
    if !tls || model.is_empty() || !matches!(engine, "whisper" | "parakeet") {
        return false;
    }
    let Some(provider) = ProviderEngine::from_engine_str(engine) else {
        return false;
    };
    if !EngineStreamCapabilities::for_platform(provider, os).supports_streaming {
        return false;
    }
    match engine {
        "whisper" => true,
        "parakeet" => match os {
            "macos" => crate::parakeet::models::model_streams(model),
            "windows" => {
                arch == "x86_64"
                    && parakeet_cpu_admitted
                    && crate::parakeet::onnx::download::model(model).is_some()
                    && crate::parakeet::models::model_streams(model)
            }
            _ => false,
        },
        _ => false,
    }
}

pub(super) fn route<T: ServerContext + 'static>(
    ctx: Arc<T>,
    guard: Arc<Semaphore>,
    limits: UploadLimits,
    auth_limiter: Arc<http::AuthRateLimiter>,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)> {
    // All bound interfaces clone this route and share the same admission slots.
    let slot = Arc::new(Semaphore::new(1));
    let preview_slot = Arc::new(Semaphore::new(1));
    warp::path!("api" / "v1" / "transcribe" / "stream")
        .and(warp::get())
        .and(warp::header::optional::<String>("X-Voicetypr-Key"))
        .and(http::client_addr())
        .and(warp::ws())
        .and_then(move |key, addr, ws: warp::ws::Ws| {
            let ctx = ctx.clone();
            let guard = guard.clone();
            let limits = limits.clone();
            let slot = slot.clone();
            let preview_slot = preview_slot.clone();
            let auth_limiter = auth_limiter.clone();
            async move {
                if let Ok(refusal) =
                    http::handle_transcribe_auth_preflight(key, addr, ctx.clone(), auth_limiter)
                        .await
                {
                    return Ok::<_, warp::Rejection>(refusal.into_response());
                }
                if let Ok(refusal) = http::handle_transcribe_license_preflight(ctx.clone()).await {
                    return Ok(refusal.into_response());
                }
                let (engine, model) = ctx.model_status_snapshot();
                if !supported(&engine, &model, ctx.tls_fingerprint().is_some()) {
                    return Ok(warp::http::StatusCode::NOT_IMPLEMENTED.into_response());
                }
                Ok(ws
                    // Read a bounded overrun before rejecting it. A header-only
                    // rejection leaves bytes in TCP and can reset the connection
                    // before the peer reads the 1009 close.
                    .max_frame_size(2 * CHUNK)
                    .max_message_size(CHUNK)
                    .on_upgrade(move |socket| {
                        serve(socket, ctx, guard, limits, slot, preview_slot, engine)
                    })
                    .into_response())
            }
        })
        .boxed()
}

struct CancelOnDrop(Arc<AtomicBool>, Arc<AtomicBool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        self.1.store(true, Ordering::Relaxed);
    }
}

async fn serve<T: ServerContext + 'static>(
    mut socket: WebSocket,
    ctx: Arc<T>,
    guard: Arc<Semaphore>,
    limits: UploadLimits,
    slot: Arc<Semaphore>,
    preview_slot: Arc<Semaphore>,
    engine: String,
) {
    let Ok(_slot) = slot.try_acquire_owned() else {
        fail(&mut socket, 0, 0, "busy", 1013).await;
        return;
    };
    let cancel_guard = CancelOnDrop(
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let shutdown = ctx.stream_shutdown();
    let mut id = 0;
    let mut rev = 0;
    let deadline = limits.deadline.unwrap_or(Duration::from_secs(600));
    let outcome = tokio::select! {
        _ = shutdown.cancelled() => return,
        res = timeout(
            deadline,
            session(
                &mut socket,
                ctx,
                guard,
                preview_slot,
                limits,
                &engine,
                cancel_guard.0.clone(),
                cancel_guard.1.clone(),
                &mut id,
                &mut rev,
            ),
        ) => res.unwrap_or(Err(("timeout", 1008)))
    };
    // The session is over: release any native preview/final work before the
    // close frames can wait on the peer.
    drop(cancel_guard);
    if let Err((reason, code)) = outcome {
        fail(&mut socket, id, rev + 1, reason, code).await;
    } else {
        let _ = send(&mut socket, Message::close()).await;
    }
}

type Failure = (&'static str, u16);
const INVALID: Failure = ("invalid_stream", 1008);
const FULL: Failure = ("too_large", 1009);
async fn send(ws: &mut WebSocket, m: Message) -> Result<(), Failure> {
    timeout(Duration::from_secs(3), ws.send(m))
        .await
        .map_err(|_| INVALID)?
        .map_err(|_| INVALID)
}
async fn emit(ws: &mut WebSocket, e: Event) -> Result<(), Failure> {
    send(
        ws,
        Message::text(serde_json::to_string(&e).map_err(|_| INVALID)?),
    )
    .await
}
async fn fail(ws: &mut WebSocket, session_id: u64, revision: u64, error: &str, code: u16) {
    let _ = emit(
        ws,
        Event::Error {
            session_id,
            revision,
            error: error.into(),
        },
    )
    .await;
    let _ = send(ws, Message::close_with(code, "")).await;
}

#[derive(serde::Deserialize, serde::Serialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Control {
    Start {
        session_id: u64,
        sample_rate: u32,
        channels: u16,
        language: Option<String>,
        context: Option<String>,
    },
    Stop,
    Cancel,
}
fn control(m: &Message) -> Result<Control, Failure> {
    serde_json::from_str(m.to_str().map_err(|_| INVALID)?).map_err(|_| INVALID)
}
async fn receive(ws: &mut WebSocket) -> Result<Message, Failure> {
    match ws.next().await {
        Some(Ok(m)) => Ok(m),
        // Warp wraps tungstenite's capacity error in an opaque Error.
        Some(Err(e)) if e.to_string().contains("too long") => Err(FULL),
        _ => Err(INVALID),
    }
}

// Reserve the header once and patch it in place at stop, avoiding a second full audio allocation.
fn wav(mut data: Vec<u8>, rate: u32, channels: u16) -> Vec<u8> {
    let size = (data.len() - HEADER) as u32;
    let block = channels * 2;
    let mut h = &mut data[..HEADER];
    use std::io::Write;
    for field in [
        b"RIFF".as_slice(),
        &(size + 36).to_le_bytes(),
        b"WAVEfmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(),
        &channels.to_le_bytes(),
        &rate.to_le_bytes(),
        &(rate * u32::from(block)).to_le_bytes(),
        &block.to_le_bytes(),
        &16u16.to_le_bytes(),
        b"data",
        &size.to_le_bytes(),
    ] {
        h.write_all(field).expect("fixed PCM header");
    }
    data
}

#[allow(clippy::too_many_arguments)]
async fn session<T: ServerContext + 'static>(
    ws: &mut WebSocket,
    ctx: Arc<T>,
    guard: Arc<Semaphore>,
    preview_slot: Arc<Semaphore>,
    limits: UploadLimits,
    engine: &str,
    preview_cancel: Arc<AtomicBool>,
    final_cancel: Arc<AtomicBool>,
    id: &mut u64,
    rev: &mut u64,
) -> Result<(), Failure> {
    let idle = limits.idle_timeout.unwrap_or(Duration::from_secs(65));
    let first = timeout(idle.min(Duration::from_secs(10)), receive(ws))
        .await
        .map_err(|_| INVALID)??;
    let Control::Start {
        session_id,
        sample_rate,
        channels,
        language,
        context,
    } = control(&first)?
    else {
        return Err(INVALID);
    };
    *id = session_id;
    if !(8000..=96000).contains(&sample_rate)
        || !(1..=2).contains(&channels)
        || context.as_ref().is_some_and(|v| v.len() > 4096)
        || language.as_ref().is_some_and(|v| v.len() > 128)
    {
        return Err(INVALID);
    }
    let reserve = |n: usize| {
        limits
            .budget
            .clone()
            .try_acquire_many_owned(n as u32)
            .map_err(|_| FULL)
    };
    let mut budget = reserve(HEADER)?;
    let mut data = vec![0; HEADER];
    emit(
        ws,
        Event::Started {
            session_id,
            revision: 0,
            engine: engine.into(),
        },
    )
    .await?;
    let mut ping = tokio::time::interval_at(
        Instant::now() + Duration::from_secs(30),
        Duration::from_secs(30),
    );
    let mut last = Instant::now();
    let cadence = Duration::from_millis(750);
    let mut tick = tokio::time::interval_at(Instant::now() + cadence, cadence);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Re-decode the growing tail until a window is complete, then freeze its
    // text. The final decode sees the entire recording without these boundaries.
    let mut offset = HEADER;
    let mut seen = HEADER;
    let mut committed = String::new();
    let mut preview = None;
    let bytes_per_second = sample_rate as usize * channels as usize * 2;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(last + idle) => return Err(("idle", 1008)),
            _ = ping.tick() => send(ws, Message::ping(vec![])).await?,
            _ = tick.tick(), if preview.is_none() && data.len() > seen => {
                // Only delay the optional tail decode. Finalization below
                // still sees the complete recording, including skipped ticks.
                match crate::runtime_pressure::power().preview_multiplier() {
                    None => continue,
                    Some(2) => tick.reset_after(cadence * 2),
                    _ => {}
                }
                // One native preview job globally across reconnects; skip under pressure.
                let Ok(preview_permit) = preview_slot.clone().try_acquire_owned() else {
                    continue;
                };
                let end = data.len().min(offset + 6 * bytes_per_second);
                let Ok(permit) = reserve(HEADER + end - offset) else {
                    continue;
                };
                seen = end;
                let complete = end - offset == 6 * bytes_per_second;
                let mut window = vec![0; HEADER];
                window.extend_from_slice(&data[offset..end]);
                let (ctx, lang, prompt, cancel) = (
                    ctx.clone(),
                    language.clone(),
                    context.clone(),
                    preview_cancel.clone(),
                );
                preview = Some(tokio::task::spawn_blocking(move || {
                    let _held = (permit, preview_permit);
                    let result = ctx.preview_window_cancellable(
                        &wav(window, sample_rate, channels),
                        lang.as_deref(),
                        prompt.as_deref(),
                        cancel,
                    );
                    (complete, end, result)
                }));
            }
            result = async { preview.as_mut().unwrap().await }, if preview.is_some() => {
                preview = None;
                if let Ok((complete, end, Ok(result))) = result {
                    let mut tentative = result.raw_text;
                    let needs_sep = !committed.is_empty()
                        && !tentative.is_empty()
                        && !committed.ends_with(char::is_whitespace)
                        && !tentative.starts_with(char::is_whitespace);
                    if complete {
                        offset = end;
                        if needs_sep {
                            committed.push(' ');
                        }
                        committed.push_str(&tentative);
                        tentative.clear();
                    } else if needs_sep {
                        tentative.insert(0, ' ');
                    }
                    *rev += 1;
                    emit(
                        ws,
                        Event::Partial {
                            session_id,
                            revision: *rev,
                            committed: committed.clone(),
                            tentative,
                        },
                    )
                    .await?;
                }
            }
            msg = receive(ws) => {
                let m = msg?;
                last = Instant::now();
                if m.is_ping() || m.is_pong() {
                    continue;
                }
                if m.is_binary() {
                    let bytes = m.as_bytes();
                    if bytes.is_empty() || !bytes.len().is_multiple_of(2 * channels as usize) {
                        return Err(INVALID);
                    }
                    budget.merge(reserve(bytes.len())?);
                    data.extend_from_slice(bytes);
                    continue;
                }
                match control(&m)? {
                    Control::Cancel => {
                        preview_cancel.store(true, Ordering::Relaxed);
                        return emit(
                            ws,
                            Event::Cancelled {
                                session_id,
                                revision: *rev + 1,
                            },
                        )
                        .await;
                    }
                    Control::Stop if data.len() > HEADER => {
                        preview_cancel.store(true, Ordering::Relaxed);
                        break;
                    }
                    _ => return Err(INVALID),
                }
            }
        }
    }
    let decode_cancel = Arc::clone(&final_cancel);
    let decode = async move {
        // The native job owns both permits until it actually returns, even
        // when the peer cancels or the network deadline expires.
        let permit = guard.acquire_owned().await.map_err(|_| INVALID)?;
        if super::server::host_license_refusal(crate::commands::audio::recording_license_state(
            &*ctx.license_cache().read().await,
        ))
        .is_some()
        {
            return Err(("license", 1008));
        }
        tokio::task::spawn_blocking(move || {
            let _held = (permit, budget);
            ctx.transcribe_with_context_cancellable(
                &wav(data, sample_rate, channels),
                language.as_deref(),
                Some("transcribe"),
                context.as_deref(),
                decode_cancel,
            )
        })
        .await
        .map_err(|_| INVALID)?
        .map_err(|_| ("decode_failed", 1011))
    };
    tokio::pin!(decode);
    loop {
        tokio::select! {
            biased;
            _ = tokio::time::sleep_until(last + idle) => return Err(("idle", 1008)),
            _ = ping.tick() => send(ws, Message::ping(vec![])).await?,
            msg = receive(ws) => {
                let m = msg?;
                last = Instant::now();
                if m.is_ping() || m.is_pong() {
                    continue;
                }
                if matches!(control(&m)?, Control::Cancel) {
                    final_cancel.store(true, Ordering::Relaxed);
                    return emit(
                        ws,
                        Event::Cancelled {
                            session_id,
                            revision: *rev + 1,
                        },
                    )
                    .await;
                }
                return Err(INVALID);
            }
            result = &mut decode => {
                let r = result?;
                return emit(
                    ws,
                    Event::Final {
                        session_id,
                        revision: *rev + 1,
                        text: r.raw_text,
                        model: Some(r.model),
                        transcript_language: r.transcript_language,
                        duration_ms: Some(r.timings.processing_duration_ms.unwrap_or_default()),
                    },
                )
                .await;
            }
        }
    }
}

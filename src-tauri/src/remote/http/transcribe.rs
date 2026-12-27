use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use log::{info, warn};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use warp::{http::StatusCode, Filter, Rejection, Reply};

use crate::commands::audio::recording_license_state;
use crate::remote::paste::remote_paste_allowed;
use crate::remote::server::{host_license_refusal, ErrorResponse, TranscribeResponse};
use crate::remote::upload::UploadLimits;

use super::auth::{
    auth_matches, delivery_refusal, handle_transcribe_auth_preflight,
    handle_transcribe_content_type_preflight, handle_transcribe_delivery_preflight,
    handle_transcribe_license_preflight, host_license_refused,
};
use super::{
    parse_delivery_mode, prune_stale_clients, with_client_activity, with_context,
    ClientActivityMap, DeliveryMode, ServerContext, AUTH_HEADER, CONTEXT_HEADER, DELIVERY_HEADER,
    MAX_CONTEXT_HEADER_BYTES, MAX_CONTEXT_HEADER_ENCODED_BYTES, RECENT_CLIENT_WINDOW,
};

/// POST /api/v1/transcribe - Accepts audio and returns transcription
pub(super) fn transcribe_endpoint<T: ServerContext + 'static>(
    ctx: Arc<T>,
    transcription_guard: Arc<Semaphore>,
    client_activity: ClientActivityMap,
    transcribe_timeout: Duration,
    audio_disk_guard: u64,
    uploads: UploadLimits,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    // Auth preflight runs first and carries NO permit/body filters, so an unauthenticated
    // client is rejected before it can take the single transcription permit or stream the
    // body. Authenticated (or no-password) requests fall through to `main_route`.
    let auth_error_route = warp::path!("api" / "v1" / "transcribe")
        .and(warp::post())
        .and(warp::header::optional::<String>(AUTH_HEADER))
        .and(with_context(ctx.clone()))
        .and_then(handle_transcribe_auth_preflight);

    // Delivery preflight runs after auth and before the permit/body filters so an
    // invalid or disallowed delivery mode never holds the permit or buffers audio.
    let delivery_error_route = warp::path!("api" / "v1" / "transcribe")
        .and(warp::post())
        .and(warp::header::optional::<String>(DELIVERY_HEADER))
        .and(with_context(ctx.clone()))
        .and_then(handle_transcribe_delivery_preflight);

    // Content-type preflight runs after auth and before the permit/body filters so a
    // non-audio request can never hold the single transcription permit or stream its
    // body. A non-audio content type returns 415 here; an audio content type falls
    // through to `main_route`.
    let content_type_error_route = warp::path!("api" / "v1" / "transcribe")
        .and(warp::post())
        .and(warp::header::<String>("content-type"))
        .and_then(handle_transcribe_content_type_preflight);

    // License preflight: a host without an active license or trial refuses before
    // the upload is buffered or the transcription permit is taken.
    let license_error_route = warp::path!("api" / "v1" / "transcribe")
        .and(warp::post())
        .and(with_context(ctx.clone()))
        .and_then(handle_transcribe_license_preflight);

    let main_route = warp::path!("api" / "v1" / "transcribe")
        .and(warp::post())
        .and(warp::header::optional::<String>(AUTH_HEADER))
        .and(warp::header::<String>("content-type"))
        .and(warp::header::optional::<String>(DELIVERY_HEADER))
        .and(warp::header::optional::<String>(
            "X-Voicetypr-Speech-Language",
        ))
        .and(warp::header::optional::<String>(
            "X-Voicetypr-Transcription-Task",
        ))
        .and(warp::header::optional::<String>(CONTEXT_HEADER))
        .and(warp::body::content_length_limit(audio_disk_guard))
        .and(warp::header::<u32>("content-length"))
        .and(warp::body::stream())
        .and(
            warp::ext::optional::<SocketAddr>()
                .and(warp::addr::remote())
                .map(|peer: Option<SocketAddr>, remote| peer.or(remote)),
        )
        .and(with_context(ctx))
        .and(with_client_activity(client_activity))
        .and_then(
            move |auth_key,
                  content_type,
                  delivery,
                  spoken_language,
                  transcription_task,
                  request_context,
                  length,
                  stream,
                  addr,
                  ctx,
                  activity| {
                let uploads = uploads.clone();
                let guard = transcription_guard.clone();
                async move {
                    let (body, budget) = match uploads.read(length, stream).await {
                        Ok(value) => value,
                        Err(status) => {
                            return Ok::<_, Rejection>(
                                warp::reply::with_header(status, "connection", "close")
                                    .into_response(),
                            )
                        }
                    };
                    let permit = guard
                        .acquire_owned()
                        .await
                        .map_err(|_| warp::reject::reject())?;
                    handle_transcribe(
                        TranscribeRequestParts {
                            auth_key,
                            content_type,
                            delivery,
                            spoken_language,
                            transcription_task,
                            request_context,
                            body,
                            transcribe_timeout,
                            permit,
                            budget,
                        },
                        addr,
                        ctx,
                        activity,
                    )
                    .await
                    .map(Reply::into_response)
                }
            },
        );

    auth_error_route
        .or(delivery_error_route)
        .or(content_type_error_route)
        .or(license_error_route)
        .or(main_route)
}

fn decode_context_header(encoded_context: Option<String>) -> Option<String> {
    let encoded_context = encoded_context?;
    let encoded_len = encoded_context.len();

    if encoded_len > MAX_CONTEXT_HEADER_ENCODED_BYTES {
        warn!(
            "[Remote Server] Dropping oversized encoded transcription context header: {} bytes",
            encoded_len
        );
        return None;
    }

    let decoded = match BASE64.decode(encoded_context.as_bytes()) {
        Ok(decoded) => decoded,
        Err(_) => {
            warn!("[Remote Server] Dropping invalid base64 transcription context header");
            return None;
        }
    };

    let decoded_len = decoded.len();
    if decoded_len > MAX_CONTEXT_HEADER_BYTES {
        warn!(
            "[Remote Server] Dropping oversized transcription context header: {} decoded bytes",
            decoded_len
        );
        return None;
    }

    match String::from_utf8(decoded) {
        Ok(context) => Some(context),
        Err(_) => {
            warn!("[Remote Server] Dropping non-UTF-8 transcription context header");
            None
        }
    }
}

pub(super) struct TranscribeRequestParts {
    pub(super) auth_key: Option<String>,
    pub(super) content_type: String,
    pub(super) delivery: Option<String>,
    pub(super) spoken_language: Option<String>,
    pub(super) transcription_task: Option<String>,
    pub(super) request_context: Option<String>,
    pub(super) body: bytes::Bytes,
    /// Deadline for the transcription; elapses → HTTP 408.
    pub(super) transcribe_timeout: Duration,
    /// Owned semaphore permit acquired AFTER the body was buffered, so a slow
    /// or stalled upload can't hold it. Owned by the blocking transcription
    /// task and held for the full engine run (not released early on timeout or
    /// client disconnect).
    pub(super) permit: OwnedSemaphorePermit,
    pub(super) budget: OwnedSemaphorePermit,
}

/// Handle POST /api/v1/transcribe
///
/// The response has a deadline. The engine retains both permits until it exits.
pub(super) async fn handle_transcribe<T: ServerContext + 'static>(
    parts: TranscribeRequestParts,
    client_addr: Option<SocketAddr>,
    ctx: Arc<T>,
    client_activity: ClientActivityMap,
) -> Result<impl Reply, Rejection> {
    let TranscribeRequestParts {
        auth_key,
        content_type,
        delivery,
        spoken_language,
        transcription_task,
        request_context,
        body,
        transcribe_timeout,
        permit,
        budget,
    } = parts;

    let audio_size_kb = body.len() as f64 / 1024.0;
    let (server_name, model_name, required_password, license_cache) = {
        (
            ctx.get_server_name(),
            ctx.get_model_name(),
            ctx.get_password(),
            ctx.license_cache(),
        )
    };

    info!(
        "🎙️ [Remote Server] Transcription request received on '{}': {:.1} KB audio, content-type='{}'",
        server_name, audio_size_kb, content_type
    );

    // Check authentication (defense-in-depth; the auth preflight already enforced this).
    if let Some(required_password) = required_password.as_deref() {
        // A configured-but-empty password is not a valid credential: fail closed,
        // mirroring the auth preflight so defense-in-depth agrees even if a request
        // reaches here with an empty configured password.
        if required_password.is_empty() {
            warn!(
                "[Remote Server] Transcription request REJECTED - empty configured password on '{}'",
                server_name
            );
            return Ok(warp::reply::with_status(
                warp::reply::json(&ErrorResponse {
                    error: "unauthorized".to_string(),
                }),
                StatusCode::UNAUTHORIZED,
            ));
        }
        match auth_key {
            Some(provided) if auth_matches(&provided, required_password) => {
                info!("[Remote Server] Transcription request authenticated successfully");
            }
            _ => {
                warn!(
                    "[Remote Server] Transcription request REJECTED - authentication failed on '{}'",
                    server_name
                );
                return Ok(warp::reply::with_status(
                    warp::reply::json(&ErrorResponse {
                        error: "unauthorized".to_string(),
                    }),
                    StatusCode::UNAUTHORIZED,
                ));
            }
        }
    }

    // Check delivery mode (defense-in-depth; the delivery preflight already enforced this).
    let delivery_mode = match parse_delivery_mode(delivery.as_deref()) {
        Ok(mode) => mode,
        Err(()) => {
            warn!(
                "[Remote Server] Transcription request REJECTED - invalid delivery mode on '{}'",
                server_name
            );
            return Ok(warp::reply::with_status(
                warp::reply::json(&ErrorResponse {
                    error: "invalid_delivery_mode".to_string(),
                }),
                StatusCode::BAD_REQUEST,
            ));
        }
    };
    if let Some(error) = delivery_refusal(
        delivery_mode,
        ctx.allow_remote_paste(),
        required_password.as_deref(),
    ) {
        warn!(
            "[Remote Server] Transcription request REJECTED - {} on '{}'",
            error, server_name
        );
        return Ok(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: error.to_string(),
            }),
            StatusCode::FORBIDDEN,
        ));
    }

    // The preflight waited; recheck without waiting in case it changed during upload.
    let license = recording_license_state(&*license_cache.read().await);
    if let Some(code) = host_license_refusal(license) {
        return Ok(host_license_refused(code));
    }

    // Validate content type
    if !content_type.starts_with("audio/") {
        warn!(
            "[Remote Server] Transcription request REJECTED - unsupported content type: '{}'",
            content_type
        );
        return Ok(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: "unsupported_media_type".to_string(),
            }),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ));
    }

    // Record client IP for active-connections counting (rolling-window distinct clients).
    // We record after auth + content-type pass so only genuine requests are counted.
    if let Some(addr) = client_addr {
        if let Ok(mut map) = client_activity.lock() {
            let now = Instant::now();
            // Prune stale entries on every write so the map is bounded to
            // distinct-recent IPs regardless of how often get_status() is called.
            prune_stale_clients(&mut map, now, RECENT_CLIENT_WINDOW);
            map.insert(addr.ip(), now);
        }
    }

    info!(
        "[Remote Server] Starting transcription with model '{}' for {:.1} KB audio",
        model_name, audio_size_kb
    );
    let request_context = decode_context_header(request_context);

    // The single serialization permit is OWNED BY THE BLOCKING TASK, not the
    // async scope: it is released only when the engine work actually finishes,
    // even if we stop waiting for it. So neither a timeout nor a client
    // disconnect frees the permit early — a subsequent remote request correctly
    // waits until the host engine is genuinely free (remote-vs-remote stays
    // serialized). The timeout only bounds how long the CLIENT waits: on elapse
    // we return 408 and the detached engine task drains in the background
    // (spawn_blocking cannot be truly cancelled).
    let ctx_for_blocking = ctx.clone();
    let outcome = tokio::time::timeout(transcribe_timeout, async move {
        let body_for_blocking = body.clone();
        tokio::task::spawn_blocking(move || {
            let _permits = (permit, budget);
            ctx_for_blocking.transcribe_with_context(
                &body_for_blocking,
                spoken_language.as_deref(),
                transcription_task.as_deref(),
                request_context.as_deref(),
            )
        })
        .await
        .unwrap_or_else(|join_err| Err(format!("transcription task failed: {join_err}")))
    })
    .await;

    match outcome {
        Err(_elapsed) => {
            warn!(
                "⏱️ [Remote Server] Transcription TIMED OUT on '{}' after {:?}; \
                 returned 408 to client. Engine work continues in the background \
                 and keeps the serialization permit until it completes.",
                server_name, transcribe_timeout
            );
            Ok(warp::reply::with_status(
                warp::reply::json(&ErrorResponse {
                    error: "transcription_timeout".to_string(),
                }),
                StatusCode::REQUEST_TIMEOUT, // 408
            ))
        }
        Ok(Ok(result)) => {
            let delivered = match delivery_mode {
                DeliveryMode::ReturnText => None,
                DeliveryMode::PasteAtCursor => {
                    let trimmed = result.raw_text.trim();
                    if trimmed.is_empty() {
                        Some(false)
                    } else if ctx.stream_shutdown().is_cancelled()
                        || !remote_paste_allowed(
                            ctx.allow_remote_paste(),
                            ctx.get_password().as_deref(),
                        )
                    {
                        // The server is shutting down or paste was disabled while
                        // transcription was in flight: never touch the cursor.
                        Some(false)
                    } else {
                        let text_for_delivery = trimmed.to_string();
                        let ctx_for_delivery = ctx.clone();
                        let paste_result = tokio::task::spawn_blocking(move || {
                            if ctx_for_delivery.stream_shutdown().is_cancelled()
                                || !remote_paste_allowed(
                                    ctx_for_delivery.allow_remote_paste(),
                                    ctx_for_delivery.get_password().as_deref(),
                                )
                            {
                                return Ok(false);
                            }
                            ctx_for_delivery.deliver_to_cursor(&text_for_delivery)
                        })
                        .await
                        .unwrap_or_else(|error| Err(format!("delivery task failed: {error}")));
                        match paste_result {
                            Ok(pasted) => Some(pasted),
                            Err(_) => {
                                warn!(
                                    "[Remote Server] Remote paste failed on '{}'; returning text to client",
                                    server_name
                                );
                                Some(false)
                            }
                        }
                    }
                }
            };
            let response = TranscribeResponse {
                text: result.raw_text,
                duration_ms: result.timings.processing_duration_ms.unwrap_or_default(),
                model: result.model,
                transcript_language: result.transcript_language,
                delivered,
            };
            info!(
                "🎯 [Remote Server] Transcription COMPLETED on '{}': {} chars in {}ms using '{}'",
                server_name,
                response.text.len(),
                response.duration_ms,
                response.model
            );
            Ok(warp::reply::with_status(
                warp::reply::json(&response),
                StatusCode::OK,
            ))
        }
        Ok(Err(error)) => {
            warn!(
                "[Remote Server] Transcription FAILED on '{}': {}",
                server_name, error
            );
            Ok(warp::reply::with_status(
                warp::reply::json(&ErrorResponse {
                    error: "transcription_failed".to_string(),
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            ))
        }
    }
}

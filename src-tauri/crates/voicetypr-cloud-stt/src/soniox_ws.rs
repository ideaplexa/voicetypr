//! Soniox realtime STT over WebSocket — plan 043 (C-WS + C-BRIDGE).
//!
//! A synchronous [`StreamHandle`] (used by the recorder tap on its worker
//! thread) bridges to an async `wss` task via a bounded mpsc channel.
//! `send_chunk` never waits for the socket; overflow invalidates the stream so
//! the complete recording is transcribed by REST instead. The task connects,
//! authenticates the upgrade request with a sensitive Bearer header (never logged),
//! sends the JSON config frame (without the API key),
//! streams raw `pcm_s16le` binary frames, folds token responses into
//! committed/tentative preview text, and on finalize drains late finals until the
//! server reports `finished` or a hard timeout fires (then REST-on-WAV is the
//! FALLBACK path; the WS final is authoritative when it succeeds with non-empty text).

use std::time::Duration;

use futures_util::SinkExt;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{header::AUTHORIZATION, HeaderValue};
use tokio_tungstenite::tungstenite::Message;

use super::ws_audio::{drive, Frame};
use super::ws_session::{self, AudioQueue, StreamHandle};
use crate::common::SttError;
use crate::soniox_rt::{rt_error_to_stt, SonioxRtFolder, SonioxRtPartial, SonioxRtResponse};

/// Soniox realtime WebSocket endpoint — a DIFFERENT origin than the REST API
/// (`api.soniox.com`), so warm-up must target this host separately.
const RT_ENDPOINT: &str = "wss://stt-rt.soniox.com/transcribe-websocket";
/// Realtime model, pairs with the async REST `stt-async-v6`.
const RT_MODEL: &str = "stt-rt-v6";
/// Soniox drops idle sockets after ~20s; keepalive well under that.
const KEEPALIVE_EVERY: Duration = Duration::from_secs(10);
/// Connection parameters. `api_key` is written only into the WS upgrade header and
/// is never logged.
pub struct SonioxStreamConfig {
    pub api_key: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub language_hints: Vec<String>,
    pub context: Option<crate::SonioxContext>,
}

/// Connect on the worker; recording can enqueue bounded audio immediately.
pub fn open_on(
    runtime: &tokio::runtime::Handle,
    config: SonioxStreamConfig,
    on_partial: impl Fn(SonioxRtPartial) + Send + 'static,
) -> StreamHandle {
    ws_session::spawn_on(
        runtime,
        config.sample_rate,
        config.channels,
        |audio| async move {
            let request = build_request(&config.api_key)?;
            let mut stream = ws_session::connect(request, "Soniox").await?;
            stream
                .send(Message::text(build_config_frame(&config)))
                .await
                .map_err(|_| SttError::Network)?;
            run_connected(stream, audio, on_partial).await
        },
    )
}

/// Authenticate on connect, not in the deprecated start-message `api_key` field.
/// Never log the request or key; mark the header sensitive for debug formatting.
fn build_request(
    api_key: &str,
) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request, SttError> {
    let mut request = RT_ENDPOINT
        .into_client_request()
        .map_err(|_| SttError::Network)?;
    let mut auth =
        HeaderValue::from_str(&format!("Bearer {api_key}")).map_err(|_| SttError::Auth)?;
    auth.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, auth);
    Ok(request)
}

/// Build the first-frame JSON config. Authentication belongs to the upgrade.
fn build_config_frame(config: &SonioxStreamConfig) -> String {
    let mut payload = serde_json::json!({
        "model": RT_MODEL,
        "audio_format": "pcm_s16le",
        "sample_rate": config.sample_rate,
        "num_channels": config.channels,
        "enable_endpoint_detection": true,
        "enable_language_identification": true,
    });
    let language_hints =
        crate::soniox::sanitize_language_hints(config.language_hints.iter().map(String::as_str));
    if !language_hints.is_empty() {
        payload["language_hints"] = serde_json::json!(language_hints);
    }
    if let Some(context) = &config.context {
        if let Ok(value) = serde_json::to_value(context) {
            if value.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                payload["context"] = value;
            }
        }
    }
    payload.to_string()
}

pub(super) async fn run_connected<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: tokio_tungstenite::WebSocketStream<S>,
    audio: AudioQueue,
    on_partial: impl Fn(SonioxRtPartial),
) -> Result<String, SttError> {
    let mut folder = SonioxRtFolder::new();
    drive(
        stream,
        audio,
        KEEPALIVE_EVERY,
        r#"{"type":"keepalive"}"#,
        "",
        move |frame, finalizing| {
            let Frame::Text(text) = frame else {
                // A close without finished:true may leave only a truncated prefix.
                log::warn!(
                    "Soniox RT socket closed before `finished`; treating stream as incomplete"
                );
                return Err(SttError::Network);
            };
            let response: SonioxRtResponse =
                serde_json::from_str(text).map_err(|_| SttError::BadResponse)?;
            if let Some(code) = response.error_code {
                log::warn!("Soniox RT in-band error {code}");
                return Err(rt_error_to_stt(code));
            }
            if response.finished && !finalizing {
                return Err(SttError::Network);
            }
            if !response.tokens.is_empty() {
                on_partial(folder.ingest(&response));
            }
            if response.finished {
                log::debug!("provider=Soniox transport=ws model={RT_MODEL} finished=true");
                return Ok(Some(folder.committed().to_string()));
            }
            Ok(None)
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_frame_includes_v6_fields_without_api_key() {
        let config = SonioxStreamConfig {
            api_key: "secret-key".to_string(),
            sample_rate: 16_000,
            channels: 1,
            language_hints: vec!["en".to_string()],
            context: None,
        };
        let frame = build_config_frame(&config);
        let parsed: serde_json::Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(parsed["model"], "stt-rt-v6");
        assert_eq!(parsed["audio_format"], "pcm_s16le");
        assert_eq!(parsed["sample_rate"], 16_000);
        assert_eq!(parsed["num_channels"], 1);
        assert!(parsed.get("api_key").is_none());
        assert!(!frame.contains("secret-key"));
        assert_eq!(parsed["enable_endpoint_detection"], true);
        assert_eq!(parsed["language_hints"][0], "en");
        // No context key when none supplied.
        assert!(parsed.get("context").is_none());
    }

    #[test]
    fn upgrade_request_carries_sensitive_bearer_auth() {
        let request = build_request("secret-key").unwrap();
        assert_eq!(request.uri().to_string(), RT_ENDPOINT);
        let auth = &request.headers()[AUTHORIZATION];
        assert_eq!(auth.to_str().unwrap(), "Bearer secret-key");
        assert!(auth.is_sensitive());
        assert!(!format!("{request:?}").contains("secret-key"));
        assert!(request.headers().contains_key("sec-websocket-key"));
        assert!(!request.headers().contains_key("sec-websocket-protocol"));
    }

    #[test]
    fn invalid_auth_header_is_rejected_without_exposing_the_key() {
        let error = build_request("secret\r\ninjected").unwrap_err();
        assert!(matches!(error, SttError::Auth));
        assert!(!format!("{error:?}").contains("secret"));
    }

    #[test]
    fn config_frame_filters_and_dedupes_language_hints() {
        let config = SonioxStreamConfig {
            api_key: "k".to_string(),
            sample_rate: 16_000,
            channels: 1,
            language_hints: vec![
                "EN".to_string(),
                "bn".to_string(),
                "auto".to_string(),
                "en-US".to_string(),
                "bn".to_string(),
                "xx".to_string(),
                "fr".to_string(),
            ],
            context: None,
        };
        let parsed: serde_json::Value = serde_json::from_str(&build_config_frame(&config)).unwrap();
        assert_eq!(
            parsed["language_hints"],
            serde_json::json!(["en", "bn", "fr"])
        );
    }

    #[test]
    fn empty_language_hints_omits_the_key() {
        let config = SonioxStreamConfig {
            api_key: "k".to_string(),
            sample_rate: 48_000,
            channels: 2,
            language_hints: vec![],
            context: None,
        };
        let parsed: serde_json::Value = serde_json::from_str(&build_config_frame(&config)).unwrap();
        assert!(parsed.get("language_hints").is_none());
        assert_eq!(parsed["num_channels"], 2);
    }
}

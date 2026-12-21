use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Message};

use super::protocol::{Authorization, Handshake, HandshakeAck, HandshakeReply, ServerEvent};
use super::transport::{
    close_error, json_frame, map_ws_error, next, send, server_error, upgrade_request,
};
use super::types::{
    MuseError, CONNECT_TIMEOUT, HANDSHAKE_TIMEOUT, MAX_MESSAGE_BYTES, MODEL, WRITE_TIMEOUT,
};

pub(crate) async fn validate_key(key: &str) -> Result<(), String> {
    validate_key_at(None, key).await.map_err(validation_error)
}

pub(super) fn validation_error(error: MuseError) -> String {
    match error {
        MuseError::Auth => "Invalid Meta Muse API key".to_string(),
        MuseError::Timeout => {
            "Meta Muse key validation timed out. Check your connection and try again.".to_string()
        }
        MuseError::Network => {
            "Could not reach Meta Muse. Check your connection and try again.".to_string()
        }
        MuseError::RateLimited => "Meta Muse rate limit reached. Try again shortly.".to_string(),
        MuseError::BadRequest => "Invalid Meta Muse key validation request.".to_string(),
        _ => "Meta Muse API key validation failed.".to_string(),
    }
}

pub(super) async fn validate_key_at(endpoint: Option<&str>, key: &str) -> Result<(), MuseError> {
    let (request, token) = upgrade_request(endpoint, key)?;
    let connector = crate::tls::websocket_connector().map_err(|_| MuseError::Network)?;
    let bounds = WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE_BYTES * 2)
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (mut stream, _) = timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async_tls_with_config(
            request,
            Some(bounds),
            false,
            Some(connector),
        ),
    )
    .await
    .map_err(|_| MuseError::Timeout)?
    .map_err(map_ws_error)?;
    let handshake = json_frame(&Handshake {
        authorization: Authorization {
            access_token: &token,
        },
        audio_encoding: "PCM_16KHZ",
        model: MODEL,
        mode: "ENDPOINTING",
        language_bias: None,
        keywords: Vec::new(),
    })?;
    timeout(HANDSHAKE_TIMEOUT, async {
        let result = async {
            send(&mut stream, handshake).await?;
            loop {
                match next(&mut stream).await? {
                    Message::Text(body) => match serde_json::from_str(&body)
                        .map_err(|_| MuseError::Protocol)?
                    {
                        HandshakeReply::Ack(HandshakeAck { session_id })
                            if !session_id.is_empty() =>
                        {
                            return Ok(())
                        }
                        HandshakeReply::Event(ServerEvent::Error {
                            error_type,
                            error_code,
                        }) => {
                            return Err(server_error(error_type.as_deref(), error_code.as_deref()));
                        }
                        _ => return Err(MuseError::Protocol),
                    },
                    Message::Ping(_) | Message::Pong(_) => {}
                    Message::Close(Some(frame)) => return Err(close_error(frame.code)),
                    _ => return Err(MuseError::Protocol),
                }
            }
        }
        .await;
        let _ = timeout(WRITE_TIMEOUT, stream.close(None)).await;
        result
    })
    .await
    .map_err(|_| MuseError::Timeout)?
}

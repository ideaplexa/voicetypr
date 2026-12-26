use std::collections::HashMap;

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest,
    handshake::client::Request,
    http::{header::AUTHORIZATION, HeaderValue},
    protocol::{frame::coding::CloseCode, WebSocketConfig},
    Error as WsError, Message,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::protocol::{HandshakeAck, HandshakeReply, ServerEvent};
use super::types::{
    MuseError, CONNECT_TIMEOUT, DEFAULT_ENDPOINT, HANDSHAKE_TIMEOUT, MAX_MESSAGE_BYTES,
    MAX_TRANSCRIPT_BYTES, MAX_TURNS, WRITE_TIMEOUT,
};

pub(super) fn upgrade_request(
    endpoint: Option<&str>,
    key: &str,
) -> Result<(Request, String), MuseError> {
    if key.is_empty() || key.len() > 4096 || key.chars().any(char::is_whitespace) {
        return Err(MuseError::Auth);
    }
    let endpoint = endpoint.unwrap_or(DEFAULT_ENDPOINT);
    let url = reqwest::Url::parse(endpoint).map_err(|_| MuseError::BadRequest)?;
    let loopback = url
        .host_str()
        .and_then(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .ok()
        })
        .is_some_and(|address| address.is_loopback());
    if !(url.scheme() == "wss" || (url.scheme() == "ws" && loopback))
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || (endpoint != DEFAULT_ENDPOINT && endpoint.contains(key))
    {
        return Err(MuseError::BadRequest);
    }
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| MuseError::BadRequest)?;
    let token = format!("Bearer {key}");
    let mut header = HeaderValue::from_str(&token).map_err(|_| MuseError::Auth)?;
    header.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, header);
    Ok((request, token))
}

pub(super) fn map_ws_error(error: WsError) -> MuseError {
    match error {
        WsError::Http(response) => match response.status().as_u16() {
            401 | 403 => MuseError::Auth,
            408 | 504 => MuseError::Timeout,
            429 => MuseError::RateLimited,
            400..=499 => MuseError::BadRequest,
            500..=599 => MuseError::Network,
            _ => MuseError::Protocol,
        },
        WsError::Protocol(_) | WsError::Capacity(_) | WsError::Utf8 => MuseError::Protocol,
        _ => MuseError::Network,
    }
}

pub(super) fn server_error(error_type: Option<&str>, error_code: Option<&str>) -> MuseError {
    for value in [error_code, error_type].into_iter().flatten() {
        match value {
            "invalid_api_key" | "authentication_error" | "permission_denied" => {
                return MuseError::Auth
            }
            "rate_limit_exceeded" | "rate_limit_error" => return MuseError::RateLimited,
            "invalid_request_error" | "bad_request" => return MuseError::BadRequest,
            "timeout" => return MuseError::Timeout,
            "server_error" | "internal_error" => return MuseError::Network,
            _ => {}
        }
    }
    MuseError::Protocol
}

pub(super) fn close_error(code: CloseCode) -> MuseError {
    match code {
        CloseCode::Policy => MuseError::BadRequest,
        CloseCode::Again => MuseError::RateLimited,
        CloseCode::Error | CloseCode::Away | CloseCode::Abnormal => MuseError::Network,
        _ => MuseError::Protocol,
    }
}

fn socket_bounds() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE_BYTES * 2)
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES))
}

/// Connect with the same TLS and size bounds for batch and live streaming.
/// Plain `ws` is reachable only for loopback because `upgrade_request` rejects
/// every other insecure endpoint before this function is called.
pub(super) async fn connect_bounded(
    request: Request,
) -> Result<WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>, MuseError> {
    let connector = crate::tls::websocket_connector().map_err(|_| MuseError::Network)?;
    timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async_tls_with_config(
            request,
            Some(socket_bounds()),
            false,
            Some(connector),
        ),
    )
    .await
    .map_err(|_| MuseError::Timeout)?
    .map(|(stream, _)| stream)
    .map_err(map_ws_error)
}

/// Send the Muse handshake and require a nonempty session acknowledgement.
/// Error frames are classified without retaining their server-supplied text.
pub(super) async fn handshake_exchange<S>(
    stream: &mut WebSocketStream<S>,
    handshake: Message,
) -> Result<(), MuseError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    timeout(HANDSHAKE_TIMEOUT, async {
        send(stream, handshake).await?;
        loop {
            match next(stream).await? {
                Message::Text(body) => match serde_json::from_str(&body)
                    .map_err(|_| MuseError::Protocol)?
                {
                    HandshakeReply::Ack(HandshakeAck { session_id }) if !session_id.is_empty() => {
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
    })
    .await
    .map_err(|_| MuseError::Timeout)?
}

#[derive(Default)]
pub(super) struct FinalTurns {
    indexes: HashMap<i32, usize>,
    texts: Vec<Option<String>>,
    bytes: usize,
}

impl FinalTurns {
    pub(super) fn index(&mut self, id: i32) -> Result<usize, MuseError> {
        if let Some(&index) = self.indexes.get(&id) {
            return Ok(index);
        }
        let index = self.texts.len();
        if index == MAX_TURNS {
            return Err(MuseError::Protocol);
        }
        self.indexes.insert(id, index);
        self.texts.push(None);
        Ok(index)
    }

    pub(super) fn accept(&mut self, event: ServerEvent) -> Result<(), MuseError> {
        match event {
            ServerEvent::SpeechStart { turn_id } => {
                self.index(turn_id)?;
            }
            ServerEvent::SpeechComplete {
                turn_id,
                transcript,
            } => {
                let index = self.index(turn_id)?;
                let text = transcript.trim();
                self.bytes += text.len() + 1;
                if self.bytes > MAX_TRANSCRIPT_BYTES || self.texts[index].is_some() {
                    return Err(MuseError::Protocol);
                }
                self.texts[index] = Some(text.to_owned());
            }
            ServerEvent::Error {
                error_type,
                error_code,
            } => {
                return Err(server_error(error_type.as_deref(), error_code.as_deref()));
            }
            ServerEvent::Other => {}
        }
        Ok(())
    }

    /// The contiguous completed prefix in speech-arrival order. Never emitting
    /// past a gap keeps live committed text strictly append-only when turns
    /// complete out of order.
    pub(super) fn committed_prefix(&self) -> String {
        self.texts
            .iter()
            .take_while(|text| text.is_some())
            .filter_map(|text| text.as_deref())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub(super) fn finish(self) -> String {
        self.texts
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub(super) async fn send(
    sink: &mut (impl futures_util::Sink<Message, Error = WsError> + Unpin),
    message: Message,
) -> Result<(), MuseError> {
    timeout(WRITE_TIMEOUT, sink.send(message))
        .await
        .map_err(|_| MuseError::Timeout)?
        .map_err(map_ws_error)
}

pub(super) async fn next(
    stream: &mut (impl futures_util::Stream<Item = Result<Message, WsError>> + Unpin),
) -> Result<Message, MuseError> {
    stream
        .next()
        .await
        .ok_or(MuseError::Network)?
        .map_err(map_ws_error)
}

pub(super) fn json_frame(value: &impl Serialize) -> Result<Message, MuseError> {
    serde_json::to_string(value)
        .map(Message::text)
        .map_err(|_| MuseError::Protocol)
}

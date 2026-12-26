use serde::{Deserialize, Serialize};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Handshake<'a> {
    pub(super) authorization: Authorization<'a>,
    pub(super) audio_encoding: &'static str,
    pub(super) model: &'static str,
    pub(super) mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) language_bias: Option<[&'static str; 1]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) keywords: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TranscribeRequest {
    pub(super) model: &'static str,
    pub(super) audio_encoding: &'static str,
    pub(super) mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) language_bias: Option<[&'static str; 1]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) keywords: Vec<String>,
}

/// Only the final text is needed; other documented fields are ignored.
#[derive(Deserialize)]
pub(super) struct TranscribeResponse {
    pub(super) transcript: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Authorization<'a> {
    pub(super) access_token: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(super) enum ClientEvent {
    EndStream,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum HandshakeReply {
    Event(ServerEvent),
    Ack(HandshakeAck),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct HandshakeAck {
    pub(super) session_id: String,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum ServerEvent {
    SpeechStart {
        turn_id: i32,
    },
    SpeechComplete {
        turn_id: i32,
        transcript: String,
    },
    Error {
        error_type: Option<String>,
        error_code: Option<String>,
    },
    #[serde(other)]
    Other,
}

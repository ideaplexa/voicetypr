//! Pure remote wire protocol shared by the desktop host, clients and future
//! mobile front ends. No transport, filesystem or OS code lives here.

use serde::{ser::SerializeStruct, Deserialize, Serialize};

pub const REMOTE_PROTOCOL_VERSION: u16 = 3;

/// A host without an active license or trial refuses transcription (403).
pub const HOST_LICENSE_REQUIRED: &str = "host_license_required";
/// The host's license check failed, is pending or needs online verification.
pub const HOST_LICENSE_UNVERIFIED: &str = "host_license_unverified";

/// Auth header name.
pub const AUTH_HEADER: &str = "X-Voicetypr-Key";
pub const CONTEXT_HEADER: &str = "X-Voicetypr-Context";
pub const DELIVERY_HEADER: &str = "X-Voicetypr-Delivery";
pub const SPEECH_LANGUAGE_HEADER: &str = "X-Voicetypr-Speech-Language";
pub const TRANSCRIPTION_TASK_HEADER: &str = "X-Voicetypr-Transcription-Task";

/// Default, backwards-compatible delivery: return text only.
pub const DELIVERY_RETURN_TEXT: &str = "return_text";
/// Opt-in delivery: also paste the text at the host's active cursor.
pub const DELIVERY_PASTE_AT_CURSOR: &str = "paste_at_cursor";

pub const ERROR_INVALID_DELIVERY_MODE: &str = "invalid_delivery_mode";
pub const ERROR_REMOTE_PASTE_DISABLED: &str = "remote_paste_disabled";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct RemoteCapabilities {
    #[serde(default)]
    pub supports_streaming: bool,
    #[serde(default)]
    pub supports_initial_prompt: bool,
    #[serde(default)]
    pub supports_structured_terms: bool,
    #[serde(default)]
    pub supports_vocabulary_terms: bool,
    #[serde(default)]
    pub accepts_request_context: bool,
    #[serde(default)]
    pub max_context_bytes: u32,
    #[serde(default)]
    pub acceleration: Vec<String>,
    /// True only when the host opted in to remote paste and requires a password.
    #[serde(default)]
    pub supports_paste_at_cursor: bool,
}

/// Response from the /api/v1/status endpoint.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusResponse {
    #[serde(default)]
    pub tls_fingerprint: Option<String>,
    pub status: String,
    pub version: String,
    pub model: String,
    pub name: String,
    /// Unique machine identifier to prevent self-connection.
    pub machine_id: String,
    #[serde(default)]
    pub protocol_version: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<RemoteCapabilities>,
}

/// Response from the /api/v1/transcribe endpoint.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscribeResponse {
    pub text: String,
    pub duration_ms: u64,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_language: Option<String>,
    /// Present only for `X-Voicetypr-Delivery: paste_at_cursor` requests.
    /// `Some(true)` when the host pasted at its cursor, `Some(false)` when the
    /// transcript was empty or the host paste did not complete. `text` is still
    /// returned so the client never loses the dictated text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered: Option<bool>,
}

/// Error response for API endpoints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ErrorResponse {
    pub error: String,
}

/// What a client shows when the host refuses on its license.
pub fn host_license_refusal_message(code: &str) -> Option<&'static str> {
    match code {
        HOST_LICENSE_REQUIRED => {
            Some("The other computer's Voicetypr has no active license or trial.")
        }
        HOST_LICENSE_UNVERIFIED => Some(
            "The other computer's Voicetypr could not check its license. Open Voicetypr on that computer, check Settings → License, then try again.",
        ),
        _ => None,
    }
}

/// How the host should deliver the transcription result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteDeliveryMode {
    /// Return text only (default, backwards-compatible).
    ReturnText,
    /// Also paste the text at the host's active cursor.
    PasteAtCursor,
}

impl RemoteDeliveryMode {
    pub fn parse_header(raw: Option<&str>) -> Result<Self, &'static str> {
        match raw.map(str::trim) {
            None => Ok(Self::ReturnText),
            Some(value) if value.eq_ignore_ascii_case(DELIVERY_RETURN_TEXT) => Ok(Self::ReturnText),
            Some(value) if value.eq_ignore_ascii_case(DELIVERY_PASTE_AT_CURSOR) => {
                Ok(Self::PasteAtCursor)
            }
            Some(_) => Err(ERROR_INVALID_DELIVERY_MODE),
        }
    }

    pub fn as_header_value(&self) -> &'static str {
        match self {
            Self::ReturnText => DELIVERY_RETURN_TEXT,
            Self::PasteAtCursor => DELIVERY_PASTE_AT_CURSOR,
        }
    }
}

/// Fail-closed gate: the host must opt in AND require a non-empty password.
/// Keystroke injection is never allowed on a passwordless LAN host.
pub fn remote_paste_allowed(enabled: bool, password: Option<&str>) -> bool {
    enabled && password.is_some_and(|value| !value.is_empty())
}

/// Safe metadata for a shareable local transcription model exposed over remote control.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShareableRemoteModelInfo {
    /// Stable model identifier used for selection.
    pub id: String,
    /// Human-friendly label for UI display.
    pub display_name: String,
    /// Transcription engine backing this model (`whisper` or `parakeet`).
    pub engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_score: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy_score: Option<u8>,
}

/// Snapshot of the server's shared model and locally available shareable models.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteModelControlSnapshot {
    pub current: ShareableRemoteModelInfo,
    pub available: Vec<ShareableRemoteModelInfo>,
}

/// Request body for switching the server's shared model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteModelControlUpdate {
    pub model: String,
    pub engine: String,
}

/// Configuration for the remote transcription server.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct RemoteServerConfig {
    /// Port to listen on (default: 47842)
    pub port: u16,
    /// Optional password for authentication
    #[serde(default)]
    pub password: Option<String>,
    /// Whether sharing is enabled
    pub enabled: bool,
    /// Whether trusted remote clients may switch the shared model
    #[serde(default)]
    pub allow_model_control: bool,
    /// Whether trusted remote clients may paste dictated text at this host's cursor.
    /// Only effective when a non-empty password is configured.
    #[serde(default)]
    pub allow_remote_paste: bool,
}

impl Default for RemoteServerConfig {
    fn default() -> Self {
        Self {
            port: 47842,
            password: None,
            enabled: false,
            allow_model_control: false,
            allow_remote_paste: false,
        }
    }
}

impl Serialize for RemoteServerConfig {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut state = serializer.serialize_struct("RemoteServerConfig", 5)?;
        state.serialize_field("port", &self.port)?;
        state.serialize_field(
            "has_password",
            &self.password.as_ref().is_some_and(|p| !p.is_empty()),
        )?;
        state.serialize_field("enabled", &self.enabled)?;
        state.serialize_field("allow_model_control", &self.allow_model_control)?;
        state.serialize_field("allow_remote_paste", &self.allow_remote_paste)?;
        state.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = RemoteServerConfig::default();
        assert_eq!(config.port, 47842);
        assert!(config.password.is_none());
        assert!(!config.enabled);
        assert!(!config.allow_model_control);
        assert!(!config.allow_remote_paste);
    }

    #[test]
    fn status_response_serializes_current_contract() {
        let response = StatusResponse {
            tls_fingerprint: None,
            status: "ok".to_string(),
            version: "1.2.3".to_string(),
            model: "base.en".to_string(),
            name: "desk".to_string(),
            machine_id: "machine".to_string(),
            protocol_version: REMOTE_PROTOCOL_VERSION,
            engine: Some("whisper".to_string()),
            capabilities: Some(RemoteCapabilities {
                supports_streaming: false,
                supports_initial_prompt: true,
                supports_structured_terms: false,
                supports_vocabulary_terms: false,
                accepts_request_context: true,
                max_context_bytes: 900,
                acceleration: vec!["cpu".to_string()],
                supports_paste_at_cursor: false,
            }),
        };

        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["status"], "ok");
        assert_eq!(value["version"], "1.2.3");
        assert_eq!(value["model"], "base.en");
        assert_eq!(value["name"], "desk");
        assert_eq!(value["machine_id"], "machine");
        assert_eq!(value["protocol_version"], REMOTE_PROTOCOL_VERSION);
        assert_eq!(value["engine"], "whisper");
        assert_eq!(value["capabilities"]["supports_initial_prompt"], true);
        assert_eq!(value["capabilities"]["supports_structured_terms"], false);
        assert_eq!(value["capabilities"]["supports_vocabulary_terms"], false);
        assert_eq!(value["capabilities"]["accepts_request_context"], true);
        assert_eq!(value["capabilities"]["max_context_bytes"], 900);
        assert_eq!(value["capabilities"]["acceleration"][0], "cpu");
        assert_eq!(value["capabilities"]["supports_streaming"], false);
        assert_eq!(value.as_object().unwrap().len(), 9);
    }

    #[test]
    fn transcribe_response_omits_absent_transcript_language() {
        let value = serde_json::to_value(TranscribeResponse {
            text: "hello".to_string(),
            duration_ms: 42,
            model: "base.en".to_string(),
            transcript_language: None,
            delivered: None,
        })
        .unwrap();

        assert_eq!(value["text"], "hello");
        assert_eq!(value["duration_ms"], 42);
        assert_eq!(value["model"], "base.en");
        assert!(value.get("transcript_language").is_none());
        assert!(value.get("delivered").is_none());
    }

    #[test]
    fn transcribe_response_serializes_delivered_when_present() {
        let value = serde_json::to_value(TranscribeResponse {
            text: "hello".to_string(),
            duration_ms: 42,
            model: "base.en".to_string(),
            transcript_language: None,
            delivered: Some(false),
        })
        .unwrap();

        assert_eq!(value["delivered"], false);
    }

    #[test]
    fn remote_model_control_snapshot_serializes_expected_shape() {
        let snapshot = RemoteModelControlSnapshot {
            current: ShareableRemoteModelInfo {
                id: "large-v3-turbo".to_string(),
                display_name: "Large v3 Turbo".to_string(),
                engine: "whisper".to_string(),
                recommended: Some(true),
                speed_score: Some(7),
                accuracy_score: Some(9),
            },
            available: vec![ShareableRemoteModelInfo {
                id: "base.en".to_string(),
                display_name: "Base (English)".to_string(),
                engine: "whisper".to_string(),
                recommended: Some(false),
                speed_score: Some(8),
                accuracy_score: Some(5),
            }],
        };

        let value = serde_json::to_value(snapshot).unwrap();
        assert_eq!(value["current"]["id"], "large-v3-turbo");
        assert_eq!(value["current"]["display_name"], "Large v3 Turbo");
        assert_eq!(value["current"]["engine"], "whisper");
        assert_eq!(value["available"][0]["id"], "base.en");
        assert!(value["current"].get("path").is_none());
    }

    #[test]
    fn remote_model_control_update_deserializes() {
        let update: RemoteModelControlUpdate =
            serde_json::from_str(r#"{"model":"base.en","engine":"whisper"}"#).unwrap();
        assert_eq!(update.model, "base.en");
        assert_eq!(update.engine, "whisper");
    }

    #[test]
    fn remote_delivery_mode_parse_header_contract() {
        assert_eq!(
            RemoteDeliveryMode::parse_header(None),
            Ok(RemoteDeliveryMode::ReturnText)
        );
        for raw in ["return_text", "  ReTuRn_TeXt  "] {
            assert_eq!(
                RemoteDeliveryMode::parse_header(Some(raw)),
                Ok(RemoteDeliveryMode::ReturnText)
            );
        }
        for raw in ["paste_at_cursor", "  PaStE_At_CuRsOr "] {
            assert_eq!(
                RemoteDeliveryMode::parse_header(Some(raw)),
                Ok(RemoteDeliveryMode::PasteAtCursor)
            );
        }
        assert_eq!(
            RemoteDeliveryMode::parse_header(Some("type_somewhere_else")),
            Err(ERROR_INVALID_DELIVERY_MODE)
        );
        assert_eq!(
            RemoteDeliveryMode::ReturnText.as_header_value(),
            DELIVERY_RETURN_TEXT
        );
        assert_eq!(
            RemoteDeliveryMode::PasteAtCursor.as_header_value(),
            DELIVERY_PASTE_AT_CURSOR
        );
    }

    #[test]
    fn remote_paste_allowed_requires_opt_in_and_non_empty_password() {
        assert!(!remote_paste_allowed(false, Some("secret")));
        assert!(!remote_paste_allowed(true, None));
        assert!(!remote_paste_allowed(true, Some("")));
        assert!(remote_paste_allowed(true, Some("secret")));
    }

    #[test]
    fn remote_server_config_never_serializes_raw_password() {
        let config = RemoteServerConfig {
            port: 47842,
            password: Some("mypassword".to_string()),
            enabled: true,
            allow_model_control: true,
            allow_remote_paste: true,
        };

        let json = serde_json::to_string(&config).unwrap();
        assert!(!json.contains("mypassword"));
        assert!(!json.contains("\"password\""));
        assert!(json.contains("\"has_password\":true"));

        let restored: RemoteServerConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.port, config.port);
        assert!(restored.password.is_none());
        assert_eq!(restored.enabled, config.enabled);
        assert_eq!(restored.allow_model_control, config.allow_model_control);
        assert_eq!(restored.allow_remote_paste, config.allow_remote_paste);

        let empty = RemoteServerConfig {
            password: Some(String::new()),
            ..config
        };
        let value = serde_json::to_value(empty).unwrap();
        assert_eq!(value["has_password"], false);
    }

    #[test]
    fn host_license_refusal_message_maps_known_codes_only() {
        assert!(host_license_refusal_message(HOST_LICENSE_REQUIRED).is_some());
        assert!(host_license_refusal_message(HOST_LICENSE_UNVERIFIED).is_some());
        assert!(host_license_refusal_message("unknown").is_none());
    }
}

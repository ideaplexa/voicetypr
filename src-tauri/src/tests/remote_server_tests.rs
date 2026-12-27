//! Tests for the remote transcription server module
//!
//! These tests verify the HTTP server functionality for sharing
//! transcription capabilities with other Voicetypr instances.

use crate::remote::server::{
    RemoteServerConfig, StatusResponse, TranscribeResponse, REMOTE_PROTOCOL_VERSION,
};

/// Test that StatusResponse serializes correctly
#[test]
fn test_status_response_serialization() {
    let response = StatusResponse {
        tls_fingerprint: None,
        status: "ok".to_string(),
        version: "1.11.2".to_string(),
        model: "large-v3-turbo".to_string(),
        name: "Desktop-PC".to_string(),
        machine_id: "test-machine-123".to_string(),
        protocol_version: REMOTE_PROTOCOL_VERSION,
        engine: None,
        capabilities: None,
    };

    let json = serde_json::to_string(&response).unwrap();
    assert!(json.contains("\"status\":\"ok\""));
    assert!(json.contains("\"version\":\"1.11.2\""));
    assert!(json.contains("\"model\":\"large-v3-turbo\""));
    assert!(json.contains("\"name\":\"Desktop-PC\""));
    assert!(json.contains("\"machine_id\":\"test-machine-123\""));
    assert!(json.contains("\"protocol_version\":3"));
}

/// Test that StatusResponse deserializes correctly
#[test]
fn test_status_response_deserialization() {
    let json = r#"{
        "status": "ok",
        "version": "1.11.2",
        "model": "large-v3-turbo",
        "name": "Desktop-PC",
        "machine_id": "test-machine-456"
    }"#;

    let response: StatusResponse = serde_json::from_str(json).unwrap();
    assert_eq!(response.status, "ok");
    assert_eq!(response.version, "1.11.2");
    assert_eq!(response.model, "large-v3-turbo");
    assert_eq!(response.name, "Desktop-PC");
    assert_eq!(response.machine_id, "test-machine-456");
}

/// Test that TranscribeResponse serializes correctly
#[test]
fn test_transcribe_response_serialization() {
    let response = TranscribeResponse {
        text: "Hello, world!".to_string(),
        duration_ms: 3500,
        model: "large-v3-turbo".to_string(),
        transcript_language: Some("en".to_string()),
        delivered: None,
    };

    let json = serde_json::to_string(&response).unwrap();
    assert!(json.contains("\"text\":\"Hello, world!\""));
    assert!(json.contains("\"duration_ms\":3500"));
    assert!(json.contains("\"model\":\"large-v3-turbo\""));
    assert!(json.contains("\"transcript_language\":\"en\""));
}

/// Test that TranscribeResponse deserializes correctly
#[test]
fn test_transcribe_response_deserialization() {
    let json = r#"{
        "text": "This is a test transcription.",
        "duration_ms": 2500,
        "model": "base.en"
    }"#;

    let response: TranscribeResponse = serde_json::from_str(json).unwrap();
    assert_eq!(response.text, "This is a test transcription.");
    assert_eq!(response.duration_ms, 2500);
    assert_eq!(response.model, "base.en");
    assert_eq!(response.transcript_language, None);
}

/// Test default server configuration
#[test]
fn test_server_config_defaults() {
    let config = RemoteServerConfig::default();
    assert_eq!(config.port, 47842);
    assert!(config.password.is_none());
    assert!(!config.enabled);
}

/// Test server configuration with custom values
#[test]
fn test_server_config_custom() {
    let config = RemoteServerConfig {
        port: 8080,
        password: Some("secret123".to_string()),
        enabled: true,
        allow_model_control: true,
        allow_remote_paste: true,
    };

    assert_eq!(config.port, 8080);
    assert_eq!(config.password, Some("secret123".to_string()));
    assert!(config.enabled);
    assert!(config.allow_model_control);
    assert!(config.allow_remote_paste);
}

/// Test server configuration serialization for settings storage
#[test]
fn test_server_config_serialization() {
    let config = RemoteServerConfig {
        port: 47842,
        password: Some("mypassword".to_string()),
        enabled: true,
        allow_model_control: false,
        allow_remote_paste: false,
    };

    let json = serde_json::to_string(&config).unwrap();
    assert!(!json.contains("mypassword"));
    assert!(json.contains("\"has_password\":true"));
    let restored: RemoteServerConfig = serde_json::from_str(&json).unwrap();

    assert_eq!(restored.port, config.port);
    assert!(restored.password.is_none());
    assert_eq!(restored.enabled, config.enabled);
}

/// Test error response format
#[test]
fn test_error_response_serialization() {
    use crate::remote::server::ErrorResponse;

    let error = ErrorResponse {
        error: "unauthorized".to_string(),
    };

    let json = serde_json::to_string(&error).unwrap();
    assert!(json.contains("\"error\":\"unauthorized\""));
}

use super::*;

#[test]
fn test_transcription_server_config() {
    let config = TranscriptionServerConfig {
        server_name: "Test Server".to_string(),
        password: Some("secret".to_string()),
        model_path: PathBuf::from("/models/test.bin"),
        model_name: "test-model".to_string(),
    };

    assert_eq!(config.server_name, "Test Server");
    assert_eq!(config.password, Some("secret".to_string()));
    assert_eq!(config.model_name, "test-model");
}

#[test]
fn test_real_context_creation() {
    let config = TranscriptionServerConfig {
        server_name: "Desktop-PC".to_string(),
        password: None,
        model_path: PathBuf::from("/models/large-v3-turbo.bin"),
        model_name: "large-v3-turbo".to_string(),
    };

    let ctx = RealTranscriptionContext::new(config);

    assert_eq!(ctx.get_model_name(), "large-v3-turbo");
    assert_eq!(ctx.get_server_name(), "Desktop-PC");
    assert!(ctx.get_password().is_none());
}

#[test]
fn test_context_with_password() {
    let config = TranscriptionServerConfig {
        server_name: "Secure Server".to_string(),
        password: Some("mypassword".to_string()),
        model_path: PathBuf::from("/models/base.en.bin"),
        model_name: "base.en".to_string(),
    };

    let ctx = RealTranscriptionContext::new(config);

    assert_eq!(ctx.get_password(), Some("mypassword".to_string()));
}

#[test]
fn test_context_update_model() {
    let config = TranscriptionServerConfig {
        server_name: "Test".to_string(),
        password: None,
        model_path: PathBuf::from("/models/old.bin"),
        model_name: "old-model".to_string(),
    };

    let mut ctx = RealTranscriptionContext::new(config);

    ctx.update_model(
        PathBuf::from("/models/new.bin"),
        "new-model".to_string(),
        "whisper".to_string(),
    );

    assert_eq!(ctx.get_model_name(), "new-model");
    assert_eq!(ctx.get_model_path(), PathBuf::from("/models/new.bin"));
}

#[test]
fn test_context_update_password() {
    let config = TranscriptionServerConfig {
        server_name: "Test".to_string(),
        password: None,
        model_path: PathBuf::from("/models/test.bin"),
        model_name: "test".to_string(),
    };

    let mut ctx = RealTranscriptionContext::new(config);

    assert!(ctx.get_password().is_none());

    ctx.update_password(Some("newsecret".to_string()));
    assert_eq!(ctx.get_password(), Some("newsecret".to_string()));

    ctx.update_password(None);
    assert!(ctx.get_password().is_none());
}

#[test]
fn test_transcribe_empty_audio_returns_error() {
    let config = TranscriptionServerConfig {
        server_name: "Test".to_string(),
        password: None,
        model_path: PathBuf::from("/models/test.bin"),
        model_name: "test".to_string(),
    };

    let ctx = RealTranscriptionContext::new(config);

    // Empty audio should return error
    let result = ctx.transcribe(&[], None, None);
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("Empty audio data"));
}

#[test]
fn test_transcribe_invalid_model_path_returns_error() {
    let config = TranscriptionServerConfig {
        server_name: "Test".to_string(),
        password: None,
        model_path: PathBuf::from("/nonexistent/model.bin"),
        model_name: "test".to_string(),
    };

    let ctx = RealTranscriptionContext::new(config);

    // Some fake audio data (not valid WAV, but tests path validation)
    let result = ctx.transcribe(&[1, 2, 3, 4, 5], None, None);
    assert!(result.is_err());
    // Should fail because model doesn't exist
    let error = result.unwrap_err();
    assert!(
        error.contains("Failed to load") || error.contains("No such file"),
        "unexpected error: {error}"
    );
}

#[test]
fn model_status_snapshot_matches_atomic_shared_state_read() {
    let shared = SharedServerState::new(
        "nano".to_string(),
        PathBuf::from("/models/nano.bin"),
        "parakeet".to_string(),
    );
    let ctx =
        RealTranscriptionContext::new_with_shared_state("host".to_string(), None, shared, None);
    let (engine, model) = ctx.model_status_snapshot();
    assert_eq!(engine, "parakeet");
    assert_eq!(model, "nano");
}

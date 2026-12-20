use super::*;

fn connection_for_client(
    app: &AppHandle,
    connection: &SavedConnection,
) -> Result<RemoteServerConnection, String> {
    let password = get_connection_password(app, &connection.id)?.or(connection.password.clone());
    let mut client = RemoteServerConnection::from_saved(connection);
    client.password = password;
    Ok(client)
}

fn remote_control_error_message(error: RemoteClientError) -> String {
    match &error {
        RemoteClientError::HttpStatus { status, body, .. }
            if *status == reqwest::StatusCode::FORBIDDEN
                && body
                    .as_deref()
                    .is_some_and(|body| body.contains("model_control_disabled")) =>
        {
            "Remote model control is disabled on this device.".to_string()
        }
        RemoteClientError::HttpStatus { status, body, .. }
            if *status == reqwest::StatusCode::FORBIDDEN
                && body
                    .as_deref()
                    .is_some_and(|body| body.contains("control_requires_password")) =>
        {
            "Remote model control requires a sharing password on the server.".to_string()
        }
        RemoteClientError::AuthFailed { .. } => {
            "Remote model control authentication failed.".to_string()
        }
        _ => error.to_string(),
    }
}

#[tauri::command]
pub async fn get_remote_transcription_control(
    app: AppHandle,
    server_id: String,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<RemoteModelControlSnapshot, String> {
    let connection = {
        let settings = remote_settings.lock().await;
        settings
            .get_connection(&server_id)
            .cloned()
            .ok_or_else(|| format!("Server '{}' not found", server_id))?
    };
    let connection = connection_for_client(&app, &connection)?;

    client::get_model_control(&connection)
        .await
        .map_err(remote_control_error_message)
}

#[tauri::command]
pub async fn update_remote_transcription_control(
    app: AppHandle,
    server_id: String,
    current_model: String,
    current_model_engine: String,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<RemoteModelControlSnapshot, String> {
    let connection = {
        let settings = remote_settings.lock().await;
        settings
            .get_connection(&server_id)
            .cloned()
            .ok_or_else(|| format!("Server '{}' not found", server_id))?
    };
    let client_connection = connection_for_client(&app, &connection)?;

    let snapshot = client::update_model_control(
        &client_connection,
        RemoteModelControlUpdate {
            model: current_model,
            engine: current_model_engine,
        },
    )
    .await
    .map_err(remote_control_error_message)?;

    {
        let mut settings = remote_settings.lock().await;
        settings.update_connection_status(
            &server_id,
            ConnectionStatus::Online,
            Some(snapshot.current.id.clone()),
            Some(None), // model/engine may have changed; clear caps to re-fetch (fail safe)
        );
        save_remote_settings(&app, &settings)?;
    }

    let _ = app.emit(
        "remote-server-settings-changed",
        serde_json::json!({ "serverId": server_id }),
    );
    Ok(snapshot)
}

pub(crate) async fn recording_request_context(
    app: &AppHandle,
    target_server_id: &str,
    transcript_language: Option<&str>,
    origin: Option<&crate::recording::origin::Origin>,
) -> Result<Option<String>, String> {
    let probe = probe_saved_connection(app, target_server_id).await;
    if let Some(origin) = origin {
        origin.verify_probe(probe.as_ref().ok().and_then(|(connection, observed)| {
            observed.filter(|_| connection.status == ConnectionStatus::Online)
        }))?;
    }
    if probe.is_ok_and(|(connection, _)| {
        connection.status == ConnectionStatus::Online
            && connection.capabilities.is_some_and(|c| {
                c.accepts_request_context && c.supports_initial_prompt && c.max_context_bytes > 0
            })
    }) {
        Ok(crate::commands::audio::compile_remote_request_context(
            app,
            transcript_language,
        ))
    } else {
        Ok(None)
    }
}

// ============================================================================
// Transcription Commands
// ============================================================================

/// Transcribe audio using a remote server
#[tauri::command]
pub async fn transcribe_remote(
    app: AppHandle,
    server_id: String,
    peer_binding: String,
    audio_path: String,
    remote_settings: State<'_, AsyncMutex<RemoteSettings>>,
) -> Result<String, String> {
    // History passes the recordings-dir path used by maintenance, not its
    // canonical alias. Lease before settings can suspend; RAII also covers errors.
    let _source_lease = crate::recording::kept::protect_path(std::path::Path::new(&audio_path));
    crate::recording::island::validate_recording_license(&app).await?;
    let mut bytes = [0; 32];
    hex::decode_to_slice(peer_binding, &mut bytes)
        .map_err(|_| crate::recording::origin::REFUSED)?;
    let origin = crate::recording::origin::Origin::Peer(bytes);
    // Get the connection info
    let connection = {
        let settings = remote_settings.lock().await;
        settings
            .get_connection(&server_id)
            .cloned()
            .ok_or_else(|| format!("Server '{}' not found", server_id))?
    };

    origin
        .check_peer(&app, &server_id, &connection.host, connection.port)
        .await?;
    log::info!("[Remote Client] Starting remote transcription");

    // Security: constrain audio_path to the app's recordings directory so a
    // compromised renderer cannot read and exfiltrate arbitrary files
    // (e.g. ~/.ssh/id_rsa) via the remote transcription upload.
    let recordings_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Failed to resolve app data directory: {}", e))?
        .join("recordings");
    let canonical_audio = std::fs::canonicalize(&audio_path)
        .map_err(|e| format!("Failed to resolve audio file path: {}", e))?;
    let canonical_dir = std::fs::canonicalize(&recordings_dir)
        .map_err(|e| format!("Failed to resolve recordings directory: {}", e))?;
    if !canonical_audio.starts_with(&canonical_dir) {
        return Err(format!(
            "Audio path is outside the recordings directory: {}",
            audio_path
        ));
    }
    let audio_path = canonical_audio
        .to_str()
        .ok_or_else(|| "Audio file path is not valid UTF-8".to_string())?
        .to_string();

    // Read the audio file
    let audio_data =
        std::fs::read(&audio_path).map_err(|e| format!("Failed to read audio file: {}", e))?;

    let audio_size_kb = audio_data.len() as f64 / 1024.0;
    log::info!("[Remote Client] Sending {:.1} KB audio", audio_size_kb);

    let timeout_ms = timeout_ms_for_wav_file(&audio_path, TranscriptionSource::Upload);
    drop(_source_lease); // Audio and WAV metadata are now owned by this request.

    let store = app.store("settings").map_err(|e| e.to_string())?;
    let legacy_speech_language = store
        .get("language")
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let legacy_translate_to_english = store
        .get("translate_to_english")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let spoken_language = store
        .get("speech_language")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .or(legacy_speech_language);
    let stored_transcription_task = store
        .get("transcription_task")
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    drop(store);

    let uses_personal_dictation =
        crate::writing::job_pipeline_config(&app, None)?.personal_dictation();
    let transcription_task = if uses_personal_dictation {
        crate::commands::settings::TRANSCRIPTION_TASK_TRANSCRIBE.to_string()
    } else {
        crate::commands::settings::normalize_transcription_task(
            stored_transcription_task.as_deref(),
            legacy_translate_to_english,
        )
    };

    // Create HTTP client connection
    let server_conn = RemoteServerConnection::from_saved(&connection);

    let translate_to_english =
        transcription_task == crate::commands::settings::TRANSCRIPTION_TASK_TRANSLATE_TO_ENGLISH;
    let request_context =
        recording_request_context(&app, &server_id, spoken_language.as_deref(), Some(&origin))
            .await?;
    let request = TranscriptionRequest::new(audio_data, TranscriptionSource::Upload)
        .with_language_and_task(spoken_language.clone(), Some(transcription_task))
        .with_context(request_context);
    origin
        .check_peer(&app, &server_id, &server_conn.host, server_conn.port)
        .await?;
    let response = client::transcribe_audio(&server_conn, request, timeout_ms)
        .await
        .map_err(|e| e.to_string())?;

    log::info!(
        "[Remote Client] Transcription COMPLETED: {} chars received",
        response.text.len()
    );

    let job = crate::transcription::TranscriptionJob::from_legacy_settings(
        crate::transcription::TranscriptionSource::RemoteServer,
        "remote",
        response.model.clone(),
        spoken_language,
        translate_to_english,
    );
    let transcription = crate::transcription::TranscriptionResult::new(&job, response.text)
        .with_transcript_language(response.transcript_language)
        .with_processing_duration_ms(Some(response.duration_ms));
    let writing_result = crate::writing::process_transcription(app.clone(), transcription)
        .await
        .map_err(|error| error.user_message())?;
    Ok(writing_result.final_text)
}

pub(crate) fn connection_status_for_remote_error(error: &RemoteClientError) -> ConnectionStatus {
    if matches!(error, RemoteClientError::IdentityChanged { .. }) {
        ConnectionStatus::IdentityChanged
    } else if error.is_auth_failure() {
        ConnectionStatus::AuthFailed
    } else {
        ConnectionStatus::Offline
    }
}

use super::*;

#[tokio::test]
async fn refreshing_a_removed_peer_cannot_clear_a_newer_choice_or_hold_the_route_lock() {
    let mut settings = RemoteSettings::default();
    let a = settings.add_connection("127.0.0.1".into(), 1001, None, None, None);
    let b = settings.add_connection("127.0.0.1".into(), 1002, None, None, None);
    settings.set_active_connection(Some(a.id.clone())).unwrap();
    let remote = AsyncMutex::new(settings);
    let refreshed = refresh_active_with(&remote, async |id| {
        let mut settings = remote.try_lock().unwrap();
        settings.set_active_connection(Some(b.id.clone())).unwrap();
        settings.remove_connection(id).unwrap();
        Err("removed".into())
    })
    .await
    .unwrap();
    assert!(refreshed.is_none());
    let active = refresh_active_with(&remote, async |id| {
        let settings = remote.try_lock().unwrap();
        Ok(settings.get_connection(id).unwrap().clone())
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(active.id, b.id);
    remote.lock().await.remove_connection(&b.id).unwrap();
    assert!(
        refresh_active_with(&remote, async |_| panic!("removed peer was probed"))
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn persist_remote_paste_toggle_rolls_back_on_save_failure() {
    let mut settings = RemoteSettings::default();
    settings.server_config.allow_remote_paste = true;

    let result = persist_remote_paste_toggle(&mut settings, false, |_| Err("save failed".into()));
    assert_eq!(result, Err("save failed".to_string()));
    assert!(settings.server_config.allow_remote_paste);

    let result = persist_remote_paste_toggle(&mut settings, false, |next| {
        assert!(!next.server_config.allow_remote_paste);
        Ok(())
    });
    assert!(result.is_ok());
    assert!(!settings.server_config.allow_remote_paste);
}

#[test]
fn test_default_port() {
    assert_eq!(DEFAULT_PORT, 47842);
}

#[test]
fn test_apply_server_update_preserves_active_connection() {
    let mut settings = RemoteSettings::default();
    let conn = settings.add_connection(
        "192.168.1.10".to_string(),
        47842,
        None,
        Some("Primary".to_string()),
        Some("whisper-base".to_string()),
    );
    let conn_id = conn.id.clone();

    settings
        .set_active_connection(Some(conn_id.clone()))
        .unwrap();

    let updated = apply_server_update(
        &mut settings,
        &conn_id,
        "192.168.1.11".to_string(),
        47843,
        Some("pw".to_string()),
        Some("Updated".to_string()),
        Some("whisper-large".to_string()),
    )
    .unwrap();

    assert_eq!(updated.id, conn_id);
    assert_eq!(settings.active_connection_id, Some(updated.id.clone()));

    let stored = settings.get_connection(&updated.id).unwrap();
    assert_eq!(stored.host, "192.168.1.11");
    assert_eq!(stored.port, 47843);
    assert_eq!(stored.password, Some("pw".to_string()));
    assert_eq!(stored.model, Some("whisper-large".to_string()));
}

#[test]
fn test_apply_server_update_keeps_other_active_connection() {
    let mut settings = RemoteSettings::default();
    let conn_a = settings.add_connection(
        "192.168.1.20".to_string(),
        47842,
        None,
        Some("A".to_string()),
        None,
    );
    let conn_b = settings.add_connection(
        "192.168.1.21".to_string(),
        47842,
        None,
        Some("B".to_string()),
        None,
    );

    settings
        .set_active_connection(Some(conn_b.id.clone()))
        .unwrap();

    apply_server_update(
        &mut settings,
        &conn_a.id,
        "192.168.1.22".to_string(),
        47844,
        None,
        Some("A2".to_string()),
        None,
    )
    .unwrap();

    assert_eq!(settings.active_connection_id, Some(conn_b.id));
}

#[test]
fn test_start_sharing_is_blocked_when_remote_server_is_active() {
    let mut settings = RemoteSettings::default();
    let conn = settings.add_connection(
        "192.168.1.30".to_string(),
        47842,
        None,
        Some("Remote".to_string()),
        None,
    );

    settings
        .set_active_connection(Some(conn.id))
        .expect("active remote server should be set");

    let result = ensure_sharing_can_start(&settings);

    assert_eq!(
            result,
            Err(
                "Network sharing is unavailable while using a remote Voicetypr instance as your model source."
                    .to_string()
            )
        );
}

#[test]
fn test_start_sharing_is_allowed_without_active_remote_server() {
    let settings = RemoteSettings::default();
    assert!(ensure_sharing_can_start(&settings).is_ok());
}

#[test]
fn test_start_sharing_rejects_cloud_transcription_engines() {
    let expected = Err(
            "Network sharing is not available for cloud transcription. Please select a Whisper or Parakeet model to share."
                .to_string(),
        );

    for engine in [
        "soniox",
        "openai",
        "groq",
        "deepgram",
        "cohere",
        "gemini",
        "muse",
        "assemblyai",
        "Soniox",
        " soniox ",
    ] {
        assert_eq!(ensure_sharing_engine_supported(engine), expected.clone());
    }
}

#[test]
fn test_start_sharing_allows_whisper_parakeet_remote_and_unknown_engine() {
    assert!(ensure_sharing_engine_supported("whisper").is_ok());
    assert!(ensure_sharing_engine_supported("parakeet").is_ok());
    assert!(ensure_sharing_engine_supported("remote").is_ok());
    assert!(ensure_sharing_engine_supported("foo").is_ok());
}

#[test]
fn test_remote_selection_rejects_self_connection() {
    let mut settings = RemoteSettings::default();
    let conn = settings.add_connection(
        "192.168.1.30".to_string(),
        47842,
        None,
        Some("Self".to_string()),
        None,
    );
    settings.update_connection_status(&conn.id, ConnectionStatus::SelfConnection, None, None);

    let result = ensure_remote_selection_is_allowed(&settings, &conn.id);

    assert_eq!(
        result,
        Err("Cannot use this Voicetypr instance as its own remote server".to_string())
    );
}

#[test]
fn test_remote_selection_allows_normal_remote_server() {
    let mut settings = RemoteSettings::default();
    let conn = settings.add_connection(
        "192.168.1.31".to_string(),
        47842,
        None,
        Some("Remote".to_string()),
        None,
    );
    settings.update_connection_status(&conn.id, ConnectionStatus::Online, None, None);

    assert!(ensure_remote_selection_is_allowed(&settings, &conn.id).is_ok());
}

#[test]
fn test_is_self_connection_matches_machine_ids() {
    assert!(is_self_connection(Some("machine-a"), "machine-a"));
    assert!(!is_self_connection(Some("machine-a"), "machine-b"));
    assert!(!is_self_connection(None, "machine-a"));
}

#[test]
fn test_remote_settings_password_marker_helpers_detect_serialized_markers() {
    let raw = serde_json::json!({
        "server_config": {
            "enabled": true,
            "port": 47842,
            "has_password": true
        },
        "saved_connections": [
            {
                "id": "with-password",
                "host": "192.168.1.2",
                "port": 47842,
                "has_password": true
            },
            {
                "id": "without-password",
                "host": "192.168.1.3",
                "port": 47842,
                "has_password": false
            }
        ]
    });

    assert!(remote_settings_has_server_password_marker(Some(&raw)));

    let markers = remote_settings_connection_password_markers(Some(&raw));
    assert!(markers.contains("with-password"));
    assert!(!markers.contains("without-password"));
}

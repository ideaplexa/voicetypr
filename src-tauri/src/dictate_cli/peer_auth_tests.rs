use super::*;
use crate::dictate_cli::{forwarded_args, parse_forwarded, Forwarded};
use crate::AppState;
use tauri::Manager;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn mock_app_with_switch(
    allowed: bool,
) -> (tempfile::TempDir, tauri::App<tauri::test::MockRuntime>) {
    use tauri_plugin_store::StoreExt;
    let dir = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.path().to_str().unwrap().to_string();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    app.manage(AppState::new());
    app.manage(crate::commands::audio::RecorderState(
        std::sync::Mutex::new(crate::audio::recorder::AudioRecorder::new()),
    ));
    app.store("settings")
        .unwrap()
        .set("allow_cli_dictation", serde_json::json!(allowed));
    (dir, app)
}

#[tokio::test]
async fn disabled_cli_never_makes_outbound_loopback_connection() {
    let (_dir, app) = mock_app_with_switch(false);
    let handle = app.handle().clone();
    let data_dir = handle.path().app_data_dir().unwrap();

    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (ack_secret, _guard) =
        write_peer_auth(&data_dir, DictateAction::Toggle, port, TOKEN).unwrap();
    let Forwarded::Dictate(req) =
        parse_forwarded(&forwarded_args(DictateAction::Toggle, port, TOKEN))
    else {
        panic!("expected valid forwarded request");
    };

    crate::dictate_cli::app::serve_request(&handle, req).await;

    // App must NOT have connected to the loopback reply port.
    assert!(
        matches!(
            listener.accept(),
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock
        ),
        "disabled CLI must never open an outbound loopback TCP connection"
    );
    assert_eq!(
        take_peer_refusal(&data_dir, TOKEN, &ack_secret),
        Some(Reply::CliDictationOff)
    );
}

#[tokio::test]
async fn unauthenticated_or_tampered_request_never_connects_or_acts() {
    let (_dir, app) = mock_app_with_switch(true);
    let handle = app.handle().clone();
    let data_dir = handle.path().app_data_dir().unwrap();
    let state = app.state::<AppState>();
    let pending = state
        .pending_start
        .claim(
            &state,
            crate::recording::start_source::StartSource::Cli,
            crate::recording::secure_input::StartPermit::capture_state(&state),
        )
        .unwrap();

    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();

    // 1. Missing peer auth file -> rejected without connecting or acting.
    let Forwarded::Dictate(unauth_req) =
        parse_forwarded(&forwarded_args(DictateAction::Stop, port, TOKEN))
    else {
        panic!("expected valid forwarded request");
    };
    crate::dictate_cli::app::serve_request(&handle, unauth_req).await;
    assert!(matches!(
        listener.accept(),
        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock
    ));

    // 2. Auth file created for Start, but attacker forwards Stop -> rejected.
    let (_ack, _guard) = write_peer_auth(&data_dir, DictateAction::Start, port, TOKEN).unwrap();
    let Forwarded::Dictate(tampered_req) =
        parse_forwarded(&forwarded_args(DictateAction::Stop, port, TOKEN))
    else {
        panic!("expected valid forwarded request");
    };
    crate::dictate_cli::app::serve_request(&handle, tampered_req).await;
    assert!(matches!(
        listener.accept(),
        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock
    ));

    // Pending start must remain untouched.
    assert!(
        state.pending_start.cancel(),
        "unauthenticated or tampered request must never act"
    );
    drop(pending);
}

#[test]
fn refusal_file_is_published_atomically_under_concurrent_polling() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().to_path_buf();

    // Tight concurrent writer/poller stress: the poller must never observe an
    // empty/partial file and discard the refusal.
    for _ in 0..32 {
        let token = new_token();
        let (ack_secret, _guard) =
            write_peer_auth(&data_dir, DictateAction::Toggle, 41234, &token).unwrap();

        let writer_dir = data_dir.clone();
        let writer_token = token.clone();
        let writer_ack = ack_secret.clone();
        let writer = std::thread::spawn(move || {
            write_peer_refusal(
                &writer_dir,
                &writer_token,
                &writer_ack,
                Reply::CliDictationOff,
            );
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut observed = None;
        while std::time::Instant::now() < deadline {
            if let Some(reply) = take_peer_refusal(&data_dir, &token, &ack_secret) {
                observed = Some(reply);
                break;
            }
            std::thread::yield_now();
        }
        writer.join().unwrap();
        assert_eq!(
            observed,
            Some(Reply::CliDictationOff),
            "poller must observe complete refusal atomically without losing it to a partial read"
        );
    }
}

#[cfg(unix)]
#[test]
fn peer_auth_and_refusal_files_enforce_owner_only_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let (ack_secret, guard) =
        write_peer_auth(dir.path(), DictateAction::Toggle, 41234, TOKEN).unwrap();
    let auth_dir = dir.path().join(PEER_AUTH_DIR);
    let dir_mode = std::fs::metadata(&auth_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);

    let file_mode = std::fs::metadata(&guard.request_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600);

    write_peer_refusal(dir.path(), TOKEN, &ack_secret, Reply::CliDictationOff);
    let refusal_mode = std::fs::metadata(&guard.refusal_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(refusal_mode, 0o600);
}

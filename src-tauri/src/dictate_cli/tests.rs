use super::app::{handle_second_instance, reply_for, start_performed, Failed, Performed};
use super::client::{request, ForwardError};
use super::*;
use crate::commands::license::{CachedLicense, RuntimeLicenseCache};
use crate::license::{LicenseState, LicenseStatus};
use crate::outcome::{Ignored, MicFailure, Outcome, Refusal, StartFailure};
use crate::{AppState, RecordingState};
use std::time::{Duration, Instant};
use tauri::Manager;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| v.to_string()).collect()
}

/// A mock app whose settings store lives in a throwaway folder; keep the folder
/// alive as long as the app.
fn mock_app() -> (tempfile::TempDir, tauri::App<tauri::test::MockRuntime>) {
    let dir = tempfile::tempdir().unwrap();
    let app = mock_app_in(dir.path());
    allow_cli_dictation(&app, true);
    (dir, app)
}

/// A mock app whose data folder is `dir`; a second one on the same folder is a relaunch.
fn mock_app_in(dir: &std::path::Path) -> tauri::App<tauri::test::MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.to_str().unwrap().to_string();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    app.manage(AppState::new());
    app.manage(crate::commands::audio::RecorderState(
        std::sync::Mutex::new(crate::audio::recorder::AudioRecorder::new()),
    ));
    app
}

fn allow_cli_dictation(app: &tauri::App<tauri::test::MockRuntime>, allowed: bool) {
    use tauri_plugin_store::StoreExt;
    app.store("settings")
        .unwrap()
        .set("allow_cli_dictation", serde_json::json!(allowed));
}

fn license(status: LicenseState) -> RuntimeLicenseCache {
    RuntimeLicenseCache::Ready(CachedLicense::new(LicenseStatus {
        status,
        trial_days_left: None,
        license_type: None,
        expires_at: None,
        verification_state: None,
        verification_expires_at: None,
    }))
}

fn walk_to(state: &AppState, target: RecordingState) {
    for step in [
        RecordingState::Starting,
        RecordingState::Recording,
        RecordingState::Stopping,
        RecordingState::Transcribing,
    ] {
        state.transition_recording_state(step).unwrap();
        if step == target {
            return;
        }
    }
    panic!("unreachable target {target:?}");
}

#[test]
fn a_forwarded_request_round_trips_and_anything_else_is_not_taken() {
    for action in [
        DictateAction::Start,
        DictateAction::Stop,
        DictateAction::Toggle,
    ] {
        let forwarded = forwarded_args(action, 40123, TOKEN);
        assert_eq!(
            parse_forwarded(&forwarded),
            Forwarded::Dictate(Request {
                action,
                port: 40123,
                token: TOKEN.into()
            })
        );
    }
    // An ordinary second launch still opens the window.
    assert_eq!(parse_forwarded(&args(&["voicetypr"])), Forwarded::Other);
    assert_eq!(
        parse_forwarded(&args(&["/Applications/Voicetypr.app/x", "--minimized"])),
        Forwarded::Other
    );
    let good = forwarded_args(DictateAction::Toggle, 40123, TOKEN);
    let mut extra = good.clone();
    extra.push("--json".into());
    for bad in [
        args(&["voicetypr", "dictate", "toggle"]),
        extra,
        args(&[
            "voicetypr",
            "dictate",
            "pause",
            "--reply-port",
            "1",
            "--reply-token",
            TOKEN,
        ]),
        args(&[
            "voicetypr",
            "dictate",
            "start",
            "--reply-port",
            "0",
            "--reply-token",
            TOKEN,
        ]),
        args(&[
            "voicetypr",
            "dictate",
            "start",
            "--reply-port",
            "1",
            "--reply-token",
            "short",
        ]),
        args(&[
            "voicetypr",
            "dictate",
            "start",
            "--port",
            "1",
            "--reply-token",
            TOKEN,
        ]),
    ] {
        assert_eq!(parse_forwarded(&bad), Forwarded::Malformed, "{bad:?}");
    }
}

#[test]
fn a_reply_counts_only_with_our_token_and_an_unknown_answer_is_a_failure() {
    for reply in super::REPLIES_FOR_TESTS {
        assert_eq!(
            parse_reply_line(&reply_line(TOKEN, reply), TOKEN),
            Some(reply)
        );
    }
    let other = "fedcba9876543210fedcba9876543210";
    assert_eq!(
        parse_reply_line(&reply_line(other, Reply::Started), TOKEN),
        None
    );
    assert_eq!(
        parse_reply_line(&format!("{TOKEN} a_future_outcome\n"), TOKEN),
        Some(Reply::Failed)
    );
    assert_eq!(parse_reply_line("garbage", TOKEN), None);
}

#[test]
fn exit_code_is_zero_only_when_something_changed() {
    for reply in super::REPLIES_FOR_TESTS {
        let expected = match reply {
            Reply::Started | Reply::Stopped | Reply::CancelledStart => 0,
            Reply::NotRunning => 3,
            Reply::NoAnswer => 4,
            _ => 1,
        };
        assert_eq!(reply.exit_code(), expected, "{reply:?}");
        assert!(!reply.message().is_empty());
    }
}

#[test]
fn no_running_app_is_reported_at_once_and_never_waited_on() {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let reply = request(DictateAction::Toggle, Duration::from_secs(30), |_| {
            Err(ForwardError::NotRunning)
        });
        let _ = send.send(reply);
    });
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap(),
        Reply::NotRunning
    );
}

#[test]
fn an_app_that_never_answers_ends_as_no_answer() {
    let reply = request(DictateAction::Start, Duration::from_millis(300), |_| Ok(()));
    assert_eq!(reply, Reply::NoAnswer);
    assert_eq!(reply.exit_code(), 4);
}

/// Forward like the plugin would, then let `app` answer on the reply port.
fn answered_by(
    app: impl FnOnce(Request) + Send + 'static,
) -> impl FnOnce(&[String]) -> Result<(), ForwardError> {
    move |forwarded| {
        let Forwarded::Dictate(req) = parse_forwarded(forwarded) else {
            panic!("the CLI must forward a well-formed request");
        };
        std::thread::spawn(move || app(req));
        Ok(())
    }
}

fn connect(port: u16) -> std::net::TcpStream {
    std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).unwrap()
}

#[test]
fn a_spoofed_reply_is_ignored_and_the_real_one_is_printed() {
    use std::io::Write;
    let reply = request(
        DictateAction::Start,
        Duration::from_secs(5),
        answered_by(|req| {
            let wrong = "fedcba9876543210fedcba9876543210";
            let mut spoof = connect(req.port);
            spoof.write_all(accepted_line(wrong).as_bytes()).unwrap();
            spoof
                .write_all(reply_line(wrong, Reply::Started).as_bytes())
                .unwrap();
            drop(spoof);
            let mut real = connect(req.port);
            real.write_all(accepted_line(&req.token).as_bytes())
                .unwrap();
            real.write_all(reply_line(&req.token, Reply::TrialNotStarted).as_bytes())
                .unwrap();
        }),
    );
    assert_eq!(reply, Reply::TrialNotStarted);
}

#[test]
fn a_slow_local_connection_cannot_hold_the_answer_back() {
    use std::io::Write;
    let started = Instant::now();
    let reply = request(
        DictateAction::Stop,
        Duration::from_secs(8),
        answered_by(|req| {
            let mut drip = connect(req.port);
            let token = req.token.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                let mut real = connect(req.port);
                real.write_all(accepted_line(&token).as_bytes()).unwrap();
                real.write_all(reply_line(&token, Reply::Stopped).as_bytes())
                    .unwrap();
            });
            for _ in 0..40 {
                if drip.write_all(b"x").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }),
    );
    assert_eq!(reply, Reply::Stopped);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn an_app_that_takes_the_request_but_never_answers_ends_as_no_answer() {
    use std::io::Write;
    let mut unanswered = None;
    let reply = request(
        DictateAction::Toggle,
        Duration::from_millis(500),
        |forwarded| {
            let Forwarded::Dictate(req) = parse_forwarded(forwarded) else {
                panic!("the CLI must forward a well-formed request");
            };
            let mut stream = connect(req.port);
            stream
                .write_all(accepted_line(&req.token).as_bytes())
                .unwrap();
            unanswered = Some(stream);
            Ok(())
        },
    );
    assert_eq!(reply, Reply::NoAnswer);
    drop(unanswered);
}

#[cfg(target_os = "macos")]
#[test]
fn the_mac_forward_speaks_the_single_instance_plugins_wire_format() {
    use super::client::{forward_to_socket, socket_path};
    use std::io::Read;
    assert_eq!(
        socket_path("com.ideaplexa.voicetypr"),
        std::path::PathBuf::from("/tmp/com_ideaplexa_voicetypr_si.sock")
    );
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("si.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let sent = forwarded_args(DictateAction::Stop, 40000, TOKEN);
    forward_to_socket(&socket, &sent).unwrap();
    let (mut stream, _) = listener.accept().unwrap();
    let mut received = String::new();
    stream.read_to_string(&mut received).unwrap();
    // tauri-plugin-single-instance 2.4 macos.rs: listen_for_other_instances.
    let (cwd, rest) = received.split_once("\0\0").unwrap_or_default();
    let decoded: Vec<String> = rest.split('\0').map(String::from).collect();
    assert_eq!(cwd, "");
    assert_eq!(decoded, sent);

    // A stale socket a crashed app left behind, and no socket at all.
    drop(listener);
    assert!(matches!(
        forward_to_socket(&socket, &sent),
        Err(ForwardError::NotRunning)
    ));
    assert!(matches!(
        forward_to_socket(&dir.path().join("none.sock"), &sent),
        Err(ForwardError::NotRunning)
    ));
}

#[test]
fn the_windows_payload_decodes_as_the_single_instance_plugin_reads_it() {
    let sent = forwarded_args(DictateAction::Toggle, 40000, TOKEN);
    let payload = super::client::windows_payload(&sent);
    // tauri-plugin-single-instance 2.4 windows.rs: WM_COPYDATA handler.
    let data = std::ffi::CStr::from_bytes_with_nul(&payload)
        .unwrap()
        .to_string_lossy();
    let mut parts = data.split('|');
    assert_eq!(parts.next(), Some(""));
    let decoded: Vec<String> = parts.map(String::from).collect();
    assert_eq!(decoded, sent);
}

#[test]
fn only_a_start_that_returned_true_is_reported_as_started() {
    assert_eq!(
        start_performed(true, RecordingState::Starting),
        Performed::Started
    );
    assert_eq!(
        start_performed(false, RecordingState::Recording),
        Performed::AlreadyRecording
    );
    assert_eq!(
        start_performed(false, RecordingState::Idle),
        Performed::NoChange
    );
    assert!(!reply_for(Ok(Performed::NoChange), &[]).succeeded());
}

#[test]
fn a_refused_start_answers_with_the_reason_the_user_was_shown() {
    for (shown, expected) in [
        (
            Outcome::Refused(Refusal::TrialNotStarted),
            Reply::TrialNotStarted,
        ),
        (Outcome::Refused(Refusal::TrialEnded), Reply::TrialEnded),
        (
            Outcome::Refused(Refusal::LicenseCheckFailed),
            Reply::LicenseCheckFailed,
        ),
        (
            Outcome::Refused(Refusal::LicenseVerifyRequired),
            Reply::LicenseVerifyRequired,
        ),
        (
            Outcome::Refused(Refusal::LicenseLoading),
            Reply::LicenseLoading,
        ),
        (
            Outcome::Refused(Refusal::NoSource {
                remote_unavailable: false,
                cloud_key_missing: true,
            }),
            Reply::CloudKeyMissing,
        ),
        (
            Outcome::Refused(Refusal::NoSource {
                remote_unavailable: true,
                cloud_key_missing: false,
            }),
            Reply::RemoteUnavailable,
        ),
        (
            Outcome::Refused(Refusal::NoSource {
                remote_unavailable: false,
                cloud_key_missing: false,
            }),
            Reply::NoSource,
        ),
        (
            Outcome::Refused(Refusal::SelectedModel("missing")),
            Reply::ModelMissing,
        ),
        (
            Outcome::StartFailed(StartFailure::Microphone(MicFailure::Busy)),
            Reply::MicrophoneBusy,
        ),
        (Outcome::StartFailed(StartFailure::Other), Reply::Failed),
    ] {
        assert_eq!(
            reply_for(Err(Failed::Start), std::slice::from_ref(&shown)),
            expected
        );
        assert_eq!(reply_for(Ok(Performed::NoChange), &[shown]), expected);
    }
    // A failed licence call is never reported as an ended trial.
    assert_ne!(
        reply_for(
            Err(Failed::Start),
            &[Outcome::Refused(Refusal::LicenseCheckFailed)]
        ),
        Reply::TrialEnded
    );
    assert_eq!(reply_for(Err(Failed::Stop), &[]), Reply::Failed);
    assert_eq!(
        reply_for(
            Ok(Performed::Finishing),
            &[Outcome::Ignored(Ignored::StillFinishing)]
        ),
        Reply::StillFinishing
    );
}

#[tokio::test]
async fn outcomes_are_captured_only_inside_capture() {
    let (_dir, app) = mock_app();
    let handle = app.handle().clone();
    crate::outcome::present_now(&handle, Outcome::Ignored(Ignored::Throttled));
    let ((), shown) = crate::outcome::capture(async {
        crate::outcome::present_now(&handle, Outcome::Refused(Refusal::TrialNotStarted));
    })
    .await;
    assert_eq!(shown.len(), 1);
    assert!(matches!(
        shown[0],
        Outcome::Refused(Refusal::TrialNotStarted)
    ));
}

#[tokio::test]
async fn while_the_last_take_finishes_every_action_says_so_and_changes_nothing() {
    let (_dir, app) = mock_app();
    let handle = app.handle().clone();
    let state = app.state::<AppState>();
    walk_to(&state, RecordingState::Transcribing);
    for action in [
        DictateAction::Start,
        DictateAction::Stop,
        DictateAction::Toggle,
    ] {
        assert_eq!(
            super::app::run(&handle, action).await,
            Reply::StillFinishing
        );
        assert_eq!(state.get_current_state(), RecordingState::Transcribing);
    }
}

#[tokio::test]
async fn start_while_recording_and_stop_while_idle_change_nothing() {
    let (_dir, app) = mock_app();
    let handle = app.handle().clone();
    let state = app.state::<AppState>();
    assert_eq!(
        super::app::run(&handle, DictateAction::Stop).await,
        Reply::NotRecording
    );
    assert_eq!(state.get_current_state(), RecordingState::Idle);
    walk_to(&state, RecordingState::Recording);
    assert_eq!(
        super::app::run(&handle, DictateAction::Start).await,
        Reply::AlreadyRecording
    );
    assert_eq!(state.get_current_state(), RecordingState::Recording);
}

#[tokio::test]
async fn without_a_trial_or_license_start_and_toggle_never_record() {
    let (_dir, app) = mock_app();
    let handle = app.handle().clone();
    let state = app.state::<AppState>();
    *state.license_cache.write().await = license(LicenseState::None);
    for action in [DictateAction::Start, DictateAction::Toggle] {
        let reply = super::app::run(&handle, action).await;
        assert!(!reply.succeeded(), "{action:?} -> {reply:?}");
        assert_eq!(state.get_current_state(), RecordingState::Idle);
    }
}

#[tokio::test]
async fn start_leaves_a_validating_start_alone_and_stop_cancels_it() {
    let (_dir, app) = mock_app();
    let handle = app.handle().clone();
    let state = app.state::<AppState>();
    let request = state
        .pending_start
        .claim(
            &state,
            crate::recording::start_source::StartSource::Cli,
            crate::recording::secure_input::StartPermit::capture_state(&state),
        )
        .unwrap();
    // Licence still loading: the claimed start is waiting in validation.
    let reply = super::app::run(&handle, DictateAction::Start).await;
    assert!(!reply.succeeded(), "{reply:?}");
    assert_eq!(
        super::app::run(&handle, DictateAction::Stop).await,
        Reply::CancelledStart
    );
    drop(request);
    assert_eq!(state.get_current_state(), RecordingState::Idle);
}

#[test]
fn a_forwarded_request_reaches_the_app_and_its_answer_reaches_the_cli() {
    let (_dir, app) = mock_app();
    let handle = app.handle().clone();
    let data_dir = handle.path().app_data_dir().unwrap();
    walk_to(&app.state::<AppState>(), RecordingState::Transcribing);
    assert!(!handle_second_instance(&handle, &args(&["voicetypr"])));
    assert!(handle_second_instance(
        &handle,
        &args(&["voicetypr", "dictate", "toggle"])
    ));
    let reply = super::client::request_in(
        Some(&data_dir),
        DictateAction::Toggle,
        Duration::from_secs(10),
        |forwarded| {
            assert!(handle_second_instance(&handle, forwarded));
            Ok(())
        },
    );
    assert_eq!(reply, Reply::StillFinishing);
}

#[tokio::test]
async fn a_request_the_cli_gave_up_on_does_nothing() {
    let (_dir, app) = mock_app();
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
    // The CLI's port is closed: it timed out and left.
    let gone = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = gone.local_addr().unwrap().port();
    drop(gone);
    let _auth = write_peer_auth(&data_dir, DictateAction::Stop, port, TOKEN).unwrap();
    let Forwarded::Dictate(request) =
        parse_forwarded(&forwarded_args(DictateAction::Stop, port, TOKEN))
    else {
        panic!("expected a forwarded stop request");
    };
    super::app::serve_request(&handle, request).await;
    // A late stop would have cancelled the start that is still validating.
    assert!(state.pending_start.cancel(), "the late request acted");
    drop(pending);
}

#[tokio::test]
async fn a_request_before_setup_finished_answers_not_ready() {
    let app = tauri::test::mock_app();
    assert_eq!(
        super::app::run(app.handle(), DictateAction::Toggle).await,
        Reply::NotReady
    );
}

#[tokio::test]
async fn with_the_switch_off_every_action_is_refused_and_nothing_records() {
    let (_dir, app) = mock_app();
    allow_cli_dictation(&app, false);
    let handle = app.handle().clone();
    let state = app.state::<AppState>();
    *state.license_cache.write().await = license(LicenseState::Licensed);
    let pending = state
        .pending_start
        .claim(
            &state,
            crate::recording::start_source::StartSource::Cli,
            crate::recording::secure_input::StartPermit::capture_state(&state),
        )
        .unwrap();
    for action in [
        DictateAction::Start,
        DictateAction::Stop,
        DictateAction::Toggle,
    ] {
        let reply = super::app::run(&handle, action).await;
        assert_eq!(reply, Reply::CliDictationOff, "{action:?}");
        assert_eq!(reply.exit_code(), 1);
        assert!(reply.message().contains("Start from the command line"));
    }
    // Stop and toggle would have cancelled this start had they run.
    assert!(state.pending_start.cancel(), "a refused request acted");
    drop(pending);
    assert_eq!(state.get_current_state(), RecordingState::Idle);

    // An install that never saved the switch counts as off.
    use tauri_plugin_store::StoreExt;
    app.store("settings").unwrap().delete("allow_cli_dictation");
    assert_eq!(
        super::app::run(&handle, DictateAction::Toggle).await,
        Reply::CliDictationOff
    );
}

#[test]
fn the_switch_off_answers_the_cli_with_its_name() {
    let (_dir, app) = mock_app();
    allow_cli_dictation(&app, false);
    let handle = app.handle().clone();
    let data_dir = handle.path().app_data_dir().unwrap();
    let reply = super::client::request_in(
        Some(&data_dir),
        DictateAction::Toggle,
        Duration::from_secs(10),
        |forwarded| {
            assert!(handle_second_instance(&handle, forwarded));
            Ok(())
        },
    );
    assert_eq!(reply, Reply::CliDictationOff);
}

#[test]
fn a_refused_take_answers_with_its_reason_before_any_samples_are_sent() {
    let (_dir, app) = mock_app();
    allow_cli_dictation(&app, false);
    let handle = app.handle().clone();
    let data_dir = handle.path().app_data_dir().unwrap();
    // Ten seconds of samples: far more than a socket buffer holds.
    let body = vec![0u8; 48_000 * 4 * 10];
    let outcome = super::client::take_request_in(
        Some(&data_dir),
        &body,
        Duration::from_secs(10),
        |forwarded| {
            assert!(handle_second_instance(&handle, forwarded));
            Ok(())
        },
    );
    assert!(matches!(
        outcome,
        super::client::TakeOutcome::Reply(Reply::CliDictationOff)
    ));
}

#[tokio::test]
async fn disabled_cli_never_makes_outbound_loopback_connection() {
    let (_dir, app) = mock_app();
    allow_cli_dictation(&app, false);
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

    super::app::serve_request(&handle, req).await;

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
    let (_dir, app) = mock_app();
    allow_cli_dictation(&app, true);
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
    super::app::serve_request(&handle, unauth_req).await;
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
    super::app::serve_request(&handle, tampered_req).await;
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

#[cfg(unix)]
#[test]
fn peer_auth_file_enforces_owner_only_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let (_ack, guard) = write_peer_auth(dir.path(), DictateAction::Toggle, 41234, TOKEN).unwrap();
    let auth_dir = dir.path().join(PEER_AUTH_DIR);
    let dir_mode = std::fs::metadata(&auth_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);

    let file_mode = std::fs::metadata(&guard.request_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600);
}

#[tokio::test]
async fn the_switch_survives_a_relaunch() {
    use tauri_plugin_store::StoreExt;
    let dir = tempfile::tempdir().unwrap();
    let first = mock_app_in(dir.path());
    allow_cli_dictation(&first, true);
    first.store("settings").unwrap().save().unwrap();
    drop(first);

    let relaunched = mock_app_in(dir.path());
    assert_eq!(
        super::app::run(relaunched.handle(), DictateAction::Stop).await,
        Reply::NotRecording
    );
}

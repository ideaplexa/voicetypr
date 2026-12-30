//! The running app's side of `voicetypr dictate`: the same toggle route as the
//! tray and the in-app shortcut, the same licence gate inside `start_recording`.
use super::{accepted_line, parse_forwarded, reply_line, DictateAction, Forwarded, Reply, Request};
use crate::commands::audio::route::TakeRoute;
use crate::commands::recording_runtime::RecordingRuntime;
use crate::outcome::{Ignored, MicFailure, Outcome, Refusal, StartFailure};
use crate::recording::{start_source::StartSource, toggle::ToggleRoute};
use crate::{AppState, RecordingState};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokio::io::AsyncWriteExt;

const REPLY_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// Handle a second launch's arguments. Returns false when they are not a
/// dictate request, so the caller does what a second launch always did.
pub(crate) fn handle_second_instance<R: RecordingRuntime>(
    app: &AppHandle<R>,
    args: &[String],
) -> bool {
    let request = match parse_forwarded(args) {
        Forwarded::Other => return false,
        Forwarded::Malformed => {
            log::warn!("dictate CLI: ignored a malformed request");
            return true;
        }
        Forwarded::Dictate(request) => request,
    };
    let route = TakeRoute::capture(app);
    let app = app.clone();
    tauri::async_runtime::spawn(async move { serve_bound(&app, request, route).await });
    true
}

#[cfg(test)]
pub(super) async fn serve_request<R: RecordingRuntime>(app: &AppHandle<R>, request: Request) {
    serve_bound(app, request, TakeRoute::capture(app)).await
}

async fn serve_bound<R: RecordingRuntime>(app: &AppHandle<R>, request: Request, route: TakeRoute) {
    // Check feature gate and readiness BEFORE connecting to any loopback port.
    let early_refusal = refusal(app);

    // Require local peer authentication via the private `0600` file in
    // `app_data_dir` before making any outbound loopback connection or acting.
    let Ok(data_dir) = app.path().app_data_dir() else {
        log::warn!("dictate CLI: could not resolve app data directory");
        return;
    };
    let Some(ack_secret) = super::take_and_verify_peer_auth(&data_dir, &request) else {
        log::warn!("dictate CLI: rejected unauthenticated request");
        return;
    };

    if let Some(reply) = early_refusal {
        log::info!("dictate CLI: refused before connect ({})", reply.code());
        super::write_peer_refusal(&data_dir, &request.token, &ack_secret, reply);
        return;
    }

    // Connect before acting: a CLI that already gave up has closed its port,
    // and its request must not start or stop anything now.
    let Some(mut stream) = accept_request(request.port, &request.token).await else {
        log::info!("dictate CLI: requester gone; nothing done");
        return;
    };
    if request.action == DictateAction::Kept {
        let line = match (refusal(app), R::native(app)) {
            (Some(reply), _) => reply_line(&request.token, reply),
            (None, None) => reply_line(&request.token, Reply::Failed),
            (None, Some(native))
                if !cfg!(debug_assertions)
                    || native.config().identifier != crate::recording::headless::RC_PROFILE =>
            {
                reply_line(&request.token, Reply::Failed)
            }
            (None, Some(native)) => format!(
                "{} {} {}\n",
                request.token,
                super::KEPT,
                crate::recording::kept::cli_list(native).await
            ),
        };
        if let Err(error) = stream.write_all(line.as_bytes()).await {
            log::warn!("dictate CLI: kept reply not delivered ({})", error.kind());
        }
        let _ = stream.shutdown().await;
        return;
    }
    if request.action == DictateAction::Take {
        let line = match (refusal(app), R::native(app)) {
            (Some(reply), _) => reply_line(&request.token, reply),
            (None, None) => reply_line(&request.token, Reply::Failed),
            (None, Some(native)) => super::take::serve(native, &mut stream, &request.token).await,
        };
        if let Err(error) = stream.write_all(line.as_bytes()).await {
            log::warn!("dictate CLI: take reply not delivered ({})", error.kind());
        }
        let _ = stream.shutdown().await;
        return;
    }
    let reply = run_bound(app, request.action, route).await;
    log::info!(
        "dictate CLI: {} -> {}",
        request.action.as_str(),
        reply.code()
    );
    let line = reply_line(&request.token, reply);
    if let Err(error) = stream.write_all(line.as_bytes()).await {
        log::warn!("dictate CLI: reply not delivered ({})", error.kind());
    }
    let _ = stream.shutdown().await;
}

pub(crate) async fn accept_request(port: u16, token: &str) -> Option<tokio::net::TcpStream> {
    let connect = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port));
    let mut stream = tokio::time::timeout(REPLY_CONNECT_TIMEOUT, connect)
        .await
        .ok()?
        .ok()?;
    stream
        .write_all(accepted_line(token).as_bytes())
        .await
        .ok()?;
    Some(stream)
}

/// What the request did before any outcome the user was shown is considered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Performed {
    Started,
    Stopped,
    CancelledStart,
    AlreadyRecording,
    NotRecording,
    Finishing,
    NoChange,
}

/// Which side of the request failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failed {
    Start,
    Stop,
}

#[cfg(test)]
pub(crate) async fn run<R: RecordingRuntime>(app: &AppHandle<R>, action: DictateAction) -> Reply {
    run_bound(app, action, TakeRoute::capture(app)).await
}

async fn run_bound<R: RecordingRuntime>(
    app: &AppHandle<R>,
    action: DictateAction,
    route: TakeRoute,
) -> Reply {
    if let Some(reply) = refusal(app) {
        return reply;
    }
    // A failed start has told the user why; a failed stop is settled by its take.
    let (performed, shown) = crate::outcome::capture(perform(app, action, route)).await;
    reply_for(performed, &shown)
}

/// Why a request may not act at all, before anything happens.
fn refusal<R: RecordingRuntime>(app: &AppHandle<R>) -> Option<Reply> {
    // The single-instance listener starts before setup has managed the state.
    if app.try_state::<AppState>().is_none()
        || app
            .try_state::<crate::commands::audio::RecorderState>()
            .is_none()
    {
        return Some(Reply::NotReady);
    }
    // Checked here, in the app, so no other binary can skip it. Nothing happened
    // on screen, so nothing is presented.
    (!cli_dictation_allowed(app)).then_some(Reply::CliDictationOff)
}

fn cli_dictation_allowed<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    use tauri_plugin_store::StoreExt;
    app.store("settings")
        .ok()
        .and_then(|store| store.get("allow_cli_dictation"))
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

async fn perform<R: RecordingRuntime>(
    app: &AppHandle<R>,
    action: DictateAction,
    destination: TakeRoute,
) -> Result<Performed, Failed> {
    let state = app.state::<AppState>();
    let route = match action {
        // Start never cancels a start that is still validating; only a stop or toggle may.
        DictateAction::Start => match state.get_current_state() {
            RecordingState::Starting | RecordingState::Recording => {
                return Ok(Performed::AlreadyRecording)
            }
            RecordingState::Stopping | RecordingState::Transcribing => ToggleRoute::Finishing,
            RecordingState::Idle | RecordingState::Error => ToggleRoute::Start,
        },
        DictateAction::Stop => match crate::recording::toggle::route(&state) {
            ToggleRoute::Start => return Ok(Performed::NotRecording),
            route => route,
        },
        DictateAction::Toggle => crate::recording::toggle::route(&state),
        // Served by `take::serve` and `serve_bound`, never routed here.
        DictateAction::Take | DictateAction::Kept => ToggleRoute::NoChange,
    };
    match route {
        ToggleRoute::Start => {
            let started = crate::commands::audio::start_recording_with_permit(
                app.clone(),
                app.state::<crate::commands::audio::RecorderState>(),
                Some(StartSource::Cli),
                (
                    crate::recording::secure_input::StartPermit::capture(app),
                    destination,
                ),
            )
            .await
            .map_err(|_| Failed::Start)?;
            Ok(start_performed(started, state.get_current_state()))
        }
        ToggleRoute::Stop => {
            let native = R::native(app).ok_or(Failed::Stop)?;
            crate::commands::audio::stop_recording(
                native.clone(),
                native.state::<crate::commands::audio::RecorderState>(),
            )
            .await
            .map_err(|_| Failed::Stop)?;
            Ok(Performed::Stopped)
        }
        ToggleRoute::Finishing => {
            crate::outcome::present_now(app, Outcome::Ignored(Ignored::StillFinishing));
            Ok(Performed::Finishing)
        }
        ToggleRoute::CancelledPendingStart => Ok(Performed::CancelledStart),
        ToggleRoute::NoChange => Ok(Performed::NoChange),
    }
}

/// Only a start that returned true started the take (invariant 3).
pub(crate) fn start_performed(started: bool, now: RecordingState) -> Performed {
    match (started, now) {
        (true, _) => Performed::Started,
        (false, RecordingState::Starting | RecordingState::Recording) => {
            Performed::AlreadyRecording
        }
        (false, _) => Performed::NoChange,
    }
}

/// The reply for what happened, naming the reason the user was shown when
/// nothing started.
pub(crate) fn reply_for(performed: Result<Performed, Failed>, shown: &[Outcome]) -> Reply {
    match performed {
        Ok(Performed::Started) => return Reply::Started,
        Ok(Performed::Stopped) => return Reply::Stopped,
        Ok(Performed::CancelledStart) => return Reply::CancelledStart,
        _ => {}
    }
    if let Some(reason) = shown.iter().find_map(told_why) {
        return reason;
    }
    match performed {
        Ok(Performed::AlreadyRecording) => Reply::AlreadyRecording,
        Ok(Performed::NotRecording) => Reply::NotRecording,
        Ok(Performed::Finishing) => Reply::StillFinishing,
        Ok(_) => Reply::NoChange,
        Err(_) => Reply::Failed,
    }
}

fn told_why(outcome: &Outcome) -> Option<Reply> {
    Some(match outcome {
        Outcome::Refused(refusal) => match refusal {
            Refusal::TrialNotStarted => Reply::TrialNotStarted,
            Refusal::TrialEnded => Reply::TrialEnded,
            Refusal::LicenseCheckFailed => Reply::LicenseCheckFailed,
            Refusal::LicenseVerifyRequired => Reply::LicenseVerifyRequired,
            Refusal::LicenseLoading => Reply::LicenseLoading,
            Refusal::NoSource {
                remote_unavailable: true,
                ..
            } => Reply::RemoteUnavailable,
            Refusal::NoSource {
                cloud_key_missing: true,
                ..
            }
            | Refusal::EngineMissing {
                cloud_key_missing: true,
                ..
            } => Reply::CloudKeyMissing,
            Refusal::NoSource { .. } => Reply::NoSource,
            Refusal::SelectedModel(_) | Refusal::EngineMissing { .. } => Reply::ModelMissing,
            Refusal::CloudKeyRejected => Reply::CloudKeyRejected,
            Refusal::AccessibilityOff => Reply::AccessibilityOff,
            Refusal::StillFinishing => Reply::StillFinishing,
            Refusal::SonioxStorageFull | Refusal::DiskFull => Reply::Failed,
        },
        Outcome::StartFailed(StartFailure::Microphone(mic)) => match mic {
            MicFailure::PermissionDenied => Reply::MicrophoneDenied,
            MicFailure::Busy => Reply::MicrophoneBusy,
            MicFailure::Missing => Reply::MicrophoneMissing,
            MicFailure::Unknown => Reply::Failed,
        },
        Outcome::StartFailed(StartFailure::Other) => Reply::Failed,
        _ => return None,
    })
}

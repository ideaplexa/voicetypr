//! `voicetypr dictate start|stop|toggle`: the CLI hands the request to the running
//! app over the single-instance channel, and the app answers with one outcome.
//!
//! The reply comes back on a one-time loopback port the CLI opens, named in the
//! forwarded arguments together with a random token. The app connects before it
//! acts, so a request the CLI already gave up on does nothing. The app never
//! starts from this command: if no instance answers, the CLI says so and exits.

pub(crate) mod app;
pub(crate) mod client;
mod peer_auth;
pub(crate) mod take;

pub(crate) use peer_auth::{
    app_data_dir_for_identifier, take_and_verify_peer_auth, take_peer_refusal, write_peer_auth,
    write_peer_refusal,
};

#[cfg(test)]
mod tests;

use clap::{Args, ValueEnum};

pub(crate) const SUBCOMMAND: &str = "dictate";
const REPLY_PORT: &str = "--reply-port";
const REPLY_TOKEN: &str = "--reply-token";
const TOKEN_LEN: usize = 32;

#[derive(Args, Debug, Clone)]
pub struct DictateArgs {
    /// What to do in the running app.
    #[arg(value_enum)]
    pub action: DictateAction,
    /// Emit JSON instead of human-readable text.
    #[arg(long)]
    pub json: bool,
    /// take: audio file played as the microphone. Repeat it to play several
    /// files back to back as one take.
    #[arg(long = "file", value_name = "FILE", required_if_eq("action", "take"))]
    pub files: Vec<std::path::PathBuf>,
    /// take: engine for this take only (whisper, parakeet, tinyasr, or a cloud provider id);
    /// the app's selected engine otherwise.
    #[arg(long)]
    pub engine: Option<String>,
    /// take: model for this take only; the app's selected model otherwise.
    #[arg(long)]
    pub model: Option<String>,
    /// take: cancel the take this long after it starts, as Escape does (while
    /// it records, or after the stop while it is still finishing).
    #[arg(long, value_name = "MS")]
    pub cancel_after_ms: Option<u64>,
    /// take: how long the take keeps recording after the file ends before it
    /// stops, as a person stops a moment after the last word.
    #[arg(long, value_name = "MS", default_value_t = 300)]
    pub tail_ms: u64,
    /// take, debug builds only: stall the engine stage this long.
    #[arg(long, value_name = "MS", hide = true)]
    pub inject_stall_ms: Option<u64>,
    /// take, debug builds only: simulate a failure (capture-open,
    /// capture-write=MS, capture-io=MS, capture-finalize, history-write, engine-fail).
    #[arg(long = "fault", value_name = "FAULT", hide = true)]
    pub faults: Vec<String>,
    /// take: let History, saved and kept audio run for real (test profiles only).
    #[arg(long, hide = true)]
    pub persist: bool,
}

/// `--fault` values, in the shape the app reads them.
pub(crate) fn parse_faults(
    values: &[String],
) -> Result<crate::recording::headless::Faults, String> {
    let mut faults = crate::recording::headless::Faults::default();
    for value in values {
        let (name, arg) = value
            .split_once('=')
            .map_or((value.as_str(), None), |(n, a)| (n, Some(a)));
        match (name, arg) {
            ("capture-open", None) => faults.capture_open = true,
            ("capture-write", Some(ms)) => {
                faults.capture_write_after_ms = Some(
                    ms.parse()
                        .map_err(|_| format!("--fault {value}: not a number"))?,
                )
            }
            ("capture-io", Some(ms)) => {
                faults.capture_io_after_ms = Some(
                    ms.parse()
                        .map_err(|_| format!("--fault {value}: not a number"))?,
                )
            }
            ("capture-finalize", None) => faults.capture_finalize = true,
            ("history-write", None) => faults.history_write = true,
            ("engine-fail", None) => faults.engine_fail = true,
            _ => return Err(format!("--fault {value}: unknown fault")),
        }
    }
    Ok(faults)
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictateAction {
    /// Start a dictation, as the shortcut does.
    Start,
    /// Stop the running dictation and transcribe it.
    Stop,
    /// Start when idle, stop when recording.
    Toggle,
    /// Play an audio file as the microphone through the full dictation path and
    /// print the text and every stage's timing instead of pasting. Nothing is
    /// shown, pasted, copied or saved to History.
    Take,
    /// List the dictations kept for Retry (History → Needs you): ids, kinds and
    /// lengths, never text.
    Kept,
}

impl DictateAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Toggle => "toggle",
            Self::Take => "take",
            Self::Kept => "kept",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        [
            Self::Start,
            Self::Stop,
            Self::Toggle,
            Self::Take,
            Self::Kept,
        ]
        .into_iter()
        .find(|action| action.as_str() == value)
    }
}

/// A dictate request as the running app receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub action: DictateAction,
    pub port: u16,
    pub token: String,
}

/// What a second launch asked of the running app.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Forwarded {
    /// Not a dictate request: the ordinary second launch.
    Other,
    /// A dictate request that did not come from this CLI's encoding.
    Malformed,
    Dictate(Request),
}

pub(crate) fn new_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// The argument list the CLI forwards; argv[0] is a fixed name, never a path.
pub(crate) fn forwarded_args(action: DictateAction, port: u16, token: &str) -> Vec<String> {
    [
        "voicetypr",
        SUBCOMMAND,
        action.as_str(),
        REPLY_PORT,
        &port.to_string(),
        REPLY_TOKEN,
        token,
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

pub(crate) fn parse_forwarded(args: &[String]) -> Forwarded {
    if args.get(1).map(String::as_str) != Some(SUBCOMMAND) {
        return Forwarded::Other;
    }
    let [_, _, action, port_flag, port, token_flag, token] = args else {
        return Forwarded::Malformed;
    };
    let (Some(action), Ok(port)) = (DictateAction::parse(action), port.parse::<u16>()) else {
        return Forwarded::Malformed;
    };
    if port_flag != REPLY_PORT
        || token_flag != REPLY_TOKEN
        || port == 0
        || token.len() != TOKEN_LEN
        || !token.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Forwarded::Malformed;
    }
    Forwarded::Dictate(Request {
        action,
        port,
        token: token.clone(),
    })
}

/// The one outcome a dictate request ends with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Started,
    Stopped,
    CancelledStart,
    AlreadyRecording,
    NotRecording,
    StillFinishing,
    NoChange,
    TrialNotStarted,
    TrialEnded,
    LicenseCheckFailed,
    LicenseVerifyRequired,
    LicenseLoading,
    NoSource,
    RemoteUnavailable,
    CloudKeyMissing,
    ModelMissing,
    CloudKeyRejected,
    AccessibilityOff,
    MicrophoneDenied,
    MicrophoneBusy,
    MicrophoneMissing,
    Failed,
    /// The app is still setting itself up.
    NotReady,
    /// "Start from the command line" is off in the app.
    CliDictationOff,
    /// Decided by the CLI: no running app took the request.
    NotRunning,
    /// Decided by the CLI: the app took the request but never answered.
    NoAnswer,
}

#[cfg(test)]
pub(crate) const REPLIES_FOR_TESTS: [Reply; 26] = REPLIES;

const REPLIES: [Reply; 26] = [
    Reply::Started,
    Reply::Stopped,
    Reply::CancelledStart,
    Reply::AlreadyRecording,
    Reply::NotRecording,
    Reply::StillFinishing,
    Reply::NoChange,
    Reply::TrialNotStarted,
    Reply::TrialEnded,
    Reply::LicenseCheckFailed,
    Reply::LicenseVerifyRequired,
    Reply::LicenseLoading,
    Reply::NoSource,
    Reply::RemoteUnavailable,
    Reply::CloudKeyMissing,
    Reply::ModelMissing,
    Reply::CloudKeyRejected,
    Reply::AccessibilityOff,
    Reply::MicrophoneDenied,
    Reply::MicrophoneBusy,
    Reply::MicrophoneMissing,
    Reply::Failed,
    Reply::NotReady,
    Reply::CliDictationOff,
    Reply::NotRunning,
    Reply::NoAnswer,
];

impl Reply {
    pub fn code(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Stopped => "stopped",
            Self::CancelledStart => "cancelled_start",
            Self::AlreadyRecording => "already_recording",
            Self::NotRecording => "not_recording",
            Self::StillFinishing => "still_finishing",
            Self::NoChange => "no_change",
            Self::TrialNotStarted => "trial_not_started",
            Self::TrialEnded => "trial_ended",
            Self::LicenseCheckFailed => "license_check_failed",
            Self::LicenseVerifyRequired => "license_verify_required",
            Self::LicenseLoading => "license_loading",
            Self::NoSource => "no_source",
            Self::RemoteUnavailable => "remote_unavailable",
            Self::CloudKeyMissing => "cloud_key_missing",
            Self::ModelMissing => "model_missing",
            Self::CloudKeyRejected => "cloud_key_rejected",
            Self::AccessibilityOff => "accessibility_off",
            Self::MicrophoneDenied => "microphone_denied",
            Self::MicrophoneBusy => "microphone_busy",
            Self::MicrophoneMissing => "microphone_missing",
            Self::Failed => "failed",
            Self::NotReady => "not_ready",
            Self::CliDictationOff => "cli_dictation_off",
            Self::NotRunning => "not_running",
            Self::NoAnswer => "no_answer",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        REPLIES.into_iter().find(|reply| reply.code() == code)
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Started => "Dictation started.",
            Self::Stopped => "Dictation stopped.",
            Self::CancelledStart => "Cancelled a dictation that was still starting.",
            Self::AlreadyRecording => "Nothing started: Voicetypr is already recording.",
            Self::NotRecording => "Nothing to stop: Voicetypr is not recording.",
            Self::StillFinishing => {
                "Nothing changed: Voicetypr is still finishing the last dictation."
            }
            Self::NoChange => "Nothing changed.",
            Self::TrialNotStarted => {
                "Nothing started: start your free trial or enter your license key in Voicetypr."
            }
            Self::TrialEnded => {
                "Nothing started: no active license or trial was found. Enter your license key in Voicetypr."
            }
            Self::LicenseCheckFailed => {
                "Nothing started: Voicetypr could not check your license. Open License in Voicetypr and retry."
            }
            Self::LicenseVerifyRequired => {
                "Nothing started: connect to the internet so Voicetypr can verify your license."
            }
            Self::LicenseLoading => {
                "Nothing started: Voicetypr is still checking your license. Try again in a moment."
            }
            Self::NoSource => {
                "Nothing started: choose a model or cloud provider in Voicetypr first."
            }
            Self::RemoteUnavailable => {
                "Nothing started: the selected remote Voicetypr is unavailable. Reconnect it or choose another source in Voicetypr."
            }
            Self::CloudKeyMissing => {
                "Nothing started: add your cloud transcription key in the Transcription screen."
            }
            Self::ModelMissing => {
                "The selected model or engine can't be used. Download it or choose another in the Transcription screen."
            }
            Self::CloudKeyRejected => {
                "Nothing started: the cloud provider rejected your key. Check it in Voicetypr."
            }
            Self::AccessibilityOff => {
                "Nothing started: turn on Accessibility for Voicetypr in System Settings."
            }
            Self::MicrophoneDenied => {
                "Nothing started: Voicetypr is not allowed to use the microphone."
            }
            Self::MicrophoneBusy => "Nothing started: the microphone is in use by another app.",
            Self::MicrophoneMissing => "Nothing started: no microphone was found.",
            Self::Failed => "Voicetypr could not do that. Check Voicetypr on screen.",
            Self::NotReady => "Voicetypr is still starting. Try again in a moment.",
            Self::CliDictationOff => {
                "Nothing happened: turn on \"Start from the command line\" in Voicetypr, under Settings → Command line."
            }
            Self::NotRunning => "Voicetypr is not running. Open it, then try again.",
            Self::NoAnswer => {
                "Voicetypr did not answer in time. Check it on screen; restart or update it if this keeps happening."
            }
        }
    }

    /// Whether the request changed something in the app.
    pub fn succeeded(self) -> bool {
        matches!(self, Self::Started | Self::Stopped | Self::CancelledStart)
    }

    /// 0 when something happened, 3 when no app is running, 4 when it never
    /// answered, 1 for every other "nothing happened".
    pub fn exit_code(self) -> i32 {
        match self {
            reply if reply.succeeded() => 0,
            Self::NotRunning => 3,
            Self::NoAnswer => 4,
            _ => 1,
        }
    }
}

const ACCEPTED: &str = "accepted";
pub(crate) const KEPT: &str = "kept";

/// The app's first line: it has the request and is acting on it.
pub(crate) fn accepted_line(token: &str) -> String {
    format!("{token} {ACCEPTED}\n")
}

pub(crate) fn is_accepted_line(line: &str, token: &str) -> bool {
    line.trim_end() == format!("{token} {ACCEPTED}")
}

pub(crate) fn reply_line(token: &str, reply: Reply) -> String {
    format!("{token} {}\n", reply.code())
}

/// The reply in `line`, or None when it is not for this token. An answer this
/// CLI does not know reads as a failure, never as success.
pub(crate) fn parse_reply_line(line: &str, token: &str) -> Option<Reply> {
    let (got, code) = line.trim_end().split_once(' ')?;
    (got == token).then(|| Reply::from_code(code).unwrap_or(Reply::Failed))
}

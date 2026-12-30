//! `voicetypr dictate start|stop|toggle`: the CLI hands the request to the running
//! app over the single-instance channel, and the app answers with one outcome.
//!
//! The reply comes back on a one-time loopback port the CLI opens, named in the
//! forwarded arguments together with a random token. The app connects before it
//! acts, so a request the CLI already gave up on does nothing. The app never
//! starts from this command: if no instance answers, the CLI says so and exits.

pub(crate) mod app;
pub(crate) mod client;
pub(crate) mod take;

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
    /// take: engine for this take only (whisper, parakeet, or a cloud provider id);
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
    /// List the dictations kept for Retry (Home → Needs you): ids, kinds and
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
                "Nothing happened: turn on \"Start from the command line\" in Voicetypr, under Recording."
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

const PEER_AUTH_DIR: &str = "dictate-requests";
const MAX_PEER_AUTH_BYTES: u64 = 1024;

#[derive(serde::Deserialize, serde::Serialize)]
struct PeerAuthRecord {
    action: String,
    port: u16,
    token: String,
    ack_secret: String,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct PeerRefusalRecord {
    token: String,
    ack_secret: String,
    reply: String,
}

pub(crate) struct PeerAuthGuard {
    request_path: std::path::PathBuf,
    refusal_path: std::path::PathBuf,
}

impl Drop for PeerAuthGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.request_path);
        let _ = std::fs::remove_file(&self.refusal_path);
    }
}

pub(crate) fn app_data_dir_for_identifier(identifier: &str) -> Option<std::path::PathBuf> {
    dirs::data_dir().map(|dir| dir.join(identifier))
}

fn is_hex_nonce(value: &str) -> bool {
    value.len() == TOKEN_LEN && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn peer_auth_paths(
    data_dir: &std::path::Path,
    token: &str,
) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    if !is_hex_nonce(token) {
        return None;
    }
    let dir = data_dir.join(PEER_AUTH_DIR);
    Some((
        dir.join(format!("dictate-{token}.json")),
        dir.join(format!("dictate-{token}.refused")),
    ))
}

fn is_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.is_symlink() || (metadata.is_file() && metadata.nlink() != 1)
    }
}

fn open_regular_read(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(std::io::Error::other("Expected a regular file"));
    }
    Ok(file)
}

fn write_private_new_file(path: &std::path::Path, payload: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(payload)?;
    file.flush()?;
    Ok(())
}

/// Write a single-use `0600` local peer authentication file inside `app_data_dir`
/// binding `(action, port, token)` before forwarding a `dictate_cli` request.
pub(crate) fn write_peer_auth(
    data_dir: &std::path::Path,
    action: DictateAction,
    port: u16,
    token: &str,
) -> Result<(String, PeerAuthGuard), &'static str> {
    let dir = data_dir.join(PEER_AUTH_DIR);
    crate::recording::file_jobs::private_directory(&dir)
        .map_err(|_| "Could not prepare private dictate auth directory.")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let (request_path, refusal_path) =
        peer_auth_paths(data_dir, token).ok_or("Invalid dictate token.")?;
    let ack_secret = new_token();
    let payload = serde_json::to_vec(&PeerAuthRecord {
        action: action.as_str().to_string(),
        port,
        token: token.to_string(),
        ack_secret: ack_secret.clone(),
    })
    .map_err(|_| "Could not encode dictate auth record.")?;
    write_private_new_file(&request_path, &payload)
        .map_err(|_| "Could not create dictate auth file.")?;
    Ok((
        ack_secret,
        PeerAuthGuard {
            request_path,
            refusal_path,
        },
    ))
}

/// Consume and verify the single-use local peer auth file for `request`.
/// Returns the peer's `ack_secret` on success, or `None` if missing, tampered,
/// symlinked, or mismatched.
pub(crate) fn take_and_verify_peer_auth(
    data_dir: &std::path::Path,
    request: &Request,
) -> Option<String> {
    use std::io::Read;
    let (request_path, _) = peer_auth_paths(data_dir, &request.token)?;
    let mut file = open_regular_read(&request_path).ok()?;
    let metadata = file.metadata().ok()?;
    if metadata.len() > MAX_PEER_AUTH_BYTES {
        let _ = std::fs::remove_file(&request_path);
        return None;
    }
    let mut bytes = Vec::new();
    let read_ok = Read::by_ref(&mut file)
        .take(MAX_PEER_AUTH_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_ok();
    let _ = std::fs::remove_file(&request_path);
    if !read_ok || bytes.len() as u64 > MAX_PEER_AUTH_BYTES {
        return None;
    }
    let record: PeerAuthRecord = serde_json::from_slice(&bytes).ok()?;
    if !is_hex_nonce(&record.ack_secret)
        || record.action != request.action.as_str()
        || record.port != request.port
        || record.token != request.token
    {
        return None;
    }
    Some(record.ack_secret)
}

/// Communicate an early refusal (such as `allow_cli_dictation = false`) back
/// to an authenticated local CLI without making any outbound loopback TCP
/// connection.
pub(crate) fn write_peer_refusal(
    data_dir: &std::path::Path,
    token: &str,
    ack_secret: &str,
    reply: Reply,
) {
    let Some((_, refusal_path)) = peer_auth_paths(data_dir, token) else {
        return;
    };
    let Ok(payload) = serde_json::to_vec(&PeerRefusalRecord {
        token: token.to_string(),
        ack_secret: ack_secret.to_string(),
        reply: reply.code().to_string(),
    }) else {
        return;
    };
    let _ = write_private_new_file(&refusal_path, &payload);
}

/// Read and consume an authenticated early refusal written by the running app.
pub(crate) fn take_peer_refusal(
    data_dir: &std::path::Path,
    token: &str,
    ack_secret: &str,
) -> Option<Reply> {
    use std::io::Read;
    let (_, refusal_path) = peer_auth_paths(data_dir, token)?;
    let mut file = open_regular_read(&refusal_path).ok()?;
    let metadata = file.metadata().ok()?;
    if metadata.len() > MAX_PEER_AUTH_BYTES {
        let _ = std::fs::remove_file(&refusal_path);
        return None;
    }
    let mut bytes = Vec::new();
    let read_ok = Read::by_ref(&mut file)
        .take(MAX_PEER_AUTH_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_ok();
    let _ = std::fs::remove_file(&refusal_path);
    if !read_ok || bytes.len() as u64 > MAX_PEER_AUTH_BYTES {
        return None;
    }
    let record: PeerRefusalRecord = serde_json::from_slice(&bytes).ok()?;
    if record.token != token || record.ack_secret != ack_secret {
        return None;
    }
    Reply::from_code(&record.reply)
}

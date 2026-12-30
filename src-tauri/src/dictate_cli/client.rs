//! The CLI's side of `voicetypr dictate`: hand the request to the running app
//! without ever starting one, then wait for its single reply.
use super::{forwarded_args, is_accepted_line, new_token, parse_reply_line, DictateArgs, Reply};
use serde_json::json;
use std::io::Read;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// Covers the start's license wait (3 s), source checks and opening the mic,
/// and a stop's post-roll and drain (STOP_JOIN_TIMEOUT, 8 s).
const REPLY_TIMEOUT: Duration = Duration::from_secs(20);
const ACCEPT_POLL: Duration = Duration::from_millis(20);
const MAX_LINE_BYTES: usize = 256;
/// A take's result carries its text.
const MAX_TAKE_LINE_BYTES: usize = 4 << 20;
/// The app says it took the request as soon as it connects.
const LINE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub(crate) enum ForwardError {
    NotRunning,
    /// An app took the message but did not return in time (Windows: hung window).
    #[cfg_attr(not(windows), allow(dead_code))]
    NoAnswer,
    #[cfg_attr(windows, allow(dead_code))]
    Failed,
}

/// Run the command and return the process exit code.
pub(crate) fn run(identifier: &str, args: &DictateArgs) -> i32 {
    let data_dir = super::app_data_dir_for_identifier(identifier);
    if args.action == super::DictateAction::Take {
        return run_take_in(data_dir.as_deref(), args, |forwarded| {
            forward(identifier, forwarded)
        });
    }
    if args.action == super::DictateAction::Kept {
        return match kept_request_in(data_dir.as_deref(), REPLY_TIMEOUT, |forwarded| {
            forward(identifier, forwarded)
        }) {
            Ok(kept) => {
                println!("{kept}");
                0
            }
            Err(reply) => {
                println!(
                    "{}",
                    json!({ "outcome": reply.code(), "ok": false, "message": reply.message() })
                );
                match reply.exit_code() {
                    0 => 1,
                    code => code,
                }
            }
        };
    }
    let reply = request_in(
        data_dir.as_deref(),
        args.action,
        REPLY_TIMEOUT,
        |forwarded| forward(identifier, forwarded),
    );
    if args.json {
        println!(
            "{}",
            json!({
                "outcome": reply.code(),
                "ok": reply.succeeded(),
                "message": reply.message(),
            })
        );
    } else {
        println!("{}", reply.message());
    }
    reply.exit_code()
}

#[cfg(test)]
pub(crate) fn request(
    action: super::DictateAction,
    timeout: Duration,
    forward: impl FnOnce(&[String]) -> Result<(), ForwardError>,
) -> Reply {
    request_in(None, action, timeout, forward)
}

pub(crate) fn request_in(
    auth_dir: Option<&std::path::Path>,
    action: super::DictateAction,
    timeout: Duration,
    forward: impl FnOnce(&[String]) -> Result<(), ForwardError>,
) -> Reply {
    let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else {
        return Reply::Failed;
    };
    let Ok(port) = listener.local_addr().map(|addr| addr.port()) else {
        return Reply::Failed;
    };
    let token = new_token();
    let peer_auth = match auth_dir {
        Some(dir) => match super::write_peer_auth(dir, action, port, &token) {
            Ok((ack_secret, guard)) => Some((dir, ack_secret, guard)),
            Err(_) => return Reply::Failed,
        },
        None => None,
    };
    match forward(&forwarded_args(action, port, &token)) {
        Ok(()) => {}
        Err(ForwardError::NotRunning) => return Reply::NotRunning,
        Err(ForwardError::NoAnswer) => return Reply::NoAnswer,
        Err(ForwardError::Failed) => return Reply::Failed,
    }
    await_reply(
        &listener,
        &token,
        Instant::now() + timeout,
        peer_auth.as_ref().map(|(dir, ack, _)| (*dir, ack.as_str())),
    )
}

/// `dictate kept`: the app's kept list as JSON, or why there is none.
pub(crate) fn kept_request_in(
    auth_dir: Option<&std::path::Path>,
    timeout: Duration,
    forward: impl FnOnce(&[String]) -> Result<(), ForwardError>,
) -> Result<serde_json::Value, Reply> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| Reply::Failed)?;
    let port = listener.local_addr().map_err(|_| Reply::Failed)?.port();
    let token = new_token();
    let peer_auth = match auth_dir {
        Some(dir) => {
            let (ack_secret, guard) =
                super::write_peer_auth(dir, super::DictateAction::Kept, port, &token)
                    .map_err(|_| Reply::Failed)?;
            Some((dir, ack_secret, guard))
        }
        None => None,
    };
    match forward(&forwarded_args(super::DictateAction::Kept, port, &token)) {
        Ok(()) => {}
        Err(ForwardError::NotRunning) => return Err(Reply::NotRunning),
        Err(ForwardError::NoAnswer) => return Err(Reply::NoAnswer),
        Err(ForwardError::Failed) => return Err(Reply::Failed),
    }
    let deadline = Instant::now() + timeout;
    let mut lines = match accept_app(
        &listener,
        &token,
        deadline,
        peer_auth.as_ref().map(|(dir, ack, _)| (*dir, ack.as_str())),
    ) {
        AcceptOutcome::Connected(lines) => lines,
        AcceptOutcome::Refused(reply) => return Err(reply),
        AcceptOutcome::TimedOut => return Err(Reply::NoAnswer),
    };
    lines.max = MAX_TAKE_LINE_BYTES;
    let line = lines.next(deadline).ok_or(Reply::NoAnswer)?;
    let prefix = format!("{token} {} ", super::KEPT);
    match line.trim_end().strip_prefix(&prefix) {
        Some(kept) => serde_json::from_str(kept).map_err(|_| Reply::Failed),
        None => Err(parse_reply_line(&line, &token).unwrap_or(Reply::NoAnswer)),
    }
}

pub(crate) fn json_request(
    timeout: Duration,
    label: &str,
    args: impl FnOnce(u16, &str) -> Vec<String>,
    forward: impl FnOnce(&[String]) -> Result<(), ForwardError>,
) -> Result<serde_json::Value, Reply> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| Reply::Failed)?;
    let port = listener.local_addr().map_err(|_| Reply::Failed)?.port();
    let token = new_token();
    match forward(&args(port, &token)) {
        Ok(()) => {}
        Err(ForwardError::NotRunning) => return Err(Reply::NotRunning),
        Err(ForwardError::NoAnswer) => return Err(Reply::NoAnswer),
        Err(ForwardError::Failed) => return Err(Reply::Failed),
    }
    let deadline = Instant::now() + timeout;
    let mut lines = match accept_app(&listener, &token, deadline, None) {
        AcceptOutcome::Connected(lines) => lines,
        AcceptOutcome::Refused(reply) => return Err(reply),
        AcceptOutcome::TimedOut => return Err(Reply::NoAnswer),
    };
    lines.max = MAX_TAKE_LINE_BYTES;
    let line = lines.next(deadline).ok_or(Reply::NoAnswer)?;
    let prefix = format!("{token} {label} ");
    match line.trim_end().strip_prefix(&prefix) {
        Some(kept) => serde_json::from_str(kept).map_err(|_| Reply::Failed),
        None => Err(parse_reply_line(&line, &token).unwrap_or(Reply::NoAnswer)),
    }
}

/// `dictate take`: decode the files here, hand the samples to the app, and
/// print its one result line (or the reason nothing happened).
pub(crate) fn run_take_in(
    auth_dir: Option<&std::path::Path>,
    args: &DictateArgs,
    forward: impl FnOnce(&[String]) -> Result<(), ForwardError>,
) -> i32 {
    let fail = |message: String| {
        if args.json {
            println!(
                "{}",
                json!({ "outcome": "failed", "ok": false, "message": message })
            );
        } else {
            eprintln!("{message}");
        }
        1
    };
    let faults = match super::parse_faults(&args.faults) {
        Ok(faults) => faults,
        Err(message) => return fail(message),
    };
    let paths: Vec<&std::path::Path> = args.files.iter().map(|p| p.as_path()).collect();
    let samples = match crate::audio::file_feed::decode(&paths, &std::env::temp_dir()) {
        Ok(samples) if !samples.is_empty() => samples,
        Ok(_) => return fail("The audio file has no samples.".into()),
        Err(error) => return fail(error),
    };
    let rate = u64::from(crate::audio::file_feed::FEED_RATE);
    if samples.len() as u64 > super::take::MAX_TAKE.as_secs() * rate {
        return fail(format!(
            "A take is at most {} minutes long.",
            super::take::MAX_TAKE.as_secs() / 60
        ));
    }
    let header = super::take::TakeRequest {
        samples: samples.len() as u64,
        engine: args.engine.clone(),
        model: args.model.clone(),
        cancel_after_ms: args.cancel_after_ms,
        tail_ms: args.tail_ms,
        stall_ms: args.inject_stall_ms,
        faults,
        persist: args.persist,
    };
    let mut body = serde_json::to_vec(&header).unwrap_or_default();
    body.push(b'\n');
    body.reserve(samples.len() * 4);
    for sample in &samples {
        body.extend_from_slice(&sample.to_le_bytes());
    }
    let audio = std::time::Duration::from_millis(samples.len() as u64 * 1000 / rate);
    let max_ms = super::take::MAX_TAKE.as_millis() as u64;
    if args.tail_ms > max_ms
        || args.cancel_after_ms.is_some_and(|ms| ms > max_ms)
        || args.inject_stall_ms.is_some_and(|ms| ms > max_ms)
    {
        return fail(format!(
            "--tail-ms, --cancel-after-ms and --inject-stall-ms are at most {max_ms}."
        ));
    }
    // Playing the take, then settling it (the app allows its length again).
    let timeout = REPLY_TIMEOUT
        + audio * 2
        + std::time::Duration::from_millis(args.tail_ms)
        + super::take::SETTLE_TIMEOUT
        + std::time::Duration::from_secs(20);
    let outcome = take_request_in(auth_dir, &body, timeout, forward);
    match outcome {
        TakeOutcome::Result(result) => {
            let expected = if args.cancel_after_ms.is_some() {
                "cancelled"
            } else {
                "text"
            };
            let ok = result["ended"] == expected;
            if args.json {
                println!("{result}");
            } else if let Some(text) = result["text"].as_str() {
                println!("{text}");
            } else if ok {
                println!("Cancelled.");
            } else {
                eprintln!("No text: {}", result["ended"].as_str().unwrap_or("failed"));
            }
            if ok {
                0
            } else {
                1
            }
        }
        TakeOutcome::Reply(reply) => {
            if args.json {
                println!(
                    "{}",
                    json!({ "outcome": reply.code(), "ok": false, "message": reply.message() })
                );
            } else {
                println!("{}", reply.message());
            }
            match reply.exit_code() {
                0 => 1,
                code => code,
            }
        }
    }
}

pub(crate) enum TakeOutcome {
    Result(serde_json::Value),
    Reply(Reply),
}

pub(crate) fn take_request_in(
    auth_dir: Option<&std::path::Path>,
    body: &[u8],
    timeout: Duration,
    forward: impl FnOnce(&[String]) -> Result<(), ForwardError>,
) -> TakeOutcome {
    use std::io::Write;
    let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else {
        return TakeOutcome::Reply(Reply::Failed);
    };
    let Ok(port) = listener.local_addr().map(|addr| addr.port()) else {
        return TakeOutcome::Reply(Reply::Failed);
    };
    let token = new_token();
    let peer_auth = match auth_dir {
        Some(dir) => match super::write_peer_auth(dir, super::DictateAction::Take, port, &token) {
            Ok((ack_secret, guard)) => Some((dir, ack_secret, guard)),
            Err(_) => return TakeOutcome::Reply(Reply::Failed),
        },
        None => None,
    };
    match forward(&forwarded_args(super::DictateAction::Take, port, &token)) {
        Ok(()) => {}
        Err(ForwardError::NotRunning) => return TakeOutcome::Reply(Reply::NotRunning),
        Err(ForwardError::NoAnswer) => return TakeOutcome::Reply(Reply::NoAnswer),
        Err(ForwardError::Failed) => return TakeOutcome::Reply(Reply::Failed),
    }
    let deadline = Instant::now() + timeout;
    let mut lines = match accept_app(
        &listener,
        &token,
        (Instant::now() + REPLY_TIMEOUT).min(deadline),
        peer_auth.as_ref().map(|(dir, ack, _)| (*dir, ack.as_str())),
    ) {
        AcceptOutcome::Connected(lines) => lines,
        AcceptOutcome::Refused(reply) => return TakeOutcome::Reply(reply),
        AcceptOutcome::TimedOut => return TakeOutcome::Reply(Reply::NoAnswer),
    };
    // The app refuses before it reads any samples, or asks for them.
    let Some(go) = lines.next(deadline) else {
        return TakeOutcome::Reply(Reply::NoAnswer);
    };
    if go != super::take::send_line(&token) {
        return TakeOutcome::Reply(parse_reply_line(&go, &token).unwrap_or(Reply::NoAnswer));
    }
    if lines
        .stream
        .write_all(body)
        .and_then(|()| lines.stream.flush())
        .is_err()
    {
        return TakeOutcome::Reply(Reply::Failed);
    }
    lines.max = MAX_TAKE_LINE_BYTES;
    let Some(line) = lines.next(deadline) else {
        return TakeOutcome::Reply(Reply::NoAnswer);
    };
    let take_prefix = format!("{token} {} ", super::take::TAKE);
    if let Some(result) = line.trim_end().strip_prefix(&take_prefix) {
        return serde_json::from_str(result)
            .map(TakeOutcome::Result)
            .unwrap_or(TakeOutcome::Reply(Reply::Failed));
    }
    TakeOutcome::Reply(parse_reply_line(&line, &token).unwrap_or(Reply::NoAnswer))
}

enum AcceptOutcome {
    Connected(Lines),
    Refused(Reply),
    TimedOut,
}

/// The app first says it took the request, then sends the outcome on the same
/// connection. Only a connection that opens with our token is the app's; any
/// other local connection gets at most LINE_TIMEOUT before we stop reading it.
fn await_reply(
    listener: &TcpListener,
    token: &str,
    deadline: Instant,
    peer_auth: Option<(&std::path::Path, &str)>,
) -> Reply {
    let mut lines = match accept_app(listener, token, deadline, peer_auth) {
        AcceptOutcome::Connected(lines) => lines,
        AcceptOutcome::Refused(reply) => return reply,
        AcceptOutcome::TimedOut => return Reply::NoAnswer,
    };
    // The app has the request; whatever it says next is the outcome.
    lines
        .next(deadline)
        .and_then(|line| parse_reply_line(&line, token))
        .unwrap_or(Reply::NoAnswer)
}

/// The connection that opens with the app's acceptance of our token, or an
/// early file-based refusal when CLI dictation is disabled.
fn accept_app(
    listener: &TcpListener,
    token: &str,
    deadline: Instant,
    peer_auth: Option<(&std::path::Path, &str)>,
) -> AcceptOutcome {
    if listener.set_nonblocking(true).is_err() {
        return AcceptOutcome::TimedOut;
    }
    loop {
        if let Some((dir, ack_secret)) = peer_auth {
            if let Some(reply) = super::take_peer_refusal(dir, token, ack_secret) {
                return AcceptOutcome::Refused(reply);
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return AcceptOutcome::TimedOut;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                let mut lines = Lines::new(stream);
                let opening = lines.next((now + LINE_TIMEOUT).min(deadline));
                if opening.is_some_and(|line| is_accepted_line(&line, token)) {
                    return AcceptOutcome::Connected(lines);
                }
            }
            Err(_) => std::thread::sleep(ACCEPT_POLL.min(deadline - now)),
        }
    }
}

/// Reads whole lines against an absolute deadline, so a slow sender cannot
/// stretch the wait one byte at a time.
struct Lines {
    stream: TcpStream,
    buffer: Vec<u8>,
    max: usize,
}

impl Lines {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            buffer: Vec::new(),
            max: MAX_LINE_BYTES,
        }
    }

    fn next(&mut self, deadline: Instant) -> Option<String> {
        loop {
            if let Some(end) = self.buffer.iter().position(|&byte| byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                return String::from_utf8(line).ok();
            }
            if self.buffer.len() >= self.max {
                return None;
            }
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())?;
            self.stream.set_read_timeout(Some(remaining)).ok()?;
            let mut chunk = [0u8; 128];
            match self.stream.read(&mut chunk) {
                Ok(0) | Err(_) => return None,
                Ok(read) => self.buffer.extend_from_slice(&chunk[..read]),
            }
        }
    }
}

/// tauri-plugin-single-instance 2.x listens on this socket (no `semver` feature).
#[cfg(target_os = "macos")]
pub(crate) fn socket_path(identifier: &str) -> std::path::PathBuf {
    let identifier = identifier.replace(['.', '-'], "_");
    std::path::PathBuf::from(format!("/tmp/{identifier}_si.sock"))
}

#[cfg(target_os = "macos")]
pub(crate) fn forward(identifier: &str, args: &[String]) -> Result<(), ForwardError> {
    forward_to_socket(&socket_path(identifier), args)
}

/// The plugin's message: working directory, two NULs, then NUL-joined argv. We
/// send no working directory.
#[cfg(target_os = "macos")]
pub(crate) fn forward_to_socket(
    socket: &std::path::Path,
    args: &[String],
) -> Result<(), ForwardError> {
    use std::io::{ErrorKind, Write};
    let mut stream = match std::os::unix::net::UnixStream::connect(socket) {
        Ok(stream) => stream,
        // No socket, or a stale one a crashed app left behind.
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            return Err(ForwardError::NotRunning)
        }
        Err(_) => return Err(ForwardError::Failed),
    };
    let message = format!("\0\0{}", args.join("\0"));
    stream
        .write_all(message.as_bytes())
        .and_then(|()| stream.shutdown(std::net::Shutdown::Write))
        .map_err(|_| ForwardError::Failed)
}

/// tauri-plugin-single-instance 2.x on Windows: a hidden window named after the
/// identifier takes WM_COPYDATA "cwd|arg|arg..." with dwData 1542.
#[cfg(windows)]
pub(crate) fn forward(identifier: &str, args: &[String]) -> Result<(), ForwardError> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_COPYDATA,
    };
    const SINGLE_INSTANCE_DATA: usize = 1542;
    const SEND_TIMEOUT_MS: u32 = 5_000;
    let wide = |value: String| -> Vec<u16> { value.encode_utf16().chain(Some(0)).collect() };
    let class = wide(format!("{identifier}-sic"));
    let window = wide(format!("{identifier}-siw"));
    let Ok(hwnd) = (unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR(window.as_ptr())) }) else {
        return Err(ForwardError::NotRunning);
    };
    let payload = windows_payload(args);
    let data = COPYDATASTRUCT {
        dwData: SINGLE_INSTANCE_DATA,
        cbData: payload.len() as u32,
        lpData: payload.as_ptr() as *mut _,
    };
    let mut result = 0usize;
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&data as *const COPYDATASTRUCT as isize),
            SMTO_ABORTIFHUNG,
            SEND_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    if sent.0 == 0 {
        // Timed out on a hung app; it may still read the message later, and
        // then finds our reply port closed and does nothing.
        return Err(ForwardError::NoAnswer);
    }
    Ok(())
}

/// No working directory, then "|"-joined argv, NUL-terminated.
#[cfg(any(windows, test))]
pub(crate) fn windows_payload(args: &[String]) -> Vec<u8> {
    format!("|{}\0", args.join("|")).into_bytes()
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn forward(_identifier: &str, _args: &[String]) -> Result<(), ForwardError> {
    Err(ForwardError::Failed)
}

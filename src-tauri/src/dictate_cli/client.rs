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
    let reply = request(args.action, REPLY_TIMEOUT, |forwarded| {
        forward(identifier, forwarded)
    });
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

pub(crate) fn request(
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
    match forward(&forwarded_args(action, port, &token)) {
        Ok(()) => {}
        Err(ForwardError::NotRunning) => return Reply::NotRunning,
        Err(ForwardError::NoAnswer) => return Reply::NoAnswer,
        Err(ForwardError::Failed) => return Reply::Failed,
    }
    await_reply(&listener, &token, Instant::now() + timeout)
}

/// The app first says it took the request, then sends the outcome on the same
/// connection. Only a connection that opens with our token is the app's; any
/// other local connection gets at most LINE_TIMEOUT before we stop reading it.
fn await_reply(listener: &TcpListener, token: &str, deadline: Instant) -> Reply {
    if listener.set_nonblocking(true).is_err() {
        return Reply::Failed;
    }
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Reply::NoAnswer;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                let mut lines = Lines::new(stream);
                let opening = lines.next((now + LINE_TIMEOUT).min(deadline));
                if !opening.is_some_and(|line| is_accepted_line(&line, token)) {
                    continue;
                }
                // The app has the request; whatever it says next is the outcome.
                return lines
                    .next(deadline)
                    .and_then(|line| parse_reply_line(&line, token))
                    .unwrap_or(Reply::NoAnswer);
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
}

impl Lines {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            buffer: Vec::new(),
        }
    }

    fn next(&mut self, deadline: Instant) -> Option<String> {
        loop {
            if let Some(end) = self.buffer.iter().position(|&byte| byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                return String::from_utf8(line).ok();
            }
            if self.buffer.len() >= MAX_LINE_BYTES {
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
fn forward(identifier: &str, args: &[String]) -> Result<(), ForwardError> {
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
fn forward(identifier: &str, args: &[String]) -> Result<(), ForwardError> {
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
fn forward(_identifier: &str, _args: &[String]) -> Result<(), ForwardError> {
    Err(ForwardError::Failed)
}

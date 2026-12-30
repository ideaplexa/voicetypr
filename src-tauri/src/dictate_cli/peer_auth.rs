//! Local peer authentication and atomic file-based refusal channel for `dictate_cli`.
//!
//! Uses a private `0700` directory under `app_data_dir` and single-use `0600`
//! files published atomically via same-directory `persist_noclobber` so a
//! concurrent poller can never read a partially written or empty file.

use super::{new_token, DictateAction, Reply, Request, TOKEN_LEN};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub(crate) const PEER_AUTH_DIR: &str = "dictate-requests";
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
    pub(crate) request_path: PathBuf,
    pub(crate) refusal_path: PathBuf,
}

impl Drop for PeerAuthGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.request_path);
        let _ = std::fs::remove_file(&self.refusal_path);
    }
}

pub(crate) fn app_data_dir_for_identifier(identifier: &str) -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join(identifier))
}

fn is_hex_nonce(value: &str) -> bool {
    value.len() == TOKEN_LEN && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn peer_auth_paths(data_dir: &Path, token: &str) -> Option<(PathBuf, PathBuf)> {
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

fn open_regular_read(path: &Path) -> std::io::Result<std::fs::File> {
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

/// Write `payload` completely to a private (`0600`) temp file in `dest`'s
/// parent directory, flush it, and publish it atomically via `persist_noclobber`
/// so a concurrent reader never sees a truncated or empty file.
fn write_private_atomic_new_file(dest: &Path, prefix: &str, payload: &[u8]) -> std::io::Result<()> {
    let dir = dest.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut tmp = tempfile::Builder::new().prefix(prefix).tempfile_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    tmp.write_all(payload)?;
    tmp.flush()?;
    tmp.persist_noclobber(dest).map_err(|err| err.error)?;
    Ok(())
}

/// Write a single-use `0600` local peer authentication file inside `app_data_dir`
/// binding `(action, port, token)` before forwarding a `dictate_cli` request.
pub(crate) fn write_peer_auth(
    data_dir: &Path,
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
    write_private_atomic_new_file(&request_path, ".dictate-auth-", &payload)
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
pub(crate) fn take_and_verify_peer_auth(data_dir: &Path, request: &Request) -> Option<String> {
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
/// to an authenticated local CLI atomically without making any outbound
/// loopback TCP connection.
pub(crate) fn write_peer_refusal(data_dir: &Path, token: &str, ack_secret: &str, reply: Reply) {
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
    let _ = write_private_atomic_new_file(&refusal_path, ".dictate-refused-", &payload);
}

/// Read and consume an authenticated early refusal written by the running app.
pub(crate) fn take_peer_refusal(data_dir: &Path, token: &str, ack_secret: &str) -> Option<Reply> {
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

#[cfg(test)]
#[path = "peer_auth_tests.rs"]
mod tests;

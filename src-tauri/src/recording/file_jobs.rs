//! CLI retry captures and file-job audio: owned while running, bounded after crashes.
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, SystemTime},
};

use super::kept::{protect_path, ProtectedPath};

const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
pub(crate) const AUDIO_CLIP_TTL: Duration = Duration::from_secs(10 * 60);
const TEMP_PREFIX: &str = "voicetypr-audio-";
static TEMP_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Set before any audio work. Dev and installed builds share the OS temp
/// folder, so each build keeps its temporary audio in a folder named after its
/// own identifier, and sweeps and Reset never look outside it.
pub fn initialize_temp_dir(identifier: &str) {
    let _ = TEMP_DIR.set(std::env::temp_dir().join(identifier));
}

/// This build's temporary audio folder. Tests and callers before startup
/// initialization use a folder no installed build writes to.
pub fn temp_dir() -> PathBuf {
    TEMP_DIR
        .get()
        .cloned()
        .unwrap_or_else(|| std::env::temp_dir().join("voicetypr-uninitialized"))
}

pub(crate) struct TempAudio {
    path: tempfile::TempPath,
    _lease: ProtectedPath,
}

impl TempAudio {
    pub fn new() -> std::io::Result<Self> {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir)?;
        let name = format!("{TEMP_PREFIX}{}", uuid::Uuid::new_v4());
        // Register before creation so reset cannot race this new file's lease.
        let lease = protect_path(&dir.join(format!("{name}.wav")));
        let path = tempfile::Builder::new()
            .prefix(&name)
            .rand_bytes(0)
            .suffix(".wav")
            .tempfile_in(dir)?
            .into_temp_path();
        Ok(Self {
            _lease: lease,
            path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub async fn normalize(input: PathBuf) -> Result<TempAudio, String> {
    normalize_owned(input, crate::audio::decode::normalize_to_wav).await
}

async fn normalize_owned(
    input: PathBuf,
    decode: impl FnOnce(&Path, &Path) -> Result<(), String> + Send + 'static,
) -> Result<TempAudio, String> {
    let output = TempAudio::new().map_err(|_| "Temporary audio storage unavailable")?;
    let input_lease = protect_path(&input);
    // Output ownership travels into AND back out of the worker. Cancellation
    // drops its eventual result, not a guard while the decoder is still writing.
    tauri::async_runtime::spawn_blocking(move || {
        let _input_lease = input_lease;
        decode(&input, output.path())?;
        Ok(output)
    })
    .await
    .map_err(|_| "Audio normalization task failed".to_string())?
}

pub fn cli_directory(data: &Path) -> std::io::Result<PathBuf> {
    let dir = data.join("cli-recordings");
    private_directory(&dir)?;
    Ok(dir)
}

pub(crate) fn private_directory(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

fn cli_name(path: &Path, prefix: &str) -> bool {
    path.extension().is_some_and(|e| e == "wav")
        && path.file_stem().and_then(|n| n.to_str()).is_some_and(|n| {
            n.strip_prefix(prefix)
                .and_then(|s| s.split_once('_'))
                .is_some_and(|(stamp, id)| {
                    stamp.len() == 17
                        && stamp.bytes().all(|b| b.is_ascii_digit())
                        && chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%d%H%M%S%3f").is_ok()
                        && id.len() == 8
                        && id.bytes().all(|b| b.is_ascii_hexdigit())
                })
        })
}

/// Leases are process-local. Restart the shared expiry clock before loading an
/// engine so another process's maintenance does not expire an accepted retry.
/// A read-only or concurrently removed file must not prevent the attempt.
pub fn refresh_retry(path: &Path) {
    // Match the generated name, not its lexical parent: a CLI user may retry
    // from inside cli-recordings with a bare relative filename.
    if cli_name(path, "cli-recording-") || cli_name(path, "cli-remote-normalized-") {
        let _ = std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(SystemTime::now()));
    }
}

fn audio_clip_name(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| matches!(extension, "wav" | "m4a"))
        && path.file_stem().and_then(|n| n.to_str()).is_some_and(|n| {
            n.strip_prefix("audio-clip-")
                .and_then(|s| s.split_once('_'))
                .is_some_and(|(stamp, id)| {
                    stamp.len() == 17
                        && stamp.bytes().all(|b| b.is_ascii_digit())
                        && chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%d%H%M%S%3f").is_ok()
                        && id.len() == 8
                        && id.bytes().all(|b| b.is_ascii_hexdigit())
                })
        })
}

fn temp_name(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "wav")
        && path
            .file_stem()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix(TEMP_PREFIX))
            .is_some_and(|n| uuid::Uuid::parse_str(n).is_ok_and(|id| id.to_string() == n))
}

/// Exact app-created names only; anonymous legacy `.tmp*` files cannot safely
/// be attributed to us. `reset` ignores age, but never a live in-process lease.
pub fn sweep(
    data: &Path,
    temp: &Path,
    protected: &HashSet<PathBuf>,
    now: SystemTime,
    reset: bool,
) -> Result<usize, &'static str> {
    let mut removed = 0;
    let mut failed = false;
    for (dir, os_temp) in [
        (data.join("cli-recordings"), false),
        (data.join("recordings"), false),
        (data.join("audio-clips"), false),
        (temp.to_owned(), true),
    ] {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                failed |= error.kind() != std::io::ErrorKind::NotFound;
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                failed = true;
                continue;
            };
            let path = entry.path();
            let audio_clip = dir == data.join("audio-clips") && audio_clip_name(&path);
            let known = if os_temp {
                temp_name(&path) || crate::audio::decode::is_temp_path(&path)
            } else {
                audio_clip
                    || cli_name(&path, "cli-recording-")
                    || cli_name(&path, "mcp-recording-")
                    || cli_name(&path, "cli-remote-normalized-")
                    || (dir == data.join("cli-recordings")
                        && crate::audio::decode::is_temp_path(&path))
            };
            if !known || protected.contains(&path) {
                continue;
            }
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    failed |= error.kind() != std::io::ErrorKind::NotFound;
                    continue;
                }
            };
            // Never follow symlinks. A directory occupying an owned filename
            // cannot be cleared as a file and must not make reset claim success.
            if !metadata.is_symlink()
                && (reset
                    || metadata.is_file()
                        && metadata
                            .modified()
                            .ok()
                            .and_then(|time| now.duration_since(time).ok())
                            .is_some_and(|age| {
                                age >= if audio_clip { AUDIO_CLIP_TTL } else { MAX_AGE }
                            }))
            {
                match std::fs::remove_file(path) {
                    Ok(()) => removed += 1,
                    Err(error) => failed |= error.kind() != std::io::ErrorKind::NotFound,
                }
            }
        }
    }
    if reset && failed {
        Err("Could not clear audio storage")
    } else {
        Ok(removed)
    }
}

/// Shutdown clears only delivered voice clips, never CLI retry captures. Live
/// in-process leases still win over deletion just like reset.
pub fn clear_audio_clips(data: &Path, protected: &HashSet<PathBuf>) -> usize {
    let mut removed = 0;
    let entries = match std::fs::read_dir(data.join("audio-clips")) {
        Ok(entries) => entries,
        Err(_) => return 0,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !audio_clip_name(&path) || protected.contains(&path) {
            continue;
        }
        if std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file())
            && std::fs::remove_file(path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

pub async fn startup(data: PathBuf) {
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let _ = super::kept::with_protected_paths(|protected| {
            sweep(&data, &temp_dir(), protected, SystemTime::now(), false)
        });
    })
    .await;
}

#[cfg(test)]
#[path = "file_jobs_tests.rs"]
mod tests;

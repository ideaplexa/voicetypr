use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::Path,
};

use clap::Subcommand;
use serde_json::json;
use tauri::{Manager, Runtime};
use tauri_plugin_store::StoreExt;

use crate::{
    commands::{
        audio::{transcribe_upload_audio, CliTranscriptionOptions},
        settings::read_settings_snapshot,
    },
    mcp::{
        project_vocab::{extract_project_vocabulary, DEFAULT_MAX_TERMS},
        tools::{ensure_audio_license, ensure_local_file_transcription},
    },
    writing::{self, CustomWord, TermScope, TermSource},
};

pub(super) const CONSENT_KEY: &str = "allow_agent_audio_access";
const CONSENT_ERROR: &str =
    "Agent audio access is off. In Voicetypr → Recording → More, enable Allow agent access to the last saved recording.";
const NO_TAKE: &str =
    "No eligible saved recording is available. Enable saving recording audio to use last-take.";
const UNSAFE_TAKE: &str = "The most recent saved recording could not be opened safely.";
pub(super) const MAX_AUDIO_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Subcommand)]
pub(crate) enum LastTakeCommand {
    /// Check consent and whether a saved recording is available.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Retranscribe the most recent saved recording on this device.
    Retranscribe {
        #[arg(long)]
        project_root: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

impl LastTakeCommand {
    pub(crate) fn wants_json(&self) -> bool {
        match self {
            Self::Status { json } | Self::Retranscribe { json, .. } => *json,
        }
    }

    pub(crate) async fn run(self, app: &tauri::AppHandle) -> Result<(), String> {
        require_consent(app)?;
        let data = app.path().app_data_dir().map_err(|_| NO_TAKE)?;
        let (project_root, json) = match self {
            Self::Status { json } => {
                let available = open_latest(&data)?.is_some();
                if json {
                    println!(
                        "{}",
                        json!({"allow_agent_audio_access": true, "available": available})
                    );
                } else if available {
                    println!("A saved recording is available.");
                } else {
                    println!("{NO_TAKE}");
                }
                return Ok(());
            }
            Self::Retranscribe { project_root, json } => (project_root, json),
        };

        let settings =
            read_settings_snapshot(app).map_err(|_| "Could not read transcription settings.")?;
        let availability = crate::recognition::recognition_availability_snapshot(app).await;
        let (model, engine) = crate::cli::resolve_cli_model_selection(None, None, &settings)?;
        ensure_local_file_transcription(&model, engine.as_deref(), availability.remote_selected)
            .map_err(|_| "Last-take requires a local Whisper or Parakeet model. Select one in Voicetypr and disable remote routing.")?;
        // Passing an explicit local engine also disables the resolver's remote fallback.
        let engine = engine
            .filter(|engine| matches!(engine.as_str(), "whisper" | "whisper.cpp" | "parakeet"))
            .ok_or("Select a local Whisper or Parakeet model in Voicetypr.")?;

        ensure_audio_license(app).await?;
        let mut writing = crate::writing::load_writing_settings(app)
            .map_err(|_| "Could not load Dictionary settings.")?;
        let mut project_terms_used = 0;
        if let Some(root) = project_root {
            for term in extract_project_vocabulary(&root, DEFAULT_MAX_TERMS)?.terms {
                if writing.custom_words.iter().any(|word| {
                    word.scope == TermScope::Global
                        && word.language.is_none()
                        && word.phrase.eq_ignore_ascii_case(&term)
                        && word.enabled
                }) {
                    continue;
                }
                writing.custom_words.push(CustomWord {
                    phrase: term,
                    source: TermSource::Imported,
                    enabled: true,
                    ..Default::default()
                });
                project_terms_used += 1;
            }
        }
        // Preview the spoken text with local vocabulary and corrections.
        // Expanding a snippet could add unrelated private text to the result.
        writing.snippets.clear();
        let options = CliTranscriptionOptions {
            writing_settings: Some(writing.clone()),
            apply_writing: false,
            force_ai_off: true,
            engine_vocabulary: true,
        };
        require_consent(app)?;
        let mut audio = open_latest(&data)?.ok_or(NO_TAKE)?;
        let (copy, duration_ms) = snapshot(&mut audio).map_err(|_| UNSAFE_TAKE)?;
        require_consent(app)?;
        let path = copy.path().to_str().ok_or(UNSAFE_TAKE)?;
        let (result, _) = transcribe_upload_audio(
            app,
            path,
            model,
            Some(engine),
            None,
            None,
            None,
            None,
            false,
            None,
            Some(&options),
        )
        .await
        .map_err(|_| {
            "Local retranscription failed. Check that the selected model is downloaded and ready."
        })?;
        let language = writing::effective_transcript_language(&result);
        let cleaned =
            writing::sanitize_transcript(&result.raw_text, result.whisper_style_hint_sent);
        let text =
            writing::apply_library_rules(&cleaned, &writing, language.as_deref(), &mut Vec::new())
                .text;
        require_consent(app)?;
        if json {
            println!(
                "{}",
                json!({
                    "text": text,
                    "raw_text": result.raw_text,
                    "model": result.model,
                    "engine": result.engine,
                    "project_terms_used": project_terms_used,
                    "duration_ms": result.timings.audio_duration_ms.unwrap_or(duration_ms),
                })
            );
        } else {
            println!("{text}");
        }
        Ok(())
    }
}

pub(super) fn consent_allowed<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
    app.store("settings").is_ok_and(|store| {
        // With no file, or if loading it fails, ignore anything already cached.
        store.reload_ignore_defaults().is_ok()
            && store.get(CONSENT_KEY).and_then(|value| value.as_bool()) == Some(true)
    })
}

pub(super) fn require_consent<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<(), &'static str> {
    consent_allowed(app).then_some(()).ok_or(CONSENT_ERROR)
}

pub(super) fn snapshot(audio: &mut File) -> io::Result<(tempfile::NamedTempFile, u64)> {
    let length = audio.metadata()?.len();
    let mut copy = tempfile::Builder::new()
        .prefix("voicetypr-last-take-")
        .suffix(".wav")
        .tempfile()?;
    let copied = io::copy(&mut audio.take(MAX_AUDIO_BYTES + 1), &mut copy)?;
    if copied != length || copied > MAX_AUDIO_BYTES {
        return Err(io::Error::other("Recording changed during read"));
    }
    copy.flush()?;
    copy.as_file_mut().rewind()?;
    let wav = hound::WavReader::new(copy.as_file_mut()).map_err(io::Error::other)?;
    let rate = u64::from(wav.spec().sample_rate);
    let duration = u64::from(wav.duration())
        .saturating_mul(1000)
        .checked_div(rate)
        .ok_or_else(|| io::Error::other("Invalid WAV sample rate"))?;
    Ok((copy, duration))
}

pub(super) fn open_latest(data: &Path) -> Result<Option<File>, &'static str> {
    let dir = data.join("recordings");
    // Open the directory before enumeration. Unix enumerates and stats through
    // this exact pinned fd so pathname swaps cannot redirect selection or open.
    let directory = match open_directory(&dir) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(UNSAFE_TAKE),
    };
    #[cfg(unix)]
    {
        open_latest_unix(&directory)
    }
    #[cfg(not(unix))]
    {
        let mut latest = None;
        for entry in std::fs::read_dir(&dir).map_err(|_| UNSAFE_TAKE)? {
            let entry = entry.map_err(|_| UNSAFE_TAKE)?;
            let path = entry.path();
            if path.extension() != Some(OsStr::new("wav"))
                || !crate::recording::storage::saved_name(&path)
            {
                continue;
            }
            let metadata = std::fs::symlink_metadata(&path).map_err(|_| UNSAFE_TAKE)?;
            let key = (
                metadata.modified().map_err(|_| UNSAFE_TAKE)?,
                entry.file_name(),
            );
            if latest.as_ref().is_none_or(|previous| key > *previous) {
                latest = Some(key);
            }
        }
        let Some((_, name)) = latest else {
            return Ok(None);
        };
        open_recording(&directory, &dir, &name)
            .map(Some)
            .map_err(|_| UNSAFE_TAKE)
    }
}

#[cfg(unix)]
fn open_latest_unix(directory: &File) -> Result<Option<File>, &'static str> {
    use std::{
        ffi::{CStr, CString, OsString},
        os::{
            fd::AsRawFd,
            unix::{ffi::OsStrExt, fs::MetadataExt},
        },
    };

    struct DirGuard(*mut libc::DIR);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            unsafe {
                libc::closedir(self.0);
            }
        }
    }

    let dup_fd = unsafe { libc::dup(directory.as_raw_fd()) };
    if dup_fd < 0 {
        return Err(UNSAFE_TAKE);
    }
    let dir_ptr = unsafe { libc::fdopendir(dup_fd) };
    if dir_ptr.is_null() {
        unsafe {
            libc::close(dup_fd);
        }
        return Err(UNSAFE_TAKE);
    }
    let _dir_guard = DirGuard(dir_ptr);

    let mut latest: Option<((i64, i64), OsString, u64, u64)> = None;
    loop {
        let entry = unsafe { libc::readdir(dir_ptr) };
        if entry.is_null() {
            break;
        }
        let name_bytes = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()).to_bytes() };
        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }
        let os_name = OsStr::from_bytes(name_bytes);
        let candidate = Path::new(os_name);
        if candidate.extension() != Some(OsStr::new("wav"))
            || !crate::recording::storage::saved_name(candidate)
        {
            continue;
        }
        let Ok(c_name) = CString::new(name_bytes) else {
            return Err(UNSAFE_TAKE);
        };
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::fstatat(
                directory.as_raw_fd(),
                c_name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if rc != 0 {
            return Err(UNSAFE_TAKE);
        }
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG || st.st_nlink != 1 {
            return Err(UNSAFE_TAKE);
        }
        let key = (st.st_mtime, st.st_mtime_nsec);
        let dev = st.st_dev as u64;
        let ino = st.st_ino;
        let name_owned = os_name.to_os_string();
        if latest
            .as_ref()
            .is_none_or(|(prev_key, prev_name, _, _)| (key, &name_owned) > (*prev_key, prev_name))
        {
            latest = Some((key, name_owned, dev, ino));
        }
    }

    let Some((_, name, expected_dev, expected_ino)) = latest else {
        return Ok(None);
    };
    let file = open_recording(directory, Path::new(""), &name).map_err(|_| UNSAFE_TAKE)?;
    let opened = file.metadata().map_err(|_| UNSAFE_TAKE)?;
    if opened.dev() != expected_dev || opened.ino() != expected_ino {
        return Err(UNSAFE_TAKE);
    }
    Ok(Some(file))
}

#[cfg(unix)]
fn open_directory(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(windows)]
fn open_directory(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    // BACKUP_SEMANTICS opens directories. Omit FILE_SHARE_DELETE so the
    // directory cannot be moved or replaced while we use it by name.
    let dir = OpenOptions::new()
        .read(true)
        .share_mode(3)
        .custom_flags(0x0200_0000 | 0x0020_0000)
        .open(path)?;
    let metadata = dir.metadata()?;
    if !metadata.is_dir() || super::is_link(&metadata) {
        return Err(io::Error::other("Invalid recording directory"));
    }
    Ok(dir)
}

pub(super) fn open_recording(directory: &File, dir: &Path, name: &OsStr) -> io::Result<File> {
    if Path::new(name).file_name() != Some(name) {
        return Err(io::Error::other("Invalid recording name"));
    }
    let file = open_child(directory, dir, name)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || super::is_link(&metadata) || metadata.len() > MAX_AUDIO_BYTES {
        return Err(io::Error::other("Invalid recording file"));
    }
    Ok(file)
}

#[cfg(unix)]
fn open_child(directory: &File, _dir: &Path, name: &OsStr) -> io::Result<File> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
    };
    let name = CString::new(name.as_bytes())?;
    // The fd is live, name is a single component, and the returned fd is owned.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(windows)]
fn open_child(_directory: &File, dir: &Path, name: &OsStr) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_OPEN_REPARSE_POINT opens the link itself.
    OpenOptions::new()
        .read(true)
        .custom_flags(0x0020_0000)
        .open(dir.join(name))
}

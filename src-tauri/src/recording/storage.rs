//! Capture ownership and best-effort maintenance, never run on the audio callback.
//! Saved recordings stay in `recordings`; disposable takes live in `captures`.
use once_cell::sync::Lazy;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, SystemTime},
};
use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;

pub(super) const ORPHAN_AGE: Duration = Duration::from_secs(10 * 60);
const FILE_JOB_ORPHAN_AGE: Duration = Duration::from_secs(24 * 60 * 60);
pub(super) static ACTIVE: Lazy<Mutex<HashMap<PathBuf, Weak<CaptureDirectory>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
const CAPTURE_AUDIO_FILE: &str = "recording.wav";

pub(super) fn capture_audio_path(app_data: &Path, id: &str) -> PathBuf {
    app_data.join("captures").join(id).join(CAPTURE_AUDIO_FILE)
}

#[derive(Clone)]
pub(crate) struct CaptureFiles(Arc<CaptureDirectory>);
pub(super) struct CaptureDirectory {
    path: PathBuf,
    writer: AtomicU8,
    preserve_on_exit: AtomicBool,
}

const PENDING: u8 = 0;
const STOPPED: u8 = 1;
const ATTACHED: u8 = 2;
const EXITED: u8 = 3;

pub(crate) struct WriterGuard(CaptureFiles);

impl Drop for WriterGuard {
    fn drop(&mut self) {
        self.0 .0.writer.store(EXITED, Ordering::Release);
    }
}

impl CaptureFiles {
    pub fn create(app_data: &Path) -> Result<Self, String> {
        let path = capture_audio_path(app_data, &uuid::Uuid::new_v4().to_string())
            .parent()
            .unwrap()
            .to_owned();
        // Register before creating any files. The sweep holds this same lock.
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(&path).map_err(|_| "Capture storage unavailable")?;
        let files = Self(Arc::new(CaptureDirectory {
            path: path.clone(),
            writer: AtomicU8::new(PENDING),
            preserve_on_exit: AtomicBool::new(false),
        }));
        active.insert(path, Arc::downgrade(&files.0));
        Ok(files)
    }
    pub fn audio_path(&self) -> PathBuf {
        self.0.path.join(CAPTURE_AUDIO_FILE)
    }
    pub fn writer_stopped(&self, pending: bool) {
        let _ = self
            .0
            .writer
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state < ATTACHED).then_some(if pending { PENDING } else { STOPPED })
            });
    }
    pub(crate) fn attach_writer(path: &Path) -> Option<WriterGuard> {
        let files = Self::for_path(path)?;
        files.0.writer.store(ATTACHED, Ordering::Release);
        Some(WriterGuard(files))
    }
    pub(super) fn writer_attached(&self) -> bool {
        self.0.writer.load(Ordering::Acquire) == ATTACHED
    }
    pub(crate) fn writer_pending(&self) -> bool {
        matches!(self.0.writer.load(Ordering::Acquire), PENDING | ATTACHED)
    }
    pub(super) fn preserve_on_exit(&self) {
        self.0.preserve_on_exit.store(true, Ordering::Release);
    }
    pub fn for_path(path: &Path) -> Option<Self> {
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path.parent()?)
            .and_then(Weak::upgrade)
            .map(Self)
    }
}

/// What a second of dictation can cost the disk at most: the capture at the
/// widest format the recorder commonly writes (48 kHz stereo PCM16) plus the
/// 16 kHz mono copy a local engine reads, deleted after the take.
const WORST_CASE_BYTES_PER_SECOND: u64 = 48_000 * 2 * 2 + 16_000 * 2;
/// A start needs room for this much speech. A longer take on a disk that fills
/// stops where it is and keeps what was written.
const START_ROOM_SECONDS: u64 = 5 * 60;
pub(crate) const START_FREE_BYTES: u64 = WORST_CASE_BYTES_PER_SECOND * START_ROOM_SECONDS;

/// Refuse a start that has no room to keep its take. Free space that cannot be
/// read never blocks dictation.
pub(crate) fn start_refusal(free_bytes: Option<u64>) -> Option<crate::outcome::Refusal> {
    free_bytes
        .is_some_and(|free| free < START_FREE_BYTES)
        .then_some(crate::outcome::Refusal::DiskFull)
}

/// Free space as a closed telemetry bucket; never the number itself.
pub(crate) fn free_disk_bucket(free_bytes: Option<u64>) -> &'static str {
    match free_bytes {
        None => "unknown",
        Some(bytes) if bytes < 16_000_000 => "under_16mb",
        Some(bytes) if bytes < 32_000_000 => "16_32mb",
        Some(bytes) if bytes < START_FREE_BYTES => "32_67mb",
        Some(_) => "over_67mb",
    }
}

/// Count a full disk at `stage` ("start" or "mid_take") with the free space
/// left. Sent from memory: the log writer may be failing on the same disk.
pub(crate) fn report_disk_full(
    stage: &'static str,
    free_bytes: Option<u64>,
    generation: Option<u64>,
) {
    crate::observability::emit(
        "disk_full",
        vec![
            ("stage", stage.into()),
            ("free_disk", free_disk_bucket(free_bytes).into()),
        ],
        generation,
    );
}

/// Bytes the current user may still write on the volume holding `dir`.
#[cfg(unix)]
pub(crate) fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is NUL-terminated and `stat` is written before it is read.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs returned 0, so it filled `stat`.
    let stat = unsafe { stat.assume_init() };
    #[allow(clippy::unnecessary_cast)] // The field widths differ per platform.
    Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

/// Bytes the current user may still write on the volume holding `dir`.
#[cfg(windows)]
pub(crate) fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    unsafe {
        windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            windows::core::PCWSTR(wide.as_ptr()),
            Some(&mut free),
            None,
            None,
        )
    }
    .ok()?;
    Some(free)
}

/// Bytes available to the capture volume. Production always uses the OS query;
/// a failed query stays `None` and never blocks a start by itself. Tests can
/// replace the query through a process-global hook restored by its guard.
pub(crate) fn free_bytes_for_capture(dir: &Path) -> Option<u64> {
    #[cfg(test)]
    if let Some(free) = *FREE_BYTES_FOR_TEST
        .lock()
        .unwrap_or_else(|error| error.into_inner())
    {
        return free;
    }
    free_bytes(dir)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn free_bytes(_dir: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
static FREE_BYTES_FOR_TEST: Mutex<Option<Option<u64>>> = Mutex::new(None);

/// Restores the previous override on drop. Admission tests run in a private
/// process because this hook is process-global by necessity.
#[cfg(test)]
pub(crate) struct FreeBytesTestOverride(Option<Option<u64>>);

#[cfg(test)]
impl Drop for FreeBytesTestOverride {
    fn drop(&mut self) {
        *FREE_BYTES_FOR_TEST
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = self.0;
    }
}

/// `Some(bytes)` fakes that much free space; `None` fakes an unknown query.
#[cfg(test)]
pub(crate) fn override_free_bytes_for_test(free: Option<u64>) -> FreeBytesTestOverride {
    let mut slot = FREE_BYTES_FOR_TEST
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    FreeBytesTestOverride(slot.replace(free))
}

pub fn writer_may_be_running(error: &str) -> bool {
    error.contains("within timeout")
        || error.contains("Recording thread panicked")
        || error.contains("Failed to acquire recorder lock")
}

impl Drop for CaptureDirectory {
    fn drop(&mut self) {
        if self.preserve_on_exit.load(Ordering::Acquire) {
            return; // Recovery's private index now owns this capture, not cleanup.
        }
        let path = self.path.clone();
        let pending = self.writer.load(Ordering::Acquire) == PENDING;
        // Aborted async tasks still release their take. A timed-out writer must
        // finish its RIFF header before deletion; after a crash the startup sweep
        // can remove the abandoned directory without guessing about liveness.
        tauri::async_runtime::spawn(async move {
            loop {
                let dir = path.clone();
                let done = tauri::async_runtime::spawn_blocking(move || {
                    // Same lock order as maintenance. A detached decoder can still
                    // be using this take after its awaiting task was cancelled.
                    super::kept::with_protected_paths(|protected| {
                        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
                        let raw = dir.join("recording.wav");
                        if (pending && raw.exists() && !super::kept::finalized_wav(&raw))
                            || protected.iter().any(|p| p.parent() == Some(dir.as_path()))
                        {
                            return false;
                        }
                        let _ = remove_capture_files(&dir);
                        active.remove(&dir);
                        true
                    })
                })
                .await
                .unwrap_or(true);
                if done {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }
}

pub fn remove_finished_audio(path: &Path) {
    if CaptureFiles::for_path(path).is_some_and(|files| {
        files.writer_attached() || files.writer_pending() && !super::kept::finalized_wav(path)
    }) {
        return; // The capture owner's deferred finalizer will remove it.
    }
    let _ = std::fs::remove_file(path);
}

pub(crate) fn remove_after_preparing(generation: u64, path: &Path) {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if crate::whisper::eager_final::retains_capture(generation) {
        return;
    }
    let _ = generation;
    if let Err(error) = std::fs::remove_file(path) {
        log::debug!("Failed to remove raw audio: {error}");
    }
}

fn capture_name(path: &Path) -> bool {
    crate::audio::decode::is_temp_path(path)
        || path.extension().is_some_and(|e| e == "wav")
            && path.file_stem().and_then(|n| n.to_str()).is_some_and(|n| {
                n == "recording"
                    || n.strip_prefix("recording_")
                        .is_some_and(|t| t.parse::<u64>().is_ok())
                    || n.strip_prefix("normalized_").is_some_and(|t| {
                        chrono::NaiveDateTime::parse_from_str(t, "%Y%m%d_%H%M%S").is_ok()
                    })
            })
}
fn upload_name(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "wav")
        && path
            .file_stem()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("upload-normalized-"))
            .is_some_and(|n| uuid::Uuid::parse_str(n).is_ok())
}
fn recovery_name(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "wav")
        && path
            .file_stem()
            .and_then(|n| n.to_str())
            .is_some_and(|n| uuid::Uuid::parse_str(n).is_ok() || n.starts_with(".tmp"))
}
pub(crate) fn saved_name(path: &Path) -> bool {
    path.file_stem()
        .and_then(|n| n.to_str())
        .and_then(|n| n.rsplit_once('_'))
        .is_some_and(|(timestamp, id)| {
            id.len() == 8
                && id.bytes().all(|c| c.is_ascii_hexdigit())
                && chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%d_%H-%M-%S").is_ok()
        })
}
fn old_enough(path: &Path, now: SystemTime, age: Duration) -> bool {
    std::fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|m| m.modified().ok())
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|elapsed| elapsed >= age)
}
fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
}
fn remove_capture_files(dir: &Path) -> Result<(), &'static str> {
    match std::fs::symlink_metadata(dir) {
        Ok(metadata) if !metadata.is_dir() || metadata.is_symlink() => {
            return Err("Could not clear audio storage");
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("Could not clear audio storage"),
    }
    let files = match std::fs::read_dir(dir) {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("Could not clear audio storage"),
    };
    let mut failed = false;
    for entry in files {
        let Ok(entry) = entry else {
            failed = true;
            continue;
        };
        let path = entry.path();
        if !capture_name(&path) {
            continue;
        }
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_symlink() => continue,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                failed = true;
                continue;
            }
        }
        if let Err(error) = std::fs::remove_file(path) {
            failed |= error.kind() != std::io::ErrorKind::NotFound;
        }
    }
    if let Err(error) = std::fs::remove_dir(dir) {
        // Keep unrelated files/directories, but report other deletion failures.
        failed |= !matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
        );
    }
    if failed {
        Err("Could not clear audio storage")
    } else {
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Counts {
    pub(super) orphans: usize,
    pub(super) expired: usize,
}

/// Only known disposable names are orphan candidates. Unreferenced saved
/// timestamp/UUID names remain intentional saves (History can be deleted).
pub(super) fn sweep(
    data: &Path,
    history: Option<&HashSet<String>>,
    protected: &HashSet<PathBuf>,
    active: &HashSet<PathBuf>,
    retention: Option<u32>,
    now: SystemTime,
) -> Counts {
    let mut counts = Counts::default();
    for dir in entries(&data.join("captures")) {
        if active.contains(&dir)
            || dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_none_or(|n| uuid::Uuid::parse_str(n).is_err())
            || std::fs::symlink_metadata(&dir).is_ok_and(|m| !m.is_dir())
        {
            continue;
        }
        for path in entries(&dir) {
            if capture_name(&path)
                && !protected.contains(&path)
                && old_enough(&path, now, ORPHAN_AGE)
            {
                counts.orphans += usize::from(std::fs::remove_file(&path).is_ok());
            }
        }
        let _ = std::fs::remove_dir(dir);
    }
    // Recovery audio in the shared OS temp folder (older builds) cannot be
    // told apart from another build's, so only our own folder is swept.
    for path in entries(&data.join("recovery")) {
        if recovery_name(&path) && !protected.contains(&path) && old_enough(&path, now, ORPHAN_AGE)
        {
            counts.orphans += usize::from(std::fs::remove_file(path).is_ok());
        }
    }
    for path in entries(&data.join("recordings")) {
        if protected.contains(&path) || path.extension().is_none_or(|e| e != "wav") {
            continue;
        }
        let referenced = history.is_some_and(|h| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| h.contains(n))
        });
        if (upload_name(&path) || crate::audio::decode::is_temp_path(&path)) && !referenced {
            // File jobs can run much longer than a desktop take.
            if old_enough(&path, now, FILE_JOB_ORPHAN_AGE) {
                counts.orphans += usize::from(std::fs::remove_file(&path).is_ok());
            }
        } else if capture_name(&path) && !referenced {
            // Fail closed if History could not be read.
            if history.is_some() && old_enough(&path, now, ORPHAN_AGE) {
                counts.orphans += usize::from(std::fs::remove_file(&path).is_ok());
            }
        } else if (saved_name(&path) || referenced)
            && retention.is_some_and(|days| {
                old_enough(&path, now, Duration::from_secs(u64::from(days) * 86400))
            })
        {
            counts.expired += usize::from(std::fs::remove_file(&path).is_ok());
        }
    }
    counts
}

fn maintenance(app: &AppHandle) {
    super::kept::expire();
    let Ok(data) = app.path().app_data_dir() else {
        return;
    };
    let retention = app
        .store("settings")
        .ok()
        .and_then(|s| crate::commands::settings::recording_retention_days_from_store(&s));
    let history = app.store("transcriptions").ok().map(|s| {
        s.keys()
            .into_iter()
            .filter_map(|k| s.get(k))
            .filter_map(|row| {
                row.get("recording_file")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
            })
            .collect::<HashSet<_>>()
    });
    // Lock order matches recovery handoff: kept store, then capture registry.
    // Holding these across deletion closes the snapshot-to-delete race.
    super::kept::with_protected_paths(|protected| {
        let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        let mut counts = sweep(
            &data,
            history.as_ref(),
            protected,
            &active.keys().cloned().collect(),
            retention,
            SystemTime::now(),
        );
        counts.orphans += super::file_jobs::sweep(
            &data,
            &super::file_jobs::temp_dir(),
            protected,
            SystemTime::now(),
            false,
        )
        .unwrap_or(0);
        log::info!(
            "Recording cleanup: orphans={}, retention={}",
            counts.orphans,
            counts.expired
        );
    });
}

pub fn start_maintenance(app: AppHandle) {
    super::kept::initialize(&app);
    tauri::async_runtime::spawn(async move {
        loop {
            maintain(app.clone()).await;
            tokio::time::sleep(Duration::from_secs(5 * 60)).await;
        }
    });
}
async fn maintain(app: AppHandle) {
    let _ = tauri::async_runtime::spawn_blocking(move || maintenance(&app)).await;
}
pub fn schedule_maintenance(app: AppHandle) {
    tauri::async_runtime::spawn_blocking(move || maintenance(&app));
}

/// Reset removes both opted-in saves and ephemeral audio. Clearing History
/// alone is not consent to delete intentionally saved recordings.
/// Detached writers remain protected until their finalizer releases ownership.
/// `temp` is this build's own temporary audio folder; the shared OS temp
/// folder around it is never touched.
pub(crate) struct AudioResetPlan {
    data: PathBuf,
    temp: PathBuf,
}

impl AudioResetPlan {
    pub(crate) fn new(data: PathBuf, temp: PathBuf) -> Self {
        Self { data, temp }
    }

    pub(crate) fn preflight(&self, identifier: &str) -> Result<(), &'static str> {
        let base = self.data.parent().ok_or("Audio storage unavailable")?;
        validate_audio_roots(&self.data, identifier, base)?;
        crate::utils::reset_directory::validate_file_sweep_root(
            &self.temp,
            self.temp.parent().ok_or("Audio storage unavailable")?,
        )
    }
}

pub(crate) async fn clear_audio(app: &AppHandle, plan: AudioResetPlan) -> Result<(), String> {
    // Continue clearing even if stop timed out; its detached writer remains
    // owned by the capture finalizer and is removed once it is safe.
    let _ = crate::commands::audio::cancel_recording(app.clone()).await;
    super::kept::clear()?;
    let AudioResetPlan { data, temp } = plan;
    let identifier = app.config().identifier.clone();
    let base = data
        .parent()
        .ok_or("Audio storage unavailable")?
        .to_path_buf();
    tauri::async_runtime::spawn_blocking(move || clear_storage(&data, &identifier, &base, &temp))
        .await
        .map_err(|_| "Could not clear audio storage")?
}

fn capture_directory_candidate(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    let alias = {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    };
    #[cfg(not(windows))]
    let alias = metadata.is_symlink();
    metadata.is_dir() || alias
}

fn validate_audio_roots(data: &Path, identifier: &str, base: &Path) -> Result<(), &'static str> {
    use crate::utils::reset_directory;
    for name in [
        "recordings",
        "recovery",
        "failed-recordings",
        "captures",
        "cli-recordings",
        "audio-clips",
    ] {
        reset_directory::validate(&data.join(name), identifier, base)?;
    }
    // Capture take directories are separate deletion targets. Fail before
    // clearing any audio if even a later take has an invalid ownership boundary.
    match std::fs::read_dir(data.join("captures")) {
        Ok(dirs) => {
            for entry in dirs {
                let entry = entry.map_err(|_| "Could not validate audio storage")?;
                let metadata = std::fs::symlink_metadata(entry.path())
                    .map_err(|_| "Could not validate audio storage")?;
                if capture_directory_candidate(&metadata) {
                    reset_directory::validate(&entry.path(), identifier, base)?;
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("Could not validate audio storage"),
    }
    Ok(())
}

fn clear_storage(data: &Path, identifier: &str, base: &Path, temp: &Path) -> Result<(), String> {
    use crate::utils::reset_directory;
    // Validate even the nonrecursive sweep's roots before it can follow an
    // app-data alias into unrelated storage.
    validate_audio_roots(data, identifier, base).map_err(|_| "Could not clear audio storage")?;
    let mut failed = super::kept::with_protected_paths(|protected| {
        super::file_jobs::sweep(data, temp, protected, SystemTime::now(), true).is_err()
    });
    let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    for dir in [
        data.join("recordings"),
        data.join("recovery"),
        data.join("failed-recordings"),
    ] {
        failed |= reset_directory::remove(&dir, identifier, base).is_err();
    }
    match std::fs::read_dir(data.join("captures")) {
        Ok(dirs) => {
            for entry in dirs {
                match entry {
                    Ok(entry) if !active.contains_key(&entry.path()) => {
                        let path = entry.path();
                        match std::fs::symlink_metadata(&path) {
                            Ok(metadata) if capture_directory_candidate(&metadata) => {
                                failed |= reset_directory::validate(&path, identifier, base)
                                    .is_err()
                                    || remove_capture_files(&path).is_err();
                            }
                            Ok(metadata) if metadata.is_file() => {
                                // Stray files (e.g. Finder's .DS_Store) are ours
                                // to clear. remove_file never follows a symlink.
                                if let Err(error) = std::fs::remove_file(path) {
                                    failed |= error.kind() != std::io::ErrorKind::NotFound;
                                }
                            }
                            Ok(_) => {}
                            Err(error) => {
                                failed |= error.kind() != std::io::ErrorKind::NotFound;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(_) => failed = true,
                }
            }
        }
        Err(error) => failed |= error.kind() != std::io::ErrorKind::NotFound,
    }
    if failed {
        Err("Could not clear audio storage".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;

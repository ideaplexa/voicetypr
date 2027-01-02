use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use once_cell::sync::Lazy;
use sha2::{Digest, Sha256};

use crate::parakeet::models::{ParakeetModelDefinition, ParakeetModelKind};
use crate::parakeet::pins::ParakeetModelPin;

const COHERE_REVISION_MARKER: &str = ".voicetypr-revision";
// Hash the small manifest files on catalog refreshes, but never re-read a
// multi-hundred-megabyte weight file just to render the model list. Large
// files are still byte-size exact here and SHA-256 verified by the sidecar
// before Core ML opens them.
const CATALOG_HASH_MAX_BYTES: u64 = 4 * 1024 * 1024;
// Never serve a cached digest for a file touched within this window so rapid
// writes (e.g. downloads or tests) cannot collide on coarse filesystem ticks.
const HASH_CACHE_SETTLE_TIME: Duration = Duration::from_secs(2);
const HASH_CACHE_MAX_ENTRIES: usize = 64;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct VerifiedFileStamp {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
static VERIFIED_FILE_HASHES: Lazy<Mutex<HashMap<VerifiedFileStamp, String>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CoherePinInstall {
    Current,
    Earlier,
    Missing,
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) fn fluid_audio_models_root(home: &Path) -> PathBuf {
    home.join("Library/Application Support/FluidAudio/Models")
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(super) fn fluid_audio_model_dir(home: &Path, definition: &ParakeetModelDefinition) -> PathBuf {
    fluid_audio_models_root(home).join(definition.cache_subdir)
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(super) fn model_files_complete(model_dir: &Path, definition: &ParakeetModelDefinition) -> bool {
    if definition.kind.is_cohere() && definition.pin.is_some() {
        return cohere_pin_install(model_dir, definition) != CoherePinInstall::Missing;
    }

    let complete = |name: &str| {
        let path = model_dir.join(name);
        let needs_metadata = match definition.kind {
            kind if kind.is_cohere() => true,
            ParakeetModelKind::TdtUltra => name == "Preprocessor.mlmodelc",
            _ => return path.exists(),
        };
        let nonempty = |path: &Path| path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0);
        if !name.ends_with(".mlmodelc") {
            return nonempty(&path);
        }
        [
            "analytics/coremldata.bin",
            "coremldata.bin",
            "model.mil",
            "weights/weight.bin",
        ]
        .iter()
        .all(|asset| nonempty(&path.join(asset)))
            && (!needs_metadata || nonempty(&path.join("metadata.json")))
    };
    definition
        .files
        .iter()
        .all(|file| complete(file.filename) || file.alternate.is_some_and(complete))
}

/// Which pinned Cohere generation is usable in one logical install directory.
/// The active manifest wins; a declared legacy manifest is still complete.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(super) fn cohere_pin_install(
    model_dir: &Path,
    definition: &ParakeetModelDefinition,
) -> CoherePinInstall {
    let Some(pin) = definition.pin else {
        return CoherePinInstall::Missing;
    };
    let resolve_large_files = definition
        .legacy_pin
        .is_some_and(|legacy| needs_large_file_resolution(pin, legacy));
    if pin_matches(model_dir, pin, resolve_large_files) {
        return CoherePinInstall::Current;
    }
    if definition
        .legacy_pin
        .is_some_and(|legacy| pin_matches(model_dir, legacy, resolve_large_files))
    {
        return CoherePinInstall::Earlier;
    }
    CoherePinInstall::Missing
}

/// Whether two generations have the same file layout and sizes, differ only
/// in large-file digests, and therefore cannot be resolved by the catalog's
/// small-file hash pass. This stays false for every different-size or
/// different-small-file generation, so ordinary catalog refreshes never read
/// multi-hundred-megabyte weights.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn needs_large_file_resolution(pin: ParakeetModelPin, legacy: ParakeetModelPin) -> bool {
    if pin.files.len() != legacy.files.len() {
        return false;
    }
    let mut large_digest_differs = false;
    for file in pin.files {
        let Some(other) = legacy
            .files
            .iter()
            .find(|other| other.filename == file.filename)
        else {
            return false;
        };
        if file.size != other.size {
            return false;
        }
        if file.sha256 == other.sha256 {
            continue;
        }
        if file.size <= CATALOG_HASH_MAX_BYTES {
            return false;
        }
        large_digest_differs = true;
    }
    large_digest_differs
}

/// Bytes offered when an already-inspected directory holds only an earlier
/// verified generation.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn cohere_update_size_for_install(
    install: CoherePinInstall,
    definition: &ParakeetModelDefinition,
) -> Option<u64> {
    if !definition.kind.is_cohere()
        || definition.legacy_pin.is_none()
        || install != CoherePinInstall::Earlier
    {
        return None;
    }
    definition
        .pin
        .map(|pin| pin.files.iter().map(|file| file.size).sum())
}

/// Bytes on disk for the Cohere generation that is actually installed; the
/// catalog estimate only stands in when nothing is installed.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn cohere_installed_size_for_install(
    install: CoherePinInstall,
    definition: &ParakeetModelDefinition,
) -> u64 {
    let files = match install {
        CoherePinInstall::Current => definition.pin.map(|pin| pin.files),
        CoherePinInstall::Earlier => definition.legacy_pin.map(|pin| pin.files),
        CoherePinInstall::Missing => None,
    };
    files.map_or(definition.estimated_size, |files| {
        files.iter().map(|file| file.size).sum()
    })
}

/// Bytes offered when the directory holds only an earlier verified generation.
/// Models without a declared legacy pin have nothing to update from and keep
/// reporting `None`.
#[cfg(all(test, not(all(target_os = "windows", target_arch = "x86_64"))))]
pub(super) fn cohere_update_size(
    model_dir: &Path,
    definition: &ParakeetModelDefinition,
) -> Option<u64> {
    if !definition.kind.is_cohere() || definition.legacy_pin.is_none() {
        return None;
    }
    cohere_update_size_for_install(cohere_pin_install(model_dir, definition), definition)
}

/// A non-hidden top-level entry outside the pinned tree. FluidAudio 0.18.8
/// probes newer encoder and decoder bundles by name, so an unverified sibling
/// bundle is load-bearing even when every pinned file is intact. Hidden cache
/// bookkeeping such as `.fluidaudio-revision` and `.voicetypr-revision` is not
/// a model input and does not make the directory ambiguous.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) fn cohere_unexpected_top_level_entry(
    model_dir: &Path,
    pin: ParakeetModelPin,
) -> std::io::Result<Option<String>> {
    let entries = std::fs::read_dir(model_dir)?;
    let mut allowed = Vec::with_capacity(pin.files.len());
    for file in pin.files {
        if let Some(top_level) = file.filename.split('/').next() {
            if !allowed.contains(&top_level) {
                allowed.push(top_level);
            }
        }
    }
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || allowed.iter().any(|allowed| *allowed == name) {
            continue;
        }
        return Ok(Some(name));
    }
    Ok(None)
}

/// Small-to-medium required v5 bundle weights that must always be SHA-256
/// verified in catalog checks (even above the 4 MiB threshold or with a
/// matching revision marker) so Rust never reports a same-size corrupted
/// cross-KV dependency as downloaded when Swift will reject it on load.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn must_hash_file(file: &crate::parakeet::pins::ParakeetPinnedFile) -> bool {
    file.filename == "cohere_cross_kv.mlmodelc/weights/weight.bin"
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn pin_matches(model_dir: &Path, pin: ParakeetModelPin, hash_large_files: bool) -> bool {
    if !matches!(cohere_unexpected_top_level_entry(model_dir, pin), Ok(None)) {
        return false;
    }
    let shape_matches = pin
        .files
        .iter()
        .all(|file| pinned_file_shape_matches(&model_dir.join(file.filename), file));
    // The revision marker is only a positive fast path for the catalog. A
    // missing or stale marker never vetoes byte evidence: small and key files
    // are then hashed. Required cross-KV weights are always hashed even when
    // the marker matches. Large weights stay size-exact except when two
    // declared generations need their digests to resolve which one is installed.
    if std::fs::read_to_string(model_dir.join(COHERE_REVISION_MARKER))
        .is_ok_and(|marker| marker.trim() == pin.revision)
        && shape_matches
    {
        return pin
            .files
            .iter()
            .filter(|file| must_hash_file(file))
            .all(|file| pinned_file_matches(&model_dir.join(file.filename), file, true));
    }
    pin.files
        .iter()
        .all(|file| pinned_file_matches(&model_dir.join(file.filename), file, hash_large_files))
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn pinned_file_shape_matches(
    path: &Path,
    file: &crate::parakeet::pins::ParakeetPinnedFile,
) -> bool {
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == file.size)
}

#[cfg(all(unix, not(all(target_os = "windows", target_arch = "x86_64"))))]
fn unix_ctime(metadata: &std::fs::Metadata) -> Option<SystemTime> {
    use std::os::unix::fs::MetadataExt;
    let secs = u64::try_from(metadata.ctime()).ok()?;
    let nanos = u32::try_from(metadata.ctime_nsec()).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn settled_file_stamp(
    path: &Path,
    metadata: &std::fs::Metadata,
    now: SystemTime,
) -> Option<VerifiedFileStamp> {
    let modified = metadata.modified().ok()?;
    if now.duration_since(modified).ok()? < HASH_CACHE_SETTLE_TIME {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let ctime = unix_ctime(metadata)?;
        if now.duration_since(ctime).ok()? < HASH_CACHE_SETTLE_TIME {
            return None;
        }
        Some(VerifiedFileStamp {
            path: path.to_path_buf(),
            size: metadata.len(),
            modified,
            dev: metadata.dev(),
            ino: metadata.ino(),
            ctime: metadata.ctime(),
            ctime_nsec: metadata.ctime_nsec(),
        })
    }
    #[cfg(not(unix))]
    {
        Some(VerifiedFileStamp {
            path: path.to_path_buf(),
            size: metadata.len(),
            modified,
        })
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn hash_file_sha256(path: &Path) -> Option<String> {
    let mut open = std::fs::File::open(path).ok()?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 1024 * 1024];
    loop {
        match open.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => hash.update(&buffer[..read]),
            Err(_) => return None,
        }
    }
    Some(hex::encode(hash.finalize()))
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn hash_file_sha256_cached_with(
    path: &Path,
    metadata: &std::fs::Metadata,
    now: SystemTime,
    compute: impl FnOnce(&Path) -> Option<String>,
) -> Option<String> {
    let stamp = settled_file_stamp(path, metadata, now);
    if let Some(ref stamp) = stamp {
        let cache = VERIFIED_FILE_HASHES
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(digest) = cache.get(stamp) {
            return Some(digest.clone());
        }
    }
    let digest = compute(path)?;
    if let Some(stamp) = stamp {
        if let Ok(after) = path.metadata() {
            if settled_file_stamp(path, &after, now).as_ref() == Some(&stamp) {
                let mut cache = VERIFIED_FILE_HASHES
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if cache.len() >= HASH_CACHE_MAX_ENTRIES {
                    cache.clear();
                }
                cache.insert(stamp, digest.clone());
            }
        }
    }
    Some(digest)
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn pinned_file_matches(
    path: &Path,
    file: &crate::parakeet::pins::ParakeetPinnedFile,
    hash_large_files: bool,
) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() || metadata.len() != file.size {
        return false;
    }
    if file.size > CATALOG_HASH_MAX_BYTES && !hash_large_files && !must_hash_file(file) {
        return true;
    }
    hash_file_sha256_cached_with(path, &metadata, SystemTime::now(), hash_file_sha256)
        .is_some_and(|digest| digest == file.sha256)
}

#[cfg(all(test, not(all(target_os = "windows", target_arch = "x86_64"))))]
pub(super) fn hash_file_cached_for_test(
    path: &Path,
    now: SystemTime,
    compute: impl FnOnce(&Path) -> Option<String>,
) -> Option<String> {
    let metadata = path.metadata().ok()?;
    hash_file_sha256_cached_with(path, &metadata, now, compute)
}

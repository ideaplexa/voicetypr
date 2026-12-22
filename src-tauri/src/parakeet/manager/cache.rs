use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::parakeet::models::{ParakeetModelDefinition, ParakeetModelKind};
use crate::parakeet::pins::ParakeetModelPin;

const COHERE_REVISION_MARKER: &str = ".voicetypr-revision";
// Hash the small manifest files on catalog refreshes, but never re-read a
// multi-hundred-megabyte weight file just to render the model list. Large
// files are still byte-size exact here and SHA-256 verified by the sidecar
// before Core ML opens them.
const CATALOG_HASH_MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CoherePinInstall {
    Current,
    Earlier,
    Missing,
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(super) fn fluid_audio_model_dir(home: &Path, definition: &ParakeetModelDefinition) -> PathBuf {
    home.join("Library/Application Support/FluidAudio/Models")
        .join(definition.cache_subdir)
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
    if pin_matches(model_dir, pin) {
        return CoherePinInstall::Current;
    }
    if definition
        .legacy_pin
        .is_some_and(|legacy| pin_matches(model_dir, legacy))
    {
        return CoherePinInstall::Earlier;
    }
    CoherePinInstall::Missing
}

/// Bytes offered when the directory holds only an earlier verified generation.
/// Until a legacy pin is declared there is nothing to update from, so macOS
/// keeps reporting `None` exactly as before this slice.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(super) fn cohere_update_size(
    model_dir: &Path,
    definition: &ParakeetModelDefinition,
) -> Option<u64> {
    if !definition.kind.is_cohere() || definition.legacy_pin.is_none() {
        return None;
    }
    if cohere_pin_install(model_dir, definition) != CoherePinInstall::Earlier {
        return None;
    }
    definition
        .pin
        .map(|pin| pin.files.iter().map(|file| file.size).sum())
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn pin_matches(model_dir: &Path, pin: ParakeetModelPin) -> bool {
    if let Ok(marker) = std::fs::read_to_string(model_dir.join(COHERE_REVISION_MARKER)) {
        if marker.trim() != pin.revision {
            return false;
        }
    }
    pin.files
        .iter()
        .all(|file| pinned_file_matches(&model_dir.join(file.filename), file))
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn pinned_file_matches(path: &Path, file: &crate::parakeet::pins::ParakeetPinnedFile) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() || metadata.len() != file.size {
        return false;
    }
    if file.size > CATALOG_HASH_MAX_BYTES {
        return true;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    hex::encode(Sha256::digest(bytes)) == file.sha256
}

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use crate::parakeet::models::{ParakeetModelDefinition, AVAILABLE_MODELS};
use crate::parakeet::pins::{ParakeetModelPin, ParakeetPinnedFile};

use super::cache::{
    cohere_unexpected_top_level_entry, fluid_audio_model_dir, fluid_audio_models_root,
};

/// Forced Cohere downloads may wait for the sidecar slot before the child
/// starts writing. Admission-time recovery is the writer side of this lock,
/// so it cannot overlap any part of a queued or running download. The cancel
/// path bypasses the lock only after its child has been killed and reaped.
static COHERE_DOWNLOADS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

pub(crate) async fn begin_cohere_download() -> tokio::sync::RwLockReadGuard<'static, ()> {
    COHERE_DOWNLOADS.read().await
}

fn is_pending_load_marker(contents: &str) -> bool {
    contents == "voicetypr-v1" || contents.starts_with("voicetypr-v1:")
}

/// Best-effort admission-time recovery for a pinned Cohere install. It stays
/// closed from the time a forced download is queued until that download's
/// terminal cleanup has run; the cancel path has a separate entry point that
/// runs only after the child is reaped.
pub(crate) fn recover_before_admission(
    definition: &ParakeetModelDefinition,
) -> Result<bool, String> {
    let Ok(_excluded) = COHERE_DOWNLOADS.try_write() else {
        return Ok(false);
    };
    recover_admission(definition)
}

fn recover_admission(definition: &ParakeetModelDefinition) -> Result<bool, String> {
    if !definition.kind.is_cohere() || definition.pin.is_none() {
        return Ok(false);
    }
    let Some(home) = dirs::home_dir() else {
        return Ok(false);
    };
    recover_cohere_transactions(
        &fluid_audio_models_root(&home),
        &fluid_audio_model_dir(&home, definition),
        definition,
    )
}

/// Cleanup for a cancelled forced download. `sidecar_process` calls this only
/// after the exact child that owned the download has been killed and reaped;
/// running it while that child can still write would race the transaction.
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(crate) fn recover_after_confirmed_download_cancel(model_id: &str) {
    let Some(definition) = AVAILABLE_MODELS
        .iter()
        .find(|definition| definition.id == model_id)
    else {
        return;
    };
    if let Err(error) = recover_admission(definition) {
        log::warn!(
            "Cohere transaction recovery after download cancellation failed for {}: {}",
            definition.id,
            error
        );
    }
}

/// Reap disposable staging siblings and restore the newest backup that fully
/// verifies against either the current or legacy pinned manifest. Backup
/// deletion is strictly ordered behind a verified active tree; an unverified
/// backup or active tree is preserved rather than destroying the user's last
/// potentially working copy.
pub(crate) fn recover_cohere_transactions(
    models_root: &Path,
    model_dir: &Path,
    definition: &ParakeetModelDefinition,
) -> Result<bool, String> {
    if definition.pin.is_none() {
        return Ok(false);
    }
    let root_canonical = match models_root.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("cannot inspect the Cohere model root".to_string()),
    };
    let Some(parent) = model_dir.parent() else {
        return Err("Cohere model directory is outside its managed root".to_string());
    };
    let parent_canonical = match parent.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("cannot inspect the Cohere model directory".to_string()),
    };
    if !parent_canonical.starts_with(&root_canonical) {
        return Err("Cohere model directory is outside its managed root".to_string());
    }
    let Some(leaf) = model_dir.file_name() else {
        return Err("Cohere model directory is outside its managed root".to_string());
    };
    let active = parent_canonical.join(leaf);
    ensure_inside_root(&active, &root_canonical)?;

    let entries = match fs::read_dir(&parent_canonical) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("cannot inspect Cohere transaction artifacts".to_string()),
    };
    let staging_prefix = format!("{}.staging-", leaf.to_string_lossy());
    let backup_prefix = format!("{}.old-", leaf.to_string_lossy());
    let mut staging = Vec::new();
    let mut backups = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| "cannot inspect Cohere transaction artifacts".to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let file_type = entry
            .file_type()
            .map_err(|_| "cannot inspect Cohere transaction artifacts".to_string())?;
        if name.starts_with(&staging_prefix) {
            staging.push(entry.path());
        } else if name.starts_with(&backup_prefix) && file_type.is_dir() {
            let modified = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            backups.push(Backup {
                path: entry.path(),
                modified,
            });
        }
    }
    // Swift publishes verified bytes before Core ML warms at the final path.
    // A kill before it removes this marker must roll back, even on first install.
    let pending = active.join("voicetypr-load-pending");
    let interrupted = fs::read_to_string(&pending)
        .map(|contents| is_pending_load_marker(&contents))
        .unwrap_or(false);
    if staging.is_empty() && backups.is_empty() && !interrupted {
        return Ok(false);
    }

    let mut changed = false;
    if interrupted {
        remove_managed_path(&active)?;
        changed = true;
    }
    for directory in staging {
        ensure_inside_root(&directory, &root_canonical)?;
        remove_managed_path(&directory)?;
        changed = true;
    }

    backups.sort_by(|left, right| {
        right
            .modified
            .cmp(&left.modified)
            .then_with(|| right.path.cmp(&left.path))
    });

    match fs::symlink_metadata(&active) {
        Ok(metadata) if metadata.file_type().is_dir() => {
            if !verify_any_manifest(&active, definition) {
                return Ok(changed);
            }
            for backup in backups {
                if backup.path.exists() {
                    ensure_inside_root(&backup.path, &root_canonical)?;
                    remove_managed_path(&backup.path)?;
                    changed = true;
                }
            }
            return Ok(changed);
        }
        Ok(_) => {
            // A non-directory at the active path is ambiguous user state. Do
            // not delete it or sacrifice a backup around it.
            return Ok(changed);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("cannot inspect the active Cohere model".to_string()),
    }

    for backup in &backups {
        if !verify_any_manifest(&backup.path, definition) {
            continue;
        }
        ensure_inside_root(&backup.path, &root_canonical)?;
        fs::rename(&backup.path, &active)
            .map_err(|_| "cannot restore the previous Cohere model".to_string())?;
        if !verify_any_manifest(&active, definition) {
            let _ = fs::rename(&active, &backup.path);
            return Err("restored Cohere backup did not verify".to_string());
        }
        for remaining in backups
            .iter()
            .filter(|remaining| remaining.path != backup.path)
        {
            if remaining.path.exists() {
                ensure_inside_root(&remaining.path, &root_canonical)?;
                remove_managed_path(&remaining.path)?;
            }
        }
        return Ok(true);
    }

    // No backup proved intact. Preserve all of them: a corrupt newer backup
    // must never cause an older working generation to be destroyed.
    Ok(changed)
}

struct Backup {
    path: PathBuf,
    modified: SystemTime,
}

fn ensure_inside_root(path: &Path, root: &Path) -> Result<(), String> {
    if path == root || !path.starts_with(root) {
        return Err("Cohere transaction artifact escaped its managed root".to_string());
    }
    Ok(())
}

fn remove_managed_path(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => fs::remove_file(path)
            .map_err(|_| "cannot remove a Cohere transaction artifact".to_string()),
        Ok(metadata) if metadata.file_type().is_dir() => fs::remove_dir_all(path)
            .map_err(|_| "cannot remove a Cohere transaction artifact".to_string()),
        Ok(_) => Err("Cohere transaction artifact is not a directory".to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("cannot inspect a Cohere transaction artifact".to_string()),
    }
}

fn verify_any_manifest(directory: &Path, definition: &ParakeetModelDefinition) -> bool {
    definition
        .pin
        .is_some_and(|pin| verify_manifest(directory, pin))
        || definition
            .legacy_pin
            .is_some_and(|pin| verify_manifest(directory, pin))
}

fn verify_manifest(directory: &Path, pin: ParakeetModelPin) -> bool {
    if !matches!(cohere_unexpected_top_level_entry(directory, pin), Ok(None)) {
        return false;
    }
    pin.files
        .iter()
        .all(|file| verify_pinned_file(&directory.join(file.filename), file))
}

fn verify_pinned_file(path: &Path, pinned: &ParakeetPinnedFile) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    if !metadata.file_type().is_file() || metadata.len() != pinned.size {
        return false;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 1024 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => hash.update(&buffer[..read]),
            Err(_) => return false,
        }
    }
    hex::encode(hash.finalize()) == pinned.sha256
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parakeet::models::AVAILABLE_MODELS;
    use tempfile::TempDir;

    const CURRENT_PIN: ParakeetModelPin = ParakeetModelPin {
        revision: "test-current-revision",
        files: &[
            ParakeetPinnedFile {
                filename: "encoder.bin",
                size: 7,
                sha256: "97b0560280ed60a5a1eaa1bc45492543c8a986ad5a25b468c427eb83c3e88191",
            },
            ParakeetPinnedFile {
                filename: "vocab.json",
                size: 13,
                sha256: "825ca00d92566d9880fc9d3bf4174eaa5bc42bce604a69a757aa2b013c3e4f0e",
            },
        ],
    };

    const LEGACY_PIN: ParakeetModelPin = ParakeetModelPin {
        revision: "test-legacy-revision",
        files: &[
            ParakeetPinnedFile {
                filename: "encoder.bin",
                size: 6,
                sha256: "c49fea7425fa7f8699897a97c159c6690267d9003bb78c53fafa8fc15c325d84",
            },
            ParakeetPinnedFile {
                filename: "vocab.json",
                size: 12,
                sha256: "9e601841ef72d16960a4b38ca810a28d94e41f6c5f8371e4a10eab87c985b3a5",
            },
        ],
    };

    fn definition() -> ParakeetModelDefinition {
        let mut definition = AVAILABLE_MODELS
            .iter()
            .find(|model| model.id == "cohere-transcribe-2-nano-8bit")
            .expect("Cohere definition")
            .clone();
        definition.pin = Some(CURRENT_PIN);
        definition.legacy_pin = Some(LEGACY_PIN);
        definition
    }

    fn write_generation(directory: &Path, generation: &str) {
        fs::create_dir_all(directory).expect("generation directory");
        match generation {
            "current" => {
                fs::write(directory.join("encoder.bin"), b"current").expect("encoder");
                fs::write(directory.join("vocab.json"), b"current-vocab").expect("vocab");
            }
            "legacy" => {
                fs::write(directory.join("encoder.bin"), b"legacy").expect("encoder");
                fs::write(directory.join("vocab.json"), b"legacy-vocab").expect("vocab");
            }
            "corrupt-current" => {
                fs::write(directory.join("encoder.bin"), b"current!").expect("encoder");
                fs::write(directory.join("vocab.json"), b"current-vocab").expect("vocab");
            }
            _ => panic!("unknown generation"),
        }
    }

    fn layout() -> (TempDir, PathBuf, PathBuf) {
        let temp = TempDir::new().expect("temp dir");
        let root = temp.path().join("Models");
        let active = root.join("voicetypr/cohere/model");
        (temp, root, active)
    }

    #[test]
    fn interrupted_final_load_restores_previous_generation() {
        for marker in ["voicetypr-v1", "voicetypr-v1:tx-abc123"] {
            let (_temp, root, active) = layout();
            write_generation(&active, "current");
            fs::write(active.join("voicetypr-load-pending"), marker).unwrap();
            write_generation(&active.with_file_name("model.old-before"), "legacy");
            assert!(recover_cohere_transactions(&root, &active, &definition()).unwrap());
            assert_eq!(fs::read(active.join("encoder.bin")).unwrap(), b"legacy");
        }
    }

    #[test]
    fn cancelled_initial_download_staging_is_reaped() {
        let (_temp, root, active) = layout();
        let parent = active.parent().expect("active parent");
        fs::create_dir_all(parent).expect("parent");
        let staging = parent.join("model.staging-cancelled");
        write_generation(&staging.join("model"), "current");
        fs::write(staging.join("partial.bin"), b"partial").expect("partial");

        let changed = recover_cohere_transactions(&root, &active, &definition()).expect("recovery");

        assert!(changed);
        assert!(!staging.exists());
        assert!(!active.exists());
    }

    #[test]
    fn interrupted_swap_restores_verified_older_backup_before_deleting_corrupt_newer_one() {
        let (_temp, root, active) = layout();
        let parent = active.parent().expect("active parent");
        fs::create_dir_all(parent).expect("parent");
        let valid = parent.join("model.old-a-valid");
        write_generation(&valid, "legacy");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let corrupt = parent.join("model.old-z-corrupt");
        write_generation(&corrupt, "corrupt-current");

        let changed = recover_cohere_transactions(&root, &active, &definition()).expect("recovery");

        assert!(changed);
        assert_eq!(
            fs::read(active.join("encoder.bin")).expect("encoder"),
            b"legacy"
        );
        assert_eq!(
            fs::read(active.join("vocab.json")).expect("vocab"),
            b"legacy-vocab"
        );
        assert!(!valid.exists());
        assert!(!corrupt.exists());
    }

    #[test]
    fn interrupted_swap_preserves_all_backups_when_none_verify() {
        let (_temp, root, active) = layout();
        let parent = active.parent().expect("active parent");
        fs::create_dir_all(parent).expect("parent");
        let corrupt = parent.join("model.old-corrupt");
        write_generation(&corrupt, "corrupt-current");

        recover_cohere_transactions(&root, &active, &definition()).expect("recovery");

        assert!(!active.exists());
        assert!(corrupt.exists());
    }

    #[test]
    fn rogue_top_level_bundle_makes_active_and_backup_unverified_without_deletion() {
        let (_temp, root, active) = layout();
        write_generation(&active, "current");
        let rogue = active.join("cohere_encoder_v3.mlmodelc");
        fs::create_dir_all(&rogue).expect("rogue bundle");
        fs::write(rogue.join("model.mil"), b"rogue").expect("rogue file");
        let parent = active.parent().expect("active parent");
        let backup = parent.join("model.old-valid");
        write_generation(&backup, "legacy");

        let changed = recover_cohere_transactions(&root, &active, &definition()).expect("recovery");

        assert!(!changed);
        assert!(rogue.join("model.mil").exists());
        assert!(backup.exists());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_active_dir_fails_closed_and_preserves_valid_backup() {
        use std::os::unix::fs::PermissionsExt;

        let (_temp, root, active) = layout();
        write_generation(&active, "current");
        let parent = active.parent().expect("active parent");
        let backup = parent.join("model.old-valid");
        write_generation(&backup, "legacy");

        // Execute-only directory: pinned files inside remain readable by name,
        // while `read_dir` fails with EACCES. Recovery must fail closed and
        // preserve the backup instead of treating enumeration failure as clean.
        fs::set_permissions(&active, fs::Permissions::from_mode(0o111)).expect("chmod 0111");
        let check_err = cohere_unexpected_top_level_entry(&active, definition().pin.unwrap());
        let recovered = recover_cohere_transactions(&root, &active, &definition());
        fs::set_permissions(&active, fs::Permissions::from_mode(0o755)).expect("restore 0755");

        // Skip only if running as root where mode 0111 still allows read_dir.
        if check_err.is_err() {
            assert!(!recovered.expect("recovery"));
            assert!(backup.exists());
        }
    }
}

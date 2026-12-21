use std::path::Path;
use std::time::Duration;

use sysinfo::Disks;
use tokio::fs;

use super::types::{model_directory, Manifest, ModelFile, MARKER};

// A backup's marker was written only after its files were verified. An older
// revision may have different file sizes, so do not compare it to today's pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Inspection {
    Committed,
    Uncommitted,
    Unknown,
}

fn inspect_marker(directory: &Path) -> Result<Option<String>, ()> {
    match std::fs::read_to_string(directory.join(MARKER)) {
        Ok(revision) => Ok(Some(revision)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

fn inspect_entry_exists(path: &Path) -> Result<bool, ()> {
    match path.metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(()),
    }
}

fn inspect_file(directory: &Path, file: &ModelFile, exact_size: bool) -> Inspection {
    match directory.join(file.name).metadata() {
        Ok(metadata)
            if metadata.is_file()
                && (!exact_size || metadata.len() == file.size)
                && metadata.len() > 0 =>
        {
            Inspection::Committed
        }
        Ok(_) => Inspection::Uncommitted,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Inspection::Uncommitted,
        Err(_) => Inspection::Unknown,
    }
}

fn is_committed_backup(directory: &Path, manifest: &Manifest<'_>) -> Inspection {
    let revision = match inspect_marker(directory) {
        Ok(Some(revision)) => revision,
        Ok(None) => return Inspection::Uncommitted,
        Err(()) => return Inspection::Unknown,
    };
    if revision.is_empty() || revision.chars().any(char::is_whitespace) {
        return Inspection::Uncommitted;
    }
    // Published revisions are Hugging Face commit hashes. A stray marker is
    // not enough to make an uncommitted backup recoverable.
    if revision != manifest.revision
        && (revision.len() != 40 || !revision.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Inspection::Uncommitted;
    }
    let mut result = Inspection::Committed;
    for file in manifest.files {
        match inspect_file(directory, file, revision == manifest.revision) {
            Inspection::Unknown => result = Inspection::Unknown,
            Inspection::Uncommitted if result != Inspection::Unknown => {
                result = Inspection::Uncommitted;
            }
            _ => {}
        }
    }
    result
}

pub(crate) fn available_space(parent: &Path, label: &str) -> Result<u64, String> {
    let canonical = parent
        .canonicalize()
        .map_err(|_| format!("Cannot check free disk space for the {label} model directory"))?;
    // Windows canonical paths may carry a verbatim `\\?\` prefix while
    // sysinfo reports drive mount points as ordinary `C:\` paths.
    #[cfg(windows)]
    let canonical_match = canonical
        .to_string_lossy()
        .trim_start_matches("\\\\?\\")
        .to_ascii_lowercase();
    Disks::new_with_refreshed_list()
        .list()
        .iter()
        .filter(|disk| {
            #[cfg(windows)]
            {
                let mount = disk.mount_point().to_string_lossy().to_ascii_lowercase();
                canonical_match.starts_with(mount.as_str())
            }
            #[cfg(not(windows))]
            {
                canonical.starts_with(disk.mount_point())
            }
        })
        .max_by_key(|disk| disk.mount_point().components().count())
        .map(|disk| disk.available_space())
        .ok_or_else(|| format!("Cannot check free disk space for the {label} model directory"))
}

pub(super) async fn remove_directory(
    path: &Path,
    label: &str,
    purpose: &str,
) -> Result<(), String> {
    for attempt in 0..3 {
        match fs::remove_dir_all(path).await {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if attempt < 2 => {
                tokio::time::sleep(Duration::from_millis(50 * (attempt + 1))).await;
            }
            Err(_) => {
                return Err(format!(
                    "Cannot remove the {label} {purpose}. Close programs using the model files and try again."
                ));
            }
        }
    }
    unreachable!()
}

pub(crate) async fn reclaim_transactions(
    root: &Path,
    manifest: &Manifest<'_>,
) -> Result<bool, String> {
    let label = manifest.label;
    let destination = model_directory(root, manifest.model);
    let mut entries = fs::read_dir(root)
        .await
        .map_err(|_| format!("Cannot inspect the {label} model directory"))?;
    let staging_prefix = format!(".staging-{}-", manifest.model);
    let replaced_prefix = format!(".replaced-{}-", manifest.model);
    let mut staging = Vec::new();
    let mut backups = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|_| format!("Cannot inspect the {label} model directory"))?
    {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&staging_prefix) {
            staging.push(entry.path());
        } else if name.starts_with(&replaced_prefix) {
            backups.push(entry.path());
        }
    }
    // A marker is the publication point. Never replace a committed destination.
    let destination_state = match inspect_marker(&destination) {
        Ok(Some(_)) => Inspection::Committed,
        Ok(None) => Inspection::Uncommitted,
        Err(()) => Inspection::Unknown,
    };
    backups.sort();
    let inspections: Vec<_> = backups
        .iter()
        .map(|path| is_committed_backup(path, manifest))
        .collect();
    let destination_exists = inspect_entry_exists(&destination);
    if destination_state == Inspection::Unknown
        || destination_exists.is_err()
        || inspections.contains(&Inspection::Unknown)
    {
        log::warn!(
            "{label} recovery could not inspect a transaction; preserving it for the next start"
        );
        return Ok(false);
    }
    let mut changed = false;
    for path in staging {
        remove_directory(&path, label, "leftover download transaction").await?;
        changed = true;
    }
    if destination_state == Inspection::Uncommitted {
        let backup = backups
            .iter()
            .zip(&inspections)
            .rev()
            .find(|(_, state)| **state == Inspection::Committed)
            .map(|(path, _)| path);
        if destination_exists == Ok(true) {
            remove_directory(&destination, label, "uncommitted model").await?;
            changed = true;
        }
        if let Some(backup) = backup {
            fs::rename(backup, &destination).await.map_err(|_| {
                format!("Cannot restore the previous {label} model. Try downloading again.")
            })?;
            changed = true;
        }
    }
    for path in backups {
        match inspect_entry_exists(&path) {
            Ok(true) => {
                remove_directory(&path, label, "leftover download transaction").await?;
                changed = true;
            }
            Ok(false) => {}
            Err(()) => log::warn!("{label} recovery could not inspect a transaction; preserving it for the next start"),
        }
    }
    Ok(changed)
}

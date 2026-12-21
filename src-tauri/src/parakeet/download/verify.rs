use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};
use tokio::fs;

use super::types::{is_downloaded, Manifest, ModelFile, MARKER};

/// Full SHA-256 verification of one pinned file set. Unlike
/// [`verify_installed`], this does not require a committed revision marker,
/// which lets delivery promote a manually copied install only after every
/// byte verifies.
pub(crate) async fn verify_files(
    directory: &Path,
    files: &[ModelFile],
    cancel: Option<&AtomicBool>,
) -> bool {
    use tokio::io::AsyncReadExt;

    if !fs::symlink_metadata(directory)
        .await
        .is_ok_and(|meta| meta.is_dir())
    {
        return false;
    }
    let mut buffer = vec![0; 128 * 1024];
    for file in files {
        let path = directory.join(file.name);
        if !fs::symlink_metadata(&path)
            .await
            .is_ok_and(|meta| meta.is_file())
        {
            return false;
        }
        let Ok(input) = fs::File::open(path).await else {
            return false;
        };
        let mut input = input.take(file.size.saturating_add(1));
        let mut hash = Sha256::new();
        let mut length = 0;
        loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                return false;
            }
            match input.read(&mut buffer).await {
                Ok(0) => break,
                Ok(n) => {
                    length += n as u64;
                    hash.update(&buffer[..n]);
                }
                Err(_) => return false,
            }
        }
        if length != file.size || format!("{:x}", hash.finalize()) != file.sha256 {
            return false;
        }
    }
    true
}

pub(crate) async fn verify_installed(
    directory: &Path,
    manifest: &Manifest<'_>,
    cancel: Option<&AtomicBool>,
) -> bool {
    if !fs::symlink_metadata(directory.join(MARKER))
        .await
        .is_ok_and(|meta| meta.is_file())
        || !is_downloaded(directory, manifest.revision, manifest.files)
    {
        return false;
    }
    verify_files(directory, manifest.files, cancel).await
}

//! Transactional, platform-neutral model download: files pinned by size and
//! SHA-256, staged beside the model folder, published by a marker, and
//! recovered after an interrupted run.
#![cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    allow(dead_code)
)]

mod recovery;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
mod transaction;
mod types;
mod verify;

pub(crate) use recovery::{available_space, reclaim_transactions};
pub use transaction::{delete, download, DownloadRequest};
pub(crate) use transaction::{delete_locked, download_verified, download_verified_with_unload};
#[cfg(test)]
pub(crate) use transaction::{download_with_hook, PublishPoint};
pub use types::{is_downloaded, model_directory, total_size, Manifest, ModelFile, Published};
pub(crate) use types::{MARKER, STALL};
pub(crate) use verify::{verify_files, verify_installed};

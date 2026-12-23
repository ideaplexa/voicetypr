//! Immutable Cohere Core ML generation manifests shared by the macOS catalog
//! cache checks. The Swift sidecar is the authority at load time; these sizes
//! and digests let Rust distinguish a current install from an earlier verified
//! generation without treating either one as missing. Keep this module tree in
//! exact sync with `sidecar/parakeet-swift/Sources/CohereModelStore.swift`.

mod full;
mod nano;
mod nano_legacy;

pub(crate) use full::COHERE_FULL_F16_PIN;
pub(crate) use nano::{COHERE_NANO_F16_PIN, COHERE_NANO_Q8_PIN};
pub(crate) use nano_legacy::{COHERE_NANO_F16_LEGACY_PIN, COHERE_NANO_Q8_LEGACY_PIN};

/// One byte-exact file in an immutable Core ML generation.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct ParakeetPinnedFile {
    pub filename: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// A Cohere generation pinned to one immutable Hugging Face revision.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct ParakeetModelPin {
    pub revision: &'static str,
    pub files: &'static [ParakeetPinnedFile],
}

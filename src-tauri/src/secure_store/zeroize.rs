//! Minimal volatile zeroization helpers for key material and plaintext buffers.

use std::ops::{Deref, DerefMut};
use std::ptr;
use std::sync::atomic::{compiler_fence, Ordering};

/// Overwrites every byte in `bytes` with zero using volatile writes and a
/// compiler fence so the optimizer cannot elide the scrub.
pub(super) fn zeroize_slice(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, writable reference to a `u8`.
        unsafe {
            ptr::write_volatile(byte, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// A 256-bit key buffer that scrubs itself on drop.
#[derive(Clone)]
pub(super) struct ZeroizingKey([u8; 32]);

impl ZeroizingKey {
    pub(super) fn zeroed() -> Self {
        Self([0u8; 32])
    }

    #[cfg(test)]
    pub(super) fn new(mut bytes: [u8; 32]) -> Self {
        let key = Self(bytes);
        zeroize_slice(&mut bytes);
        key
    }

    pub(super) fn generate_random() -> Self {
        use rand::{rngs::OsRng, RngCore};
        let mut key = Self::zeroed();
        OsRng.fill_bytes(&mut key.0);
        key
    }

    pub(super) fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub(super) fn as_mut_bytes(&mut self) -> &mut [u8; 32] {
        &mut self.0
    }
}

impl Drop for ZeroizingKey {
    fn drop(&mut self) {
        zeroize_slice(&mut self.0);
    }
}

/// Heap byte buffer that scrubs its backing memory on drop.
pub(super) struct ZeroizingBytes(Vec<u8>);

impl ZeroizingBytes {
    pub(super) fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub(super) fn into_string(mut self) -> Result<String, String> {
        let result = std::str::from_utf8(&self.0)
            .map(str::to_owned)
            .map_err(|_| "Invalid UTF-8 in decrypted value".to_string());
        zeroize_slice(&mut self.0);
        result
    }
}

impl Deref for ZeroizingBytes {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for ZeroizingBytes {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for ZeroizingBytes {
    fn drop(&mut self) {
        zeroize_slice(&mut self.0);
    }
}

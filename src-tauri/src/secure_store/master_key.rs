//! OS-protected 256-bit v2 master key storage for `secure.dat`.
//!
//! - macOS & Linux (non-test): zero-prompt, hardware-bound Split-Secret key:
//!   a random 32-byte CSPRNG pepper is stored in a `0600` file
//!   (`secure-master-key.bin`) beside `secure.dat` (and excluded from macOS
//!   Time Machine backups via `com.apple.metadata:com_apple_backup_excludeItem`),
//!   and the 256-bit AES-GCM master key is derived via
//!   `HMAC-SHA256(key = pepper, msg = "voicetypr-secure-store-v2:" || device_hash)`.
//!   Neither a leak of `device_hash` nor a cross-machine/backup copy alone
//!   can recover the master key, and macOS never triggers Login Keychain prompts
//!   on dev rebuilds or auto-updates.
//! - Windows (non-test): silent user-bound DPAPI-protected random 32-byte key
//!   file (`secure-master-key.dpapi`) beside `secure.dat`.
//! - Tests (`#[cfg(test)]`): deterministic in-memory test key (plus injectable
//!   per-thread override) so tests never touch the developer's disk or DPAPI
//!   user profile.

#[cfg(any(not(target_os = "windows"), test))]
use super::zeroize::zeroize_slice;
use super::zeroize::{ZeroizingBytes, ZeroizingKey};
#[cfg(not(test))]
use once_cell::sync::OnceCell;
#[cfg(any(not(target_os = "windows"), test))]
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;

#[cfg(not(test))]
static V2_MASTER_KEY: OnceCell<ZeroizingKey> = OnceCell::new();

#[cfg(all(target_os = "windows", not(test)))]
const WINDOWS_MASTER_KEY_FILE: &str = "secure-master-key.dpapi";

#[cfg(all(not(target_os = "windows"), not(test)))]
const UNIX_MASTER_KEY_FILE: &str = "secure-master-key.bin";

#[cfg(any(not(target_os = "windows"), test))]
const SPLIT_SECRET_DOMAIN: &[u8] = b"voicetypr-secure-store-v2:";

/// Binary plist encoding of `"com.apple.backupd"` for macOS's
/// `com.apple.metadata:com_apple_backup_excludeItem` xattr.
#[cfg(target_os = "macos")]
pub(super) const MACOS_BACKUP_EXCLUDE_XATTR: &str =
    "com.apple.metadata:com_apple_backup_excludeItem";
#[cfg(target_os = "macos")]
pub(super) const MACOS_BACKUP_EXCLUDE_BPLIST: &[u8] = b"bplist00_\x10\x11com.apple.backupd\x08\x00\x00\x00\x00\x00\x00\x01\x01\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x1c";

#[cfg(test)]
const DEFAULT_TEST_V2_KEY: [u8; 32] = [
    0x5A, 0xA5, 0x3C, 0xC3, 0x19, 0x91, 0x7E, 0xE7, 0x42, 0x24, 0x8B, 0xB8, 0x6D, 0xD6, 0x0F, 0xF0,
    0x93, 0x39, 0xB4, 0x4B, 0x27, 0x72, 0xE1, 0x1E, 0x55, 0xAA, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC,
];

#[cfg(test)]
std::thread_local! {
    /// Per-thread override for tests:
    /// - `None` => use `DEFAULT_TEST_V2_KEY` (when initialized)
    /// - `Some(Some(key))` => use injected `key`
    /// - `Some(None)` => simulate unavailable v2 master key
    static TEST_KEY_OVERRIDE: std::cell::RefCell<Option<Option<[u8; 32]>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
static TEST_KEY_INITIALIZED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Run `f` with an injected test v2 master key (`Some(key)`) or simulating a
/// transiently unavailable master key (`None`). Strictly thread-local so
/// parallel tests never interfere with each other.
#[cfg(test)]
pub(super) fn with_test_master_key<T>(key: Option<[u8; 32]>, f: impl FnOnce() -> T) -> T {
    struct ResetGuard(Option<Option<[u8; 32]>>);
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            TEST_KEY_OVERRIDE.with(|cell| {
                *cell.borrow_mut() = self.0.take();
            });
        }
    }
    let previous = TEST_KEY_OVERRIDE.with(|cell| cell.replace(Some(key)));
    let _guard = ResetGuard(previous);
    f()
}

/// Derives the 256-bit Split-Secret v2 master key via standard RFC 2104
/// `HMAC-SHA256(key = pepper, msg = "voicetypr-secure-store-v2:" || device_hash)`.
///
/// Without the 256-bit random pepper, knowledge of `device_hash` reveals zero
/// bits of the master key; without this machine's hardware identity, a copied
/// pepper file alone cannot decrypt `secure.dat`.
#[cfg(any(not(target_os = "windows"), test))]
pub(super) fn derive_split_secret_key(
    pepper: &[u8; 32],
    device_hash: &str,
) -> Result<ZeroizingKey, String> {
    if device_hash.len() != 64 || !device_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid device hash for split-secret key derivation".to_string());
    }

    // RFC 2104 HMAC-SHA256 with a 32-byte key (<= 64-byte SHA-256 block size).
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= pepper[i];
        opad[i] ^= pepper[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(SPLIT_SECRET_DOMAIN);
    inner.update(device_hash.as_bytes());
    let mut inner_digest: [u8; 32] = inner.finalize().into();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let mut mac: [u8; 32] = outer.finalize().into();

    let mut key = ZeroizingKey::zeroed();
    key.as_mut_bytes().copy_from_slice(&mac);

    zeroize_slice(&mut ipad);
    zeroize_slice(&mut opad);
    zeroize_slice(&mut inner_digest);
    zeroize_slice(&mut mac);

    Ok(key)
}

/// Best-effort macOS Time Machine backup exclusion via
/// `com.apple.metadata:com_apple_backup_excludeItem`. Non-fatal if the
/// underlying filesystem does not support extended attributes.
#[cfg(target_os = "macos")]
pub(super) fn mark_excluded_from_backup(path: &Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return;
    };
    let Ok(c_name) = CString::new(MACOS_BACKUP_EXCLUDE_XATTR) else {
        return;
    };
    // SAFETY: `c_path` and `c_name` are valid NUL-terminated strings, and
    // `MACOS_BACKUP_EXCLUDE_BPLIST` is a valid static byte slice.
    let rc = unsafe {
        libc::setxattr(
            c_path.as_ptr(),
            c_name.as_ptr(),
            MACOS_BACKUP_EXCLUDE_BPLIST.as_ptr().cast(),
            MACOS_BACKUP_EXCLUDE_BPLIST.len(),
            0,
            0,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        log::debug!(
            "Could not set Time Machine exclusion xattr on master key file: {}",
            err
        );
    }
}

/// Platform-agnostic atomic `noclobber` keyfile persistence used by the
/// macOS/Linux split-secret pepper file and the Windows DPAPI key file, and
/// exercised directly by unit tests on all platforms.
pub(super) fn load_or_create_protected_keyfile(
    key_path: &Path,
    create_if_missing: bool,
    protect: impl Fn(&[u8]) -> Result<ZeroizingBytes, String>,
    unprotect: impl Fn(&[u8]) -> Result<ZeroizingBytes, String>,
) -> Result<Option<ZeroizingKey>, String> {
    let parse_existing = |bytes: &[u8]| -> Result<ZeroizingKey, String> {
        let plain = unprotect(bytes)?;
        if plain.len() != 32 {
            return Err(
                "Saved master key has an unexpected size; existing data was preserved".to_string(),
            );
        }
        let mut key = ZeroizingKey::zeroed();
        key.as_mut_bytes().copy_from_slice(&plain);
        Ok(key)
    };

    match std::fs::read(key_path) {
        Ok(bytes) => return parse_existing(&bytes).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(
                "Saved master key could not be read; existing data was preserved".to_string(),
            )
        }
    }

    if !create_if_missing {
        return Ok(None);
    }

    let key = ZeroizingKey::generate_random();
    let protected = protect(key.as_bytes())?;
    let directory = key_path
        .parent()
        .ok_or_else(|| "Master key directory is missing".to_string())?;
    std::fs::create_dir_all(directory)
        .map_err(|_| "Could not create master key directory".to_string())?;

    let mut temp_builder = tempfile::Builder::new();
    temp_builder.prefix(".secure-master-key.").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp_builder.permissions(std::fs::Permissions::from_mode(0o600));
    }
    let mut temporary = temp_builder
        .tempfile_in(directory)
        .map_err(|_| "Could not prepare master key file".to_string())?;

    temporary
        .write_all(&protected)
        .and_then(|_| temporary.as_file().sync_all())
        .map_err(|_| "Could not write master key file".to_string())?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = temporary
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600));
    }

    match temporary.persist_noclobber(key_path) {
        Ok(_) => {
            #[cfg(target_os = "macos")]
            mark_excluded_from_backup(key_path);
            #[cfg(unix)]
            if let Ok(dir) = std::fs::File::open(directory) {
                let _ = dir.sync_all();
            }
            Ok(Some(key))
        }
        Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
            // Another process created the keyfile first; read and use its key.
            let bytes = std::fs::read(key_path).map_err(|_| {
                "Saved master key could not be read after concurrent creation".to_string()
            })?;
            parse_existing(&bytes).map(Some)
        }
        Err(_) => Err("Could not persist master key; existing data was preserved".to_string()),
    }
}

/// Initialize the v2 master key during early startup (before `AppHandle` exists).
///
/// Strictly load-only on all platforms so read-only CLI inspection (such as
/// `voicetypr providers` calling `initialize_encryption_key`) never creates a
/// new persistent keyfile. Creation is deferred to writable startup
/// (`initialize_secure_store`) or the first v2 write (`ensure_for_dir`).
#[cfg(any(not(target_os = "windows"), test))]
pub(super) fn initialize_early() -> Result<bool, String> {
    #[cfg(test)]
    {
        TEST_KEY_INITIALIZED.store(true, std::sync::atomic::Ordering::Release);
        Ok(true)
    }

    #[cfg(all(not(target_os = "windows"), not(test)))]
    {
        Ok(V2_MASTER_KEY.get().is_some())
    }
}

/// Ensure the v2 master key is initialized for `dir` (creating the pepper/DPAPI
/// file if missing).
pub(super) fn ensure_for_dir(dir: Option<&Path>) -> Result<Option<ZeroizingKey>, String> {
    #[cfg(test)]
    {
        let _ = dir;
        Ok(current_test_key())
    }

    #[cfg(all(target_os = "windows", not(test)))]
    {
        if let Some(key) = V2_MASTER_KEY.get() {
            return Ok(Some(key.clone()));
        }
        let Some(directory) = dir else {
            return Ok(None);
        };
        let key_path = directory.join(WINDOWS_MASTER_KEY_FILE);
        match load_or_create_protected_keyfile(
            &key_path,
            true,
            |plain| super::windows_identity::dpapi(plain, true).map(ZeroizingBytes::new),
            |protected| super::windows_identity::dpapi(protected, false).map(ZeroizingBytes::new),
        )? {
            Some(key) => {
                let _ = V2_MASTER_KEY.set(key.clone());
                Ok(Some(key))
            }
            None => Ok(None),
        }
    }

    #[cfg(all(not(target_os = "windows"), not(test)))]
    {
        if let Some(key) = V2_MASTER_KEY.get() {
            return Ok(Some(key.clone()));
        }
        let Some(directory) = dir else {
            return Ok(None);
        };
        let key_path = directory.join(UNIX_MASTER_KEY_FILE);
        let Some(pepper) = load_or_create_protected_keyfile(
            &key_path,
            true,
            |plain| Ok(ZeroizingBytes::new(plain.to_vec())),
            |stored| Ok(ZeroizingBytes::new(stored.to_vec())),
        )?
        else {
            return Ok(None);
        };
        #[cfg(target_os = "macos")]
        mark_excluded_from_backup(&key_path);
        let device_hash = crate::license::device::get_device_hash()?;
        let derived = derive_split_secret_key(pepper.as_bytes(), &device_hash)?;
        let _ = V2_MASTER_KEY.set(derived.clone());
        Ok(Some(derived))
    }
}

/// Strictly read-only load of the v2 master key for `dir` (never creates files
/// or modifies extended attributes).
pub(super) fn try_load_for_dir(dir: Option<&Path>) -> Result<Option<ZeroizingKey>, String> {
    #[cfg(test)]
    {
        let _ = dir;
        Ok(current_test_key())
    }

    #[cfg(all(target_os = "windows", not(test)))]
    {
        if let Some(key) = V2_MASTER_KEY.get() {
            return Ok(Some(key.clone()));
        }
        let Some(directory) = dir else {
            return Ok(None);
        };
        let key_path = directory.join(WINDOWS_MASTER_KEY_FILE);
        match load_or_create_protected_keyfile(
            &key_path,
            false,
            |plain| super::windows_identity::dpapi(plain, true).map(ZeroizingBytes::new),
            |protected| super::windows_identity::dpapi(protected, false).map(ZeroizingBytes::new),
        )? {
            Some(key) => {
                let _ = V2_MASTER_KEY.set(key.clone());
                Ok(Some(key))
            }
            None => Ok(None),
        }
    }

    #[cfg(all(not(target_os = "windows"), not(test)))]
    {
        if let Some(key) = V2_MASTER_KEY.get() {
            return Ok(Some(key.clone()));
        }
        let Some(directory) = dir else {
            return Ok(None);
        };
        let key_path = directory.join(UNIX_MASTER_KEY_FILE);
        let Some(pepper) = load_or_create_protected_keyfile(
            &key_path,
            false,
            |plain| Ok(ZeroizingBytes::new(plain.to_vec())),
            |stored| Ok(ZeroizingBytes::new(stored.to_vec())),
        )?
        else {
            return Ok(None);
        };
        let device_hash = crate::license::device::get_device_hash()?;
        let derived = derive_split_secret_key(pepper.as_bytes(), &device_hash)?;
        let _ = V2_MASTER_KEY.set(derived.clone());
        Ok(Some(derived))
    }
}

/// Return the currently cached v2 master key (without disk IO).
#[cfg(test)]
pub(super) fn cached() -> Option<ZeroizingKey> {
    current_test_key()
}

#[cfg(test)]
fn current_test_key() -> Option<ZeroizingKey> {
    TEST_KEY_OVERRIDE.with(|cell| match *cell.borrow() {
        Some(Some(bytes)) => Some(ZeroizingKey::new(bytes)),
        Some(None) => None,
        None => {
            if TEST_KEY_INITIALIZED.load(std::sync::atomic::Ordering::Acquire) {
                Some(ZeroizingKey::new(DEFAULT_TEST_V2_KEY))
            } else {
                None
            }
        }
    })
}

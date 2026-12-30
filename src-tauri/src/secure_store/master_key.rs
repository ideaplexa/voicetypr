//! OS-protected 256-bit v2 master key storage for `secure.dat`.
//!
//! - macOS (non-test): macOS login keychain (`Security.framework`, generic
//!   password). Early startup (`initialize_early`) is strictly load-only so
//!   read-only CLI inspection never creates a Keychain item; creation is
//!   deferred to `initialize_secure_store` / first v2 write (`ensure_for_dir`).
//! - Windows (non-test): DPAPI-protected random 32-byte key file
//!   (`secure-master-key.dpapi`) beside `secure.dat`.
//! - Linux / other (non-test): `0600` random 32-byte key file
//!   (`secure-master-key.bin`) inside `app_data_dir`.
//! - Tests (`#[cfg(test)]`): deterministic in-memory test key (plus injectable
//!   per-thread override) so tests never touch the developer's OS keychain or
//!   DPAPI user profile.

#[cfg(all(target_os = "macos", not(test)))]
use super::macos_keychain;
#[cfg(any(not(target_os = "macos"), test))]
use super::zeroize::ZeroizingBytes;
use super::zeroize::ZeroizingKey;
#[cfg(not(test))]
use once_cell::sync::OnceCell;
#[cfg(any(not(target_os = "macos"), test))]
use std::io::Write;
use std::path::Path;

#[cfg(not(test))]
static V2_MASTER_KEY: OnceCell<ZeroizingKey> = OnceCell::new();

#[cfg(all(target_os = "windows", not(test)))]
const WINDOWS_MASTER_KEY_FILE: &str = "secure-master-key.dpapi";

#[cfg(all(not(target_os = "macos"), not(target_os = "windows"), not(test)))]
const LINUX_MASTER_KEY_FILE: &str = "secure-master-key.bin";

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
    /// - `Some(None)` => simulate unavailable v2 master key (e.g. headless Keychain)
    static TEST_KEY_OVERRIDE: std::cell::RefCell<Option<Option<[u8; 32]>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
static TEST_KEY_INITIALIZED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Run `f` with an injected test v2 master key (`Some(key)`) or simulating an
/// unavailable OS keychain (`None`). Strictly thread-local so parallel tests
/// never interfere with each other.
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

/// Platform-agnostic atomic `noclobber` keyfile persistence used by Windows
/// DPAPI and Linux keyfile backends, and exercised directly by unit tests on
/// all platforms.
#[cfg(any(not(target_os = "macos"), test))]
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

/// Load-only helper shared by early startup and read-only inspection paths:
/// loads an existing master key into `cache` without ever creating a new
/// persistent OS Keychain/DPAPI/keyfile item.
#[cfg(any(target_os = "macos", test))]
pub(super) fn load_existing_into_cache(
    cache: &once_cell::sync::OnceCell<ZeroizingKey>,
    load_existing: impl FnOnce() -> Result<Option<ZeroizingKey>, String>,
) -> Result<bool, String> {
    if cache.get().is_some() {
        return Ok(true);
    }
    match load_existing()? {
        Some(key) => {
            let _ = cache.set(key);
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Initialize the v2 master key during early startup (before `AppHandle` exists).
///
/// Strictly load-only on all platforms so read-only CLI inspection (such as
/// `voicetypr providers` calling `initialize_encryption_key`) never creates a
/// new persistent Keychain/DPAPI/keyfile item. Creation is deferred to writable
/// startup (`initialize_secure_store`) or the first v2 write (`ensure_for_dir`).
#[cfg(any(not(target_os = "windows"), test))]
pub(super) fn initialize_early() -> Result<bool, String> {
    #[cfg(test)]
    {
        TEST_KEY_INITIALIZED.store(true, std::sync::atomic::Ordering::Release);
        Ok(true)
    }

    #[cfg(all(target_os = "macos", not(test)))]
    {
        load_existing_into_cache(&V2_MASTER_KEY, macos_keychain::load_existing_only)
    }

    #[cfg(all(not(target_os = "macos"), not(test)))]
    {
        Ok(V2_MASTER_KEY.get().is_some())
    }
}

/// Ensure the v2 master key is initialized for `dir` (creating it if missing).
pub(super) fn ensure_for_dir(dir: Option<&Path>) -> Result<Option<ZeroizingKey>, String> {
    #[cfg(test)]
    {
        let _ = dir;
        Ok(current_test_key())
    }

    #[cfg(all(target_os = "macos", not(test)))]
    {
        let _ = dir;
        if let Some(key) = V2_MASTER_KEY.get() {
            return Ok(Some(key.clone()));
        }
        match macos_keychain::load_or_create_key()? {
            Some(key) => {
                let _ = V2_MASTER_KEY.set(key.clone());
                Ok(Some(key))
            }
            None => Ok(None),
        }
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

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows"), not(test)))]
    {
        if let Some(key) = V2_MASTER_KEY.get() {
            return Ok(Some(key.clone()));
        }
        let Some(directory) = dir else {
            return Ok(None);
        };
        let key_path = directory.join(LINUX_MASTER_KEY_FILE);
        match load_or_create_protected_keyfile(
            &key_path,
            true,
            |plain| Ok(ZeroizingBytes::new(plain.to_vec())),
            |stored| Ok(ZeroizingBytes::new(stored.to_vec())),
        )? {
            Some(key) => {
                let _ = V2_MASTER_KEY.set(key.clone());
                Ok(Some(key))
            }
            None => Ok(None),
        }
    }
}

/// Strictly read-only load of the v2 master key for `dir` (never creates files
/// or Keychain entries).
pub(super) fn try_load_for_dir(dir: Option<&Path>) -> Result<Option<ZeroizingKey>, String> {
    #[cfg(test)]
    {
        let _ = dir;
        Ok(current_test_key())
    }

    #[cfg(all(target_os = "macos", not(test)))]
    {
        let _ = dir;
        if let Some(key) = V2_MASTER_KEY.get() {
            return Ok(Some(key.clone()));
        }
        match macos_keychain::load_existing_only()? {
            Some(key) => {
                let _ = V2_MASTER_KEY.set(key.clone());
                Ok(Some(key))
            }
            None => Ok(None),
        }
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

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows"), not(test)))]
    {
        if let Some(key) = V2_MASTER_KEY.get() {
            return Ok(Some(key.clone()));
        }
        let Some(directory) = dir else {
            return Ok(None);
        };
        let key_path = directory.join(LINUX_MASTER_KEY_FILE);
        match load_or_create_protected_keyfile(
            &key_path,
            false,
            |plain| Ok(ZeroizingBytes::new(plain.to_vec())),
            |stored| Ok(ZeroizingBytes::new(stored.to_vec())),
        )? {
            Some(key) => {
                let _ = V2_MASTER_KEY.set(key.clone());
                Ok(Some(key))
            }
            None => Ok(None),
        }
    }
}

/// Return the currently cached v2 master key (without disk/keychain IO).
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

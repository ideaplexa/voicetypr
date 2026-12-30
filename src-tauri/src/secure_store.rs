mod crypto;
pub(crate) mod custom_ai;
#[cfg(all(target_os = "macos", not(test)))]
mod macos_keychain;
mod master_key;
mod operations;
mod store;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod v2_tests;
#[cfg(any(target_os = "windows", test))]
pub(crate) mod windows_identity;
mod zeroize;

#[cfg(test)]
use base64::{engine::general_purpose, Engine as _};
#[cfg(test)]
use crypto::encrypt_value_with_key;
#[cfg(any(not(target_os = "windows"), test))]
pub use crypto::initialize_encryption_key;
#[cfg(test)]
use crypto::{decrypt_v2_with_key, decrypt_value, encrypt_v2_with_key, encrypt_value, V2_PREFIX};
#[cfg(any(target_os = "windows", test))]
use crypto::{decrypt_value_with_key, derive_legacy_key};
#[cfg(test)]
use operations::decrypt_raw_entry;
#[allow(unused_imports)]
pub use operations::{check_migration_needed, migrate_legacy_entries_to_v2, secure_get_many};
pub use operations::{initialize_secure_store, secure_delete, secure_get, secure_has, secure_set};
pub(crate) use operations::{
    secure_compare_and_set, secure_read, secure_update_checked, secure_update_without_waiting,
};
#[cfg(any(target_os = "windows", test))]
use store::read_store_file;
#[cfg(test)]
use store::LOCK_WAIT;
#[allow(unused_imports)]
pub(crate) use store::SECURE_STORE_FILE;
pub(crate) use store::{off_the_runtime, ReadFailure, BUSY};
#[cfg(test)]
use tauri_plugin_store::resolve_store_path;

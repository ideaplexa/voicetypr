mod crypto;
pub(crate) mod custom_ai;
mod operations;
mod store;
#[cfg(test)]
mod tests;
#[cfg(any(target_os = "windows", test))]
pub(crate) mod windows_identity;

#[cfg(test)]
use base64::{engine::general_purpose, Engine as _};
#[cfg(test)]
use crypto::encrypt_value_with_key;
#[cfg(any(not(target_os = "windows"), test))]
pub use crypto::initialize_encryption_key;
#[cfg(test)]
use crypto::{decrypt_value, encrypt_value};
#[cfg(any(target_os = "windows", test))]
use crypto::{decrypt_value_with_key, derive_legacy_key};
#[allow(unused_imports)]
pub use operations::check_migration_needed;
#[cfg(test)]
use operations::decrypt_raw_entry;
pub(crate) use operations::{
    secure_compare_and_set, secure_read, secure_update_checked, secure_update_without_waiting,
};
pub use operations::{secure_delete, secure_get, secure_has, secure_set};
#[cfg(any(target_os = "windows", test))]
use store::read_store_file;
#[cfg(test)]
use store::LOCK_WAIT;
#[allow(unused_imports)]
pub(crate) use store::SECURE_STORE_FILE;
pub(crate) use store::{off_the_runtime, ReadFailure, BUSY};
#[cfg(test)]
use tauri_plugin_store::resolve_store_path;

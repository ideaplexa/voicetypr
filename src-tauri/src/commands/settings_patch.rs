//! Typed partial settings edits.
//!
//! The Tauri command payload is still a whole [`Settings`] object for compatibility,
//! but these patches are the write-side contract: only fields present in the patch
//! produce store operations. Dependent legacy keys ride with the field that owns
//! them; unrelated keys in the same store are never staged.
//!
//! This facade preserves the historical module path while patch state,
//! store-change expansion, and atomic application live in focused submodules.

#[path = "settings_patch/apply.rs"]
mod apply;
#[path = "settings_patch/patch.rs"]
mod patch;
#[path = "settings_patch/store_changes.rs"]
mod store_changes;
#[path = "settings_patch/store_ops.rs"]
mod store_ops;
#[cfg(test)]
#[path = "settings_patch/tests.rs"]
mod tests;

pub(crate) use apply::apply_settings_patch;
pub(crate) use patch::{PatchWriteContext, SettingsPatch, StoreChange};
#[cfg(test)]
pub(crate) use store_ops::apply_store_changes;

#[cfg(test)]
#[path = "settings_save_tests.rs"]
mod save_tests;

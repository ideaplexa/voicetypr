//! Optional first-party account sign-in. Licensing does not depend on it.

pub mod client;
pub mod session;
pub mod storage;
pub mod sync;
pub mod types;

#[cfg(test)]
mod tests;

pub use client::{AccountApiClient, AccountError};
pub use session::AccountSessionManager;
pub use types::*;

use storage::SecureSessionStore;
use tauri::{AppHandle, Manager, State};

/// The app's one session manager, created on first use.
pub(crate) fn manager(app: &AppHandle) -> Result<State<'_, AccountSessionManager>, AccountError> {
    if app.try_state::<AccountSessionManager>().is_none() {
        // A second `manage` of the same type is ignored, so there is one lock.
        let expired = app.clone();
        let manager = AccountSessionManager::new(
            AccountApiClient::new()?,
            Box::new(SecureSessionStore(app.clone())),
        )
        .on_expired(move || {
            let app = expired.clone();
            Box::pin(async move { sync::forget_account(&app).await })
        });
        app.manage(manager);
    }
    Ok(app.state())
}

/// Sign-in and sync send account data off this computer.
pub(crate) fn ensure_allowed() -> Result<(), AccountError> {
    if crate::enterprise_policy::current().blocks_sync() {
        return Err(AccountError::BlockedByPolicy);
    }
    Ok(())
}

/// This device as sign-in reports it. Blocking: reads the hardware ID.
pub(crate) fn current_device_info() -> Result<DeviceInfo, AccountError> {
    Ok(DeviceInfo {
        device_hash: crate::license::device::get_device_hash()
            .map_err(|_| AccountError::RequestFailed)?,
        device_name: hostname::get()
            .ok()
            .and_then(|name| name.into_string().ok())
            .map(|name| name.trim().chars().take(128).collect()),
        os_type: Some(std::env::consts::OS.to_string()),
        os_version: sysinfo::System::os_version(),
        app_version: Some(env!("CARGO_PKG_VERSION").to_string()),
    })
}

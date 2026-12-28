//! The saved sign-in, encrypted in `secure_store` and nowhere else.

use super::client::AccountError;
use super::types::StoredAccountSession;
use crate::secure_store;
use tauri::{AppHandle, Runtime};

pub(crate) const ACCOUNT_SESSION_KEY: &str = "account_session";

pub(crate) trait SessionStore: Send + Sync {
    /// `Ok(None)` is signed out. An entry that can't be read is an error and
    /// stays as saved: the failure may pass (another process, a locked file).
    fn load(&self) -> Result<Option<StoredAccountSession>, AccountError>;
    fn save(&self, session: &StoredAccountSession) -> Result<(), AccountError>;
    fn delete(&self) -> Result<(), AccountError>;
}

pub(crate) struct SecureSessionStore<R: Runtime>(pub AppHandle<R>);

impl<R: Runtime> SessionStore for SecureSessionStore<R> {
    fn load(&self) -> Result<Option<StoredAccountSession>, AccountError> {
        secure_store::secure_get(&self.0, ACCOUNT_SESSION_KEY)
            .map_err(|_| AccountError::Storage)?
            .map(|saved| decode(&saved))
            .transpose()
    }

    fn save(&self, session: &StoredAccountSession) -> Result<(), AccountError> {
        let value = serde_json::to_string(session).map_err(|_| AccountError::Storage)?;
        secure_store::secure_set(&self.0, ACCOUNT_SESSION_KEY, &value)
            .map_err(|_| AccountError::Storage)
    }

    fn delete(&self) -> Result<(), AccountError> {
        secure_store::secure_delete(&self.0, ACCOUNT_SESSION_KEY).map_err(|_| AccountError::Storage)
    }
}

/// The parse error is dropped: it can quote the saved value.
pub(super) fn decode(saved: &str) -> Result<StoredAccountSession, AccountError> {
    serde_json::from_str(saved).map_err(|_| AccountError::Storage)
}

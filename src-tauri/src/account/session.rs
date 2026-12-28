//! The signed-in session. Refresh tokens rotate and the server ends the whole
//! session when a spent one comes back, so every refresh goes through one lock.

use super::client::{AccountApiClient, AccountError};
use super::storage::SessionStore;
use super::types::*;
use chrono::{DateTime, Duration, Utc};
use std::future::Future;
use tokio::sync::Mutex;

/// How close to expiry an access token is replaced before use.
const EXPIRY_MARGIN_SECONDS: i64 = 60;

pub struct AccountSessionManager {
    client: AccountApiClient,
    store: Box<dyn SessionStore>,
    /// Held for every change to the saved session.
    writes: Mutex<()>,
}

impl AccountSessionManager {
    pub(crate) fn new(client: AccountApiClient, store: Box<dyn SessionStore>) -> Self {
        Self {
            client,
            store,
            writes: Mutex::new(()),
        }
    }

    pub async fn start_email_otp(
        &self,
        email: &str,
    ) -> Result<EmailOtpStartResponse, AccountError> {
        self.client.start_email_otp(email.trim()).await
    }

    pub async fn verify_email_otp(
        &self,
        email: &str,
        code: &str,
        device: &DeviceInfo,
    ) -> Result<AccountStatusSnapshot, AccountError> {
        let session: StoredAccountSession = self
            .client
            .verify_email_otp(email.trim(), code.trim(), device)
            .await?
            .into();
        let _writes = self.writes.lock().await;
        self.store.save(&session)?;
        Ok(AccountStatusSnapshot::from(&session))
    }

    /// `None` when signed out.
    pub async fn me(&self) -> Result<Option<AccountMeResponse>, AccountError> {
        let client = &self.client;
        let me = self
            .with_valid_access_token(|token| async move { client.get_account_me(&token).await })
            .await;
        match me {
            Ok(me) => Ok(Some(me)),
            Err(AccountError::SignedOut) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Revoking this device also signs it out here.
    pub async fn revoke_device(&self, device_id: &str) -> Result<(), AccountError> {
        let client = &self.client;
        self.with_valid_access_token(|token| async move {
            client.revoke_device(&token, device_id).await
        })
        .await?;
        let _writes = self.writes.lock().await;
        if self
            .store
            .load()?
            .is_some_and(|session| session.device.id == device_id)
        {
            self.store.delete()?;
        }
        Ok(())
    }

    pub async fn start_trial(
        &self,
        name: Option<&str>,
        notice_version: Option<&str>,
    ) -> Result<AccountTrialStatus, AccountError> {
        let client = &self.client;
        self.with_valid_access_token(|token| async move {
            client
                .start_account_trial(&token, name, notice_version)
                .await
        })
        .await
    }

    /// The local session is removed even when the server can't be reached.
    pub async fn logout(&self) -> Result<(), AccountError> {
        let session = {
            let _writes = self.writes.lock().await;
            // An unreadable entry is removed too; it just can't be revoked.
            let session = self.store.load().ok().flatten();
            self.store.delete()?;
            session
        };
        if let Some(session) = session {
            let revoked = self
                .client
                .logout(&session.refresh_token, &session.access_token)
                .await;
            if let Err(error) = revoked {
                log::warn!("Account sign-out was not confirmed by the server: {error}");
            }
        }
        Ok(())
    }

    /// Runs `call` with a current access token, refreshing first when it is
    /// about to expire, and once more if the server answers 401.
    pub(crate) async fn with_valid_access_token<T, F, Fut>(
        &self,
        call: F,
    ) -> Result<T, AccountError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, AccountError>>,
    {
        let mut session = self.store.load()?.ok_or(AccountError::SignedOut)?;
        if expires_soon(&session.expires_at) {
            session = self.replace(&session).await?;
        }
        match call(session.access_token.clone()).await {
            Err(AccountError::Unauthorized) => {
                let session = self.replace(&session).await?;
                call(session.access_token).await
            }
            result => result,
        }
    }

    /// Replaces the session a caller found stale. A caller that waited here
    /// while another refreshed gets that result and sends nothing.
    async fn replace(
        &self,
        stale: &StoredAccountSession,
    ) -> Result<StoredAccountSession, AccountError> {
        let _writes = self.writes.lock().await;
        let current = self.store.load()?.ok_or(AccountError::SignedOut)?;
        // Another account signed in meanwhile: don't run the call as them.
        if current.account.id != stale.account.id {
            return Err(AccountError::SessionExpired);
        }
        if current.access_token != stale.access_token {
            return Ok(current);
        }
        match self.client.refresh_session(&current.refresh_token).await {
            Ok(response) => {
                let session = StoredAccountSession::from(response);
                self.store.save(&session)?;
                Ok(session)
            }
            Err(AccountError::Unauthorized) => {
                self.store.delete()?;
                Err(AccountError::SessionExpired)
            }
            Err(error) => Err(error),
        }
    }
}

fn expires_soon(expires_at: &str) -> bool {
    DateTime::parse_from_rfc3339(expires_at).map_or(true, |at| {
        at.with_timezone(&Utc) <= Utc::now() + Duration::seconds(EXPIRY_MARGIN_SECONDS)
    })
}

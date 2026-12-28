//! The signed-in session. Refresh tokens rotate and the server ends the whole
//! session when a spent one comes back, so every refresh goes through one lock.

use super::client::{AccountApiClient, AccountError};
use super::storage::SessionStore;
use super::types::*;
use chrono::{DateTime, Duration, Utc};
use std::future::Future;
use std::pin::Pin;
use tokio::sync::Mutex;

/// How close to expiry an access token is replaced before use.
const EXPIRY_MARGIN_SECONDS: i64 = 60;

pub struct AccountSessionManager {
    client: AccountApiClient,
    store: Box<dyn SessionStore>,
    /// Held for every read and change of the saved session.
    state: Mutex<SessionState>,
    /// Runs after the server ended the session, with no lock held here.
    on_expired: Option<ExpiredHook>,
}

type ExpiredHook = Box<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Equal only while one sign-in lasts.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SessionIdentity {
    pub account_id: String,
    pub device_id: String,
    sign_outs: u64,
    expiries: u64,
}

#[derive(Default)]
struct SessionState {
    /// A refreshed session the store has not taken yet. It outranks the saved
    /// one, whose refresh token is spent.
    unsaved: Option<StoredAccountSession>,
    /// Advances on every sign-out, so a sign-in started before it is dropped.
    sign_outs: u64,
    /// Advances when the server ends a session.
    expiries: u64,
}

impl AccountSessionManager {
    pub(crate) fn new(client: AccountApiClient, store: Box<dyn SessionStore>) -> Self {
        Self {
            client,
            store,
            state: Mutex::default(),
            on_expired: None,
        }
    }

    pub(crate) fn on_expired(
        mut self,
        hook: impl Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync + 'static,
    ) -> Self {
        self.on_expired = Some(Box::new(hook));
        self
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
        let sign_outs = self.state.lock().await.sign_outs;
        let session: StoredAccountSession = self
            .client
            .verify_email_otp(email.trim(), code.trim(), device)
            .await?
            .into();
        let mut state = self.state.lock().await;
        if state.sign_outs != sign_outs {
            drop(state);
            self.end_on_server(&session).await;
            return Err(AccountError::SignedOut);
        }
        self.store.save(&session)?;
        state.unsaved = None;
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
        let mut state = self.state.lock().await;
        if self
            .current(&mut state)?
            .is_some_and(|session| session.device.id == device_id)
        {
            state.sign_outs += 1;
            self.store.delete()?;
            state.unsaved = None;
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

    pub async fn credits(&self) -> Result<AccountCreditsResponse, AccountError> {
        let client = &self.client;
        self.with_valid_access_token(
            |token| async move { client.get_account_credits(&token).await },
        )
        .await
    }

    pub async fn billing_portal(&self) -> Result<BillingPortalResponse, AccountError> {
        let client = &self.client;
        self.with_valid_access_token(
            |token| async move { client.create_billing_portal(&token).await },
        )
        .await
    }

    pub(crate) fn client(&self) -> &AccountApiClient {
        &self.client
    }

    /// Who is signed in now. `None` when signed out.
    pub(crate) async fn identity(&self) -> Result<Option<SessionIdentity>, AccountError> {
        let mut state = self.state.lock().await;
        let session = self.current(&mut state)?;
        Ok(session.map(|session| SessionIdentity {
            account_id: session.account.id,
            device_id: session.device.id,
            sign_outs: state.sign_outs,
            expiries: state.expiries,
        }))
    }

    /// The local session is removed even when the server can't be reached.
    pub async fn logout(&self) -> Result<(), AccountError> {
        let session = {
            let mut state = self.state.lock().await;
            state.sign_outs += 1;
            // An unreadable entry is removed too; it just can't be revoked.
            let session = self.current(&mut state).ok().flatten();
            self.store.delete()?;
            state.unsaved = None;
            session
        };
        if let Some(session) = session {
            self.end_on_server(&session).await;
        }
        Ok(())
    }

    /// Best effort: the sign-out stands here whatever the server says.
    async fn end_on_server(&self, session: &StoredAccountSession) {
        let ended = self
            .client
            .logout(&session.refresh_token, &session.access_token)
            .await;
        if let Err(error) = ended {
            log::warn!("Account sign-out was not confirmed by the server: {error}");
        }
    }

    /// The newest session, saving it first if an earlier save failed.
    fn current(
        &self,
        state: &mut SessionState,
    ) -> Result<Option<StoredAccountSession>, AccountError> {
        let Some(session) = state.unsaved.clone() else {
            return self.store.load();
        };
        if self.store.save(&session).is_ok() {
            state.unsaved = None;
        }
        Ok(Some(session))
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
        self.authorized(None, call).await
    }

    /// Like [`Self::with_valid_access_token`], but never as another account:
    /// for calls that carry one account's data.
    pub(crate) async fn with_account_token<T, F, Fut>(
        &self,
        account_id: &str,
        call: F,
    ) -> Result<T, AccountError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, AccountError>>,
    {
        self.authorized(Some(account_id), call).await
    }

    async fn authorized<T, F, Fut>(
        &self,
        account_id: Option<&str>,
        call: F,
    ) -> Result<T, AccountError>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, AccountError>>,
    {
        let saved = self.current(&mut *self.state.lock().await)?;
        let mut session = saved.ok_or(AccountError::SignedOut)?;
        if account_id.is_some_and(|id| id != session.account.id) {
            return Err(AccountError::SessionExpired);
        }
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
        let mut state = self.state.lock().await;
        let current = self.current(&mut state)?.ok_or(AccountError::SignedOut)?;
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
                // The old token is spent now, so a failed save must not lose this one.
                if let Err(error) = self.store.save(&session) {
                    log::warn!("Refreshed account session was not saved yet: {error}");
                    state.unsaved = Some(session.clone());
                } else {
                    state.unsaved = None;
                }
                Ok(session)
            }
            Err(AccountError::Unauthorized) => {
                state.unsaved = None;
                state.expiries += 1;
                self.store.delete()?;
                drop(state);
                if let Some(expired) = &self.on_expired {
                    expired().await;
                }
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

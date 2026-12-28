//! HTTP calls to the account API. Errors carry no server text, URL or token.

use super::types::*;
use reqwest::{redirect, RequestBuilder, StatusCode};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::Deserialize;
use std::time::Duration;

const API_TIMEOUT: Duration = Duration::from_secs(30);
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(5);

/// `code()` is what the app maps to copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.code())]
pub enum AccountError {
    SignedOut,
    SessionExpired,
    Unauthorized,
    InvalidCode,
    CodeAttemptsExceeded,
    EmailNotAllowed,
    TrialEmailUsed,
    InvalidRequest,
    DeviceNotFound,
    RateLimited,
    Unavailable,
    Network,
    InvalidResponse,
    RequestFailed,
    Storage,
}

impl AccountError {
    pub fn code(self) -> &'static str {
        match self {
            Self::SignedOut => "account_signed_out",
            Self::SessionExpired => "account_session_expired",
            Self::Unauthorized => "account_unauthorized",
            Self::InvalidCode => "account_invalid_code",
            Self::CodeAttemptsExceeded => "account_code_attempts_exceeded",
            Self::EmailNotAllowed => "account_email_not_allowed",
            Self::TrialEmailUsed => "account_trial_email_used",
            Self::InvalidRequest => "account_invalid_request",
            Self::DeviceNotFound => "account_device_not_found",
            Self::RateLimited => "account_rate_limited",
            Self::Unavailable => "account_unavailable",
            Self::Network => "account_network",
            Self::InvalidResponse => "account_invalid_response",
            Self::RequestFailed => "account_request_failed",
            Self::Storage => "account_storage",
        }
    }

    fn from_response(status: StatusCode, code: Option<&str>) -> Self {
        match (status.as_u16(), code) {
            (401, _) => Self::Unauthorized,
            (_, Some("code_attempts_exceeded")) => Self::CodeAttemptsExceeded,
            (429, _) => Self::RateLimited,
            (500..=599, _) => Self::Unavailable,
            (_, Some("invalid_code")) => Self::InvalidCode,
            (_, Some("email_not_allowed")) => Self::EmailNotAllowed,
            (_, Some("trial_email_used")) => Self::TrialEmailUsed,
            (_, Some("parameter_validation_error")) => Self::InvalidRequest,
            (_, Some("account_device_not_found")) => Self::DeviceNotFound,
            _ => Self::RequestFailed,
        }
    }
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: Option<T>,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: Option<String>,
}

#[derive(Clone)]
pub struct AccountApiClient {
    client: reqwest::Client,
    base_url: String,
}

impl AccountApiClient {
    pub fn new() -> Result<Self, AccountError> {
        Self::with_base_url(crate::license::api_client::get_api_base_url())
    }

    pub(crate) fn with_base_url(base_url: String) -> Result<Self, AccountError> {
        let client = reqwest::Client::builder()
            .timeout(API_TIMEOUT)
            // A redirect would resend a refresh token or code somewhere else.
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|_| AccountError::RequestFailed)?;
        Ok(Self { client, base_url })
    }

    pub async fn start_email_otp(
        &self,
        email: &str,
    ) -> Result<EmailOtpStartResponse, AccountError> {
        let request = self.post("/auth/email/start");
        send(request.json(&EmailOtpStartRequest { email })).await
    }

    pub async fn verify_email_otp(
        &self,
        email: &str,
        code: &str,
        device: &DeviceInfo,
    ) -> Result<AuthSessionResponse, AccountError> {
        let request = self.post("/auth/email/verify");
        send(request.json(&EmailOtpVerifyRequest {
            email,
            code,
            device,
        }))
        .await
    }

    pub async fn refresh_session(
        &self,
        refresh_token: &str,
    ) -> Result<AuthSessionResponse, AccountError> {
        let request = self.post("/auth/refresh");
        send(request.json(&AuthRefreshRequest { refresh_token })).await
    }

    pub async fn logout(
        &self,
        refresh_token: &str,
        access_token: &str,
    ) -> Result<(), AccountError> {
        let request = self
            .post("/auth/logout")
            .timeout(LOGOUT_TIMEOUT)
            .bearer_auth(access_token)
            .json(&AuthLogoutRequest {
                refresh_token: Some(refresh_token),
            });
        send::<IgnoredAny>(request).await.map(drop)
    }

    pub async fn get_account_me(
        &self,
        access_token: &str,
    ) -> Result<AccountMeResponse, AccountError> {
        let url = format!("{}/account/me", self.base_url);
        send(self.client.get(url).bearer_auth(access_token)).await
    }

    pub async fn revoke_device(
        &self,
        access_token: &str,
        device_id: &str,
    ) -> Result<(), AccountError> {
        // The ID goes into the path, so it must not be able to change the route.
        let safe = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if device_id.is_empty() || !device_id.chars().all(safe) {
            return Err(AccountError::DeviceNotFound);
        }
        let request = self.post(&format!("/account/devices/{device_id}/revoke"));
        send::<IgnoredAny>(request.bearer_auth(access_token))
            .await
            .map(drop)
    }

    pub async fn start_account_trial(
        &self,
        access_token: &str,
        name: Option<&str>,
        notice_version: Option<&str>,
    ) -> Result<AccountTrialStatus, AccountError> {
        let request = self.post("/account/trial/start").bearer_auth(access_token);
        send(request.json(&AccountTrialStartRequest {
            name,
            notice_version,
        }))
        .await
    }

    fn post(&self, path: &str) -> RequestBuilder {
        self.client.post(format!("{}{path}", self.base_url))
    }
}

async fn send<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, AccountError> {
    let response = request.send().await.map_err(|_| AccountError::Network)?;
    let status = response.status();
    if !status.is_success() {
        let code = response
            .json::<ErrorEnvelope>()
            .await
            .ok()
            .and_then(|body| body.error);
        return Err(AccountError::from_response(status, code.as_deref()));
    }
    response
        .json::<Envelope<T>>()
        .await
        .ok()
        .and_then(|body| body.data)
        .ok_or(AccountError::InvalidResponse)
}

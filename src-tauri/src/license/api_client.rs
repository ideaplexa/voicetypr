use super::types::*;
use reqwest;
use serde_json::json;
use std::sync::OnceLock;
use std::time::Duration;
use sysinfo::System;
use tokio::time::sleep;

static SHARED_LICENSE_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn shared_license_client() -> Result<reqwest::Client, String> {
    if let Some(client) = SHARED_LICENSE_CLIENT.get() {
        return Ok(client.clone());
    }
    let built = reqwest::Client::builder()
        .timeout(API_TIMEOUT)
        .build()
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?;
    Ok(SHARED_LICENSE_CLIENT.get_or_init(|| built).clone())
}

const API_TIMEOUT: Duration = Duration::from_secs(30);
const VALIDATION_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RETRIES: u32 = 3;
const INITIAL_RETRY_DELAY: Duration = Duration::from_millis(500);

/// Base URL for the Voicetypr backend API.
/// Debug builds inherit `VOICETYPR_API_URL` from `.env`, else the local backend
/// on port 4000. Release builds use the production host with NO env override —
/// these endpoints carry license keys + device hashes, so an env-redirect would
/// be a credential-exfiltration vector.
pub(crate) fn get_api_base_url() -> String {
    #[cfg(debug_assertions)]
    {
        std::env::var("VOICETYPR_API_URL")
            .unwrap_or_else(|_| "http://localhost:4000/api/v1".to_string())
    }
    #[cfg(not(debug_assertions))]
    {
        "https://api.voicetypr.com/api/v1".to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseValidationFailureKind {
    Unavailable,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseValidationError {
    pub kind: LicenseValidationFailureKind,
    pub message: String,
}

impl LicenseValidationError {
    pub(crate) fn unavailable(message: String) -> Self {
        Self {
            kind: LicenseValidationFailureKind::Unavailable,
            message,
        }
    }

    fn rejected(message: String) -> Self {
        Self {
            kind: LicenseValidationFailureKind::Rejected,
            message,
        }
    }
}

/// Why a trial did not start. `code()` is what the app maps to copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrialStartError {
    Unreachable,
    EmailUsed,
    InvalidName,
    InvalidEmail,
    RateLimited,
    Failed,
}

impl TrialStartError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unreachable => "trial_unreachable",
            Self::EmailUsed => "trial_email_used",
            Self::InvalidName => "trial_invalid_name",
            Self::InvalidEmail => "trial_invalid_email",
            Self::RateLimited => "trial_rate_limited",
            Self::Failed => "trial_failed",
        }
    }
}

const LOCAL_ONLY_NO_CHECK: &str = "Local-Only Mode is on; the license was not checked online.";

/// Local-Only Mode sends no license or trial checks.
fn checks_blocked() -> bool {
    crate::enterprise_policy::current().local_only
}

pub struct LicenseApiClient {
    client: reqwest::Client,
    base_url: String,
}

impl LicenseApiClient {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            client: shared_license_client()?,
            base_url: get_api_base_url(),
        })
    }

    /// Read the device's trial. Never starts one.
    pub async fn trial_status(&self, device_hash: &str) -> Result<TrialCheckResponse, String> {
        if checks_blocked() {
            return Err(LOCAL_ONLY_NO_CHECK.to_string());
        }
        let url = format!("{}/trial/status", self.base_url);

        let response = self
            .client
            .post(&url)
            .json(&json!({
                "deviceHash": device_hash
            }))
            .send()
            .await
            .map_err(|e| format!("Network error: {}", e))?;

        if response.status().is_success() {
            response
                .json::<TrialCheckResponse>()
                .await
                .map_err(|e| format!("Failed to parse response: {}", e))
        } else {
            let error: ApiError = response.json().await.unwrap_or(ApiError {
                success: false,
                error: Some("unknown_error".to_string()),
                message: "Failed to check trial status".to_string(),
            });
            Err(error.message)
        }
    }

    /// Start the device's trial with the user's name and email. The server
    /// leaves an existing trial, active or expired, unchanged.
    pub async fn start_trial(
        &self,
        device_hash: &str,
        name: &str,
        email: &str,
        notice_version: &str,
    ) -> Result<TrialCheckResponse, TrialStartError> {
        let url = format!("{}/trial/start", self.base_url);

        let response = self
            .client
            .post(&url)
            .json(&json!({
                "deviceHash": device_hash,
                "name": name,
                "email": email,
                "noticeVersion": notice_version
            }))
            .send()
            .await
            .map_err(|_| TrialStartError::Unreachable)?;

        let status = response.status();
        if status.is_success() {
            return response
                .json::<TrialCheckResponse>()
                .await
                .map_err(|_| TrialStartError::Failed);
        }
        match status.as_u16() {
            409 => Err(TrialStartError::EmailUsed),
            429 => Err(TrialStartError::RateLimited),
            502..=504 => Err(TrialStartError::Unreachable),
            400 => {
                let message = response
                    .json::<ApiError>()
                    .await
                    .map(|error| error.message)
                    .unwrap_or_default();
                Err(if message.starts_with("name:") {
                    TrialStartError::InvalidName
                } else if message.starts_with("email:") {
                    TrialStartError::InvalidEmail
                } else {
                    TrialStartError::Failed
                })
            }
            _ => Err(TrialStartError::Failed),
        }
    }

    /// Validate a license key
    pub async fn validate_license(
        &self,
        license_key: &str,
        device_hash: &str,
        app_version: Option<&str>,
    ) -> Result<LicenseValidateResponse, LicenseValidationError> {
        let url = format!("{}/license/validate", self.base_url);

        let mut body = json!({
            "licenseKey": license_key,
            "deviceHash": device_hash
        });

        if let Some(version) = app_version {
            body["appVersion"] = json!(version);
        }

        #[cfg(target_os = "macos")]
        {
            body["osType"] = json!("macos");
        }
        #[cfg(target_os = "windows")]
        {
            body["osType"] = json!("windows");
        }
        #[cfg(target_os = "linux")]
        {
            body["osType"] = json!("linux");
        }

        if let Some(os_version) = System::os_version() {
            body["osVersion"] = json!(os_version);
        }

        let mut last_error =
            LicenseValidationError::unavailable("License validation failed".to_string());
        for attempt in 1..=MAX_RETRIES {
            // Unavailable, never rejected: the saved entitlement stays.
            if checks_blocked() {
                return Err(LicenseValidationError::unavailable(
                    LOCAL_ONLY_NO_CHECK.to_string(),
                ));
            }
            let response = match self
                .client
                .post(&url)
                .timeout(VALIDATION_ATTEMPT_TIMEOUT)
                .json(&body)
                .send()
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    last_error =
                        LicenseValidationError::unavailable(format!("Network error: {}", error));
                    if attempt < MAX_RETRIES {
                        log::warn!(
                            "License validation transport failure (attempt {}/{}); retrying",
                            attempt,
                            MAX_RETRIES
                        );
                        sleep(INITIAL_RETRY_DELAY * attempt).await;
                        continue;
                    }
                    break;
                }
            };

            let status = response.status();
            if status.is_success() {
                match response.json::<LicenseValidateResponse>().await {
                    Ok(parsed) => return Ok(parsed),
                    Err(error) => {
                        last_error = LicenseValidationError::unavailable(format!(
                            "Failed to parse response: {}",
                            error
                        ));
                        if attempt < MAX_RETRIES {
                            log::warn!(
                                "License validation response was malformed (attempt {}/{}); retrying",
                                attempt,
                                MAX_RETRIES
                            );
                            sleep(INITIAL_RETRY_DELAY * attempt).await;
                            continue;
                        }
                        break;
                    }
                }
            }

            let retryable = status.is_server_error()
                || status == reqwest::StatusCode::REQUEST_TIMEOUT
                || status == reqwest::StatusCode::TOO_MANY_REQUESTS;
            let error = response.json::<ApiError>().await.unwrap_or(ApiError {
                success: false,
                error: Some("unknown_error".to_string()),
                message: "Failed to validate license".to_string(),
            });

            if !retryable {
                return Err(LicenseValidationError::rejected(error.message));
            }

            last_error = LicenseValidationError::unavailable(error.message);
            if attempt < MAX_RETRIES {
                log::warn!(
                    "License validation service unavailable (attempt {}/{}); retrying",
                    attempt,
                    MAX_RETRIES
                );
                sleep(INITIAL_RETRY_DELAY * attempt).await;
                continue;
            }
            break;
        }

        Err(last_error)
    }

    /// Activate a license key on a device
    pub async fn activate_license(
        &self,
        license_key: &str,
        device_hash: &str,
        app_version: Option<&str>,
    ) -> Result<LicenseActivateResponse, String> {
        let url = format!("{}/license/activate", self.base_url);

        let mut body = json!({
            "licenseKey": license_key,
            "deviceHash": device_hash
        });

        // Add app version if provided
        if let Some(version) = app_version {
            body["appVersion"] = json!(version);
        }

        // Add OS type based on compile target
        #[cfg(target_os = "macos")]
        {
            body["osType"] = json!("macos");
        }
        #[cfg(target_os = "windows")]
        {
            body["osType"] = json!("windows");
        }
        #[cfg(target_os = "linux")]
        {
            body["osType"] = json!("linux");
        }

        // Add OS version using sysinfo
        if let Some(os_version) = System::os_version() {
            body["osVersion"] = json!(os_version);
        }

        let response = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Network error: {}", e))?;

        if response.status().is_success() {
            response
                .json::<LicenseActivateResponse>()
                .await
                .map_err(|e| format!("Failed to parse response: {}", e))
        } else if response.status() == 400 {
            // Bad request - includes various activation errors from our API
            let error: ApiError = response.json().await.unwrap_or(ApiError {
                success: false,
                error: Some("activation_failed".to_string()),
                message: "Failed to activate license".to_string(),
            });
            Ok(LicenseActivateResponse {
                success: false,
                data: None,
                error: error.error.clone(),
                message: Some(error.message),
            })
        } else {
            let error: ApiError = response.json().await.unwrap_or(ApiError {
                success: false,
                error: Some("unknown_error".to_string()),
                message: "Failed to activate license".to_string(),
            });
            Err(error.message)
        }
    }

    /// Deactivate a license from a device
    pub async fn deactivate_license(
        &self,
        license_key: &str,
        device_hash: &str,
    ) -> Result<LicenseDeactivateResponse, String> {
        let url = format!("{}/license/deactivate", self.base_url);

        let response = self
            .client
            .post(&url)
            .json(&json!({
                "licenseKey": license_key,
                "deviceHash": device_hash
            }))
            .send()
            .await
            .map_err(|e| format!("Network error: {}", e))?;

        if response.status().is_success() {
            response
                .json::<LicenseDeactivateResponse>()
                .await
                .map_err(|e| format!("Failed to parse response: {}", e))
        } else {
            let error: ApiError = response.json().await.unwrap_or(ApiError {
                success: false,
                error: Some("unknown_error".to_string()),
                message: "Failed to deactivate license".to_string(),
            });
            Err(error.message)
        }
    }
}

impl Default for LicenseApiClient {
    fn default() -> Self {
        match Self::new() {
            Ok(client) => client,
            Err(e) => {
                log::error!("Failed to create default API client: {}", e);
                Self {
                    client: reqwest::Client::new(),
                    base_url: get_api_base_url(),
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "api_client_tests.rs"]
mod tests;

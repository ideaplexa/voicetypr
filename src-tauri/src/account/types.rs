//! Wire types of the account API. Field names match `@voicetypr/contracts`.

use serde::{Deserialize, Serialize};
use voicetypr_core::sync_profile::SyncRecord;

/// Types that carry tokens, codes, emails or device identity print only their name.
macro_rules! redacted_debug {
    ($($name:ty),+ $(,)?) => {$(
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }
    )+};
}

#[derive(Serialize)]
pub struct EmailOtpStartRequest<'a> {
    pub email: &'a str,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub device_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
}

#[derive(Serialize)]
pub struct EmailOtpVerifyRequest<'a> {
    pub email: &'a str,
    pub code: &'a str,
    #[serde(flatten)]
    pub device: &'a DeviceInfo,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthRefreshRequest<'a> {
    pub refresh_token: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthLogoutRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountTrialStartRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice_version: Option<&'a str>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummary {
    pub id: String,
    pub email: String,
    pub name: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountDeviceSummary {
    pub id: String,
    pub device_name: Option<String>,
    pub os_type: Option<String>,
    pub os_version: Option<String>,
    pub app_version: Option<String>,
    pub last_seen_at: String,
    pub created_at: String,
    pub current: bool,
}

/// Strings rather than enums, so a value added by the server still parses.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountEntitlementSummary {
    pub tier: String,
    pub status: String,
    pub billing_cycle: Option<String>,
    pub current_period_end: Option<String>,
    pub max_devices: Option<u32>,
    pub trial_expires_at: Option<String>,
    pub source: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSessionResponse {
    pub access_token: String,
    pub refresh_token: String,
    /// When the access token expires.
    pub expires_at: String,
    pub account: AccountSummary,
    pub device: AccountDeviceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountMeResponse {
    pub account: AccountSummary,
    pub entitlement: AccountEntitlementSummary,
    pub devices: Vec<AccountDeviceSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailOtpStartResponse {
    pub expires_in_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountTrialStatus {
    pub started: bool,
    pub is_expired: bool,
    pub days_left: u32,
    pub expires_at: Option<String>,
}

/// The session as saved in `secure_store`. It never goes to the webview.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAccountSession {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: String,
    pub account: AccountSummary,
    pub device: AccountDeviceSummary,
}

impl From<AuthSessionResponse> for StoredAccountSession {
    fn from(response: AuthSessionResponse) -> Self {
        Self {
            access_token: response.access_token,
            refresh_token: response.refresh_token,
            expires_at: response.expires_at,
            account: response.account,
            device: response.device,
        }
    }
}

/// What the webview may know about a sign-in: no tokens.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatusSnapshot {
    pub signed_in: bool,
    pub account: AccountSummary,
    pub device: AccountDeviceSummary,
}

impl From<&StoredAccountSession> for AccountStatusSnapshot {
    fn from(session: &StoredAccountSession) -> Self {
        Self {
            signed_in: true,
            account: session.account.clone(),
            device: session.device.clone(),
        }
    }
}

/// Units on one Polar meter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomerMeterSummary {
    pub meter_id: String,
    pub credited_units: f64,
    pub consumed_units: f64,
    pub balance: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountCreditsResponse {
    pub source: String,
    pub tier: String,
    pub status: String,
    pub billing_cycle: Option<String>,
    pub current_period_end: Option<String>,
    pub meter: Option<CustomerMeterSummary>,
}

/// `url` signs its holder into the billing portal: never log it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingPortalResponse {
    pub url: String,
    pub expires_at: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPullResponse {
    pub records: Vec<SyncRecord>,
    pub cursor: String,
    pub has_more: bool,
}

#[derive(Serialize)]
pub struct SyncPushRequest<'a> {
    pub records: &'a [SyncRecord],
}

/// The app only counts these; the fields are the contract.
#[allow(dead_code)]
#[derive(Clone, Deserialize)]
pub struct SyncRejectedRecord {
    pub kind: String,
    pub id: String,
    pub reason: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPushResponse {
    pub applied: u64,
    pub ignored: u64,
    pub rejected: Vec<SyncRejectedRecord>,
    /// Not a pull cursor: only a pull may move the saved one.
    #[allow(dead_code)]
    pub cursor: String,
    pub server_records: Vec<SyncRecord>,
}

redacted_debug!(
    BillingPortalResponse,
    SyncPullResponse,
    SyncPushRequest<'_>,
    SyncRejectedRecord,
    SyncPushResponse,
    EmailOtpStartRequest<'_>,
    EmailOtpVerifyRequest<'_>,
    DeviceInfo,
    AuthRefreshRequest<'_>,
    AuthLogoutRequest<'_>,
    AccountTrialStartRequest<'_>,
    AccountSummary,
    AccountDeviceSummary,
    AuthSessionResponse,
    StoredAccountSession,
);

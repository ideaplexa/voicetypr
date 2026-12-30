//! Account commands. None of them returns a token.

use crate::account::{
    self, sync, AccountCreditsResponse, AccountError, AccountMeResponse, AccountStatusSnapshot,
    AccountTrialStatus, BillingPortalResponse, EmailOtpStartResponse,
};
use tauri::{AppHandle, Emitter};

fn code(error: AccountError) -> String {
    error.code().to_string()
}

#[tauri::command]
pub async fn account_email_start(
    app: AppHandle,
    email: String,
) -> Result<EmailOtpStartResponse, String> {
    account::ensure_allowed().map_err(code)?;
    let account = account::manager(&app).map_err(code)?;
    account.start_email_otp(&email).await.map_err(code)
}

#[tauri::command]
pub async fn account_email_verify(
    app: AppHandle,
    email: String,
    code: String,
) -> Result<AccountStatusSnapshot, String> {
    account::ensure_allowed().map_err(self::code)?;
    let device = tauri::async_runtime::spawn_blocking(account::current_device_info)
        .await
        .map_err(|_| self::code(AccountError::RequestFailed))?
        .map_err(self::code)?;
    let account = account::manager(&app).map_err(self::code)?;
    let status = account
        .verify_email_otp(&email, &code, &device)
        .await
        .map_err(self::code)?;
    sync::account_signed_in(&app, &status.account.id).await;
    Ok(status)
}

#[tauri::command]
pub async fn account_get_me(app: AppHandle) -> Result<Option<AccountMeResponse>, String> {
    account::ensure_allowed().map_err(code)?;
    let account = account::manager(&app).map_err(code)?;
    account.me().await.map_err(code)
}

#[tauri::command]
pub async fn account_revoke_device(app: AppHandle, device_id: String) -> Result<(), String> {
    account::ensure_allowed().map_err(code)?;
    let account = account::manager(&app).map_err(code)?;
    account.revoke_device(&device_id).await.map_err(code)?;
    if account.identity().await.map_err(code)?.is_none() {
        sync::forget_account(&app).await;
    }
    Ok(())
}

#[tauri::command]
pub async fn account_start_trial(
    app: AppHandle,
    name: Option<String>,
    notice_version: Option<String>,
) -> Result<AccountTrialStatus, String> {
    account::ensure_allowed().map_err(code)?;
    let account = account::manager(&app).map_err(code)?;
    let trial = account
        .start_trial(name.as_deref(), notice_version.as_deref())
        .await
        .map_err(code)?;
    // The trial has started even if this check fails; the next one catches up.
    let synced =
        super::license::sync_started_trial(&app, trial.is_expired, trial.expires_at.as_deref());
    let _ = app.emit("license-status-changed", synced.await.ok());
    Ok(trial)
}

#[tauri::command]
pub async fn account_logout(app: AppHandle) -> Result<(), String> {
    let account = account::manager(&app).map_err(code)?;
    account.logout().await.map_err(code)?;
    sync::forget_account(&app).await;
    Ok(())
}

#[tauri::command]
pub async fn account_get_credits(app: AppHandle) -> Result<AccountCreditsResponse, String> {
    account::ensure_allowed().map_err(code)?;
    let account = account::manager(&app).map_err(code)?;
    account.credits().await.map_err(code)
}

#[tauri::command]
pub async fn account_create_billing_portal(
    app: AppHandle,
) -> Result<BillingPortalResponse, String> {
    account::ensure_allowed().map_err(code)?;
    let account = account::manager(&app).map_err(code)?;
    account.billing_portal().await.map_err(code)
}

#[tauri::command]
pub async fn account_sync_now(app: AppHandle) -> Result<sync::SyncNowSummary, String> {
    account::ensure_allowed().map_err(code)?;
    sync::sync_now(&app).await.map_err(code)
}

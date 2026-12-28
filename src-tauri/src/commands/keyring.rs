use crate::secure_store;
use tauri::AppHandle;

/// Validate key names to prevent edge cases and security issues
fn validate_key(key: &str) -> Result<(), String> {
    // Values only the app itself may read or change: the try count, the trial
    // clock, the paid licence key and the account session.
    if key.starts_with(secure_store::custom_ai::PREFIX)
        || [
            secure_store::custom_ai::BINDING,
            crate::license::access::TRY_KEY,
            crate::license::trial_clock::KEY,
            crate::license::keychain::LICENSE_KEY_NAME,
            crate::account::storage::ACCOUNT_SESSION_KEY,
        ]
        .contains(&key)
    {
        return Err("This key is managed by Voicetypr".to_string());
    }
    // Check if key is empty
    if key.is_empty() {
        return Err("Key cannot be empty".to_string());
    }

    // Check key length (reasonable limit)
    if key.len() > 256 {
        return Err("Key name too long (max 256 characters)".to_string());
    }

    // Check for path traversal attempts
    if key.contains("..") || key.contains("/") || key.contains("\\") {
        return Err("Key cannot contain path separators or '..'".to_string());
    }

    // Check for null bytes
    if key.contains('\0') {
        return Err("Key cannot contain null bytes".to_string());
    }

    // Check for control characters
    if key.chars().any(|c| c.is_control() && c != '\t') {
        return Err("Key cannot contain control characters".to_string());
    }

    Ok(())
}

#[tauri::command]
pub async fn keyring_set(app: AppHandle, key: String, value: String) -> Result<(), String> {
    // Validate key first
    validate_key(&key)?;

    if key == secure_store::custom_ai::KEY {
        return Err("Save the key with the custom provider configuration".into());
    }

    // Validate value isn't too large (10MB limit)
    if value.len() > 10 * 1024 * 1024 {
        return Err("Value too large (max 10MB)".to_string());
    }

    // Save to secure store, off the main thread: another process may hold it
    let saving = app.clone();
    let saving_key = key.clone();
    tauri::async_runtime::spawn_blocking(move || {
        secure_store::secure_set(&saving, &saving_key, &value)
    })
    .await
    .map_err(|_| "Failed to save to secure storage".to_string())??;
    if key.starts_with("stt_api_key_") {
        crate::menu::runtime::refresh(&app);
    }
    log::info!("Saved a value to secure store");
    Ok(())
}

#[tauri::command]
pub fn keyring_get(app: AppHandle, key: String) -> Result<Option<String>, String> {
    // Validate key first
    validate_key(&key)?;

    read_key(&app, &key)
}

pub(super) fn read_key<R: tauri::Runtime>(
    app: &AppHandle<R>,
    key: &str,
) -> Result<Option<String>, String> {
    if key == secure_store::custom_ai::KEY {
        // A stale CLI or frontend warmup must not receive the staged key.
        return Ok(super::ai::ai_custom::resolve(app, None)
            .ok()
            .and_then(|(_, key)| key));
    }
    secure_store::secure_get(app, key)
}

#[tauri::command]
pub async fn keyring_delete(app: AppHandle, key: String) -> Result<(), String> {
    // Validate key first
    validate_key(&key)?;

    if key == secure_store::custom_ai::KEY {
        return super::ai::ai_custom::edit_config(app, None).await;
    }

    // Delete from secure store, off the main thread: another process may hold it
    let deleting = app.clone();
    let deleting_key = key.clone();
    tauri::async_runtime::spawn_blocking(move || {
        secure_store::secure_delete(&deleting, &deleting_key)
    })
    .await
    .map_err(|_| "Failed to delete from secure storage".to_string())??;
    if key.starts_with("stt_api_key_") {
        crate::menu::runtime::refresh(&app);
    }
    log::info!("Deleted a value from secure store");
    Ok(())
}

#[tauri::command]
pub fn keyring_has(app: AppHandle, key: String) -> Result<bool, String> {
    // Validate key first
    validate_key(&key)?;

    // Check secure store
    read_key(&app, &key).map(|key| key.is_some())
}

#[cfg(test)]
mod tests {
    use super::validate_key;

    #[test]
    fn the_app_window_cannot_reset_the_try_count_or_the_trial_clock() {
        assert!(validate_key(crate::license::access::TRY_KEY).is_err());
        assert!(validate_key(crate::license::trial_clock::KEY).is_err());
        assert!(validate_key("stt_api_key_deepgram").is_ok());
    }

    #[test]
    fn the_app_window_cannot_read_or_replace_the_licence_key() {
        assert!(validate_key(crate::license::keychain::LICENSE_KEY_NAME).is_err());
    }

    #[test]
    fn the_app_window_cannot_touch_the_account_session() {
        assert!(validate_key("account_session").is_err());
    }
}

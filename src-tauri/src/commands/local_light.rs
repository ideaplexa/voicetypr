use crate::local_polish::delivery::DeliveryState;
use crate::local_polish::light::delivery::{LightDeliveryError, LocalLightDelivery};
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};

pub(crate) const EVENT: &str = "local-light-delivery-changed";

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct LocalLightStatus {
    pub supported: bool,
    pub platform: Option<&'static str>,
    pub enabled: bool,
    pub published: bool,
    pub state: DeliveryState,
    pub download_size: u64,
    pub model_size: u64,
    pub installed_size: u64,
}

fn delivery(app: &AppHandle) -> Result<Arc<LocalLightDelivery>, String> {
    app.try_state::<Arc<LocalLightDelivery>>()
        .map(|state| Arc::clone(&state))
        .ok_or_else(|| "Local Light delivery is not running".to_string())
}

async fn snapshot(
    app: &AppHandle,
    delivery: &Arc<LocalLightDelivery>,
    refresh: bool,
) -> Result<LocalLightStatus, String> {
    let state = if refresh {
        delivery.refresh().await
    } else {
        let receiver = delivery.subscribe();
        let state = *receiver.borrow();
        state
    };
    Ok(LocalLightStatus {
        supported: delivery.supported(),
        platform: delivery.platform(),
        enabled: crate::local_polish::labs::flag_on(app),
        published: delivery.published(),
        state,
        download_size: delivery.download_size(),
        model_size: delivery.model_size(),
        installed_size: delivery.installed_size().await,
    })
}

pub(crate) fn start_delivery_events(app: AppHandle, delivery: Arc<LocalLightDelivery>) {
    let mut states = delivery.subscribe();
    let event_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut last = *states.borrow_and_update();
        let _ = event_app.emit(EVENT, last);
        while states.changed().await.is_ok() {
            let state = *states.borrow_and_update();
            if state != last {
                last = state;
                let _ = event_app.emit(EVENT, state);
            }
        }
    });
    tauri::async_runtime::spawn(async move {
        let _ = delivery.recover().await;
        delivery.refresh().await;
        let _ = app.emit("polish-options-changed", ());
        crate::menu::runtime::refresh(&app);
    });
}

#[tauri::command]
pub async fn get_local_light_status(app: AppHandle) -> Result<LocalLightStatus, String> {
    let delivery = delivery(&app)?;
    snapshot(&app, &delivery, true).await
}

#[tauri::command]
pub async fn download_local_light_model(app: AppHandle) -> Result<LocalLightStatus, String> {
    let delivery = delivery(&app)?;
    match delivery.install_or_repair().await {
        Ok(()) | Err(LightDeliveryError::Cancelled) => {}
        Err(error) => return Err(error.to_string()),
    }
    let _ = app.emit("polish-options-changed", ());
    crate::menu::runtime::refresh(&app);
    snapshot(&app, &delivery, false).await
}

#[tauri::command]
pub async fn cancel_local_light_download(app: AppHandle) -> Result<(), String> {
    delivery(&app)?.cancel();
    Ok(())
}

#[tauri::command]
pub async fn delete_local_light_model(app: AppHandle) -> Result<LocalLightStatus, String> {
    let delivery = delivery(&app)?;
    delivery.remove().await.map_err(|error| error.to_string())?;
    let _ = app.emit("polish-options-changed", ());
    crate::menu::runtime::refresh(&app);
    snapshot(&app, &delivery, false).await
}

#[tauri::command]
pub async fn set_local_light_enabled(
    app: AppHandle,
    enabled: bool,
) -> Result<LocalLightStatus, String> {
    crate::commands::settings::persist_settings_and_invalidate(
        &app,
        |store| {
            store.set(crate::local_polish::labs::FLAG, serde_json::json!(enabled));
            Ok(())
        },
        |error| format!("Failed to save the Local Light setting: {error}"),
    )
    .await?;
    crate::local_polish::labs::sync_admission(&app);
    let _ = app.emit("polish-options-changed", ());
    crate::menu::runtime::refresh(&app);
    let delivery = delivery(&app)?;
    snapshot(&app, &delivery, false).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_serializes_the_frontend_delivery_contract() {
        let status = LocalLightStatus {
            supported: true,
            platform: Some("windows_x64"),
            enabled: false,
            published: true,
            state: DeliveryState::Downloading {
                received: 10,
                total: 20,
            },
            download_size: 30,
            model_size: 25,
            installed_size: 0,
        };
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            serde_json::json!({
                "supported": true,
                "platform": "windows_x64",
                "enabled": false,
                "published": true,
                "state": { "state": "downloading", "received": 10, "total": 20 },
                "download_size": 30,
                "model_size": 25,
                "installed_size": 0,
            })
        );
    }
}

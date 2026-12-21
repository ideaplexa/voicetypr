use super::emit::emit;
use super::version::{safe_app_version, safe_numeric_version};
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::LazyLock;

static STARTUP: LazyLock<Mutex<Vec<(&'static str, Value)>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
pub fn startup_properties() -> Vec<(&'static str, Value)> {
    STARTUP.lock().clone()
}
pub async fn startup(app: tauri::AppHandle) {
    use tauri_plugin_store::StoreExt;
    let ready = crate::recognition::recognition_availability_snapshot(&app)
        .await
        .any_available();
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let cpu = match cores {
        0 => "unknown",
        1..=4 => "small",
        5..=8 => "medium",
        _ => "large",
    };
    let os_version = sysinfo::System::os_version()
        .filter(|v| safe_numeric_version(v))
        .unwrap_or_else(|| "unknown".into());
    let version = env!("CARGO_PKG_VERSION");
    let properties = vec![
        ("version", version.into()),
        ("os_version", os_version.into()),
        ("cpu_class", cpu.into()),
        ("engine_ready", ready.into()),
        (
            "pill_mode",
            crate::commands::pill_feedback::pill_mode(&app).into(),
        ),
    ];
    *STARTUP.lock() = properties;
    crate::product_analytics::capture_at(crate::product_analytics::ProductEvent::AppStarted, 0);
    if let Ok(store) = app.store("settings") {
        if let Some(from) = store
            .get("observability_last_version")
            .and_then(|v| v.as_str().map(str::to_owned))
        {
            if from != version && safe_app_version(&from) {
                emit(
                    "app_updated",
                    vec![("from", from.into()), ("to", version.into())],
                    None,
                );
            }
        }
        store.set("observability_last_version", serde_json::json!(version));
        let _ = store.save();
    }
}

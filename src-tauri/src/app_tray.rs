use std::sync::Arc;
use tauri::{Emitter, Manager};

use crate::app_startup::show_main_window;
use crate::menu::build_tray_menu;
use crate::tray_status;

// Read the Windows taskbar theme (SystemUsesLightTheme) — deliberately distinct
// from the app theme (AppsUseLightTheme), because the tray icon lives on the
// taskbar and Windows lets the two differ (e.g. dark taskbar + light apps).
#[cfg(target_os = "windows")]
fn windows_taskbar_is_light() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .map(|v| v == 1)
        .unwrap_or(false)
}

// Pick the tray icon that contrasts with the current Windows taskbar theme:
// dark mark on a light taskbar, white mark on a dark taskbar. macOS uses a
// template icon that auto-adapts, so this is Windows-only.
#[cfg(target_os = "windows")]
pub(crate) fn apply_tray_theme_icon(app: &tauri::AppHandle) {
    if let Some(tray) = app.tray_by_id("main") {
        let icon = if windows_taskbar_is_light() {
            tauri::include_image!("icons/tray-light.png")
        } else {
            tauri::include_image!("icons/tray.png")
        };
        if let Err(e) = tray.set_icon(Some(icon)) {
            log::warn!("Failed to set theme-adaptive tray icon: {}", e);
        }
    }
}

type TrayBuilder = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

struct TrayRecovery {
    builder: TrayBuilder,
}

// `tray-icon` stores its inner handle in a non-atomic `Rc<RefCell<...>>`, while
// Tauri's `AppHandle::tray_by_id` clones that handle on the calling thread.
// Keep every `tray_by_id("main")` call strictly on the main UI thread; off-thread
// presence checks must read `TrayStatusState` instead.
pub(crate) fn tray_is_available(app: &tauri::AppHandle) -> bool {
    app.try_state::<tray_status::TrayStatusState>()
        .is_some_and(|state| state.snapshot().available)
}

fn current_tray_status(app: &tauri::AppHandle) -> tray_status::TrayStatus {
    app.state::<tray_status::TrayStatusState>().snapshot()
}

fn attempt_tray_creation(
    app: &tauri::AppHandle,
    builder: &TrayBuilder,
    source: &'static str,
) -> tray_status::TrayStatus {
    let state = app.state::<tray_status::TrayStatusState>();
    if app.tray_by_id("main").is_some() {
        return state.record_present();
    }

    let status = match builder() {
        Ok(()) => {
            let status = state.record_success();
            log::info!(
                "TRAY_CREATION | source={} | attempt={} | result=success",
                source,
                status.attempts
            );
            #[cfg(target_os = "windows")]
            apply_tray_theme_icon(app);
            status
        }
        Err(error) => {
            let status = state.record_failure(&error);
            log::warn!(
                "TRAY_CREATION | source={} | attempt={} | result=failure | error={}",
                source,
                status.attempts,
                error
            );
            status
        }
    };

    let _ = app.emit("tray-status-changed", &status);
    status
}

async fn attempt_tray_creation_on_main_thread(
    app: tauri::AppHandle,
    builder: TrayBuilder,
    source: &'static str,
) -> Result<tray_status::TrayStatus, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let attempt_app = app.clone();
    app.run_on_main_thread(move || {
        let status = attempt_tray_creation(&attempt_app, &builder, source);
        let _ = sender.send(status);
    })
    .map_err(|error| format!("Failed to schedule tray creation: {error}"))?;

    receiver
        .await
        .map_err(|_| "Tray creation task ended before returning a result".to_string())
}

fn schedule_deferred_tray_recovery(app: tauri::AppHandle, builder: TrayBuilder) {
    tauri::async_runtime::spawn(async move {
        for delay_secs in tray_status::DEFERRED_TRAY_RETRY_DELAYS_SECS {
            tokio::time::sleep(std::time::Duration::from_secs(delay_secs)).await;

            if tray_is_available(&app) {
                let status = current_tray_status(&app);
                let _ = app.emit("tray-status-changed", &status);
                return;
            }

            match attempt_tray_creation_on_main_thread(
                app.clone(),
                Arc::clone(&builder),
                "deferred",
            )
            .await
            {
                Ok(status) if status.available => return,
                Ok(_) => {}
                Err(error) => {
                    log::error!("Deferred tray recovery could not run: {}", error);
                    return;
                }
            }
        }

        let status = current_tray_status(&app);
        log::error!(
            "Tray icon remains unavailable after {} attempts; keeping the main window visible",
            status.attempts
        );
    });
}

#[tauri::command]
pub(crate) fn get_tray_status(app: tauri::AppHandle) -> tray_status::TrayStatus {
    current_tray_status(&app)
}

#[tauri::command]
pub(crate) async fn retry_tray_creation(
    app: tauri::AppHandle,
) -> Result<tray_status::TrayStatus, String> {
    if tray_is_available(&app) {
        return Ok(current_tray_status(&app));
    }

    let builder = Arc::clone(&app.state::<TrayRecovery>().builder);
    attempt_tray_creation_on_main_thread(app, builder, "manual").await
}

pub(crate) fn setup_tray(app: &mut tauri::App) {
    app.manage(tray_status::TrayStatusState::default());

    // Create tray icon
    use tauri::tray::{TrayIconBuilder, TrayIconEvent};

    // Build the tray menu using our helper function
    // Note: We need to block here since setup is sync
    let tray_app = app.app_handle().clone();
    let tray_builder: TrayBuilder = Arc::new(move || -> Result<(), String> {
        let menu = tauri::async_runtime::block_on(build_tray_menu(&tray_app))
            .map_err(|error| error.to_string())?;
        crate::menu::runtime::install(&menu);

        // Bare-mark template icon for the menubar (no background; adapts to light/dark).
        let tray_icon = tauri::include_image!("icons/tray.png");

        let _tray = TrayIconBuilder::with_id("main")
            .icon_templated(tray_icon)
            .tooltip("Voicetypr")
            .menu(&menu)
            // Windows: left-click opens the app, right-click opens this menu.
            .show_menu_on_left_click(!cfg!(target_os = "windows"))
            .on_menu_event(move |app, event| {
                crate::menu::actions::handle(app, event.id.as_ref());
            })
            .on_tray_icon_event(|tray, event| {
                if let TrayIconEvent::Click {
                    button: tauri::tray::MouseButton::Left,
                    button_state: tauri::tray::MouseButtonState::Up,
                    ..
                } = event
                {
                    let app = tray.app_handle();
                    show_main_window(app);
                }
            })
            .build(&tray_app)
            .map_err(|error| error.to_string())?;
        Ok(())
    });
    app.manage(TrayRecovery {
        builder: Arc::clone(&tray_builder),
    });

    // Tray creation can fail transiently while the OS status area is
    // starting. Preserve the nonfatal startup behavior from PR #96,
    // then continue with bounded delayed recovery instead of requiring
    // the user to restart the entire application.
    let mut tray_status = current_tray_status(app.app_handle());
    for startup_attempt in 1..=tray_status::STARTUP_TRAY_ATTEMPTS {
        tray_status = attempt_tray_creation(app.app_handle(), &tray_builder, "startup");
        if tray_status.available {
            break;
        }
        if startup_attempt < tray_status::STARTUP_TRAY_ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }

    if !tray_status.available {
        log::error!(
            "Tray icon creation failed after {} startup attempts; keeping the main window visible and scheduling recovery",
            tray_status.attempts
        );
        show_main_window(app.app_handle());
        schedule_deferred_tray_recovery(app.app_handle().clone(), Arc::clone(&tray_builder));
    }

    // Windows ignores macOS template icons, so a single white mark is
    // invisible on a light taskbar. Pick the icon that contrasts with the
    // current taskbar theme (refreshed on theme changes in on_window_event).
    #[cfg(target_os = "windows")]
    apply_tray_theme_icon(app.app_handle());
}

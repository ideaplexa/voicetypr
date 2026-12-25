use crate::commands::settings::{
    DEFAULT_INDICATOR_OFFSET, MAX_INDICATOR_OFFSET, MIN_INDICATOR_OFFSET,
};
use crate::utils::logger::*;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

mod geometry;
mod pill;
#[cfg(test)]
mod tests;

#[cfg(target_os = "macos")]
use geometry::constrain_window_position;
use geometry::{calculate_pill_position, logical_desktop_area, DesktopArea};
#[cfg(test)]
use pill::{needs_pill_creation, should_precreate_pill};

pub(crate) const PILL_WIDTH: f64 = crate::pill::geometry::CANVAS_WIDTH;
pub(crate) const PILL_HEIGHT: f64 = crate::pill::geometry::CANVAS_HEIGHT;

#[derive(Debug, Clone)]
pub struct WindowManager {
    app_handle: AppHandle,
    main_window: Arc<Mutex<Option<WebviewWindow>>>,
    pill_window: Arc<Mutex<Option<Arc<WebviewWindow>>>>,
    pill_creation: Arc<tokio::sync::Mutex<()>>,
}

impl WindowManager {
    pub fn new(app_handle: AppHandle) -> Self {
        log_with_context(
            log::Level::Info,
            "Window manager initialization",
            &[("operation", "WINDOW_MANAGER_INIT"), ("stage", "startup")],
        );

        // Get reference to main window on creation
        let main_window = app_handle.get_webview_window("main");

        let main_available = main_window.is_some();
        log_with_context(
            log::Level::Debug,
            "Window manager setup",
            &[
                ("main_window_available", main_available.to_string().as_str()),
                ("pill_window_created", "false"),
            ],
        );

        let window_manager = Self {
            app_handle,
            main_window: Arc::new(Mutex::new(main_window)),
            pill_window: Arc::new(Mutex::new(None)),
            pill_creation: Arc::new(tokio::sync::Mutex::new(())),
        };

        log_with_context(
            log::Level::Info,
            "Window manager ready",
            &[("operation", "WINDOW_MANAGER_INIT"), ("result", "success")],
        );

        window_manager
    }

    /// Get the main window reference
    pub fn get_main_window(&self) -> Option<WebviewWindow> {
        match self.main_window.lock() {
            Ok(guard) => guard.clone(),
            Err(e) => {
                log::error!("Main window mutex is poisoned: {}", e);
                None
            }
        }
    }

    /// Emit event to specific window
    pub fn emit_to_window(
        &self,
        window_id: &str,
        event: &str,
        payload: serde_json::Value,
    ) -> Result<(), String> {
        // Only log critical events
        if matches!(event, "recording-state-changed" | "transcription-complete") {
            log::debug!("emit_to_window: window='{}', event='{}'", window_id, event);
        }

        let window = match window_id {
            "main" => self.get_main_window(),
            "pill" => self.get_pill_window(),
            _ => None,
        };

        if let Some(window) = window {
            // Skip visibility check for performance

            // Check if window is visible or if it's a critical event
            let is_critical = matches!(event, "recording-state-changed" | "transcription-complete");

            // Check if window is visible or if it's a critical event

            match window.emit(event, payload.clone()) {
                Ok(_) => {}
                Err(e) => {
                    if is_critical {
                        log::error!(
                            "[FLOW] Failed to emit critical event '{}' to {} window: {}",
                            event,
                            window_id,
                            e
                        );
                        // For critical events, retry with app-wide emission
                        if let Err(e2) = self.app_handle.emit(event, payload) {
                            log::error!("Also failed app-wide emission: {}", e2);
                        }
                    } else {
                        log::debug!(
                            "Failed to emit '{}' event to {} window: {}",
                            event,
                            window_id,
                            e
                        );
                    }
                    return Err(e.to_string());
                }
            }
        } else {
            log::debug!(
                "Cannot emit '{}' event - {} window not found",
                event,
                window_id
            );
            // For critical events when window not found, try app-wide emission
            let is_critical = matches!(event, "recording-state-changed" | "transcription-complete");

            // Queue critical pill events so they can be delivered when the pill window is created
            if is_critical && window_id == "pill" {
                let app_state = self.app_handle.state::<crate::AppState>();
                app_state.queue_pill_event(event, payload.clone());
            }

            if is_critical {
                if let Err(e) = self.app_handle.emit(event, payload) {
                    log::error!("App-wide emission also failed: {}", e);
                }
            }
        }

        Ok(())
    }

    /// Emit event to pill window only
    pub fn emit_to_pill(&self, event: &str, payload: serde_json::Value) -> Result<(), String> {
        self.emit_to_window("pill", event, payload)
    }

    /// Emit event to main window only
    pub fn emit_to_main(&self, event: &str, payload: serde_json::Value) -> Result<(), String> {
        self.emit_to_window("main", event, payload)
    }

    /// Get the current pill indicator position from settings
    fn get_pill_position_setting(&self) -> String {
        use tauri_plugin_store::StoreExt;
        if let Ok(store) = self.app_handle.store("settings") {
            store
                .get("pill_indicator_position")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "bottom-center".to_string())
        } else {
            "bottom-center".to_string()
        }
    }

    /// Get the current pill indicator offset from settings (in pixels)
    fn get_pill_offset_setting(&self) -> f64 {
        use tauri_plugin_store::StoreExt;
        if let Ok(store) = self.app_handle.store("settings") {
            store
                .get("pill_indicator_offset")
                .and_then(|v| v.as_u64())
                .map(|v| v.clamp(MIN_INDICATOR_OFFSET as u64, MAX_INDICATOR_OFFSET as u64) as f64)
                .unwrap_or(DEFAULT_INDICATOR_OFFSET as f64)
        } else {
            DEFAULT_INDICATOR_OFFSET as f64
        }
    }

    fn calculate_pill_canvas_position_for(&self, position: &str) -> (f64, f64) {
        let desktop_area = self.get_positioning_area();
        let edge_offset = self.get_pill_offset_setting();
        let pill_position = calculate_pill_position(position, desktop_area, edge_offset);

        #[cfg(target_os = "macos")]
        let pill_position = constrain_window_position(
            pill_position,
            (
                crate::pill::geometry::LEGACY_WIDTH,
                crate::pill::geometry::LEGACY_HEIGHT,
            ),
            desktop_area,
        );

        crate::pill::geometry::Geometry::new(position).canvas_origin(pill_position)
    }

    /// Work area of the app/cursor display captured at recording start.
    fn get_positioning_area(&self) -> DesktopArea {
        crate::pill::positioning::monitor(&self.app_handle)
            .and_then(|monitor| {
                let work = monitor.work_area();
                let pos = monitor.position();
                let size = monitor.size();
                let (x, y, width, height) = crate::pill::positioning::select_area(
                    (
                        work.position.x,
                        work.position.y,
                        work.size.width,
                        work.size.height,
                    ),
                    (pos.x, pos.y, size.width, size.height),
                );
                logical_desktop_area(x, y, width, height, monitor.scale_factor())
            })
            .unwrap_or_else(|| DesktopArea::new(0.0, 0.0, 1920.0, 1080.0))
    }

    fn emit_pill_geometry(&self, window: &WebviewWindow) {
        let _ = self.app_handle.emit_to(
            window.label(),
            "pill-geometry",
            crate::pill::geometry::Geometry::new(&self.get_pill_position_setting()),
        );
    }

    fn calculate_center_position(&self) -> (f64, f64) {
        let position = self.get_pill_position_setting();
        self.calculate_pill_canvas_position_for(&position)
    }

    /// Reposition pill window using the current placement setting.
    /// Called when monitor configuration changes (display connect/disconnect, resolution change).
    pub fn reposition_floating_windows(&self) {
        use tauri::LogicalPosition;

        let position = self.get_pill_position_setting();
        let (pill_x, pill_y) = self.calculate_pill_canvas_position_for(&position);

        // Reposition pill window
        if let Some(pill) = self.get_pill_window() {
            self.emit_pill_geometry(&pill);
            if let Err(e) = pill.set_position(LogicalPosition::new(pill_x, pill_y)) {
                crate::telemetry::native_error("positioning");
                log::warn!("Failed to reposition pill window: {}", e);
            } else {
                log::info!("Repositioned pill window to ({}, {})", pill_x, pill_y);
            }
        }
    }

    /// Reposition pill window to a specific position.
    /// Called when the pill_indicator_position setting changes.
    pub fn reposition_floating_windows_with_position(&self, position: &str) {
        use tauri::LogicalPosition;

        let (pill_x, pill_y) = self.calculate_pill_canvas_position_for(position);

        // Reposition pill window
        if let Some(pill) = self.get_pill_window() {
            self.emit_pill_geometry(&pill);
            if let Err(e) = pill.set_position(LogicalPosition::new(pill_x, pill_y)) {
                crate::telemetry::native_error("positioning");
                log::warn!("Failed to reposition pill window: {}", e);
            } else {
                log::info!(
                    "Repositioned pill window to ({}, {}) for position '{}'",
                    pill_x,
                    pill_y,
                    position
                );
            }
        }
    }
}

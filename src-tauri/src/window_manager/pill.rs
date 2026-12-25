use super::{WindowManager, PILL_HEIGHT, PILL_WIDTH};
use std::sync::Arc;
use tauri::{Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// Creation is idempotent: an existing, live pill window is always reused.
pub(super) fn needs_pill_creation(window_exists: bool) -> bool {
    !window_exists
}

/// The hidden window is only worth its idle webview when the island can ever show.
pub(super) fn should_precreate_pill(mode: &str) -> bool {
    mode != "never"
}

impl WindowManager {
    /// The cached pill window, cloned out: callers must not hold the lock while
    /// using it, because window calls from a worker wait on the main thread.
    fn cached_pill(&self) -> Option<Arc<WebviewWindow>> {
        match self.pill_window.lock() {
            Ok(guard) => guard.clone(),
            Err(e) => {
                log::error!("Pill window mutex is poisoned: {}", e);
                None
            }
        }
    }

    /// Clear a stale entry, unless a newer window has replaced it meanwhile.
    /// Compared by pointer: `WebviewWindow` equality only compares labels.
    fn forget_pill(&self, stale: &Arc<WebviewWindow>) {
        if let Ok(mut guard) = self.pill_window.lock() {
            if guard.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, stale)) {
                *guard = None;
                log::debug!("Pill window reference is stale, cleared");
            }
        }
    }

    /// Get the pill window reference (validates window is still alive)
    pub fn get_pill_window(&self) -> Option<WebviewWindow> {
        if let Some(window) = self.cached_pill() {
            if window.is_closable().is_ok() {
                return Some((*window).clone());
            }
            self.forget_pill(&window);
        }

        // Fallback: Check if pill window exists in Tauri but not in our cache
        let window = self.app_handle.get_webview_window("pill")?;
        window.is_closable().ok()?;
        log::debug!("Found pill window via app_handle fallback, caching it");
        // A window stored while we were validating is newer: keep and return it.
        let mut guard = self.pill_window.lock().ok()?;
        Some((**guard.get_or_insert_with(|| Arc::new(window))).clone())
    }

    /// Check if pill window exists and is valid
    pub fn has_pill_window(&self) -> bool {
        self.get_pill_window().is_some()
    }

    /// Store the pill window reference
    pub fn set_pill_window(&self, window: WebviewWindow) {
        let mut pill_guard = match self.pill_window.lock() {
            Ok(guard) => guard,
            Err(e) => {
                log::error!("Failed to lock pill window mutex for storing window: {}", e);
                return;
            }
        };
        *pill_guard = Some(Arc::new(window));
        log::debug!("Stored pill window reference");
    }

    /// Show the pill window, creating it if necessary (with retry logic)
    pub async fn show_pill_window(&self) -> Result<(), String> {
        const MAX_RETRIES: u32 = 3;
        const RETRY_DELAY_MS: u64 = 100;

        for attempt in 1..=MAX_RETRIES {
            match self.show_pill_window_internal().await {
                Ok(_) => return Ok(()),
                Err(e) => {
                    crate::telemetry::native_error("show");
                    if attempt < MAX_RETRIES {
                        log::warn!(
                            "Failed to show pill window (attempt {}): {}. Retrying...",
                            attempt,
                            e
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(RETRY_DELAY_MS)).await;
                    } else {
                        return Err(format!(
                            "Failed to show pill window after {} attempts: {}",
                            MAX_RETRIES, e
                        ));
                    }
                }
            }
        }

        unreachable!()
    }

    /// Internal implementation of show_pill_window
    async fn show_pill_window_internal(&self) -> Result<(), String> {
        let _creation = self.pill_creation.lock().await;
        // Serialize creation, and drop the cache lock before dispatching UI work.
        let existing = self.get_pill_window();
        if !needs_pill_creation(existing.is_some()) {
            if let Some(window) = existing {
                let (x, y) = self.calculate_center_position();
                window
                    .set_position(tauri::LogicalPosition::new(x, y))
                    .map_err(|e| e.to_string())?;
                self.emit_pill_geometry(&window);
                crate::pill::native::show(&window)?;
                crate::pill::hit_test::start(&window);
            }
            return Ok(());
        }
        self.create_pill_window(true).await?;
        Ok(())
    }

    /// Startup is generation-owned, including after creation and the UI hop.
    pub(crate) async fn show_pill_window_for_take(&self, generation: u64) -> Result<(), String> {
        let creation = self.pill_creation.lock().await;
        let window = match self.get_pill_window() {
            Some(window) => window,
            None => self.create_pill_window(false).await?,
        };
        drop(creation);
        let manager = self.clone();
        let app = self.app_handle.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.app_handle
            .run_on_main_thread(move || {
                let state = app.state::<crate::AppState>();
                let result = state
                    .pending_start
                    .with_active(&state, generation, || {
                        let (x, y) = manager.calculate_center_position();
                        window
                            .set_position(tauri::LogicalPosition::new(x, y))
                            .map_err(|e| e.to_string())?;
                        manager.emit_pill_geometry(&window);
                        // Already on the UI thread: native::show executes inline.
                        crate::pill::native::show(&window)?;
                        crate::pill::hit_test::start(&window);
                        Ok(())
                    })
                    .unwrap_or(Ok(()));
                let _ = sender.send(result);
            })
            .map_err(|error| error.to_string())?;
        receiver.await.map_err(|error| error.to_string())?
    }

    /// Create the hidden pill window once, shortly after startup, so the first
    /// recording only has to show it. Idempotent, and skipped for the "never" mode.
    /// Must run from an async task (the builder hops to the main thread), never
    /// from a sync command (Windows can deadlock).
    pub async fn precreate_pill_window(&self) -> Result<bool, String> {
        if !should_precreate_pill(&crate::commands::pill_feedback::pill_mode(&self.app_handle)) {
            return Ok(false);
        }
        let _creation = self.pill_creation.lock().await;
        if !needs_pill_creation(self.get_pill_window().is_some()) {
            return Ok(false);
        }
        self.create_pill_window(false).await?;
        Ok(true)
    }

    /// Build, natively configure (panel conversion + focus safety, exactly once per
    /// window) and cache the pill window. The caller holds `pill_creation`.
    async fn create_pill_window(&self, show: bool) -> Result<WebviewWindow, String> {
        // Close any orphaned pill window that might exist in Tauri but not in our cache
        if let Some(orphan) = self.app_handle.get_webview_window("pill") {
            log::debug!("Closing orphaned pill window before creating new one");
            let _ = orphan.close();
            // Small delay to ensure window is fully closed
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        // Create new window
        log::info!("Pill create stage: entry");

        // Always use fixed center-bottom position
        let (position_x, position_y) = self.calculate_center_position();
        log::info!(
            "Positioning pill at center-bottom: ({}, {})",
            position_x,
            position_y
        );

        let pill_builder = WebviewWindowBuilder::new(
            &self.app_handle,
            "pill",
            WebviewUrl::App("pill.html".into()),
        )
        .title("Recording")
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        // Debug builds can opt out so E2E runs can screenshot the island.
        .content_protected(
            !cfg!(debug_assertions) || std::env::var_os("VOICETYPR_E2E_CAPTURE_PILL").is_none(),
        )
        .decorations(false)
        .transparent(true)
        .shadow(false) // Disabled to fix Windows transparency issue
        .skip_taskbar(true)
        .inner_size(PILL_WIDTH, PILL_HEIGHT)
        .accept_first_mouse(true)
        .position(position_x, position_y)
        .visible(false) // Configure native safety before the first show
        .focusable(false)
        .focused(false); // Don't steal focus

        // Disable context menu only in production builds
        #[cfg(not(debug_assertions))]
        let pill_builder = pill_builder.initialization_script(
            "document.addEventListener('contextmenu', e => e.preventDefault());",
        );

        #[cfg(debug_assertions)]
        let pill_builder = pill_builder;

        let pill_window = pill_builder.build().map_err(|e| e.to_string())?;
        log::info!("Pill create stage: builder_returned");
        if let Err(error) = pill_window.set_ignore_cursor_events(true) {
            crate::telemetry::native_error("hit_testing");
            log::warn!("Pill create stage: click_through_err: {}", error);
        } else {
            log::info!("Pill create stage: click_through_ok");
        }

        crate::pill::native::configure(&pill_window)?;
        log::info!("Pill create stage: configured");
        crate::pill::native::prepare_idle(&pill_window)?;
        self.emit_pill_geometry(&pill_window);
        if show {
            crate::pill::native::show(&pill_window)?;
            crate::pill::hit_test::start(&pill_window);
        }

        // Emit current recording state to the pill window
        let app_state = pill_window.app_handle().state::<crate::AppState>();
        let current_state = app_state.get_current_state();
        let _ = pill_window.emit(
            "recording-state-changed",
            crate::state::app_state::recording_state_payload(
                current_state,
                None,
                crate::commands::audio::current_recording_generation(),
            ),
        );

        self.set_pill_window(pill_window.clone());

        log::info!(
            "Pill window created{} at ({}, {})",
            if show { " and shown" } else { " hidden" },
            position_x,
            position_y
        );

        // After creating the pill window, flush any queued critical events in the background
        let app_for_flush = self.app_handle.clone();
        tauri::async_runtime::spawn(async move {
            crate::flush_pill_event_queue(&app_for_flush).await;
        });

        Ok(pill_window)
    }

    /// Hide the pill window (don't close it) with retry logic
    /// Hide the pill: `true` only when a shown pill was hidden by this call.
    pub async fn hide_pill_window(&self) -> Result<bool, String> {
        if crate::commands::pill_feedback::pill_mode(&self.app_handle) == "never" {
            crate::commands::pill_feedback::release_feedback_ownership();
        }
        if crate::commands::pill_feedback::feedback_owned() {
            return Ok(false);
        }
        crate::pill::hit_test::stop(&self.app_handle);
        const MAX_RETRIES: u32 = 3;
        const RETRY_DELAY_MS: u64 = 50;

        for attempt in 1..=MAX_RETRIES {
            // Get the window reference inside the retry loop to handle stale references
            if let Some(window) = self.cached_pill() {
                // Verify window is still valid before trying to hide
                if window.is_closable().is_err() {
                    self.forget_pill(&window);
                    return Ok(false);
                }

                let shown = crate::pill::native::is_shown(&window);
                match crate::pill::native::hide(&window) {
                    Ok(_) => {
                        log::info!("Pill window hidden");
                        return Ok(shown);
                    }
                    Err(e) => {
                        // Check if error is because window was closed
                        if !window.is_closable().unwrap_or(false) {
                            self.forget_pill(&window);
                            return Ok(false);
                        }

                        if attempt < MAX_RETRIES {
                            log::warn!(
                                "Failed to hide pill window (attempt {}): {}. Retrying...",
                                attempt,
                                e
                            );
                            tokio::time::sleep(std::time::Duration::from_millis(RETRY_DELAY_MS))
                                .await;
                        } else {
                            return Err(format!(
                                "Failed to hide pill window after {} attempts: {}",
                                MAX_RETRIES, e
                            ));
                        }
                    }
                }
            } else {
                // No window to hide
                return Ok(false);
            }
        }

        Ok(false)
    }

    /// Close the pill window (actually destroy it)
    pub async fn close_pill_window(&self) -> Result<(), String> {
        crate::commands::pill_feedback::renderer_closed();
        crate::pill::hit_test::stop(&self.app_handle);
        // Take the window out of the mutex
        let window = {
            match self.pill_window.lock() {
                Ok(mut pill_guard) => pill_guard.take(),
                Err(e) => {
                    log::error!("Pill window mutex is poisoned during close: {}", e);
                    return Ok(());
                }
            }
        };

        if let Some(window) = window {
            // Hide first (alpha mode also clears its logical visibility)
            let _ = crate::pill::native::hide(&window);

            // Then close
            window.close().map_err(|e| e.to_string())?;
            log::info!("Pill window closed");
        }

        Ok(())
    }

    /// Check if pill window is visible
    pub fn is_pill_visible(&self) -> bool {
        // Check both that window is valid and visible
        self.cached_pill().is_some_and(|window| {
            window.is_closable().is_ok() && crate::pill::native::is_shown(&window)
        })
    }
}

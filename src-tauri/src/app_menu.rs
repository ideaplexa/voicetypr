use tauri::Emitter;

#[cfg(target_os = "macos")]
const APP_CLOSE_TO_TRAY_ID: &str = "app-close-to-tray";
#[cfg(target_os = "macos")]
const APP_QUIT_ID: &str = "app-quit";
#[cfg(target_os = "macos")]
const HELP_CHECK_UPDATES_ID: &str = "help-check-updates";
#[cfg(target_os = "macos")]
const HELP_REPORT_PROBLEM_ID: &str = "help-report-problem";
#[cfg(target_os = "macos")]
const HELP_RELEASE_NOTES_ID: &str = "help-release-notes";

/// Custom macOS app menu. Mirrors Tauri's default but: (1) Cmd+Q closes the window
/// and keeps dictation running in the menu bar, and its label says so; the item after
/// it really quits, as the tray menu and Dock -> Quit do; (2) About/Hide labels are
/// branded "Voicetypr" with Ideaplexa LLC metadata; (3) a Help submenu offers updates,
/// the in-app problem report, and release notes.
#[cfg(target_os = "macos")]
pub(crate) fn build_app_menu(
    app: &tauri::AppHandle,
) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{AboutMetadataBuilder, Menu, MenuItem, PredefinedMenuItem, Submenu};

    let about_metadata = AboutMetadataBuilder::new()
        .name(Some("Voicetypr"))
        .version(Some(env!("CARGO_PKG_VERSION")))
        .copyright(Some("© Ideaplexa LLC"))
        .authors(Some(vec!["Ideaplexa LLC".to_string()]))
        .website(Some("https://voicetypr.com"))
        .website_label(Some("voicetypr.com"))
        .build();

    let close_to_tray = MenuItem::with_id(
        app,
        APP_CLOSE_TO_TRAY_ID,
        "Close Window, Keep Running in Menu Bar",
        true,
        Some("CmdOrCtrl+Q"),
    )?;
    let quit = MenuItem::with_id(
        app,
        APP_QUIT_ID,
        "Quit Voicetypr Completely",
        true,
        Some("CmdOrCtrl+Alt+Q"),
    )?;

    let app_menu = Submenu::with_items(
        app,
        "Voicetypr",
        true,
        &[
            &PredefinedMenuItem::about(app, Some("About Voicetypr"), Some(about_metadata))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, Some("Hide Voicetypr"))?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &close_to_tray,
            &quit,
        ],
    )?;

    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;

    let check_updates = MenuItem::with_id(
        app,
        HELP_CHECK_UPDATES_ID,
        "Check for Updates…",
        true,
        None::<&str>,
    )?;
    let report_problem = MenuItem::with_id(
        app,
        HELP_REPORT_PROBLEM_ID,
        "Report a Problem…",
        true,
        None::<&str>,
    )?;
    let release_notes = MenuItem::with_id(
        app,
        HELP_RELEASE_NOTES_ID,
        "Release Notes",
        true,
        None::<&str>,
    )?;

    let help_menu = Submenu::with_items(
        app,
        "Help",
        true,
        &[
            &check_updates,
            &PredefinedMenuItem::separator(app)?,
            &report_problem,
            &release_notes,
        ],
    )?;

    Menu::with_items(app, &[&app_menu, &edit_menu, &help_menu])
}

pub(crate) fn handle_menu_event(app: &tauri::AppHandle, event: tauri::menu::MenuEvent) {
    use tauri_plugin_opener::OpenerExt;
    let id = event.id();
    if id == APP_CLOSE_TO_TRAY_ID {
        crate::app_startup::hide_main_window(app);
    } else if id == APP_QUIT_ID {
        app.exit(0);
    } else if id == HELP_CHECK_UPDATES_ID {
        let _ = app.emit("tray-check-updates", ());
    } else if id == HELP_REPORT_PROBLEM_ID {
        crate::app_startup::show_main_window(app);
        let _ = app.emit_to(
            "main",
            "main-navigate",
            serde_json::json!({ "screen": "report-problem", "telemetry_source": "app" }),
        );
    } else if id == HELP_RELEASE_NOTES_ID {
        let _ = app.opener().open_url(
            "https://github.com/ideaplexa/voicetypr/releases",
            None::<&str>,
        );
    }
}

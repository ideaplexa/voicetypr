use tauri::Emitter;

#[cfg(target_os = "macos")]
const APP_QUIT_TO_TRAY_ID: &str = "app-quit-to-tray";
#[cfg(target_os = "macos")]
const HELP_CHECK_UPDATES_ID: &str = "help-check-updates";
#[cfg(target_os = "macos")]
const HELP_REPORT_ISSUE_ID: &str = "help-report-issue";
#[cfg(target_os = "macos")]
const HELP_RELEASE_NOTES_ID: &str = "help-release-notes";

/// Custom macOS app menu. Mirrors Tauri's default but: (1) the app-menu Quit (Cmd+Q)
/// is a normal item that hides to the tray instead of the predefined Quit (which maps
/// to native `terminate:` and can't be intercepted) — true quit stays on the tray menu
/// and Dock -> Quit; (2) About/Hide labels are branded "Voicetypr" with Ideaplexa LLC
/// metadata; (3) a Help submenu links updates, issues, and release notes.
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

    let quit_to_tray = MenuItem::with_id(
        app,
        APP_QUIT_TO_TRAY_ID,
        "Quit Voicetypr",
        true,
        Some("CmdOrCtrl+Q"),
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
            &quit_to_tray,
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
    let report_issue = MenuItem::with_id(
        app,
        HELP_REPORT_ISSUE_ID,
        "Report an Issue",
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
            &report_issue,
            &release_notes,
        ],
    )?;

    Menu::with_items(app, &[&app_menu, &edit_menu, &help_menu])
}

pub(crate) fn handle_menu_event(app: &tauri::AppHandle, event: tauri::menu::MenuEvent) {
    use tauri_plugin_opener::OpenerExt;
    let id = event.id();
    if id == APP_QUIT_TO_TRAY_ID {
        // Cmd+Q / app-menu Quit: hide to tray instead of terminating.
        crate::app_startup::hide_main_window(app);
    } else if id == HELP_CHECK_UPDATES_ID {
        let _ = app.emit("tray-check-updates", ());
    } else if id == HELP_REPORT_ISSUE_ID {
        let _ = app.opener().open_url(
            "https://github.com/ideaplexa/voicetypr/issues",
            None::<&str>,
        );
    } else if id == HELP_RELEASE_NOTES_ID {
        let _ = app.opener().open_url(
            "https://github.com/ideaplexa/voicetypr/releases",
            None::<&str>,
        );
    }
}

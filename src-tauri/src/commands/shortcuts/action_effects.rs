use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

pub async fn latest_copyable_transcription_text(app: &AppHandle) -> Result<Option<String>, String> {
    let store = app
        .store("transcriptions")
        .map_err(|e| format!("Failed to open transcriptions store: {}", e))?;
    let mut entries: Vec<(String, serde_json::Value)> = Vec::new();
    for key in store.keys() {
        if let Some(value) = store.get(&key) {
            entries.push((key.to_string(), value));
        }
    }

    Ok(
        crate::menu::latest_copyable_transcription_id(&entries).and_then(|timestamp| {
            store.get(&timestamp).and_then(|value| {
                value
                    .get("text")
                    .and_then(|text| text.as_str().map(str::to_string))
            })
        }),
    )
}

/// Pure decision function: what should ai_enabled become?
/// Returns None if enabling is refused (no usable AI setup).
pub fn next_ai_enabled(current: bool, can_enable: bool) -> Option<bool> {
    if current {
        Some(false) // always allow disabling
    } else if can_enable {
        Some(true)
    } else {
        None // refuse to enable without a usable AI setup
    }
}

/// Stages the Polish on/off switch. Turning it on also settles the style (the
/// onboarding pick once, else the one already chosen, else Clean): a preset that
/// needs no AI would mean "on but never polishing". Turning it off leaves the
/// style and language saved for next time.
pub fn stage_polish_switch<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    enabled: bool,
) -> Result<(), String> {
    store.set("ai_enabled", serde_json::Value::Bool(enabled));
    if enabled {
        let options = crate::ai::starting_style::take_enabled_options(store);
        store.set(
            "enhancement_options",
            serde_json::to_value(options).map_err(|e| e.to_string())?,
        );
    }
    Ok(())
}

pub async fn toggle_ai_formatting(app: AppHandle) -> Result<(), String> {
    // Shared CLI-aware readiness — the same gate the Polish screen uses.
    // Agent-CLI providers (Claude Code) are subscription-authenticated local
    // CLIs with no API key and no catalog model, so the previous
    // `has_api_key && !model.is_empty()` check permanently refused to enable
    // Polish for them from the tray or the shortcut. Cloud providers keep
    // their model + credential requirements.
    let can_enable = crate::commands::ai::has_ai_model_and_key(&app)?;
    let current = {
        let store = app.store("settings").map_err(|e| e.to_string())?;
        store
            .get("ai_enabled")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
    };

    match next_ai_enabled(current, can_enable) {
        Some(true) => {
            crate::commands::settings::persist_settings_and_invalidate(
                &app,
                |store| stage_polish_switch(store, true),
                std::convert::identity,
            )
            .await?;
            crate::outcome::present(
                &app,
                crate::outcome::Scope::Session,
                crate::outcome::Outcome::Changed(crate::outcome::Changed::PolishOn),
            );
            let _ = crate::emit_to_window(&app, "main", "ai-enabled-changed", true);
        }
        Some(false) => {
            crate::commands::settings::persist_settings_and_invalidate(
                &app,
                |store| stage_polish_switch(store, false),
                std::convert::identity,
            )
            .await?;
            crate::outcome::present(
                &app,
                crate::outcome::Scope::Session,
                crate::outcome::Outcome::Changed(crate::outcome::Changed::PolishOff),
            );
            let _ = crate::emit_to_window(&app, "main", "ai-enabled-changed", false);
        }
        None => {
            crate::outcome::present(
                &app,
                crate::outcome::Scope::Session,
                crate::outcome::Outcome::Changed(crate::outcome::Changed::PolishNeedsSetup),
            );
        }
    }
    Ok(())
}

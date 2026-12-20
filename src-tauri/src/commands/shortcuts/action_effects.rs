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

fn clean_dictation_options() -> serde_json::Value {
    serde_json::json!({ "preset": "CleanDictation" })
}

fn personal_dictation_options() -> serde_json::Value {
    serde_json::json!({ "preset": "PersonalDictation" })
}

/// Pure decision: when enabling Polish, should the stored global preset be
/// normalized to Clean? Clean is the only enabled global preset; reshaping is
/// selected through per-app rules. Any stored preset that does not already
/// resolve to Clean is normalized so a tray or shortcut enable cannot resurrect
/// PersonalDictation or a legacy global reshaping preset.
pub fn should_normalize_preset_to_clean_on_enable(stored_preset: Option<&str>) -> bool {
    match stored_preset {
        Some(preset) => {
            crate::ai::prompts::migrate_preset_str(preset, true)
                != crate::ai::prompts::EnhancementPreset::CleanDictation
        }
        None => false,
    }
}

fn stored_global_preset_needs_clean_normalization(app: &AppHandle) -> Result<bool, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let raw = store.get("enhancement_options").and_then(|value| {
        value
            .get("preset")
            .and_then(|p| p.as_str().map(String::from))
    });
    Ok(should_normalize_preset_to_clean_on_enable(raw.as_deref()))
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
            // Enabling ai_enabled alone is not enough to polish: the resolver
            // only runs AI when the effective preset requires it. A preset left
            // at PersonalDictation means "on but never polishing," and a stale
            // global reshaping preset (Notes/Message/…) would silently reshape.
            // Move the global preset in lockstep with the switch (mirrors the
            // Polish screen toggle) — Clean is the only "on" global preset now,
            // reshaping is per-app — so the tray/shortcut can't persist an
            // inert or legacy-reshaping state without the screen's migration.
            let normalize_to_clean = stored_global_preset_needs_clean_normalization(&app)?;
            crate::commands::settings::persist_settings_and_invalidate(
                &app,
                move |store| {
                    store.set("ai_enabled", serde_json::Value::Bool(true));
                    if store.has(crate::ai::starting_style::KEY) {
                        let options = crate::ai::starting_style::take_enabled_options(store);
                        store.set(
                            "enhancement_options",
                            serde_json::to_value(options).map_err(|e| e.to_string())?,
                        );
                    } else if normalize_to_clean {
                        store.set("enhancement_options", clean_dictation_options());
                    }
                    Ok(())
                },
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
                |store| {
                    store.set("ai_enabled", serde_json::Value::Bool(false));
                    store.set("enhancement_options", personal_dictation_options());
                    Ok(())
                },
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

//! Per-provider reasoning level and fast mode for the native (genai-backed)
//! providers: openai, anthropic, gemini. Mirrors the agent-CLI maps so the
//! settings payload carries one `reasoningByProvider` / `fastModeByProvider`
//! contract for every configurable provider.
use super::catalog;
use crate::commands::settings::persist_settings_and_invalidate;
use serde_json::json;
use std::collections::HashMap;

pub const NATIVE_REASONING_KEY: &str = "ai_native_reasoning_by_provider";
pub const NATIVE_FAST_MODE_KEY: &str = "ai_native_fast_mode_by_provider";

pub const NATIVE_REASONING_LEVELS: [&str; 5] = catalog::REASONING_LEVEL_ORDER;

/// Native provider ids (genai-backed providers with a real adapter).
fn native_provider_ids() -> Vec<String> {
    catalog::launch_providers()
        .into_iter()
        .map(|provider| provider.id)
        .filter(|id| catalog::is_native_provider(id))
        .collect()
}

fn load_raw_native_reasoning<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> HashMap<String, String> {
    store
        .get(NATIVE_REASONING_KEY)
        .and_then(|value| serde_json::from_value::<HashMap<String, String>>(value.clone()).ok())
        .unwrap_or_default()
}

fn write_native_reasoning_entry<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    provider: &str,
    reasoning: &str,
) {
    let mut levels = load_raw_native_reasoning(store);
    levels.insert(provider.to_string(), reasoning.to_string());
    store.set(NATIVE_REASONING_KEY, json!(levels));
}

pub fn load_native_reasoning<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> HashMap<String, String> {
    let mut levels = load_raw_native_reasoning(store);
    for provider in native_provider_ids() {
        let normalized = levels
            .get(&provider)
            .filter(|level| NATIVE_REASONING_LEVELS.contains(&level.as_str()))
            .cloned()
            .unwrap_or_else(|| catalog::DEFAULT_REASONING_LEVEL.to_string());
        levels.insert(provider, normalized);
    }
    levels
}

/// Effective effort for one native provider/model pair. An explicit valid
/// saved level always wins verbatim; an unset small/fast reasoning model uses
/// its cheapest supported level; everything else keeps the historical medium.
pub fn effective_native_reasoning<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    provider: &str,
    model: &str,
) -> String {
    if let Some(level) = load_raw_native_reasoning(store)
        .get(provider)
        .filter(|level| NATIVE_REASONING_LEVELS.contains(&level.as_str()))
    {
        return level.clone();
    }
    if catalog::is_small_fast_model(model) {
        if let Some(lowest) = catalog::lowest_reasoning_level(provider, model) {
            return lowest;
        }
    }
    catalog::DEFAULT_REASONING_LEVEL.to_string()
}

/// Hydrate every native provider with the same provider/model resolution the
/// Polish runtime uses. `models_by_provider` carries each row's remembered
/// model so Settings cannot drift from execution.
pub fn effective_native_reasoning_by_provider<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    models_by_provider: &HashMap<String, String>,
) -> HashMap<String, String> {
    load_native_reasoning(store)
        .keys()
        .map(|provider| {
            let model = models_by_provider
                .get(provider)
                .map(String::as_str)
                .unwrap_or_default();
            (
                provider.clone(),
                effective_native_reasoning(store, provider, model),
            )
        })
        .collect()
}

pub fn load_native_fast_mode<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> HashMap<String, bool> {
    let mut values = store
        .get(NATIVE_FAST_MODE_KEY)
        .and_then(|value| serde_json::from_value::<HashMap<String, bool>>(value.clone()).ok())
        .unwrap_or_default();
    for provider in native_provider_ids() {
        values.entry(provider.to_string()).or_insert(false);
    }
    values
}

/// Persist fast=false for a provider after a fast-tier refusal. Called from
/// the polish path when the standard-speed retry already succeeded.
pub fn persist_native_fast_mode_disabled<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    provider: &str,
) -> Result<(), String> {
    let mut values = load_native_fast_mode(store);
    values.insert(provider.to_string(), false);
    store.set(NATIVE_FAST_MODE_KEY, json!(values));
    store.save().map_err(|error| error.to_string())
}

/// On fresh enable of a native direct-API provider (was disabled, or switching
/// from a different provider), persist the lowest supported reasoning level for
/// a small/fast reasoning model when no level is saved yet. Never overwrites an
/// existing saved level.
pub fn maybe_set_fast_default_reasoning<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    enabled: bool,
    provider: &str,
    model: &str,
) -> Option<String> {
    if !enabled {
        return None;
    }
    let prev_enabled = store
        .get("ai_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let prev_provider = store
        .get("ai_provider")
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    if prev_enabled && prev_provider == provider {
        return None;
    }
    persist_lowest_reasoning_if_unset(store, provider, model)
}

/// Persist `catalog::lowest_reasoning_level(provider, model)` when `provider` is
/// a native provider, `model` is small/fast with reasoning support, and the raw
/// store map has no valid saved level for `provider`.
pub fn persist_lowest_reasoning_if_unset<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    provider: &str,
    model: &str,
) -> Option<String> {
    if !catalog::is_native_provider(provider) || !catalog::is_small_fast_model(model) {
        return None;
    }
    let mut levels = load_raw_native_reasoning(store);
    if levels
        .get(provider)
        .is_some_and(|level| !level.is_empty() && NATIVE_REASONING_LEVELS.contains(&level.as_str()))
    {
        return None;
    }
    let lowest = catalog::lowest_reasoning_level(provider, model)?;
    levels.insert(provider.to_string(), lowest.clone());
    store.set(NATIVE_REASONING_KEY, json!(levels));
    Some(lowest)
}

#[tauri::command]
pub async fn update_native_ai_reasoning(
    provider: String,
    reasoning: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    if !catalog::is_native_provider(&provider) {
        return Err("Reasoning is not configurable for this provider".to_string());
    }
    if !NATIVE_REASONING_LEVELS.contains(&reasoning.as_str()) {
        return Err("Unsupported reasoning level".to_string());
    }
    persist_settings_and_invalidate(
        &app,
        |store| {
            write_native_reasoning_entry(store, &provider, &reasoning);
            Ok(())
        },
        |error| format!("Failed to save reasoning level: {error}"),
    )
    .await
}

#[tauri::command]
pub async fn update_native_ai_fast_mode(
    provider: String,
    enabled: bool,
    app: tauri::AppHandle,
) -> Result<(), String> {
    if !catalog::is_native_provider(&provider) {
        return Err("Fast mode is not supported by this provider".to_string());
    }
    if !catalog::provider_has_fast_models(&provider) {
        return Err("Fast mode is not supported by this provider".to_string());
    }
    persist_settings_and_invalidate(
        &app,
        |store| {
            let mut values = load_native_fast_mode(store);
            values.insert(provider.clone(), enabled);
            store.set(NATIVE_FAST_MODE_KEY, json!(values));
            Ok(())
        },
        |error| format!("Failed to save fast mode: {error}"),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_settings_commands_are_registered() {
        let lib = include_str!("../lib.rs");
        let handler = lib.split("tauri::generate_handler![").nth(1).unwrap();
        for command in ["update_native_ai_reasoning,", "update_native_ai_fast_mode,"] {
            assert!(
                handler.contains(command),
                "{command} must be invokable by the native controls"
            );
        }
    }

    #[test]
    fn native_provider_ids_cover_genai_adapters() {
        for id in ["openai", "anthropic", "gemini"] {
            assert!(
                native_provider_ids().iter().any(|p| p == id),
                "{id} should be a native provider"
            );
        }
        for id in ["custom", "openrouter", "claude-code"] {
            assert!(
                !native_provider_ids().iter().any(|p| p == id),
                "{id} must not be native"
            );
        }
    }

    #[test]
    fn fast_model_capability_matches_overlay() {
        assert!(catalog::provider_has_fast_models("openai"));
        assert!(catalog::provider_has_fast_models("anthropic"));
        assert!(!catalog::provider_has_fast_models("gemini"));
    }

    #[test]
    fn fresh_enable_sets_lowest_reasoning_only_when_unset() {
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
                .build()
                .unwrap();

        // Unset reasoning on fresh enable of small/fast native models lands on lowest level.
        assert_eq!(
            maybe_set_fast_default_reasoning(&store, true, "openai", "gpt-6-luna").as_deref(),
            Some("none")
        );
        assert_eq!(
            load_native_reasoning(&store)
                .get("openai")
                .map(String::as_str),
            Some("none")
        );

        // Gemini 3.5 Flash Lite has "minimal" as its lowest supported effort.
        assert_eq!(
            maybe_set_fast_default_reasoning(&store, true, "gemini", "gemini-3.5-flash-lite")
                .as_deref(),
            Some("minimal")
        );
        assert_eq!(
            load_native_reasoning(&store)
                .get("gemini")
                .map(String::as_str),
            Some("minimal")
        );

        // Existing saved reasoning is never overwritten.
        store.set(NATIVE_REASONING_KEY, json!({ "anthropic": "medium" }));
        assert_eq!(
            maybe_set_fast_default_reasoning(&store, true, "anthropic", "claude-haiku-5-5"),
            None
        );
        assert_eq!(
            load_native_reasoning(&store)
                .get("anthropic")
                .map(String::as_str),
            Some("medium")
        );

        // Non-small-fast model, non-native provider, disabled toggle, and same-provider switch do nothing.
        let fresh_store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings-2"))
                .build()
                .unwrap();
        assert_eq!(
            maybe_set_fast_default_reasoning(&fresh_store, false, "openai", "gpt-6-luna"),
            None
        );
        assert_eq!(
            maybe_set_fast_default_reasoning(&fresh_store, true, "openai", "gpt-4o"),
            None
        );
        assert_eq!(
            maybe_set_fast_default_reasoning(&fresh_store, true, "openrouter", "openai/gpt-6-luna"),
            None
        );
        fresh_store.set("ai_enabled", json!(true));
        fresh_store.set("ai_provider", json!("openai"));
        assert_eq!(
            maybe_set_fast_default_reasoning(&fresh_store, true, "openai", "gpt-6-luna"),
            None
        );
        assert_eq!(
            load_native_reasoning(&fresh_store)
                .get("openai")
                .map(String::as_str),
            Some(catalog::DEFAULT_REASONING_LEVEL)
        );
    }

    #[test]
    fn updating_one_native_provider_reasoning_does_not_freeze_other_unset_providers() {
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store = tauri_plugin_store::StoreBuilder::new(
            app.handle(),
            dir.path().join("settings-raw-reasoning"),
        )
        .build()
        .unwrap();

        write_native_reasoning_entry(&store, "anthropic", "high");
        assert_eq!(load_raw_native_reasoning(&store).get("openai"), None);

        assert_eq!(
            maybe_set_fast_default_reasoning(&store, true, "openai", "gpt-6-luna").as_deref(),
            Some("none")
        );
        assert_eq!(
            load_native_reasoning(&store)
                .get("anthropic")
                .map(String::as_str),
            Some("high")
        );
        assert_eq!(
            load_native_reasoning(&store)
                .get("openai")
                .map(String::as_str),
            Some("none")
        );
    }
    #[test]
    fn effective_reasoning_migrates_only_unset_small_fast_models() {
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store = tauri_plugin_store::StoreBuilder::new(
            app.handle(),
            dir.path().join("settings-effective-reasoning"),
        )
        .build()
        .unwrap();

        assert_eq!(
            effective_native_reasoning(&store, "openai", "gpt-6-luna"),
            "none"
        );
        assert_eq!(
            effective_native_reasoning(&store, "gemini", "gemini-3.5-flash-lite"),
            "minimal"
        );
        assert_eq!(
            effective_native_reasoning(&store, "openai", "gpt-4o"),
            catalog::DEFAULT_REASONING_LEVEL
        );
        assert_eq!(
            effective_native_reasoning(&store, "openai", "gpt-6.1-sol"),
            catalog::DEFAULT_REASONING_LEVEL
        );

        for saved in ["high", "medium"] {
            store.set(NATIVE_REASONING_KEY, json!({ "openai": saved }));
            assert_eq!(
                effective_native_reasoning(&store, "openai", "gpt-6-luna"),
                saved,
                "an explicit saved level must never be overwritten"
            );
        }

        store.set(NATIVE_REASONING_KEY, json!({ "openai": "xhigh" }));
        assert_eq!(
            effective_native_reasoning(&store, "openai", "gpt-6-luna"),
            "none",
            "an out-of-contract legacy value is not an explicit valid choice"
        );
    }

    #[test]
    fn effective_reasoning_hydration_uses_each_remembered_model() {
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store = tauri_plugin_store::StoreBuilder::new(
            app.handle(),
            dir.path().join("settings-effective-reasoning-map"),
        )
        .build()
        .unwrap();
        store.set(NATIVE_REASONING_KEY, json!({ "anthropic": "high" }));
        let models = HashMap::from([
            ("openai".to_string(), "gpt-6-luna".to_string()),
            ("anthropic".to_string(), "claude-haiku-5-5".to_string()),
            ("gemini".to_string(), "gemini-3.5-pro".to_string()),
        ]);

        let hydrated = effective_native_reasoning_by_provider(&store, &models);
        assert_eq!(hydrated.get("openai").map(String::as_str), Some("none"));
        assert_eq!(hydrated.get("anthropic").map(String::as_str), Some("high"));
        assert_eq!(
            hydrated.get("gemini").map(String::as_str),
            Some(catalog::DEFAULT_REASONING_LEVEL)
        );
    }
}

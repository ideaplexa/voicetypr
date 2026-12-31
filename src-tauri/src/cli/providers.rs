//! Offline inventory. Availability describes local prerequisites, never a
//! successful login, network probe, or transcription.
use super::{settings::Selection, OutputArgs};
use crate::ai::{agent_cli, catalog, providers::PROVIDER_CUSTOM};
use crate::cloud_stt::CloudProvider;
use crate::commands::settings::settings_store;
use crate::local_polish::light;
use crate::provider_capabilities::{
    command::{resolve_provider_capability, ProviderCapabilityReport},
    ProviderEngine,
};
use crate::{
    parakeet::ParakeetManager,
    remote::settings::{ConnectionStatus, RemoteSettings},
    whisper::manager::WhisperManager,
};
use serde_json::{json, Value};
use tauri::{
    async_runtime::{Mutex, RwLock},
    AppHandle, Manager, Runtime,
};
use tauri_plugin_store::StoreExt;

pub(super) async fn snapshot<R: Runtime>(
    app: &AppHandle<R>,
    light_installed: bool,
    has_key: impl Fn(&str) -> Result<bool, String>,
    capabilities: impl Fn(ProviderEngine, Option<&str>) -> Result<ProviderCapabilityReport, String>,
) -> Result<Value, String> {
    let store = app.store("settings").map_err(|_| "Settings unavailable")?;
    let s = settings_store::snapshot(app, &store);
    let selected = Selection::read(app, &s).await?;
    let (remote_selected, remote_available, remote_paste) = {
        let state = app.state::<Mutex<RemoteSettings>>();
        let remote = state.lock().await;
        let active = remote.get_active_connection();
        (
            active.is_some(),
            active.is_some_and(|c| c.status == ConnectionStatus::Online),
            active
                .and_then(|c| c.capabilities.as_ref())
                .is_some_and(|capabilities| capabilities.supports_paste_at_cursor),
        )
    };
    let effective = if remote_selected {
        Some(ProviderEngine::Remote)
    } else {
        selected.engine
    };
    let whisper = app
        .state::<RwLock<WhisperManager>>()
        .read()
        .await
        .has_downloaded_models();
    let parakeet = app
        .state::<ParakeetManager>()
        .has_installed_model_read_only();
    let mut stt = Vec::new();
    let mut add = |engine: ProviderEngine,
                   model: Option<&str>,
                   configured: bool,
                   available: bool,
                   key: Option<bool>|
     -> Result<(), String> {
        let flags = engine.capabilities();
        let mut report = json!(capabilities(engine, model)?);
        report["shareable_remote"] = json!(flags.shareable_remote);
        report["supports_initial_prompt"] = json!(flags.supports_initial_prompt);
        report["supports_structured_terms"] = json!(flags.supports_structured_terms);
        report["supports_vocabulary_terms"] = json!(flags.supports_vocabulary_terms);
        report["supports_translate_task"] = json!(flags.supports_translate_task);
        report["supports_paste_at_cursor"] =
            json!(engine == ProviderEngine::Remote && remote_paste);
        stt.push(json!({
            "id": engine.as_str(), "selected": selected.engine == Some(engine), "effective": effective == Some(engine),
            "model": model, "configured": configured, "available": available,
            "key_present": key, "capabilities": report,
        }));
        Ok(())
    };
    for (engine, available) in [
        (
            ProviderEngine::TinyAsr,
            crate::tinyasr::manager::ready(app, &s.speech_language),
        ),
        (ProviderEngine::Whisper, whisper),
        (ProviderEngine::Parakeet, parakeet),
    ] {
        let model = selected
            .model
            .as_deref()
            .filter(|_| selected.engine == Some(engine));
        add(engine, model, available, available, None)?;
    }
    add(
        ProviderEngine::Remote,
        None,
        remote_selected,
        remote_available,
        None,
    )?;
    for provider in CloudProvider::ALL {
        let engine =
            ProviderEngine::from_engine_str(provider.id()).ok_or("Unknown speech provider")?;
        let key = has_key(provider.key_name())?;
        add(
            engine,
            Some(provider.selected_model(app).id),
            key,
            key,
            Some(key),
        )?;
    }

    let mut polish = Vec::new();
    let custom_key =
        has_key("ai_api_key_custom")? || crate::commands::ai::custom_provider_has_bound_key(app);
    for provider in catalog::launch_providers() {
        let id = provider.id.as_str();
        let runtime = catalog::runtime_kind(id);
        let selected_provider = selected.ai_provider.as_deref() == Some(id);
        let key = if id == PROVIDER_CUSTOM {
            custom_key
        } else {
            provider.requires_api_key && has_key(&format!("ai_api_key_{id}"))?
        };
        let configured = if runtime == Some("agent_cli") {
            agent_cli::installed(id).await
        } else {
            crate::commands::ai::http_polish_configured(app, id, key, selected_provider)
        };
        polish.push(json!({
            "id": id, "runtime": runtime, "selected": selected_provider,
            "model": selected.ai_model.filter(|_| selected_provider),
            "requires_api_key": provider.requires_api_key, "key_present": key,
            "configured": configured, "available": configured,
            "supports_reasoning": provider.supports_reasoning,
        }));
    }
    let enabled = s.labs_local_polish_enabled.unwrap_or(false);
    polish.push(json!({
        "id": "local-light", "runtime": "local", "model": light::MODEL,
        "selected": enabled, "configured": enabled && light_installed,
        "available": light_installed, "key_present": false,
        "requires_api_key": false, "supports_reasoning": false,
    }));
    Ok(json!({
        "schema_version": 1, "version": env!("CARGO_PKG_VERSION"),
        "selected_engine": selected.engine.map(ProviderEngine::as_str), "effective_engine": effective.map(ProviderEngine::as_str),
        "selected_model": selected.model, "stt": stt, "polish": polish,
    }))
}

pub(super) async fn run(
    app: &AppHandle,
    args: OutputArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let report = snapshot(
        app,
        light::artifact::platform_supported() && light::Light::installed_for_app(app),
        |name| crate::secure_store::secure_has(app, name),
        |engine, model| {
            resolve_provider_capability(
                app.clone(),
                engine.as_str().to_owned(),
                model.map(str::to_owned),
                None,
                None,
                None,
            )
        },
    )
    .await?;
    println!("{}", render(&report, args.json)?);
    Ok(())
}

pub(super) fn render(report: &Value, json: bool) -> Result<String, Box<dyn std::error::Error>> {
    use std::fmt::Write;
    if json {
        return Ok(serde_json::to_string_pretty(report)?);
    }
    let mut output = String::new();
    {
        writeln!(
            output,
            "* saved selection   Effective speech route: {}",
            report["effective_engine"].as_str().unwrap_or("unknown")
        )?;
        for (group, heading, detail) in [
            ("stt", "Speech", "Delivery"),
            ("polish", "Polish", "Runtime"),
        ] {
            writeln!(
                output,
                "\n  {heading:16} Configured  Available  Key  {detail:20} Model"
            )?;
            for row in report[group].as_array().into_iter().flatten() {
                let yes = |field: &str| if row[field] == true { "yes" } else { "no" };
                let kind = row["capabilities"]["effective_delivery"]
                    .as_str()
                    .or(row["runtime"].as_str())
                    .unwrap_or("-");
                writeln!(
                    output,
                    "{} {:16} {:11} {:10} {:4} {:20} {}",
                    if row["selected"] == true { "*" } else { " " },
                    row["id"].as_str().unwrap_or("-"),
                    yes("configured"),
                    yes("available"),
                    if row["key_present"].is_null() {
                        "-"
                    } else {
                        yes("key_present")
                    },
                    kind,
                    row["model"].as_str().unwrap_or("-")
                )?;
            }
        }
    }
    Ok(output.trim_end().to_owned())
}

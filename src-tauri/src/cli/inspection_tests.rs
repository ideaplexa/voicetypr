use super::{is_cli_entry_arg, providers, settings, Cli, CliCommand};
use crate::ai::catalog;
use crate::cloud_stt::CloudProvider;
use crate::provider_capabilities::{command::ProviderCapabilityReport, resolve};
use crate::remote::settings::ConnectionStatus;
use crate::whisper::manager::WhisperManager;
use clap::Parser;
use serde_json::{json, Value};
use tauri::{async_runtime::RwLock, test::MockRuntime};
use tauri_plugin_store::StoreExt;

#[test]
fn inspection_flags_route_before_gui_and_reject_extra_arguments() {
    for name in ["providers", "settings"] {
        assert!(is_cli_entry_arg(name));
        for json in [true, false] {
            let mut args = vec!["voicetypr", name];
            if json {
                args.push("--json");
            }
            let command = Cli::try_parse_from(&args).unwrap().command.unwrap();
            assert!(matches!(
                (name, &command),
                ("providers", CliCommand::Providers(_)) | ("settings", CliCommand::Settings(_))
            ));
            assert_eq!(command.wants_json(), json);
            args.push("extra");
            assert!(Cli::try_parse_from(&args).is_err());
        }
    }
}

fn fixture() -> (tempfile::TempDir, tauri::App<MockRuntime>) {
    let dir = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.path().to_str().unwrap().to_string();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(RwLock::new(WhisperManager::new(dir.path().join("models"))))
        .build(context)
        .unwrap();
    (dir, app)
}

async fn inventory(app: &tauri::AppHandle<MockRuntime>) -> Value {
    let availability = crate::RecognitionAvailabilitySnapshot {
        whisper_available: true,
        parakeet_available: false,
        cloud_selected: false,
        cloud_ready: false,
        remote_selected: true,
        remote_status: ConnectionStatus::Unknown,
        remote_last_checked: 0,
        remote_available: false,
    };
    providers::snapshot(
        app,
        &availability,
        true,
        |key| Ok(matches!(key, "stt_api_key_deepgram" | "ai_api_key_openai")),
        |engine, model| {
            let capability = resolve(engine, model.unwrap_or_default(), Some("en"), "macos", None);
            Ok(ProviderCapabilityReport {
                capability,
                effective_delivery: capability.delivery,
                paragraphs_dropped: false,
            })
        },
    )
    .await
    .unwrap()
}

fn row<'a>(rows: &'a Value, id: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap()
}

#[tokio::test]
async fn catalogs_and_selection_reflect_provider_specific_models_and_key_namespaces() {
    let (_dir, app) = fixture();
    let store = app.store("settings").unwrap();
    store.set("current_model_engine", json!("deepgram"));
    store.set("current_model", json!("deepgram"));
    store.set("cloud_stt_models_by_provider", json!({"deepgram":"nova-2"}));
    store.set("ai_provider", json!("openai"));
    let model = catalog::default_model_id("openai").unwrap();
    store.set("ai_model", json!(model));
    let report = inventory(app.handle()).await;
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["selected_engine"], "deepgram");
    assert_eq!(report["selected_model"], "nova-2");
    let stt = &report["stt"];
    assert_eq!(stt.as_array().unwrap().len(), CloudProvider::ALL.len() + 3);
    for id in ["whisper", "parakeet", "remote"]
        .into_iter()
        .chain(CloudProvider::ALL.iter().map(|p| p.id()))
    {
        let entry = row(stt, id);
        for key in ["configured", "selected", "available"] {
            assert!(entry[key].is_boolean());
        }
        let caps = &entry["capabilities"];
        assert!(caps["supports_translate_task"].is_boolean());
        assert!(caps["native_cleanup"].is_boolean());
        for key in ["delivery", "effective_delivery", "privacy", "vocabulary"] {
            assert!(caps[key].is_string());
        }
    }
    assert_eq!(row(stt, "deepgram")["capabilities"]["vocabulary"], "none");
    assert_eq!(row(stt, "deepgram")["key_present"], true);
    assert_eq!(row(stt, "openai")["key_present"], false);
    assert_eq!(row(stt, "remote")["configured"], true);
    assert_eq!(row(stt, "remote")["available"], false);
    let polish = &report["polish"];
    for p in catalog::launch_providers() {
        let entry = row(polish, &p.id);
        assert!(entry["configured"].is_boolean());
        assert!(entry["key_present"].is_boolean());
    }
    assert_eq!(row(polish, "openai")["key_present"], true);
    assert_eq!(row(polish, "openai")["model"], model);
    assert_eq!(row(polish, "codex")["runtime"], "agent_cli");
    assert_eq!(row(polish, "local-light")["available"], true);
    let report = settings::snapshot(app.handle()).await.unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["settings"]["current_model"], "nova-2");
    assert_eq!(report["settings"]["ai_model"], model);
}

#[tokio::test]
async fn untrusted_store_strings_never_cross_either_json_boundary() {
    let (_dir, app) = fixture();
    let store = app.store("settings").unwrap();
    let values = json!({
        "current_model_engine":"whisper", "current_model":"/private/CANARY-model",
        "recording_mode":"CANARY-title", "hotkey":"CANARY-shortcut",
        "sharing_password":"CANARY-password", "ai_api_key_custom":"CANARY-key",
        "stt_api_key_openai":"CANARY-speech-key", "ai_provider":"custom",
        "ai_model":"https://CANARY-model.invalid", "ai_enabled":true,
        "ai_custom_base_url":"https://CANARY-host.invalid/v1", "ai_custom_no_auth":true,
        "enhancement_options":{"preset":"Writing","prompt":"CANARY-prompt"},
        "selected_microphone":"CANARY-device", "spoken_languages":["en","CANARY-lang"],
        "transcription_mode":"live_preview","openai_realtime_streaming":true,"gemini_live_streaming":true,
        "writing_settings":{"spoken_punctuation":true,"agent_note":{"line":"CANARY-instruction"},
            "custom_words":[{"phrase":"CANARY-word"}],
            "replacements":[{"from":"CANARY-rule","to":"CANARY-text"}]}
    });
    for (key, value) in values.as_object().unwrap() {
        store.set(key.clone(), value.clone());
    }
    let before = store.entries();
    let report = settings::snapshot(app.handle()).await.unwrap();
    let s = &report["settings"];
    assert_eq!(s["ai_provider"], "custom");
    assert_eq!(s["enhancement_preset"], "Writing");
    assert_eq!(s["enabled_custom_words"], 1);
    assert_eq!(s["enabled_replacements"], 1);
    for key in [
        "live_preview",
        "spoken_punctuation",
        "openai_realtime_streaming",
        "gemini_live_streaming",
    ] {
        assert_eq!(s[key], true);
    }
    for key in ["ai_model", "current_model", "recording_mode"] {
        assert_eq!(s.get(key), Some(&Value::Null));
    }
    let providers = inventory(app.handle()).await;
    assert_eq!(row(&providers["polish"], "custom")["configured"], true);
    for output in [report, providers] {
        assert!(!serde_json::to_string_pretty(&output)
            .unwrap()
            .contains("CANARY"));
    }
    assert_eq!(before, store.entries());
}

#[tokio::test]
async fn known_local_selection_survives_and_unknown_provider_ids_are_private() {
    let (_dir, app) = fixture();
    let store = app.store("settings").unwrap();
    store.set("current_model_engine", json!("whisper"));
    store.set("current_model", json!("base.en"));
    store.set("recording_mode", json!("push_to_talk"));
    store.set("ai_provider", json!("CANARY-provider"));
    store.set("ai_model", json!("CANARY-model"));
    let report = settings::snapshot(app.handle()).await.unwrap();
    let s = &report["settings"];
    assert_eq!(s["current_model"], "base.en");
    assert_eq!(s["recording_mode"], "push_to_talk");
    assert!(s["ai_provider"].is_null() && s["ai_model"].is_null());
    store.set("current_model_engine", json!("CANARY-engine"));
    let providers = inventory(app.handle()).await;
    assert!(providers["selected_engine"].is_null());
    assert!(providers["selected_model"].is_null());
    assert!(!providers.to_string().contains("CANARY"));
}

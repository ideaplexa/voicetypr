use super::inspection;
use super::{is_cli_entry_arg, providers, settings, Cli, CliCommand};
use crate::ai::catalog;
use crate::cloud_stt::CloudProvider;
use crate::provider_capabilities::{command::ProviderCapabilityReport, resolve};
use crate::remote::settings::RemoteSettings;
use clap::Parser;
use serde_json::{json, Value};
use tauri::{async_runtime::Mutex, test::MockRuntime, Manager};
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
    let app = mock_app(dir.path());
    inspection::prepare(app.handle(), true).unwrap();
    (dir, app)
}

fn mock_app(directory: &std::path::Path) -> tauri::App<MockRuntime> {
    crate::initialize_tls();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = directory.to_str().unwrap().to_string();
    tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap()
}

async fn inventory(app: &tauri::AppHandle<MockRuntime>) -> Value {
    providers::snapshot(
        app,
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
    {
        let state = app.state::<Mutex<RemoteSettings>>();
        let mut remote = state.lock().await;
        let peer = remote.add_connection("CANARY-host".into(), 1234, None, None, None);
        remote.set_active_connection(Some(peer.id)).unwrap();
    }
    let report = inventory(app.handle()).await;
    assert_eq!(report["effective_engine"], "remote");
    assert_eq!(row(&report["stt"], "remote")["effective"], true);
    assert_eq!(row(&report["stt"], "deepgram")["effective"], false);
    assert!(!report.to_string().contains("CANARY"));
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["selected_engine"], "deepgram");
    assert_eq!(report["selected_model"], "nova-3");
    let stt = &report["stt"];
    assert_eq!(stt.as_array().unwrap().len(), CloudProvider::ALL.len() + 4);
    for id in ["whisper", "parakeet", "tinyasr", "remote"]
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
    // The saved Nova 2 selection runs its successor Nova 3, which takes keyterms.
    assert_eq!(row(stt, "deepgram")["capabilities"]["vocabulary"], "terms");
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
    assert_eq!(report["settings"]["current_model"], "nova-3");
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
    for json in [true, false] {
        for output in [
            settings::render(&report, json).unwrap(),
            providers::render(&providers, json).unwrap(),
        ] {
            assert!(!output.contains("CANARY"));
            assert!(!output.is_empty());
            if json {
                assert!(serde_json::from_str::<Value>(&output).is_ok());
            }
        }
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
    store.set("recording_mode", json!("hybrid"));
    assert_eq!(
        settings::snapshot(app.handle()).await.unwrap()["settings"]["recording_mode"],
        "hybrid"
    );
    assert!(s["ai_provider"].is_null() && s["ai_model"].is_null());
    store.set("current_model_engine", json!("CANARY-engine"));
    let providers = inventory(app.handle()).await;
    assert!(providers["selected_engine"].is_null());
    assert!(providers["selected_model"].is_null());
    assert!(!providers.to_string().contains("CANARY"));
}

#[tokio::test]
async fn inspection_never_creates_app_data_or_overwrites_invalid_settings() {
    for providers in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("CANARY-directory");
        {
            let app = mock_app(&data);
            inspection::prepare(app.handle(), providers).unwrap();
            if providers {
                inventory(app.handle()).await;
            } else {
                settings::snapshot(app.handle()).await.unwrap();
            }
        }
        assert!(!data.exists());
        std::fs::create_dir(&data).unwrap();
        let path = data.join("settings");
        for (contents, valid) in [
            (r#"{"ai_model":"CANARY-value"}"#, true),
            ("{CANARY-prompt", false),
        ] {
            std::fs::write(&path, contents).unwrap();
            let modified = path.metadata().unwrap().modified().unwrap();
            {
                let app = mock_app(&data);
                let result = inspection::prepare(app.handle(), providers);
                assert_eq!(result.is_ok(), valid);
                if valid {
                    if providers {
                        inventory(app.handle()).await;
                    } else {
                        settings::snapshot(app.handle()).await.unwrap();
                    }
                } else {
                    for json in [false, true] {
                        let stderr = inspection::runtime_error(json);
                        assert!(!stderr.contains("CANARY"));
                        if json {
                            assert!(serde_json::from_str::<Value>(&stderr).unwrap()["error"]
                                .is_string());
                        }
                    }
                }
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
            assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);
            assert_eq!(std::fs::read_dir(&data).unwrap().count(), 1);
        }
    }
}

#[tokio::test]
async fn selected_http_provider_needs_a_model_and_legacy_openai_can_use_custom_auth() {
    let (_dir, app) = fixture();
    let store = app.store("settings").unwrap();
    store.set("ai_provider", json!("openai"));
    let report = inventory(app.handle()).await;
    let openai = row(&report["polish"], "openai");
    assert_eq!(openai["key_present"], true);
    assert_eq!(openai["configured"], false);
    store.set("ai_model", json!("CANARY-private-model"));
    store.set(
        "ai_openai_base_url",
        json!("https://CANARY-host.invalid/v1"),
    );
    store.set("ai_custom_no_auth", json!(false));
    crate::secure_store::initialize_encryption_key().unwrap();
    let ready = || crate::commands::ai::http_polish_configured(app.handle(), "openai", false, true);
    assert!(!ready());
    crate::secure_store::secure_set(app.handle(), "ai_api_key_custom", "sk-legacy-custom").unwrap();
    assert!(ready());
    crate::secure_store::secure_delete(app.handle(), "ai_api_key_custom").unwrap();
    assert!(!ready());
    store.set("ai_custom_no_auth", json!(true));
    assert!(ready());
}

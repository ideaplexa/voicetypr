use super::*;
use crate::secure_store;
use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};
use tempfile::TempDir;
use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

const A: &str = "https://a.example/v1";
const B: &str = "https://b.example/v1";

fn app(dir: &TempDir) -> tauri::App<MockRuntime> {
    secure_store::initialize_encryption_key().unwrap();
    let mut context = mock_context(noop_assets());
    context.config_mut().identifier = dir.path().to_str().unwrap().to_string();
    mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap()
}

fn config(endpoint: &str, key: Option<&str>, model: &str) -> CustomConfig {
    CustomConfig {
        endpoint: endpoint.into(),
        key: key.map(str::to_owned),
        enabled: key.is_some(),
        model: model.into(),
    }
}

#[tokio::test]
async fn rejected_probe_and_invalid_endpoint_leave_previous_selection_and_secret_untouched() {
    let dir = TempDir::new().unwrap();
    let app = app(&dir);
    let cache = Mutex::default();
    config(A, Some("first"), "old")
        .commit(app.handle(), &cache)
        .unwrap();
    let before = std::fs::read(dir.path().join("secure.dat")).unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_string("private-response"))
        .expect(1)
        .mount(&server)
        .await;
    for url in ["file:///invalid".to_owned(), server.uri()] {
        let result = CustomConfig::validate(&url, "new", "second", true)
            .await
            .and_then(|config| config.commit(app.handle(), &cache));
        let error = result.unwrap_err();
        assert!(
            !error.contains(&url)
                && !error.contains("private-response")
                && !error.contains("second")
        );
    }
    assert!(std::fs::read(dir.path().join("secure.dat")).unwrap() == before);
    let store = app.store("settings").unwrap();
    assert_eq!(store.get("ai_model"), Some(json!("old")));
    assert_eq!(custom_base_url(&store).as_deref(), Some(A));
    assert_eq!(cache.lock().unwrap()[custom_ai::KEY], "first");
}

#[test]
fn legacy_reader_and_stale_process_cannot_use_rotated_credentials() {
    let dir = TempDir::new().unwrap();
    let writer = app(&dir);
    let cache = Mutex::default();
    let store = writer.store("settings").unwrap();
    store.set(CUSTOM_BASE_URL_KEY, json!(A));
    store.set("ai_models_by_provider", json!({"openai":"other"}));
    store.save().unwrap();
    secure_store::secure_set(writer.handle(), custom_ai::KEY, "legacy").unwrap();
    let legacy = app(&dir);
    assert_eq!(
        resolve(legacy.handle(), None).unwrap().1.as_deref(),
        Some("legacy")
    );

    config(A, Some("first"), "old")
        .commit(writer.handle(), &cache)
        .unwrap();
    assert!(resolve(legacy.handle(), None).is_err());
    let stale = app(&dir);
    assert_eq!(
        resolve(stale.handle(), None).unwrap().1.as_deref(),
        Some("first")
    );
    config(B, Some("second"), "new")
        .commit(writer.handle(), &cache)
        .unwrap();
    assert!(executor_for_provider(stale.handle(), PROVIDER_CUSTOM, None).is_err());
    assert!(resolve(stale.handle(), None).is_err());
    assert!(
        crate::commands::keyring::read_key(stale.handle(), custom_ai::KEY)
            .unwrap()
            .is_none()
    );
    let fresh = app(&dir);
    let (route, key) = resolve(fresh.handle(), None).unwrap();
    assert_eq!(route.base_url, B);
    assert_eq!(key.as_deref(), Some("second"));
    assert_eq!(cache.lock().unwrap()[custom_ai::KEY], "second");
    assert_eq!(store.get("ai_provider"), Some(json!("custom")));
    assert_eq!(store.get("ai_enabled"), Some(json!(true)));
    assert_eq!(
        store.get("ai_models_by_provider"),
        Some(json!({"custom":"new","openai":"other"}))
    );
    // A URL-only edit must not redirect a key even with the current generation.
    fresh
        .store("settings")
        .unwrap()
        .set(CUSTOM_BASE_URL_KEY, json!(A));
    assert!(resolve(fresh.handle(), None).is_err());

    config(B, None, "local")
        .commit(writer.handle(), &cache)
        .unwrap();
    assert!(secure_store::secure_get(writer.handle(), custom_ai::KEY)
        .unwrap()
        .is_none());
    assert!(!cache.lock().unwrap().contains_key(custom_ai::KEY));
    let (route, key) = resolve(writer.handle(), None).unwrap();
    assert!(route.no_auth && key.is_none());
    assert_eq!(store.get("ai_enabled"), Some(json!(false)));
    assert!(resolve(stale.handle(), None).is_err());
}

#[test]
fn failed_settings_publication_restores_key_binding_and_cache() {
    let dir = TempDir::new().unwrap();
    let writer = app(&dir);
    let cache = Mutex::default();
    config(A, Some("first"), "old")
        .commit(writer.handle(), &cache)
        .unwrap();
    let path = dir.path().join("settings");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    for key in [Some("second"), None] {
        assert!(config(B, key, "new")
            .commit(writer.handle(), &cache)
            .is_err());
        let (route, key) = resolve(writer.handle(), None).unwrap();
        assert_eq!(route.base_url, A);
        assert_eq!(key.as_deref(), Some("first"));
        assert_eq!(cache.lock().unwrap()[custom_ai::KEY], "first");
        assert_eq!(
            writer.store("settings").unwrap().get("ai_model"),
            Some(json!("old"))
        );
    }
}

fn endpoint_edit(url: &str, no_auth: Option<bool>) -> Option<SetOpenAIConfigArgs> {
    Some(SetOpenAIConfigArgs {
        base_url: url.into(),
        no_auth,
    })
}

#[test]
fn legacy_edits_cannot_redirect_unbound_or_bound_credentials() {
    let dir = TempDir::new().unwrap();
    let writer = app(&dir);
    let handle = writer.handle();
    let store = writer.store("settings").unwrap();
    let cache = Mutex::default();
    store.set(CUSTOM_BASE_URL_KEY, json!(A));
    store.save().unwrap();
    secure_store::secure_set(handle, custom_ai::KEY, "legacy").unwrap();
    for key in ["legacy", "bound"] {
        if key == "bound" {
            config(A, Some(key), "model")
                .commit(handle, &cache)
                .unwrap();
        }
        edit(handle, endpoint_edit(&format!("{A}/"), None), &cache).unwrap();
        for flag in [None, Some(false)] {
            assert!(edit(handle, endpoint_edit(B, flag), &cache).is_err());
        }
        let (route, saved) = resolve(handle, None).unwrap();
        assert_eq!(route.base_url, A);
        assert_eq!(saved.as_deref(), Some(key));
    }
    edit(handle, endpoint_edit(B, Some(true)), &cache).unwrap();
    let (route, saved) = resolve(handle, None).unwrap();
    assert!(route.no_auth && saved.is_none());
    assert_eq!(route.base_url, B);
}

#[test]
fn failed_publication_keeps_previous_generation_without_rollback_and_reclaims_staging() {
    let dir = TempDir::new().unwrap();
    let writer = app(&dir);
    let handle = writer.handle();
    let cache = Mutex::default();
    config(A, Some("first"), "old")
        .commit(handle, &cache)
        .unwrap();
    let id = writer.store("settings").unwrap().get(GENERATION).unwrap();
    let tag = binding("staged", B, false, Some("new"));
    let result = custom_ai::commit(
        handle,
        id.as_str(),
        Some(("staged", Some("second"), &tag)),
        || {
            assert_eq!(resolve(handle, None).unwrap().1.as_deref(), Some("first"));
            Err(())
        },
    );
    assert!(result.is_err());
    let reopened = app(&dir);
    assert_eq!(
        resolve(reopened.handle(), None).unwrap().1.as_deref(),
        Some("first")
    );
    assert!(custom_ai::read(handle, Some("staged")).unwrap().0.is_some());
    edit(handle, None, &cache).unwrap();
    assert!(custom_ai::read(handle, Some("staged")).unwrap().0.is_none());
    assert!(custom_ai::read(handle, id.as_str()).unwrap().0.is_none());
    assert!(!has_provider_config(PROVIDER_CUSTOM, "local", handle).unwrap());
    assert!(resolve(handle, None).is_err());
    assert!(!cache.lock().unwrap().contains_key(custom_ai::KEY));
    config(B, None, "local").commit(handle, &cache).unwrap();
    edit(handle, None, &cache).unwrap();
    assert!(has_provider_config(PROVIDER_CUSTOM, "local", handle).unwrap());
    assert!(resolve(handle, None).unwrap().0.no_auth);
}

#[tokio::test]
async fn urls_with_embedded_secrets_never_reach_validation_or_settings() {
    let dir = TempDir::new().unwrap();
    let writer = app(&dir);
    let cache = Mutex::default();
    for url in [
        "https://user@example.com",
        "https://:secret@example.com",
        "https://example.com/v1?token=secret",
        "https://example.com/v1#secret",
    ] {
        assert!(validate_custom_base_url(url).is_err());
        assert!(CustomConfig::validate(url, "model", "key", true)
            .await
            .is_err());
        assert!(edit(writer.handle(), endpoint_edit(url, Some(true)), &cache).is_err());
    }
    assert!(custom_base_url(&writer.store("settings").unwrap()).is_none());
}

#[test]
fn old_selection_cannot_run_against_a_rotated_custom_model() {
    let dir = TempDir::new().unwrap();
    let writer = app(&dir);
    let handle = writer.handle();
    let cache = Mutex::default();
    config(A, Some("first"), "old")
        .commit(handle, &cache)
        .unwrap();
    let (provider, model) = selected_ai_provider_and_model(handle).unwrap();
    config(B, Some("second"), "new")
        .commit(handle, &cache)
        .unwrap();
    assert!(prepare_polish_runtime(handle, &provider, &model).is_err());
    assert!(prepare_polish_runtime(handle, &provider, "new").is_ok());
    assert!(prepare_runtime(handle, &provider, "override", true).is_ok());
}

#[test]
fn openai_fallback_readiness_checks_the_same_model_as_execution() {
    let dir = TempDir::new().unwrap();
    let writer = app(&dir);
    let handle = writer.handle();
    let cache = Mutex::default();
    config(A, Some("first"), "local")
        .commit(handle, &cache)
        .unwrap();
    let store = writer.store("settings").unwrap();
    store.set("ai_provider", json!("openai"));
    store.set("ai_model", json!("different"));
    assert!(!has_cached_key("openai").unwrap());
    assert!(!has_provider_config("openai", "different", handle).unwrap());
    assert!(matches!(
        prepare_polish_runtime(handle, "openai", "different"),
        Err(AiPolishAttemptError {
            error: AiProviderError::InvalidModel,
            ..
        })
    ));
    store.set("ai_model", json!("local"));
    assert!(has_provider_config("openai", "local", handle).unwrap());
    assert!(prepare_polish_runtime(handle, "openai", "local").is_ok());
}

#[test]
fn delayed_selection_cannot_replace_the_validated_custom_model() {
    let dir = TempDir::new().unwrap();
    let writer = app(&dir);
    let handle = writer.handle();
    let cache = Mutex::default();
    config(A, Some("first"), "old")
        .commit(handle, &cache)
        .unwrap();
    let (provider, delayed) = selected_ai_provider_and_model(handle).unwrap();
    config(B, Some("second"), "new")
        .commit(handle, &cache)
        .unwrap();
    let generation = selection_generation(handle).unwrap();
    assert!(lock_selection(handle, &provider, &delayed, false, generation.clone()).is_err());
    assert!(lock_selection(handle, &provider, "new", true, generation).is_ok());
    assert!(prepare_polish_runtime(handle, &provider, "new").is_ok());

    // Even an independent writer that bypasses the update command and
    // replaces both plaintext model fields cannot change the bound model.
    let store = writer.store("settings").unwrap();
    store
        .save_changes(vec![
            ("ai_model", Some(json!(delayed))),
            ("ai_models_by_provider", Some(json!({"custom":delayed}))),
        ])
        .unwrap();
    let reopened = app(&dir);
    assert!(!has_provider_config(&provider, &delayed, reopened.handle()).unwrap());
    assert!(prepare_polish_runtime(reopened.handle(), &provider, &delayed).is_err());
    assert!(resolve(reopened.handle(), None).is_err());
}

#[test]
fn delayed_openai_fallback_rechecks_the_route_under_the_commit_lock() {
    let dir = TempDir::new().unwrap();
    let writer = app(&dir);
    let handle = writer.handle();
    let cache = Mutex::default();
    config(A, Some("first"), "old")
        .commit(handle, &cache)
        .unwrap();
    let previous = selection_generation(handle).unwrap();
    assert!(has_provider_config("openai", "old", handle).unwrap());
    config(B, Some("second"), "new")
        .commit(handle, &cache)
        .unwrap();
    assert!(lock_selection(handle, "openai", "old", true, previous.clone()).is_err());
    assert!(lock_selection(handle, "openai", "new", true, previous).is_err());
    let current = selection_generation(handle).unwrap();
    assert!(lock_selection(handle, "openai", "old", true, current.clone()).is_err());
    assert!(lock_selection(handle, "openai", "new", true, current).is_ok());
    assert_eq!(
        stored_selection(&writer.store("settings").unwrap()),
        ("custom".into(), "new".into())
    );
}

#[test]
fn openai_fallback_keeps_custom_model_across_startup_settings_and_execution() {
    let dir = TempDir::new().unwrap();
    let writer = app(&dir);
    let handle = writer.handle();
    let cache = Mutex::default();
    let model = "local-only-model";
    config(A, Some("first"), model)
        .commit(handle, &cache)
        .unwrap();
    let store = writer.store("settings").unwrap();
    store.set("ai_provider", json!("openai"));
    store.set(
        "ai_models_by_provider",
        json!({"openai":model,"custom":model}),
    );
    store.save().unwrap();
    let reopened = app(&dir);
    let handle = reopened.handle();
    crate::ai::settings_migration::migrate_ai_settings_before_key_cache(handle);
    for requested in [None, Some("openai".to_string())] {
        let settings = read_ai_settings(handle, requested).unwrap();
        assert!(settings.polish_ready && settings.has_api_key);
        assert_eq!(settings.model, model);
        assert_eq!(settings.models_by_provider["openai"], model);
        let runtime = prepare_polish_runtime(handle, &settings.provider, &settings.model).unwrap();
        assert_eq!(runtime.provider, PROVIDER_CUSTOM);
        assert_eq!(runtime.model, model);
    }
}

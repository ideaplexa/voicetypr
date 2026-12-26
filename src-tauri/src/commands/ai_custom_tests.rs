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
        resolve(legacy.handle(), true).unwrap().1.as_deref(),
        Some("legacy")
    );

    config(A, Some("first"), "old")
        .commit(writer.handle(), &cache)
        .unwrap();
    assert!(resolve(legacy.handle(), false).is_err());
    let stale = app(&dir);
    assert_eq!(
        resolve(stale.handle(), false).unwrap().1.as_deref(),
        Some("first")
    );
    config(B, Some("second"), "new")
        .commit(writer.handle(), &cache)
        .unwrap();
    assert!(executor_for_provider(stale.handle(), PROVIDER_CUSTOM).is_err());
    assert!(resolve(stale.handle(), true).is_err());
    assert!(
        crate::commands::keyring::read_key(stale.handle(), custom_ai::KEY)
            .unwrap()
            .is_none()
    );
    let fresh = app(&dir);
    let (route, key) = resolve(fresh.handle(), false).unwrap();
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
    assert!(resolve(fresh.handle(), false).is_err());

    config(B, None, "local")
        .commit(writer.handle(), &cache)
        .unwrap();
    assert!(secure_store::secure_get(writer.handle(), custom_ai::KEY)
        .unwrap()
        .is_none());
    assert!(!cache.lock().unwrap().contains_key(custom_ai::KEY));
    let (route, key) = resolve(writer.handle(), false).unwrap();
    assert!(route.no_auth && key.is_none());
    assert_eq!(store.get("ai_enabled"), Some(json!(false)));
    assert!(resolve(stale.handle(), false).is_err());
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
        let (route, key) = resolve(writer.handle(), false).unwrap();
        assert_eq!(route.base_url, A);
        assert_eq!(key.as_deref(), Some("first"));
        assert_eq!(cache.lock().unwrap()[custom_ai::KEY], "first");
        assert_eq!(
            writer.store("settings").unwrap().get("ai_model"),
            Some(json!("old"))
        );
    }
}

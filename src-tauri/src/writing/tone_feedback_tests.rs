use super::*;
use crate::commands::dictionary_suggestions::{offer_from_text_edit, SuggestionStatus};
use crate::writing::TermScope;

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn app_with_tone_enabled(dir: &tempfile::TempDir) -> tauri::App<tauri::test::MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.path().to_str().unwrap().to_string();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    app.store("settings")
        .unwrap()
        .set(SETTING, serde_json::json!(true));
    app
}

fn seed_pending(generation: u64, app_key: &str, delivered: &str, raw: Option<&str>) {
    *PENDING.lock().unwrap() = Some(Pending {
        generation,
        app_key: app_key.into(),
        delivered: delivered.into(),
        raw: raw.map(str::to_owned),
        expires_at: Instant::now() + SAMPLE_LIFETIME,
    });
}

fn real_offer<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> impl FnOnce(&Pending, &str, TermScope) -> Vec<DictionarySuggestion> + '_ {
    move |sample, edited_text, scope| {
        assert!(
            PENDING.try_lock().is_ok(),
            "PENDING must be released before touching dictionary_suggestions"
        );
        offer_from_text_edit(
            app,
            &sample.delivered,
            sample.raw.as_deref(),
            edited_text,
            scope,
        )
    }
}

#[test]
fn edited_tone_feedback_offers_app_scoped_fix_and_skips_dismissed() {
    let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let app = app_with_tone_enabled(&dir);

    seed_pending(1, "slack", "ask Jamini to review it", None);
    let offered = record_tone_feedback_at(
        app.handle(),
        dir.path(),
        "1".into(),
        Some("  ask Gemini to review it  ".into()),
        real_offer(app.handle()),
    )
    .unwrap();
    assert_eq!(offered.len(), 1);
    assert_eq!(
        (offered[0].heard.as_str(), offered[0].word.as_str()),
        ("Jamini", "Gemini")
    );
    assert_eq!(
        offered[0].scope,
        TermScope::App {
            app_name: "slack".into()
        }
    );
    assert_eq!(load(dir.path()).unwrap()["slack"].sample_count, 1);
    assert!(PENDING.lock().unwrap().is_none());

    // Mark dismissed in the store, then edit again.
    let store = app.store("dictionary_suggestions").unwrap();
    let mut stored: Vec<DictionarySuggestion> =
        serde_json::from_value(store.get("suggestions").unwrap()).unwrap();
    stored[0].status = SuggestionStatus::Dismissed;
    store.set("suggestions", serde_json::to_value(&stored).unwrap());
    store.save().unwrap();

    seed_pending(2, "slack", "ask Jamini to review it", None);
    let second = record_tone_feedback_at(
        app.handle(),
        dir.path(),
        "2".into(),
        Some("ask Gemini to review it".into()),
        real_offer(app.handle()),
    )
    .unwrap();
    assert!(second.is_empty());
    assert_eq!(load(dir.path()).unwrap()["slack"].sample_count, 2);
}

#[test]
fn other_and_empty_app_keys_map_to_global_scope() {
    assert_eq!(scope_from_app_key("Other"), TermScope::Global);
    assert_eq!(scope_from_app_key(" other "), TermScope::Global);
    assert_eq!(scope_from_app_key(""), TermScope::Global);
    assert_eq!(
        scope_from_app_key("slack"),
        TermScope::App {
            app_name: "slack".into()
        }
    );

    let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let app = app_with_tone_enabled(&dir);
    seed_pending(3, "OTHER", "ask Jamini to review it", None);
    let offered = record_tone_feedback_at(
        app.handle(),
        dir.path(),
        "3".into(),
        Some("ask Gemini to review it".into()),
        real_offer(app.handle()),
    )
    .unwrap();
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].scope, TermScope::Global);
}

#[test]
fn kept_it_and_unchanged_text_return_empty_without_offering() {
    let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let app = app_with_tone_enabled(&dir);

    seed_pending(4, "slack", "ask Jamini to review it", None);
    let kept = record_tone_feedback_at(app.handle(), dir.path(), "4".into(), None, |_, _, _| {
        panic!("offer must not run for Kept it")
    })
    .unwrap();
    assert!(kept.is_empty());

    seed_pending(5, "slack", "ask Jamini to review it", None);
    let unchanged = record_tone_feedback_at(
        app.handle(),
        dir.path(),
        "5".into(),
        Some("  ask Jamini to review it  ".into()),
        |_, _, _| panic!("offer must not run for unchanged text"),
    )
    .unwrap();
    assert!(unchanged.is_empty());
    assert_eq!(load(dir.path()).unwrap()["slack"].sample_count, 2);
}

#[test]
fn pending_lock_is_released_and_suggestion_failure_is_fail_soft() {
    let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let app = app_with_tone_enabled(&dir);

    seed_pending(
        6,
        "slack",
        "Ask voice typer and cloud code to review it.",
        Some("so ask voice taper and uh cloud code to review it"),
    );
    let offered = record_tone_feedback_at(
        app.handle(),
        dir.path(),
        "6".into(),
        Some("Ask Voicetypr and Claude Code to review it.".into()),
        real_offer(app.handle()),
    )
    .unwrap();
    let pairs: Vec<_> = offered
        .iter()
        .map(|s| (s.heard.as_str(), s.word.as_str()))
        .collect();
    assert_eq!(pairs, vec![("cloud code", "Claude Code")]);

    // Fail-soft when offer returns empty even though corrections exist.
    seed_pending(7, "slack", "ask Jamini to review it", None);
    let empty = record_tone_feedback_at(
        app.handle(),
        dir.path(),
        "7".into(),
        Some("ask Gemini to review it".into()),
        |_, _, _| {
            assert!(PENDING.try_lock().is_ok());
            Vec::new()
        },
    )
    .unwrap();
    assert!(empty.is_empty());
    assert_eq!(load(dir.path()).unwrap()["slack"].sample_count, 2);
}

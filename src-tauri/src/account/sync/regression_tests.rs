//! Regressions: account switches, concurrent writers, resets, refusals.

use super::super::client::AccountError;
use super::super::tests::manager;
use super::mapper::is_path;
use super::tests::{profile, server, snippet, word, Device, Server};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use voicetypr_core::sync_profile::{custom_word_id, Hlc, SyncEntityKind, SyncRecord};

/// What `account`'s records on the server hold.
fn on_server(server: &Mutex<Server>, account: &str) -> String {
    let server = server.lock().unwrap();
    let records = server.accounts.get(account).map(|a| a.records.values());
    serde_json::to_string(&records.into_iter().flatten().collect::<Vec<_>>()).unwrap()
}

#[tokio::test]
async fn edits_the_last_account_never_synced_do_not_reach_the_next_one() {
    // However the sign-in changes: a sign-out, or one account replacing another.
    for signs_out in [true, false] {
        let (base, server, _) = server().await;
        let a = Device::new(&base, "dev-a", "one");
        a.edit(|p| p.writing.snippets.push(snippet("synced", "from one")));
        a.sync().await;
        a.edit(|p| {
            p.writing.snippets.push(snippet("late", "unsynced secret"));
            p.writing.snippets[0].body = "edited secret".into();
        });
        if signs_out {
            a.sign_out().await;
            a.sign_in("two");
        } else {
            a.sign_in("two");
        }
        a.engine
            .signed_in(&a.path, &*a.profile, "two")
            .await
            .unwrap();
        a.edit(|p| p.writing.custom_words.push(word("AddedUnderTwo")));
        a.sync().await;

        let two = on_server(&server, "two");
        assert!(two.contains("AddedUnderTwo"), "signs_out={signs_out}");
        assert!(!two.contains("secret") && !two.contains("from one"));
    }
}

#[tokio::test]
async fn an_edit_made_while_a_sync_runs_is_kept() {
    let (base, _, log) = server().await;
    let a = Device::new(&base, "dev-a", "one");
    let b = Device::new(&base, "dev-b", "one");
    a.edit(|p| p.writing.custom_words.push(word("Remote")));
    a.sync().await;

    // A writer holds the settings lock while the sync's requests run.
    let writer = crate::commands::settings::SETTINGS_SAVE_LOCK.lock().await;
    let mut sync = std::pin::pin!(b.try_sync());
    let waited = tokio::time::timeout(std::time::Duration::from_secs(1), &mut sync).await;
    assert!(waited.is_err(), "the sync must wait for the writer");
    assert!(!log.lock().unwrap().is_empty(), "without blocking requests");
    b.edit(|p| p.writing.custom_words.push(word("Local")));
    drop(writer);
    sync.await.unwrap();

    let mut words = b.words();
    words.sort();
    assert_eq!(words, ["Local", "Remote"]);
    assert_eq!(b.sync().await.pushed, 1);
}

#[tokio::test]
async fn a_reset_during_a_sync_stops_it_from_writing() {
    let (base, server, _) = server().await;
    let a = Device::new(&base, "dev-a", "one");
    a.edit(|p| p.writing.custom_words.push(word("Erased")));
    let guard = Arc::new(Mutex::new(None));
    let (engine, settings, path) = (a.engine.clone(), a.profile.clone(), a.path.clone());
    let held = guard.clone();
    server.lock().unwrap().during_next_push = Some(Box::new(move || {
        *held.lock().unwrap() = Some(engine.invalidate());
        std::fs::remove_file(path).unwrap();
        *settings.0.lock().unwrap() = profile();
    }));

    assert_eq!(a.try_sync().await, Err(AccountError::RequestFailed));
    assert!(!a.path.exists());
    assert!(a.words().is_empty());
    assert_eq!(a.try_sync().await, Err(AccountError::RequestFailed));
    a.engine.erase(&a.path).await.unwrap();
    drop(guard.lock().unwrap().take());
    assert!(a.try_sync().await.is_ok());
}

#[tokio::test]
async fn a_rejected_record_stays_queued() {
    let (base, server, _) = server().await;
    let a = Device::new(&base, "dev-a", "one");
    a.edit(|p| p.writing.custom_words = vec![word("Refused"), word("Taken")]);
    let refused = custom_word_id(&word("Refused"));
    server.lock().unwrap().refuse_ids.insert(refused.clone());

    assert_eq!(a.sync().await.rejected, 1);
    let dirty = a.state()["dirty"].clone();
    assert_eq!(dirty.as_array().unwrap().len(), 1);
    assert_eq!(dirty[0]["id"], json!(refused));

    server.lock().unwrap().refuse_ids.clear();
    assert_eq!(a.sync().await.pushed, 1);
    assert_eq!(a.state()["dirty"], json!([]));
}

#[tokio::test]
async fn a_local_edit_keeps_what_a_newer_client_added() {
    let (base, server, _) = server().await;
    let mut theirs = word("Voicetypr");
    theirs.spoken_form = Some("voice typer".into());
    let mut payload = serde_json::to_value(&theirs).unwrap();
    payload["future_field"] = json!("kept");
    payload["scope"]["future_scope"] = json!(7);
    let record = SyncRecord {
        schema_version: 9,
        kind: SyncEntityKind::CustomWord,
        id: custom_word_id(&theirs),
        payload: Some(payload),
        hlc: Hlc {
            wall_ms: 5,
            counter: 0,
            device_id: "phone".into(),
        },
        tombstone: false,
        extra: BTreeMap::from([("future_envelope".into(), json!(true))]),
    };
    let key = record.key();
    server.lock().unwrap().store("one", record);

    let a = Device::new(&base, "dev-a", "one");
    a.sync().await;
    assert_eq!(a.words(), ["Voicetypr"]);
    a.edit(|p| {
        p.writing.custom_words[0].enabled = false;
        p.writing.custom_words[0].spoken_form = None;
    });
    assert_eq!(a.sync().await.pushed, 1);

    let server = server.lock().unwrap();
    let stored = &server.accounts["one"].records[&key].1;
    assert_eq!(stored.schema_version, 9);
    assert_eq!(stored.extra["future_envelope"], json!(true));
    let payload = stored.payload.as_ref().unwrap();
    assert_eq!(payload["future_field"], "kept");
    assert_eq!(payload["scope"]["future_scope"], 7);
    assert_eq!(payload["enabled"], false);
    assert!(
        payload["spoken_form"].is_null(),
        "a cleared field is cleared"
    );
}

#[tokio::test]
async fn a_session_the_server_ends_leaves_no_user_text_behind() {
    let (base, server, _) = server().await;
    let mut a = Device::new(&base, "dev-a", "one");
    let (engine, settings, path) = (a.engine.clone(), a.profile.clone(), a.path.clone());
    a.manager = manager(base.clone(), &a.session).on_expired(move || {
        let (engine, settings, path) = (engine.clone(), settings.clone(), path.clone());
        Box::pin(async move { engine.forget(&path, &*settings).await.unwrap() })
    });
    a.edit(|p| {
        p.writing.custom_words.push(word("SecretWord"));
        p.writing.snippets.push(snippet("sig", "SecretSnippet"));
    });
    a.sync().await;
    assert!(a.on_disk().contains("SecretSnippet"));

    let mut session: Value =
        serde_json::from_str(a.session.0.lock().unwrap().as_deref().unwrap()).unwrap();
    session["expiresAt"] = json!("2000-01-01T00:00:00Z");
    *a.session.0.lock().unwrap() = Some(session.to_string());
    server.lock().unwrap().refuse_refresh = true;

    assert_eq!(a.try_sync().await, Err(AccountError::SessionExpired));
    assert!(!a.on_disk().contains("Secret"));
    assert_eq!(a.state()["store"], json!([]));
}

#[test]
fn paths_of_every_shape_stay_on_the_device() {
    for path in [
        "C:/Users/Alice/Project",
        "c:\\work",
        "D:/x",
        "\\\\server\\share",
        "//server/share",
        "file:///Users/alice/repo",
        "FILE:C:/repo",
        " /Users/alice",
        "~/repo",
    ] {
        assert!(is_path(path), "{path}");
    }
    for name in ["Slack", "Notes: Work", "A/B Tester", "Filemaker", "C:"] {
        assert!(!is_path(name), "{name}");
    }
}

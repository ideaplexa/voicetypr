use super::*;
use crate::cloud_stt::CloudProvider;
use crate::commands::audio::route::{current_cloud, stored_provider, TakeRoute};
use crate::trigger::policy::{self, SHORTCUTS_CHANGED};
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn rejecting_a_shortcut_cannot_put_cloud_back_over_this_computer() {
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(crate::AppState::new())
        .manage(AsyncMutex::new(RemoteSettings::default()))
        .build(context)
        .unwrap();
    let app = app.handle();
    let store = app.store("settings").unwrap();
    let remote = app.state::<AsyncMutex<RemoteSettings>>();
    let state = app.state::<crate::AppState>();
    let deadline = Duration::from_secs(5);

    for overlap in [false, true] {
        store
            .save_changes(vec![
                ("current_model", Some(json!("deepgram"))),
                ("current_model_engine", Some(json!("deepgram"))),
                ("hotkey", Some(json!("Alt+Space"))),
            ])
            .unwrap();
        remote.blocking_lock().direct_provider = stored_provider(app);
        assert!(current_cloud(app, CloudProvider::Deepgram));
        let (start, started) = mpsc::channel();
        let (ready, entered) = mpsc::channel();
        let (done, committed) = mpsc::channel();
        let handle = app.clone();
        let worker = std::thread::spawn(move || {
            started.recv_timeout(deadline).unwrap();
            let store = handle.store("settings").unwrap();
            let state = handle.state::<AsyncMutex<RemoteSettings>>();
            let mut remote = state.blocking_lock();
            ready.send(()).unwrap();
            commit_this_computer(&store, &mut remote).unwrap();
            done.send(()).unwrap();
        });
        if !overlap {
            start.send(()).unwrap();
            committed.recv_timeout(deadline).unwrap();
        }
        let result = policy::write_recording_keys_with(
            app,
            |_| Err(SHORTCUTS_CHANGED.into()),
            |_| {
                if overlap {
                    start.send(()).unwrap();
                    entered.recv_timeout(deadline).unwrap();
                    state.request_cancellation();
                    assert!(state.is_cancellation_requested());
                    assert_eq!(
                        committed.recv_timeout(Duration::from_millis(100)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    );
                }
                Ok(())
            },
            policy::NOT_SAVED,
        );
        assert_eq!(result.unwrap_err(), SHORTCUTS_CHANGED);
        if overlap {
            committed.recv_timeout(deadline).unwrap();
        }
        worker.join().unwrap();
        assert_eq!(state.is_cancellation_requested(), overlap);
        assert_eq!(store.get("hotkey"), Some(json!("Alt+Space")));
        assert_eq!(store.get("current_model"), Some(json!("")));
        assert_eq!(store.get("current_model_engine"), Some(json!("whisper")));
        assert!(TakeRoute::capture(app).admits(app, "whisper"));
        policy::write_recording_keys_with(
            app,
            |saved| Ok(saved.clone()),
            |store| {
                store.set("theme", json!("dark"));
                Ok(())
            },
            policy::NOT_SAVED,
        )
        .unwrap();
        remote.blocking_lock().direct_provider = stored_provider(app);
        assert!(TakeRoute::capture(app).admits(app, "whisper"));
        assert!(!current_cloud(app, CloudProvider::Deepgram));
    }
}

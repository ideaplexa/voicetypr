//! Where dictation runs, applied in one native step for setup's Where screen.
//!
//! A sequence of writes sent from the window can't be atomic, so setup asks
//! for a place and this module applies it under the settings save lock, in
//! one fixed order, and answers with what is in force afterwards, failure
//! included. The order: "this computer" stops a cloud engine first, then ends
//! any route to another computer. A route that fails to end therefore leaves
//! the computer already in use, never the cloud. "The cloud" ends the route;
//! "another computer" changes nothing here (that computer is picked on its own).

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::async_runtime::Mutex as AsyncMutex;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;

use crate::remote::settings::RemoteSettings;

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    ThisComputer,
    Cloud,
    OtherComputer,
}

/// A step of the sequence; the first that fails stops the ones after it.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PlaceStep {
    StopCloud,
    EndRoute,
}

/// What is in force after the call, whether or not every step ran.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PlaceOutcome {
    pub failed: Option<PlaceStep>,
    pub peer: Option<String>,
    pub cloud: bool,
}

pub(crate) trait PlaceBackend {
    async fn cloud_engine(&self) -> bool;
    async fn stop_cloud(&self) -> Result<(), String>;
    async fn peer(&self) -> Option<String>;
    async fn end_route(&self) -> Result<(), String>;
}

pub(crate) async fn apply<B: PlaceBackend>(place: Place, backend: &B) -> PlaceOutcome {
    let failed = run(place, backend).await.err();
    let peer = backend.peer().await;
    let cloud = backend.cloud_engine().await;
    // Success means the place holds as read now: a route or a cloud engine set by
    // another writer meanwhile (the tray) turns it into the step it undid.
    let failed = failed.or(match place {
        Place::OtherComputer => None,
        Place::ThisComputer if cloud => Some(PlaceStep::StopCloud),
        _ if peer.is_some() => Some(PlaceStep::EndRoute),
        _ => None,
    });
    PlaceOutcome {
        failed,
        peer,
        cloud,
    }
}

async fn run<B: PlaceBackend>(place: Place, backend: &B) -> Result<(), PlaceStep> {
    if place == Place::OtherComputer {
        return Ok(());
    }
    if place == Place::ThisComputer && backend.cloud_engine().await {
        backend.stop_cloud().await.map_err(|_| {
            log::warn!("Stopping the cloud engine for this computer failed");
            PlaceStep::StopCloud
        })?;
    }
    backend.end_route().await.map_err(|_| {
        log::warn!("Ending the route to another computer failed");
        PlaceStep::EndRoute
    })
}

struct Native<'a>(&'a AppHandle);

fn commit_this_computer<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    remote: &mut RemoteSettings,
) -> Result<(), String> {
    crate::trigger::policy::with_recording_keys_lock(|| {
        store
            .save_changes(vec![
                ("current_model", Some(json!(""))),
                ("current_model_engine", Some(json!("whisper"))),
            ])
            .map_err(|e| e.to_string())?;
        remote.direct_provider = None;
        Ok(())
    })
}

impl PlaceBackend for Native<'_> {
    async fn cloud_engine(&self) -> bool {
        self.0
            .store("settings")
            .ok()
            .and_then(|store| store.get("current_model_engine"))
            .and_then(|value| value.as_str().map(str::to_string))
            .is_some_and(|engine| crate::cloud_stt::CloudProvider::from_id(&engine).is_some())
    }

    async fn stop_cloud(&self) -> Result<(), String> {
        let store = self.0.store("settings").map_err(|e| e.to_string())?;
        let remote = self.0.state::<AsyncMutex<RemoteSettings>>();
        let mut remote = remote.lock().await;
        commit_this_computer(&store, &mut remote)?;
        drop(remote);
        crate::commands::audio::invalidate_recording_config_cache(self.0).await;
        crate::menu::runtime::refresh(self.0);
        let _ = self.0.emit("settings-changed", ());
        Ok(())
    }

    async fn peer(&self) -> Option<String> {
        let remote = self.0.state::<AsyncMutex<RemoteSettings>>();
        let settings = remote.lock().await;
        settings.active_connection_id.clone()
    }

    async fn end_route(&self) -> Result<(), String> {
        crate::commands::remote::set_active_remote_server(
            self.0.clone(),
            None,
            self.0.state(),
            self.0.state(),
        )
        .await
    }
}

/// The outcome with the engine and model as saved after the call (the route's
/// follow-up work may have chosen a ready local model), so the window takes
/// them as they are instead of writing its own guess.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceAnswer {
    #[serde(flatten)]
    pub outcome: PlaceOutcome,
    pub model: String,
    pub engine: String,
}

/// Applies a place chosen on setup's Where screen; see the module comment.
#[tauri::command]
pub async fn apply_dictation_place(app: AppHandle, place: Place) -> PlaceAnswer {
    let _settings = crate::commands::settings::SETTINGS_SAVE_LOCK.lock().await;
    let outcome = apply(place, &Native(&app)).await;
    let saved = |key: &str, fallback: &str| {
        app.store("settings")
            .ok()
            .and_then(|store| store.get(key))
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_else(|| fallback.to_string())
    };
    PlaceAnswer {
        outcome,
        model: saved("current_model", ""),
        engine: saved("current_model_engine", "whisper"),
    }
}

#[cfg(test)]
#[path = "place_writer_tests.rs"]
mod writer_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        cloud: RefCell<bool>,
        peer: RefCell<Option<String>>,
        fail: Option<PlaceStep>,
        /// The failing step changes state before it fails, as the real setters can.
        fail_after_change: bool,
        /// Another writer (the tray) sets this route while the route is ending.
        tray_peer: Option<String>,
        steps: RefCell<Vec<PlaceStep>>,
    }

    impl Fake {
        fn new(cloud: bool, peer: Option<&str>, fail: Option<PlaceStep>) -> Self {
            Self {
                cloud: RefCell::new(cloud),
                peer: RefCell::new(peer.map(str::to_string)),
                fail,
                steps: RefCell::default(),
                ..Self::default()
            }
        }
    }

    impl PlaceBackend for Fake {
        async fn cloud_engine(&self) -> bool {
            *self.cloud.borrow()
        }
        async fn stop_cloud(&self) -> Result<(), String> {
            self.steps.borrow_mut().push(PlaceStep::StopCloud);
            let failing = self.fail == Some(PlaceStep::StopCloud);
            if !failing || self.fail_after_change {
                *self.cloud.borrow_mut() = false;
            }
            if failing {
                return Err("disk".into());
            }
            Ok(())
        }
        async fn peer(&self) -> Option<String> {
            self.peer.borrow().clone()
        }
        async fn end_route(&self) -> Result<(), String> {
            self.steps.borrow_mut().push(PlaceStep::EndRoute);
            let failing = self.fail == Some(PlaceStep::EndRoute);
            if !failing || self.fail_after_change {
                *self.peer.borrow_mut() = self.tray_peer.clone();
            }
            if failing {
                return Err("disk".into());
            }
            Ok(())
        }
    }

    fn apply_to(place: Place, fake: &Fake) -> PlaceOutcome {
        tauri::async_runtime::block_on(apply(place, fake))
    }

    #[test]
    fn this_computer_stops_the_cloud_before_ending_the_route() {
        let fake = Fake::new(true, Some("peer"), None);
        let outcome = apply_to(Place::ThisComputer, &fake);
        assert_eq!(
            *fake.steps.borrow(),
            vec![PlaceStep::StopCloud, PlaceStep::EndRoute]
        );
        assert_eq!(
            outcome,
            PlaceOutcome {
                failed: None,
                peer: None,
                cloud: false
            }
        );
    }

    #[test]
    fn a_failed_cloud_stop_leaves_everything_as_it_was_and_says_so() {
        let fake = Fake::new(true, Some("peer"), Some(PlaceStep::StopCloud));
        let outcome = apply_to(Place::ThisComputer, &fake);
        assert_eq!(*fake.steps.borrow(), vec![PlaceStep::StopCloud]);
        assert_eq!(
            outcome,
            PlaceOutcome {
                failed: Some(PlaceStep::StopCloud),
                peer: Some("peer".into()),
                cloud: true
            }
        );
    }

    #[test]
    fn a_failed_route_end_leaves_the_computer_in_use_never_the_cloud() {
        let fake = Fake::new(true, Some("peer"), Some(PlaceStep::EndRoute));
        let outcome = apply_to(Place::ThisComputer, &fake);
        assert_eq!(
            outcome,
            PlaceOutcome {
                failed: Some(PlaceStep::EndRoute),
                peer: Some("peer".into()),
                cloud: false
            }
        );
    }

    #[test]
    fn a_step_that_changes_state_and_then_fails_is_answered_as_it_now_is() {
        let fake = Fake {
            fail_after_change: true,
            ..Fake::new(true, Some("peer"), Some(PlaceStep::EndRoute))
        };
        let outcome = apply_to(Place::ThisComputer, &fake);
        assert_eq!(
            outcome,
            PlaceOutcome {
                failed: Some(PlaceStep::EndRoute),
                peer: None,
                cloud: false
            }
        );
        let fake = Fake {
            fail_after_change: true,
            ..Fake::new(true, Some("peer"), Some(PlaceStep::StopCloud))
        };
        let outcome = apply_to(Place::ThisComputer, &fake);
        assert_eq!(
            outcome,
            PlaceOutcome {
                failed: Some(PlaceStep::StopCloud),
                peer: Some("peer".into()),
                cloud: false
            }
        );
    }

    #[test]
    fn a_route_set_elsewhere_meanwhile_is_never_called_success() {
        let fake = Fake {
            tray_peer: Some("tray".into()),
            ..Fake::new(false, Some("peer"), None)
        };
        let outcome = apply_to(Place::ThisComputer, &fake);
        assert_eq!(
            outcome,
            PlaceOutcome {
                failed: Some(PlaceStep::EndRoute),
                peer: Some("tray".into()),
                cloud: false
            }
        );
        let fake = Fake {
            tray_peer: Some("tray".into()),
            ..Fake::new(true, None, None)
        };
        let outcome = apply_to(Place::Cloud, &fake);
        assert_eq!(outcome.failed, Some(PlaceStep::EndRoute));
    }

    #[test]
    fn this_computer_without_a_cloud_engine_only_ends_the_route() {
        let fake = Fake::new(false, None, None);
        let outcome = apply_to(Place::ThisComputer, &fake);
        assert_eq!(*fake.steps.borrow(), vec![PlaceStep::EndRoute]);
        assert_eq!(
            outcome,
            PlaceOutcome {
                failed: None,
                peer: None,
                cloud: false
            }
        );
    }

    #[test]
    fn the_cloud_ends_the_route_and_keeps_the_cloud_engine() {
        let fake = Fake::new(true, Some("peer"), None);
        let outcome = apply_to(Place::Cloud, &fake);
        assert_eq!(*fake.steps.borrow(), vec![PlaceStep::EndRoute]);
        assert_eq!(
            outcome,
            PlaceOutcome {
                failed: None,
                peer: None,
                cloud: true
            }
        );
    }

    #[test]
    fn another_computer_changes_nothing_here() {
        let fake = Fake::new(true, Some("peer"), None);
        let outcome = apply_to(Place::OtherComputer, &fake);
        assert!(fake.steps.borrow().is_empty());
        assert_eq!(
            outcome,
            PlaceOutcome {
                failed: None,
                peer: Some("peer".into()),
                cloud: true
            }
        );
    }

    #[test]
    fn setup_names_places_as_the_window_sends_them() {
        let place: Place = serde_json::from_str("\"this-computer\"").unwrap();
        assert_eq!(place, Place::ThisComputer);
        let sent = serde_json::to_value(PlaceOutcome {
            failed: Some(PlaceStep::EndRoute),
            peer: None,
            cloud: false,
        })
        .unwrap();
        assert_eq!(
            sent,
            json!({ "failed": "end-route", "peer": null, "cloud": false })
        );
    }
}

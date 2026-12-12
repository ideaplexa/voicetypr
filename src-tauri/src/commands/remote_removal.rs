use crate::remote::settings::{RemoteSettings, RouteStore};

#[derive(serde::Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Removed,
    SharingStateUnsaved,
}

#[derive(serde::Deserialize)]
pub struct Target {
    pub(super) id: String,
    host: String,
    port: u16,
    created_at: u64,
}

impl Target {
    pub(super) fn commit(
        &self,
        settings: &mut RemoteSettings,
        persist: impl FnOnce(&RemoteSettings) -> Result<(), String>,
    ) -> Result<bool, String> {
        if settings.route_store != RouteStore::Ready {
            return Err(super::remote_store::READ_ONLY.into());
        }
        if !settings.get_connection(&self.id).is_some_and(|row| {
            row.host == self.host && row.port == self.port && row.created_at == self.created_at
        }) {
            return Err("This saved connection changed. Refresh and try again.".into());
        }
        let was_active = settings.active_connection_id.as_ref() == Some(&self.id);
        let mut next = settings.clone();
        next.remove_connection(&self.id)?;
        persist(&next)?;
        *settings = next;
        Ok(was_active)
    }

    pub(super) fn still_removed(&self, settings: &RemoteSettings) -> bool {
        settings.active_connection_id.is_none() && settings.get_connection(&self.id).is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::settings::SavedConnection;

    fn pair() -> (RemoteSettings, Target, SavedConnection) {
        let mut settings = RemoteSettings::default();
        let a = settings.add_connection("fixture-a".into(), 1, None, None, None);
        let b = settings.add_connection("fixture-b".into(), 2, None, None, None);
        settings.set_active_connection(Some(a.id.clone())).unwrap();
        settings.observed_peers.insert(a.id.clone(), [1; 32]);
        settings.observed_peers.insert(b.id.clone(), [2; 32]);
        let target = serde_json::from_value(serde_json::to_value(a).unwrap()).unwrap();
        (settings, target, b)
    }

    #[test]
    fn removal_never_needs_a_second_deselect() {
        for switch in ["before", "after", "never"] {
            let (mut settings, a, b) = pair();
            if switch == "before" {
                settings.set_active_connection(Some(b.id.clone())).unwrap();
            }
            let mut persisted = serde_json::to_value(&settings).unwrap();
            let was_active = a
                .commit(&mut settings, |next| {
                    persisted = serde_json::to_value(next).unwrap();
                    Ok(())
                })
                .unwrap();
            assert_eq!(was_active, switch != "before");
            if switch == "after" {
                settings.set_active_connection(Some(b.id.clone())).unwrap();
                persisted = serde_json::to_value(&settings).unwrap();
            }
            assert_eq!(was_active && a.still_removed(&settings), switch == "never");
            let expected = (switch != "never").then_some(b.id);
            let saved: RemoteSettings = serde_json::from_value(persisted).unwrap();
            for view in [&settings, &saved] {
                assert_eq!(view.active_connection_id, expected);
                assert!(view.get_connection(&a.id).is_none());
                assert_eq!(view.saved_connections.len(), 1);
            }
            assert_eq!(settings.observed_peers.len(), 1);
            assert_eq!(settings.observed_peers.values().next(), Some(&[2; 32]));
        }
    }

    #[test]
    fn refusing_a_save_preserves_the_live_route_and_both_bindings() {
        for active in [true, false] {
            let (mut settings, a, b) = pair();
            if !active {
                settings.set_active_connection(Some(b.id)).unwrap();
            }
            let original = settings.clone();
            assert!(a.commit(&mut settings, |_| Err("refused".into())).is_err());
            assert_eq!(settings, original);
        }
    }

    #[test]
    fn an_old_card_cannot_remove_a_replacement_under_the_same_id() {
        for change in ["host", "port", "created", "removed", "unconfirmed"] {
            let (mut settings, a, _) = pair();
            match change {
                "host" => settings.saved_connections[0].host = "replacement".into(),
                "port" => settings.saved_connections[0].port += 1,
                "created" => settings.saved_connections[0].created_at += 1,
                "removed" => settings.remove_connection(&a.id).unwrap(),
                _ => settings.route_store = RouteStore::Unconfirmed,
            }
            let original = settings.clone();
            assert!(a
                .commit(&mut settings, |_| panic!("stale removal persisted"))
                .is_err());
            assert_eq!(settings, original);
        }
    }
}

//! Password-authenticated LAN replica. Never shares the account's cursor,
//! device identity, pending uploads or unknown records.
use super::{
    desktop::AppProfile,
    engine::ProfileStore,
    mapper::{self, ProfileSnapshot},
    state::LocalSyncState,
};
use crate::commands::settings::SETTINGS_SAVE_LOCK;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;
use voicetypr_core::sync_profile::{
    merge_batch, validate_record, SyncEntityKind, SyncKey, SyncRecord,
};

const STATE: &str = "lan_profile_sync";
#[derive(Default, Deserialize, Serialize)]
struct Replica {
    local: LocalSyncState,
    // A revision belongs to a winning record, including tombstones. An edit
    // during pagination moves the record forward, never behind the cursor.
    revisions: Vec<(SyncKey, u64)>,
    cursor: u64,
}

pub(crate) enum Request {
    Pull { since: u64, limit: usize },
    Push(Vec<SyncRecord>),
}

#[derive(Debug)]
pub(crate) enum Failure {
    Invalid,
    Unavailable,
}

fn allowed(record: &SyncRecord) -> bool {
    use SyncEntityKind::*;
    matches!(
        record.kind,
        CustomWord | ReplacementRule | Snippet | AppRule | WritingSetting
    ) && validate_record(record).is_ok()
        && record.extra.is_empty()
}

/// Stage and merge into a private copy. No invalid batch can partially commit.
impl Replica {
    fn exchange(
        &mut self,
        current: &ProfileSnapshot,
        request: Request,
        device: &str,
        now: u64,
    ) -> Result<(ProfileSnapshot, Value), Failure> {
        let incoming = match &request {
            Request::Pull { .. } => &[][..],
            Request::Push(records) => records.as_slice(),
        };
        if !incoming.iter().all(allowed) {
            return Err(Failure::Invalid);
        }
        let state = &mut self.local;
        let mut profile = current.clone();
        let packs = std::mem::take(&mut profile.writing.enabled_dictionary_packs);
        if mapper::stage(state, &profile, now, device) != 0 {
            return Err(Failure::Unavailable);
        }
        let merged = merge_batch(&state.store, incoming);
        if !merged.rejected.is_empty() || !merged.records.values().all(allowed) {
            return Err(Failure::Invalid);
        }
        let applied = merged.changed.len();
        let mut changes = std::mem::take(&mut state.dirty);
        changes.extend(merged.changed);
        state.store = merged.records;
        for key in &changes {
            let record = &state.store[key];
            state.clock = state.clock.receive(&record.hlc, now, device);
        }
        state.joined = true;
        let (mut next, _) = mapper::apply(state, &profile);
        // Only accept values the desktop can represent. Do not retain opaque
        // fields, paths, unknown preferences or records with mismatched IDs.
        let entities = mapper::entities(&next);
        for key in &changes {
            let record = &state.store[key];
            if record.tombstone {
                continue;
            }
            let Some(payload) = record.payload.as_ref().and_then(Value::as_object) else {
                return Err(Failure::Invalid);
            };
            // Mobile may omit optional fields with defaults. Every supplied
            // value must survive the desktop mapper and its sanitization.
            if !entities.get(key).is_some_and(|entity| {
                payload
                    .iter()
                    .all(|(name, value)| entity.get(name) == Some(value))
            }) {
                return Err(Failure::Invalid);
            }
        }
        next.writing.enabled_dictionary_packs = packs;
        self.revisions.retain(|(key, _)| !changes.contains(key));
        for key in changes {
            self.cursor += 1;
            self.revisions.push((key, self.cursor));
        }
        let response = match request {
            Request::Pull { since, limit } => {
                let since = if since > self.cursor { 0 } else { since };
                let mut page = self.revisions.iter().filter(|(_, r)| *r > since);
                let mut cursor = since;
                let mut records = Vec::new();
                for (key, rev) in page.by_ref().take(limit.clamp(1, 200)) {
                    records.push(state.store.get(key).ok_or(Failure::Unavailable)?);
                    cursor = *rev;
                }
                json!({"records":records,"cursor":cursor.to_string(),"has_more":page.next().is_some()})
            }
            Request::Push(records) => {
                let keys: BTreeSet<_> = records.iter().map(SyncRecord::key).collect();
                let winners: Vec<_> = keys.iter().filter_map(|k| state.store.get(k)).collect();
                json!({"applied":applied,"ignored":records.len()-applied,"rejected":[],
                    "cursor":self.cursor.to_string(),"server_records":winners})
            }
        };
        Ok((next, response))
    }
}

pub(crate) async fn exchange(
    app: &AppHandle,
    request: Request,
    shutdown: tokio_util::sync::CancellationToken,
) -> Result<Value, Failure> {
    let device =
        crate::remote::discovery::sharing_machine_id().map_err(|_| Failure::Unavailable)?;
    let guard = SETTINGS_SAVE_LOCK.lock().await;
    if shutdown.is_cancelled() || crate::enterprise_policy::current().blocks_sync() {
        return Err(Failure::Unavailable);
    }
    let store = app.store("settings").map_err(|_| Failure::Unavailable)?;
    let current = AppProfile(app).load().map_err(|_| Failure::Unavailable)?;
    let previous = store.get(STATE);
    let mut replica: Replica = previous
        .clone()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| Failure::Unavailable)?
        .unwrap_or_default();
    let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
    let (next, response) = replica.exchange(&current, request, &device, now)?;
    let mut writes = BTreeMap::new();
    let state = serde_json::to_value(replica).map_err(|_| Failure::Unavailable)?;
    if previous.as_ref() != Some(&state) {
        writes.insert(STATE, state);
    }
    if current.writing != next.writing {
        writes.insert("writing_settings", json!(next.writing));
    }
    if current.remove_fillers != next.remove_fillers {
        writes.insert("transcript_remove_fillers", json!(next.remove_fillers));
    }
    if current.auto_paragraphs != next.auto_paragraphs {
        writes.insert("transcript_paragraphs", json!(next.auto_paragraphs));
    }
    if current.polish_preset != next.polish_preset {
        writes.insert("enhancement_options", json!({"preset":next.polish_preset}));
    }
    if writes.is_empty() {
        return Ok(response);
    }
    // The store publishes its new cache only after the atomic rename succeeds.
    store
        .save_changes(
            writes
                .into_iter()
                .map(|(key, value)| (key, Some(value)))
                .collect(),
        )
        .map_err(|_| Failure::Unavailable)?;
    if current != next {
        app.state::<crate::AppState>()
            .writing_settings_cache
            .replace(next.writing);
        drop(guard);
        crate::commands::audio::invalidate_recording_config_cache(app).await;
        crate::menu::runtime::refresh(app);
        for event in [
            "settings-changed",
            "dictionary-changed",
            "polish-options-changed",
        ] {
            let _ = app.emit(event, ());
        }
    }
    Ok(response)
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestHost {
    saved: Option<Value>,
    profile: Option<ProfileSnapshot>,
}

#[cfg(test)]
impl TestHost {
    pub(crate) fn exchange(&mut self, request: Request) -> Result<Value, Failure> {
        let mut replica: Replica = self
            .saved
            .clone()
            .map(|value| serde_json::from_value(value).unwrap())
            .unwrap_or_default();
        let current = self.profile.get_or_insert_with(super::tests::profile);
        let (mut next, response) = replica.exchange(current, request, "desktop", 1)?;
        next.writing_saved = true;
        self.saved = Some(json!(replica));
        self.profile = Some(next);
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::sync::tests::{profile, snippet, word};
    use crate::writing::TextReplacementRule;

    #[test]
    fn desktop_edits_survive_reload_and_deletions_win_over_offline_copies() {
        let mut current = profile();
        current.writing_saved = true;
        current.writing.custom_words.push(word("VoiceTypr"));
        current
            .writing
            .snippets
            .push(snippet("signature", "Regards"));
        current.writing.replacements.push(TextReplacementRule {
            from: "v t".into(),
            to: "VoiceTypr".into(),
            language: None,
            enabled: true,
        });
        current.writing.agent_note.line = "private-canary".into();
        let mut host = TestHost {
            profile: Some(current),
            ..Default::default()
        };
        let pull = || Request::Pull {
            since: 0,
            limit: 200,
        };
        let first = host.exchange(pull()).unwrap();
        assert!(!first.to_string().contains("private-canary"));
        let original: Vec<SyncRecord> = serde_json::from_value(first["records"].clone()).unwrap();
        assert_eq!(original.len(), 3);
        let mut peer = TestHost::default();
        peer.exchange(Request::Push(original.clone())).unwrap();
        assert_eq!(peer.exchange(pull()).unwrap()["records"], first["records"]);
        let saved = peer.profile.as_mut().unwrap();
        assert_eq!(saved.writing.custom_words[0].phrase, "VoiceTypr");
        assert_eq!(saved.writing.snippets[0].body, "Regards");
        assert_eq!(saved.writing.replacements[0].from, "v t");
        saved.writing.snippets.clear();
        let delta = peer
            .exchange(Request::Pull {
                since: 3,
                limit: 200,
            })
            .unwrap();
        assert_eq!(delta["records"][0]["tombstone"], true);
        peer.exchange(Request::Push(original)).unwrap();
        assert!(peer.profile.unwrap().writing.snippets.is_empty());
    }
}

//! Between the desktop's writing profile and sync records. Pure: only the fields
//! named here ever leave the device or are written back.

use super::state::LocalSyncState;
use crate::ai::prompts::EnhancementPreset;
use crate::writing::{
    sanitize_writing_settings, AppFormattingRule, CustomWord, Snippet, TermScope,
    TextReplacementRule, WritingSettings,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use voicetypr_core::languages::supported_language_base;
use voicetypr_core::sync_profile::{
    app_rule_id, custom_word_id, enabled_pack_id, replacement_rule_id, snippet_id, validate_record,
    writing_setting_id, SyncEntityKind, SyncKey, SyncRecord, SYNC_PROFILE_SCHEMA_VERSION,
};

const SPOKEN_PUNCTUATION: &str = "spoken_punctuation";
const VOICE_COMMANDS: &str = "voice_commands";
const REMOVE_FILLERS: &str = "remove_fillers";
const AUTO_PARAGRAPHS: &str = "auto_paragraphs";
const POLISH_PRESET: &str = "polish_preset";

/// The part of the desktop settings that syncs.
#[derive(Clone, PartialEq)]
pub(super) struct ProfileSnapshot {
    /// Only the lists, `spoken_punctuation` and `editing_commands` sync.
    pub writing: WritingSettings,
    /// False when no writing settings were ever saved here (new install, reset
    /// or lost file): empty lists then delete nothing.
    pub writing_saved: bool,
    pub remove_fillers: bool,
    pub auto_paragraphs: bool,
    /// `None` while Polish is off: the stored style is then not a choice.
    pub polish_preset: Option<EnhancementPreset>,
}

pub(super) type Entities = BTreeMap<SyncKey, Value>;

fn key(kind: SyncEntityKind, id: String) -> SyncKey {
    SyncKey { kind, id }
}

fn setting_key(field: &str) -> SyncKey {
    key(SyncEntityKind::WritingSetting, writing_setting_id(field))
}

/// An app or project name that is really a path stays on this device.
pub(super) fn is_path(name: &str) -> bool {
    let name = name.trim();
    let drive =
        matches!(name.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic());
    let file_url = name
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"));
    drive || file_url || name.starts_with('/') || name.starts_with('~') || name.contains('\\')
}

fn portable_scope(scope: &TermScope) -> bool {
    match scope {
        TermScope::Global => true,
        TermScope::App { app_name } => !is_path(app_name),
        TermScope::Project { project_name } => !is_path(project_name),
    }
}

/// An unsupported language would make the whole dictionary save fail.
fn known_language(language: Option<&str>) -> bool {
    language
        .filter(|code| !code.trim().is_empty())
        .is_none_or(|code| supported_language_base(code).is_some())
}

fn add<T: Serialize>(entities: &mut Entities, kind: SyncEntityKind, id: String, value: &T) {
    if let Ok(payload) = serde_json::to_value(value) {
        entities.entry(key(kind, id)).or_insert(payload);
    }
}

pub(super) fn entities(profile: &ProfileSnapshot) -> Entities {
    let mut out = Entities::new();
    let writing = &profile.writing;
    for word in writing
        .custom_words
        .iter()
        .filter(|w| portable_scope(&w.scope))
    {
        add(
            &mut out,
            SyncEntityKind::CustomWord,
            custom_word_id(word),
            word,
        );
    }
    for rule in &writing.replacements {
        let id = replacement_rule_id(rule);
        add(&mut out, SyncEntityKind::ReplacementRule, id, rule);
    }
    for snippet in &writing.snippets {
        let id = snippet_id(snippet);
        add(&mut out, SyncEntityKind::Snippet, id, snippet);
    }
    for rule in writing
        .app_formatting_rules
        .iter()
        .filter(|r| !is_path(&r.app_name))
    {
        add(&mut out, SyncEntityKind::AppRule, app_rule_id(rule), rule);
    }
    for pack in &writing.enabled_dictionary_packs {
        let id = enabled_pack_id(pack);
        add(
            &mut out,
            SyncEntityKind::EnabledPack,
            id,
            &json!({ "pack_id": pack }),
        );
    }
    let mut setting = |field: &str, value: Value| {
        out.insert(
            setting_key(field),
            json!({ "field_key": field, "value": value }),
        );
    };
    setting(SPOKEN_PUNCTUATION, writing.spoken_punctuation.into());
    setting(VOICE_COMMANDS, writing.editing_commands.into());
    setting(REMOVE_FILLERS, profile.remove_fillers.into());
    setting(AUTO_PARAGRAPHS, profile.auto_paragraphs.into());
    if let Some(preset) = profile.polish_preset {
        setting(POLISH_PRESET, json!(preset));
    }
    out
}

/// A setting nobody changed: it must not outrank another device's choice.
fn is_default(payload: &Value) -> bool {
    let value = &payload["value"];
    match payload["field_key"].as_str() {
        Some(SPOKEN_PUNCTUATION | VOICE_COMMANDS) => value == &json!(false),
        Some(REMOVE_FILLERS | AUTO_PARAGRAPHS) => value == &json!(true),
        Some(POLISH_PRESET) => value == &json!(EnhancementPreset::CleanDictation),
        _ => false,
    }
}

fn fingerprint(payload: &Value) -> String {
    hex::encode(Sha256::digest(payload.to_string().as_bytes()))
}

pub(super) fn fingerprints(entities: &Entities) -> BTreeMap<SyncKey, String> {
    entities
        .iter()
        .map(|(key, payload)| (key.clone(), fingerprint(payload)))
        .collect()
}

/// `payload` as this version understands it: only the fields it owns.
fn understood<T: DeserializeOwned + Serialize>(payload: &Value) -> Value {
    serde_json::from_value::<T>(payload.clone())
        .and_then(serde_json::to_value)
        .unwrap_or_default()
}

/// `new` written over `old`. Fields a newer version added stay; a field this
/// version owns (in `known`) and no longer sends goes.
fn overlay(old: Value, known: &Value, new: Value) -> Value {
    match (old, new) {
        (Value::Object(mut old), Value::Object(new)) => {
            if let Some(known) = known.as_object() {
                for key in known.keys().filter(|key| !new.contains_key(*key)) {
                    old.remove(key);
                }
            }
            for (key, value) in new {
                let value = match old.remove(&key) {
                    Some(previous) => overlay(previous, &known[key.as_str()], value),
                    None => value,
                };
                old.insert(key, value);
            }
            Value::Object(old)
        }
        (_, new) => new,
    }
}

fn keep_unknown(kind: &SyncEntityKind, old: &Value, new: Value) -> Value {
    let known = match kind {
        SyncEntityKind::CustomWord => understood::<CustomWord>(old),
        SyncEntityKind::ReplacementRule => understood::<TextReplacementRule>(old),
        SyncEntityKind::Snippet => understood::<Snippet>(old),
        SyncEntityKind::AppRule => understood::<AppFormattingRule>(old),
        _ => Value::Null,
    };
    overlay(old.clone(), &known, new)
}

/// Records local changes and deletions since `state.seen`. Call it only after a
/// complete pull. Returns how many entries are not fit to send.
pub(super) fn stage(
    state: &mut LocalSyncState,
    profile: &ProfileSnapshot,
    now_ms: u64,
    device_id: &str,
) -> usize {
    let local = entities(profile);
    if !profile.writing_saved {
        state
            .seen
            .retain(|key, _| key.kind == SyncEntityKind::WritingSetting);
    }
    let mut rejected = 0;
    for (key, payload) in &local {
        let print = fingerprint(payload);
        let setting = key.kind == SyncEntityKind::WritingSetting;
        let stored = state.store.get(key);
        match state.seen.get(key) {
            Some(seen) if *seen == print => continue,
            Some(_) => {}
            // First sight. The account's value wins for a setting, and for
            // anything on the first sync; an untouched default is not news.
            None => {
                let adopt = stored.is_some() && (setting || !state.joined);
                if adopt || (stored.is_none() && setting && is_default(payload)) {
                    state.seen.insert(key.clone(), print);
                    continue;
                }
            }
        }
        let known = stored
            .and_then(|record| record.payload.as_ref())
            .is_some_and(|old| *old == keep_unknown(&key.kind, old, payload.clone()));
        if known || put(state, key, Some(payload.clone()), now_ms, device_id) {
            state.seen.insert(key.clone(), print);
        } else {
            rejected += 1;
        }
    }
    let gone: Vec<SyncKey> = state
        .seen
        .keys()
        .filter(|key| key.kind != SyncEntityKind::WritingSetting && !local.contains_key(key))
        .cloned()
        .collect();
    for key in gone {
        if state.store.get(&key).is_some_and(|r| !r.tombstone) {
            put(state, &key, None, now_ms, device_id);
        }
        state.seen.remove(&key);
    }
    rejected
}

/// Stores a new local record, or a tombstone without a payload.
fn put(
    state: &mut LocalSyncState,
    key: &SyncKey,
    payload: Option<Value>,
    now_ms: u64,
    device_id: &str,
) -> bool {
    // Whatever a newer client put on the record goes back with the edit.
    let existing = state.store.get(key);
    let payload = payload.map(|new| match existing.and_then(|r| r.payload.as_ref()) {
        Some(old) => keep_unknown(&key.kind, old, new),
        None => new,
    });
    let record = SyncRecord {
        schema_version: existing.map_or(SYNC_PROFILE_SCHEMA_VERSION, |r| {
            r.schema_version.max(SYNC_PROFILE_SCHEMA_VERSION)
        }),
        kind: key.kind.clone(),
        id: key.id.clone(),
        tombstone: payload.is_none(),
        payload,
        hlc: state.clock.tick(now_ms, device_id),
        extra: existing.map(|r| r.extra.clone()).unwrap_or_default(),
    };
    if validate_record(&record).is_err() {
        return false;
    }
    state.clock = record.hlc.clone();
    state.store.insert(key.clone(), record);
    state.dirty.insert(key.clone());
    true
}

/// Writes `record` into `list`: replaces the entry with its ID, or removes every
/// such entry for a tombstone. An entry whose ID doesn't match is ignored.
fn put_entry<T: DeserializeOwned>(
    list: &mut Vec<T>,
    record: &SyncRecord,
    id_of: impl Fn(&T) -> String,
    accept: impl Fn(&T) -> bool,
) {
    if record.tombstone {
        list.retain(|entry| id_of(entry) != record.id);
        return;
    }
    let parsed = record
        .payload
        .clone()
        .and_then(|payload| serde_json::from_value::<T>(payload).ok())
        .filter(|entry| id_of(entry) == record.id && accept(entry));
    let Some(entry) = parsed else { return };
    match list.iter().position(|old| id_of(old) == record.id) {
        Some(index) => list[index] = entry,
        None => list.push(entry),
    }
}

fn put_setting(profile: &mut ProfileSnapshot, record: &SyncRecord) {
    let Some(payload) = record.payload.as_ref() else {
        return;
    };
    let Some(field) = payload["field_key"].as_str() else {
        return;
    };
    if writing_setting_id(field) != record.id {
        return;
    }
    let value = &payload["value"];
    if field == POLISH_PRESET {
        // Unknown names deserialize as another style, so require a round trip.
        let preset = serde_json::from_value::<EnhancementPreset>(value.clone())
            .ok()
            .filter(|preset| json!(preset) == *value);
        if profile.polish_preset.is_some() && preset.is_some() {
            profile.polish_preset = preset;
        }
        return;
    }
    let Some(on) = value.as_bool() else { return };
    match field {
        SPOKEN_PUNCTUATION => profile.writing.spoken_punctuation = on,
        VOICE_COMMANDS => profile.writing.editing_commands = on,
        REMOVE_FILLERS => profile.remove_fillers = on,
        AUTO_PARAGRAPHS => profile.auto_paragraphs = on,
        _ => {}
    }
}

/// `current` with the merged records written in, and how many entries changed.
/// An entry edited since it was last staged keeps the local value.
pub(super) fn apply(
    state: &mut LocalSyncState,
    current: &ProfileSnapshot,
) -> (ProfileSnapshot, u64) {
    let before = entities(current);
    let mut next = current.clone();
    let mut taken = BTreeSet::new();
    for (key, record) in &state.store {
        if before.get(key).map(fingerprint).as_ref() != state.seen.get(key) {
            continue;
        }
        taken.insert(key.clone());
        let writing = &mut next.writing;
        match key.kind {
            SyncEntityKind::CustomWord => {
                put_entry(&mut writing.custom_words, record, custom_word_id, |w| {
                    portable_scope(&w.scope) && known_language(w.language.as_deref())
                })
            }
            SyncEntityKind::ReplacementRule => put_entry(
                &mut writing.replacements,
                record,
                replacement_rule_id,
                |r| known_language(r.language.as_deref()),
            ),
            SyncEntityKind::Snippet => put_entry(&mut writing.snippets, record, snippet_id, |s| {
                known_language(s.language.as_deref())
            }),
            SyncEntityKind::AppRule => put_entry(
                &mut writing.app_formatting_rules,
                record,
                app_rule_id,
                |r| !is_path(&r.app_name),
            ),
            SyncEntityKind::EnabledPack => {
                let packs = &mut writing.enabled_dictionary_packs;
                if record.tombstone {
                    packs.retain(|pack| enabled_pack_id(pack) != record.id);
                } else if let Some(pack) = record
                    .payload
                    .as_ref()
                    .and_then(|payload| payload["pack_id"].as_str())
                    .filter(|pack| enabled_pack_id(pack) == record.id)
                {
                    if !packs.iter().any(|old| enabled_pack_id(old) == record.id) {
                        packs.push(pack.to_owned());
                    }
                }
            }
            SyncEntityKind::WritingSetting => put_setting(&mut next, record),
            SyncEntityKind::ToneProfile | SyncEntityKind::Unknown(_) => {}
        }
    }
    if next.writing != current.writing {
        next.writing = sanitize_writing_settings(next.writing);
    }
    let after = entities(&next);
    for key in &taken {
        match after.get(key) {
            Some(payload) => {
                state.seen.insert(key.clone(), fingerprint(payload));
            }
            None if key.kind != SyncEntityKind::WritingSetting => {
                state.seen.remove(key);
            }
            None => {}
        }
    }
    let changed = before
        .keys()
        .chain(after.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|key| before.get(*key) != after.get(*key))
        .count();
    (next, changed as u64)
}

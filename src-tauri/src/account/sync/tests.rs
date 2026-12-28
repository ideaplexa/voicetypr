use super::super::client::AccountError;
use super::super::tests::{manager, ok, serve, Recorded, Reply};
use super::super::AccountSessionManager;
use super::engine::{chunks, ProfileStore, ProfileSyncEngine, SyncNowSummary};
use super::mapper::{apply, entities, stage, ProfileSnapshot};
use super::state::{LocalSyncState, STATE_FILE};
use crate::ai::prompts::EnhancementPreset;
use crate::writing::{
    AppDeliveryMode, AppFormattingRule, CustomWord, Snippet, TermScope, TermSource,
    TextReplacementRule, WritingSettings,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use voicetypr_core::sync_profile::{
    custom_word_id, merge_batch, validate_record, Hlc, SyncEntityKind, SyncKey, SyncRecord,
    SyncStore,
};

pub(super) fn word(phrase: &str) -> CustomWord {
    CustomWord {
        scope: TermScope::Global,
        source: TermSource::Manual,
        phrase: phrase.into(),
        spoken_form: None,
        language: None,
        enabled: true,
    }
}

pub(super) fn snippet(trigger: &str, body: &str) -> Snippet {
    Snippet {
        trigger: trigger.into(),
        body: body.into(),
        language: None,
        enabled: true,
        preserve_literal: false,
    }
}

fn rule(from: &str, to: &str) -> TextReplacementRule {
    TextReplacementRule {
        from: from.into(),
        to: to.into(),
        language: None,
        enabled: true,
    }
}

fn app_rule(app: &str) -> AppFormattingRule {
    AppFormattingRule {
        app_name: app.into(),
        preset: EnhancementPreset::Message,
        style_mode: None,
        enabled: true,
        press_enter: false,
        delivery_mode: AppDeliveryMode::default(),
    }
}

pub(super) fn profile() -> ProfileSnapshot {
    ProfileSnapshot {
        writing: WritingSettings::default(),
        writing_saved: false,
        remove_fillers: true,
        auto_paragraphs: true,
        polish_preset: Some(EnhancementPreset::CleanDictation),
    }
}

fn filled() -> ProfileSnapshot {
    let mut profile = profile();
    profile.writing_saved = true;
    profile.writing.custom_words = vec![word("Voicetypr")];
    profile.writing.replacements = vec![rule("teh", "the")];
    profile.writing.snippets = vec![snippet("my sign", "Thanks,\nSam")];
    profile.writing.app_formatting_rules = vec![app_rule("Slack")];
    profile.writing.enabled_dictionary_packs =
        vec![transcript_text::packs::dictionary_pack_metadata()[0]
            .id
            .to_string()];
    profile.writing.spoken_punctuation = true;
    profile.writing.editing_commands = true;
    profile.remove_fillers = false;
    profile.auto_paragraphs = false;
    profile.polish_preset = Some(EnhancementPreset::Notes);
    profile
}

/// A device that has just pulled `records`.
fn holding(records: &[SyncRecord]) -> LocalSyncState {
    LocalSyncState {
        store: merge_batch(&SyncStore::new(), records).records,
        ..Default::default()
    }
}

/// What another device with `source`'s settings would send.
fn records_of(source: &ProfileSnapshot) -> Vec<SyncRecord> {
    let mut state = LocalSyncState {
        joined: true,
        ..Default::default()
    };
    assert_eq!(stage(&mut state, source, 1_000, "other"), 0);
    state.store.into_values().collect()
}

#[test]
fn every_allow_listed_entity_round_trips_and_validates() {
    let source = filled();
    let records = records_of(&source);
    // Five list kinds and five settings.
    assert_eq!(records.len(), 10);
    assert!(records.iter().all(|r| validate_record(r).is_ok()));

    let mut state = holding(&records);
    let mut blank = profile();
    // A new device has seen its own defaults and adopts the account's.
    assert_eq!(stage(&mut state, &blank, 2_000, "me"), 0);
    assert!(state.dirty.is_empty());
    let (applied, changed) = apply(&mut state, &blank);
    assert!(changed > 0);
    blank.writing_saved = true;
    assert_eq!(entities(&applied), entities(&source));
    assert!(applied.writing == source.writing);
}

#[test]
fn a_deletion_is_a_tombstone_but_a_lost_settings_file_is_not() {
    let mut profile = filled();
    let mut state = LocalSyncState::default();
    stage(&mut state, &profile, 1_000, "me");
    state.dirty.clear();

    let mut lost = self::profile();
    lost.writing_saved = false;
    let mut after_loss = state.clone();
    stage(&mut after_loss, &lost, 2_000, "me");
    assert!(after_loss.store.values().all(|r| !r.tombstone));

    profile.writing.custom_words.clear();
    profile.writing.enabled_dictionary_packs.clear();
    stage(&mut state, &profile, 2_000, "me");
    let deleted: Vec<_> = state.store.values().filter(|r| r.tombstone).collect();
    assert_eq!(deleted.len(), 2);
    assert!(deleted
        .iter()
        .all(|r| r.payload.is_none() && validate_record(r).is_ok()));
    assert_eq!(state.dirty.len(), 2);
}

#[test]
fn records_this_desktop_cannot_show_are_never_deleted_or_changed() {
    let mut odd = word("Sprache");
    odd.language = Some("xx".into());
    let strange = SyncRecord {
        schema_version: 2,
        kind: SyncEntityKind::CustomWord,
        id: custom_word_id(&odd),
        payload: Some(serde_json::to_value(&odd).unwrap()),
        hlc: Hlc {
            wall_ms: 5,
            counter: 0,
            device_id: "phone".into(),
        },
        tombstone: false,
        extra: Default::default(),
    };
    let mut state = holding(&[strange]);
    let mut profile = profile();
    profile.writing_saved = true;
    for now in [10, 20] {
        stage(&mut state, &profile, now, "me");
        let (next, _) = apply(&mut state, &profile);
        profile = next;
    }
    assert!(profile.writing.custom_words.is_empty());
    assert!(state.store.values().all(|r| !r.tombstone));
}

#[test]
fn local_only_and_secret_settings_are_neither_sent_nor_overwritten() {
    // The snapshot has no field for hotkeys, keys, models or devices; what
    // could still leak is inside the writing settings.
    let mut source = filled();
    source.writing.agent_note.line = "agent-note-canary".into();
    source.writing.agent_note.targets = vec!["target-canary".into()];
    source
        .writing
        .app_formatting_rules
        .push(app_rule("C:\\Users\\canary\\tool.exe"));
    let mut scoped = word("secretword");
    scoped.scope = TermScope::Project {
        project_name: "/Users/canary/project".into(),
    };
    source.writing.custom_words.push(scoped);

    let records = records_of(&source);
    let wire = serde_json::to_string(&records).unwrap();
    assert!(!wire.contains("canary"), "a local-only value was sent");

    let mut target = source.clone();
    target.writing.agent_note.line = "mine".into();
    let mut state = holding(&records);
    stage(&mut state, &target, 5_000, "me");
    let (applied, _) = apply(&mut state, &target);
    assert_eq!(applied.writing.agent_note, target.writing.agent_note);
    assert!(applied.writing.indic_output == target.writing.indic_output);
    assert_eq!(applied.writing.custom_words.len(), 2);
    assert_eq!(applied.writing.app_formatting_rules.len(), 2);
}

#[test]
fn a_large_push_is_split_by_count_and_by_size() {
    let mut many = profile();
    many.writing_saved = true;
    many.writing.custom_words = (0..450).map(|i| word(&format!("w{i}"))).collect();
    let records = records_of(&many);
    let sizes: Vec<usize> = chunks(&records).iter().map(|c| c.len()).collect();
    assert_eq!(sizes.iter().sum::<usize>(), records.len());
    assert!(sizes.iter().all(|&n| n <= 200));

    let mut big = profile();
    big.writing_saved = true;
    big.writing.snippets = (0..80)
        .map(|i| snippet(&format!("t{i}"), &"x".repeat(15_000)))
        .collect();
    let records = records_of(&big);
    for chunk in chunks(&records) {
        assert!(serde_json::to_vec(chunk).unwrap().len() <= 480 * 1024 + 2);
    }
}

#[derive(Default)]
pub(super) struct Account {
    seq: u64,
    pub(super) records: BTreeMap<SyncKey, (u64, SyncRecord)>,
}

#[derive(Default)]
pub(super) struct Server {
    pub(super) accounts: HashMap<String, Account>,
    /// Written by "another device" just before the next push is handled.
    before_next_push: Vec<SyncRecord>,
    refuse_pushes: bool,
    pub(super) refuse_refresh: bool,
    /// IDs the server rejects.
    pub(super) refuse_ids: HashSet<String>,
    /// Runs while the next push is in flight.
    pub(super) during_next_push: Option<Box<dyn FnOnce() + Send>>,
}

impl Server {
    pub(super) fn store(&mut self, who: &str, record: SyncRecord) -> (bool, Option<SyncRecord>) {
        let account = self.accounts.entry(who.into()).or_default();
        let key = record.key();
        let mut current = SyncStore::new();
        if let Some((_, old)) = account.records.get(&key) {
            current.insert(key.clone(), old.clone());
        }
        let merged = merge_batch(&current, std::slice::from_ref(&record));
        if merged.changed.is_empty() {
            let newer = current.remove(&key).filter(|old| *old != record);
            return (false, newer);
        }
        account.seq += 1;
        account.records.insert(key, (account.seq, record));
        (true, None)
    }

    fn reply(&mut self, request: &Recorded) -> Reply {
        if request.route == "POST /api/v1/auth/refresh" {
            assert!(self.refuse_refresh);
            return super::super::tests::fail(401, "unauthorized");
        }
        if request.route == "POST /api/v1/auth/logout" {
            return ok(json!({}));
        }
        let token = request.authorization.clone().unwrap_or_default();
        let who = token.trim_start_matches("Bearer access-").to_string();
        if let Some(query) = request
            .route
            .strip_prefix("GET /api/v1/sync/profile?since=")
        {
            let (since, limit) = query.split_once("&limit=").unwrap();
            let since: u64 = since.parse().unwrap();
            // Small pages, so paging is exercised.
            let limit = limit.parse::<usize>().unwrap().min(3);
            let account = self.accounts.entry(who).or_default();
            let mut newer: Vec<_> = account
                .records
                .values()
                .filter(|(seq, _)| *seq > since)
                .collect();
            newer.sort_by_key(|(seq, _)| *seq);
            let has_more = newer.len() > limit;
            newer.truncate(limit);
            let cursor = if has_more {
                newer.last().unwrap().0
            } else {
                account.seq
            };
            return ok(
                json!({"records": newer.iter().map(|(_, r)| r).collect::<Vec<_>>(),
                             "cursor": cursor.to_string(), "hasMore": has_more}),
            );
        }
        assert_eq!(request.route, "POST /api/v1/sync/profile");
        if self.refuse_pushes {
            return super::super::tests::fail(503, "service_unavailable");
        }
        for record in std::mem::take(&mut self.before_next_push) {
            self.store(&who, record);
        }
        let records: Vec<SyncRecord> =
            serde_json::from_value(request.body["records"].clone()).unwrap();
        let (mut applied, mut ignored, mut newer) = (0, 0, Vec::new());
        let mut rejected = Vec::new();
        if let Some(run) = self.during_next_push.take() {
            run();
        }
        for record in records {
            assert!(validate_record(&record).is_ok());
            if self.refuse_ids.contains(&record.id) {
                rejected.push(json!({"kind": record.kind, "id": record.id, "reason": "test"}));
                continue;
            }
            let (stored, theirs) = self.store(&who, record);
            applied += u64::from(stored);
            ignored += u64::from(!stored);
            newer.extend(theirs);
        }
        let cursor = self.accounts[&who].seq.to_string();
        ok(
            json!({"applied": applied, "ignored": ignored, "rejected": rejected,
                  "cursor": cursor, "serverRecords": newer}),
        )
    }
}

pub(super) struct MemoryProfile(pub(super) Mutex<ProfileSnapshot>);

impl ProfileStore for MemoryProfile {
    fn load(&self) -> Result<ProfileSnapshot, AccountError> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn save(&self, _: &ProfileSnapshot, after: &ProfileSnapshot) -> Result<(), AccountError> {
        let mut after = after.clone();
        after.writing_saved = true;
        *self.0.lock().unwrap() = after;
        Ok(())
    }
}

pub(super) struct Device {
    name: &'static str,
    pub(super) session: super::super::tests::MemoryStore,
    pub(super) manager: AccountSessionManager,
    pub(super) engine: Arc<ProfileSyncEngine>,
    pub(super) profile: Arc<MemoryProfile>,
    pub(super) path: PathBuf,
    _dir: tempfile::TempDir,
}

impl Device {
    pub(super) fn new(base: &str, name: &'static str, account: &str) -> Self {
        let session = super::super::tests::MemoryStore::default();
        let dir = tempfile::tempdir().unwrap();
        let device = Self {
            name,
            manager: manager(base.to_string(), &session),
            session,
            engine: Arc::default(),
            profile: Arc::new(MemoryProfile(Mutex::new(profile()))),
            path: dir.path().join(STATE_FILE),
            _dir: dir,
        };
        device.sign_in(account);
        device
    }

    pub(super) fn sign_in(&self, account: &str) {
        let mut session = super::super::tests::session_json("x", "refresh", 900);
        session["accessToken"] = json!(format!("access-{account}"));
        session["account"]["id"] = json!(account);
        session["device"]["id"] = json!(self.name);
        *self.session.0.lock().unwrap() = Some(session.to_string());
    }

    pub(super) async fn sync(&self) -> SyncNowSummary {
        self.engine
            .sync_now(&self.manager, &self.path, &*self.profile)
            .await
            .unwrap()
    }

    pub(super) async fn try_sync(&self) -> Result<SyncNowSummary, AccountError> {
        self.engine
            .sync_now(&self.manager, &self.path, &*self.profile)
            .await
    }

    pub(super) async fn sign_out(&self) {
        self.manager.logout().await.ok();
        self.engine
            .forget(&self.path, &*self.profile)
            .await
            .unwrap();
    }

    pub(super) fn on_disk(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap()
    }

    pub(super) fn edit(&self, change: impl FnOnce(&mut ProfileSnapshot)) {
        let mut profile = self.profile.0.lock().unwrap();
        change(&mut profile);
        profile.writing_saved = true;
    }

    fn now(&self) -> ProfileSnapshot {
        self.profile.0.lock().unwrap().clone()
    }

    pub(super) fn words(&self) -> Vec<String> {
        let words = self.now().writing.custom_words;
        words.into_iter().map(|w| w.phrase).collect()
    }

    pub(super) fn state(&self) -> Value {
        serde_json::from_slice(&std::fs::read(&self.path).unwrap()).unwrap()
    }
}

pub(super) async fn server() -> (String, Arc<Mutex<Server>>, Arc<Mutex<Vec<Recorded>>>) {
    let server = Arc::new(Mutex::new(Server::default()));
    let handler = server.clone();
    let (base, log) = serve(move |request| handler.lock().unwrap().reply(request)).await;
    (base, server, log)
}

#[tokio::test]
async fn two_devices_converge_including_deletions() {
    let (base, _, _) = server().await;
    let a = Device::new(&base, "dev-a", "one");
    let b = Device::new(&base, "dev-b", "one");

    a.edit(|p| {
        p.writing.custom_words.push(word("Voicetypr"));
        p.writing.snippets.push(snippet("sig", "Best, A"));
        p.remove_fillers = false;
    });
    assert!(a.sync().await.pushed >= 3);

    let summary = b.sync().await;
    assert_eq!(summary.pushed, 0, "a new device's defaults are not news");
    assert_eq!(b.words(), ["Voicetypr"]);
    assert_eq!(b.now().writing.snippets, a.now().writing.snippets);
    assert!(!b.now().remove_fillers);

    b.edit(|p| {
        p.writing.custom_words.clear();
        p.writing.replacements.push(rule("teh", "the"));
    });
    assert_eq!(b.sync().await.pushed, 2);

    a.sync().await;
    assert!(a.words().is_empty());
    assert_eq!(a.now().writing.replacements, [rule("teh", "the")]);
    assert_eq!(a.now().writing.snippets, b.now().writing.snippets);
    let quiet = a.sync().await;
    assert_eq!((quiet.pushed, quiet.applied), (0, 0));
}

#[tokio::test]
async fn a_push_never_moves_the_pull_cursor_past_unpulled_edits() {
    let (base, server, log) = server().await;
    let a = Device::new(&base, "dev-a", "one");
    let mut from_b = profile();
    from_b.writing_saved = true;
    from_b.writing.custom_words = vec![word("FromB")];
    let from_b: Vec<_> = records_of(&from_b)
        .into_iter()
        .filter(|r| r.kind == SyncEntityKind::CustomWord)
        .collect();
    server.lock().unwrap().before_next_push = from_b;

    a.edit(|p| p.writing.custom_words.push(word("FromA")));
    a.sync().await;
    assert_eq!(a.state()["cursor"], "0", "only the pull moved it");
    assert_eq!(a.words(), ["FromA"]);

    log.lock().unwrap().clear();
    a.sync().await;
    assert!(log.lock().unwrap()[0].route.contains("since=0&"));
    let mut words = a.words();
    words.sort();
    assert_eq!(words, ["FromA", "FromB"]);
}

#[tokio::test]
async fn a_failed_push_is_sent_by_the_next_sync_even_across_a_sign_out() {
    let (base, server, _) = server().await;
    for sign_out in [false, true] {
        let account = if sign_out { "two" } else { "one" };
        let a = Device::new(&base, "dev-a", account);
        a.edit(|p| p.writing.custom_words.push(word("Unsent")));
        server.lock().unwrap().refuse_pushes = true;
        let failed = a.try_sync().await;
        assert_eq!(failed, Err(AccountError::Unavailable));
        if sign_out {
            a.engine.forget(&a.path, &*a.profile).await.unwrap();
        }
        server.lock().unwrap().refuse_pushes = false;
        assert_eq!(a.sync().await.pushed, 1, "sign_out={sign_out}");
    }
}

#[tokio::test]
async fn another_account_gets_nothing_from_the_last_one() {
    let (base, server, _) = server().await;
    let a = Device::new(&base, "dev-a", "one");
    a.edit(|p| {
        p.writing.custom_words.push(word("OnlyInOne"));
        p.auto_paragraphs = false;
    });
    a.sync().await;

    a.engine.forget(&a.path, &*a.profile).await.unwrap();
    let kept = std::fs::read_to_string(&a.path).unwrap();
    assert!(!kept.contains("OnlyInOne"));
    assert_eq!(a.state()["cursor"], "0");
    assert_eq!(a.state()["store"], json!([]));

    a.sign_in("two");
    a.edit(|p| p.writing.custom_words.push(word("NewUnderTwo")));
    assert_eq!(a.sync().await.pushed, 1);
    let server = server.lock().unwrap();
    let two = serde_json::to_string(&server.accounts["two"].records.values().collect::<Vec<_>>())
        .unwrap();
    assert!(two.contains("NewUnderTwo"));
    assert!(!two.contains("OnlyInOne") && !two.contains("auto_paragraphs"));
    assert_eq!(a.state()["account_id"], "two");
}

#[tokio::test]
async fn signing_back_in_keeps_deletions_made_on_both_sides() {
    let (base, _, _) = server().await;
    let a = Device::new(&base, "dev-a", "one");
    let b = Device::new(&base, "dev-b", "one");
    a.edit(|p| {
        p.writing.custom_words = vec![word("GoneThere"), word("GoneHere"), word("Stays")];
    });
    a.sync().await;
    b.sync().await;

    a.engine.forget(&a.path, &*a.profile).await.unwrap();
    b.edit(|p| p.writing.custom_words.retain(|w| w.phrase != "GoneThere"));
    b.sync().await;
    a.edit(|p| p.writing.custom_words.retain(|w| w.phrase != "GoneHere"));
    a.sync().await;
    b.sync().await;

    assert_eq!(a.words(), ["Stays"]);
    assert_eq!(b.words(), ["Stays"]);
}

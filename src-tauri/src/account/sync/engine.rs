//! One sync cycle: pull, stage local changes, push, write the result back.

use super::super::client::AccountError;
use super::super::session::{AccountSessionManager, SessionIdentity};
use super::mapper::{self, ProfileSnapshot};
use super::state::LocalSyncState;
use crate::commands::settings::SETTINGS_SAVE_LOCK;
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex;
use voicetypr_core::sync_profile::{
    merge_batch, validate_record, SyncEntityKind, SyncKey, SyncRecord,
};

const PAGE_LIMIT: u32 = 200;
/// Above the server's per-account record cap; stops a server that never ends.
const MAX_PAGES: usize = 100;
const PUSH_MAX_RECORDS: usize = 200;
/// Under the server's 512 KB body limit.
const PUSH_MAX_BYTES: usize = 480 * 1024;

/// Counts only: no user text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncNowSummary {
    /// Records received from the server.
    pub pulled: u64,
    /// Local records the server stored.
    pub pushed: u64,
    /// Local entries changed by the sync.
    pub applied: u64,
    /// Records that lost to, or matched, what was already there.
    pub ignored: u64,
    pub rejected: u64,
}

/// The local settings. Both calls are synchronous, so nothing runs between a
/// load and the save that follows it.
pub(super) trait ProfileStore: Send + Sync {
    fn load(&self) -> Result<ProfileSnapshot, AccountError>;
    fn save(&self, before: &ProfileSnapshot, after: &ProfileSnapshot) -> Result<(), AccountError>;
}

/// Invalidates sync cycles that an app data reset overtook.
#[derive(Default)]
struct Resets {
    started: AtomicU64,
    running: AtomicUsize,
}

impl Resets {
    fn current(&self) -> Result<u64, AccountError> {
        let started = self.started.load(Ordering::SeqCst);
        if self.running.load(Ordering::SeqCst) > 0 {
            return Err(AccountError::RequestFailed);
        }
        Ok(started)
    }

    fn check(&self, started: u64) -> Result<(), AccountError> {
        (self.current()? == started)
            .then_some(())
            .ok_or(AccountError::RequestFailed)
    }
}

/// Held for as long as a reset runs: no sync writes anything meanwhile.
pub(crate) struct ResetGuard(Arc<Resets>);

impl Drop for ResetGuard {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
pub(super) struct ProfileSyncEngine {
    /// One cycle at a time.
    cycle: Mutex<()>,
    /// Held for every write of the state file and the settings. Taken before
    /// `SETTINGS_SAVE_LOCK`, never after it.
    commit: Mutex<()>,
    resets: Arc<Resets>,
}

impl ProfileSyncEngine {
    /// Forgets the account's synced data after its sign-in ended.
    pub async fn forget(
        &self,
        path: &Path,
        profile: &dyn ProfileStore,
    ) -> Result<(), AccountError> {
        let _commit = self.commit.lock().await;
        let local = profile.load().ok().map(|p| mapper::entities(&p));
        let mut state = match LocalSyncState::load(path) {
            Ok(state) if state.account_id.is_empty() => return Ok(()),
            Ok(state) => state,
            // Unreadable: it may hold user text, so it is replaced. Its owner
            // is unknown, so the next account is taken to be another one.
            Err(_) => LocalSyncState {
                account_id: "unknown".into(),
                ..Default::default()
            },
        };
        state.sign_out(local.as_ref());
        state.save(path)
    }

    /// A sign-in may replace an account that never signed out: what is here
    /// now is taken to be that account's, before the new one adds to it.
    pub async fn signed_in(
        &self,
        path: &Path,
        profile: &dyn ProfileStore,
        account_id: &str,
    ) -> Result<(), AccountError> {
        let _commit = self.commit.lock().await;
        let mut state = LocalSyncState::load(path)?;
        if state.account_id.is_empty() {
            return Ok(());
        }
        state.claim(account_id, &mapper::entities(&profile.load()?));
        state.save(path)
    }

    /// Stops every sync in flight from writing, until the guard is dropped.
    pub fn invalidate(&self) -> ResetGuard {
        self.resets.running.fetch_add(1, Ordering::SeqCst);
        self.resets.started.fetch_add(1, Ordering::SeqCst);
        ResetGuard(self.resets.clone())
    }

    /// Deletes the state file, after any write already under way.
    pub async fn erase(&self, path: &Path) -> Result<(), AccountError> {
        let _commit = self.commit.lock().await;
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(AccountError::Storage)
            }
            _ => Ok(()),
        }
    }

    pub async fn sync_now(
        &self,
        session: &AccountSessionManager,
        path: &Path,
        profile: &dyn ProfileStore,
    ) -> Result<SyncNowSummary, AccountError> {
        // Taken before waiting: a sync asked for before a reset stays stopped.
        let started = self.resets.current()?;
        let _cycle = self.cycle.lock().await;
        let who = session.identity().await?.ok_or(AccountError::SignedOut)?;
        let mut summary = SyncNowSummary::default();
        let mut state = LocalSyncState::load(path)?;
        state.claim(&who.account_id, &mapper::entities(&profile.load()?));

        self.pull(session, &who, &mut state, &mut summary).await?;

        {
            let _commit = self.commit.lock().await;
            still(session, &who).await?;
            self.resets.check(started)?;
            let rejected = mapper::stage(&mut state, &profile.load()?, now_ms(), &who.device_id);
            summary.rejected += rejected as u64;
            // Saved before the push, so a failed one is sent again.
            state.save(path)?;
        }

        self.push(session, &who, &mut state, &mut summary).await?;

        // No network below. The settings are read again under their writers'
        // lock, so an edit made while the requests ran is kept, and goes next time.
        let _commit = self.commit.lock().await;
        let _settings = SETTINGS_SAVE_LOCK.lock().await;
        still(session, &who).await?;
        self.resets.check(started)?;
        let current = profile.load()?;
        let (next, applied) = mapper::apply(&mut state, &current);
        if next != current {
            profile.save(&current, &next)?;
        }
        summary.applied = applied;
        state.joined = true;
        state.save(path)?;
        Ok(summary)
    }

    async fn pull(
        &self,
        session: &AccountSessionManager,
        who: &SessionIdentity,
        state: &mut LocalSyncState,
        summary: &mut SyncNowSummary,
    ) -> Result<(), AccountError> {
        let client = session.client();
        for _ in 0..MAX_PAGES {
            let since = state.cursor.as_str();
            let page = session
                .with_account_token(&who.account_id, |token| async move {
                    client.pull_profile_sync(&token, since, PAGE_LIMIT).await
                })
                .await?;
            summary.pulled += page.records.len() as u64;
            merge(state, &page.records, &who.device_id, summary);
            let stuck = page.has_more && page.cursor == state.cursor;
            state.cursor = page.cursor;
            if !page.has_more {
                return Ok(());
            }
            if stuck {
                break;
            }
        }
        Err(AccountError::InvalidResponse)
    }

    async fn push(
        &self,
        session: &AccountSessionManager,
        who: &SessionIdentity,
        state: &mut LocalSyncState,
        summary: &mut SyncNowSummary,
    ) -> Result<(), AccountError> {
        let outbound: Vec<SyncRecord> = state
            .dirty
            .iter()
            .filter_map(|key| state.store.get(key))
            .filter(|record| validate_record(record).is_ok())
            .cloned()
            .collect();
        let client = session.client();
        for chunk in chunks(&outbound) {
            let response = session
                .with_account_token(&who.account_id, |token| async move {
                    client.push_profile_sync(&token, chunk).await
                })
                .await?;
            summary.pushed += response.applied;
            summary.ignored += response.ignored;
            summary.rejected += response.rejected.len() as u64;
            let refused: BTreeSet<SyncKey> = response
                .rejected
                .iter()
                .map(|r| SyncKey {
                    kind: SyncEntityKind::from_wire(&r.kind),
                    id: r.id.clone(),
                })
                .collect();
            // A refused record stays dirty, to be sent again.
            for key in chunk.iter().map(SyncRecord::key) {
                if !refused.contains(&key) {
                    state.dirty.remove(&key);
                }
            }
            // `response.cursor` is deliberately unused: taking it would skip
            // changes other devices made since the last pull.
            merge(state, &response.server_records, &who.device_id, summary);
        }
        Ok(())
    }
}

/// Folds received records into the store and moves the clock past them.
fn merge(
    state: &mut LocalSyncState,
    records: &[SyncRecord],
    device_id: &str,
    summary: &mut SyncNowSummary,
) {
    let merged = merge_batch(&state.store, records);
    let now = now_ms();
    for record in records.iter().filter(|r| validate_record(r).is_ok()) {
        state.clock = state.clock.receive(&record.hlc, now, device_id);
    }
    summary.rejected += merged.rejected.len() as u64;
    summary.ignored += (records.len() - merged.changed.len() - merged.rejected.len()) as u64;
    // A newer record replaces a local edit still waiting to be sent.
    state.dirty.retain(|key| !merged.changed.contains(key));
    state.store = merged.records;
}

/// The sign-in the cycle started under is still the one in place.
async fn still(session: &AccountSessionManager, who: &SessionIdentity) -> Result<(), AccountError> {
    if session.identity().await?.as_ref() == Some(who) {
        Ok(())
    } else {
        Err(AccountError::SessionExpired)
    }
}

/// Splits a push by the server's record and body limits.
pub(super) fn chunks(records: &[SyncRecord]) -> Vec<&[SyncRecord]> {
    let mut out = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (index, record) in records.iter().enumerate() {
        let size = serde_json::to_vec(record).map_or(0, |json| json.len() + 1);
        if index > start && (index - start == PUSH_MAX_RECORDS || bytes + size > PUSH_MAX_BYTES) {
            out.push(&records[start..index]);
            (start, bytes) = (index, 0);
        }
        bytes += size;
    }
    if start < records.len() {
        out.push(&records[start..]);
    }
    out
}

fn now_ms() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or_default()
}

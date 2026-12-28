//! One sync cycle: pull, stage local changes, push, write the result back.

use super::super::client::AccountError;
use super::super::session::{AccountSessionManager, SessionIdentity};
use super::mapper::{self, ProfileSnapshot};
use super::state::LocalSyncState;
use serde::Serialize;
use std::path::Path;
use tokio::sync::Mutex;
use voicetypr_core::sync_profile::{merge_batch, validate_record, SyncRecord};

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

#[derive(Default)]
pub(super) struct ProfileSyncEngine {
    /// One cycle at a time.
    cycle: Mutex<()>,
    /// Held for every write of the state file and the settings.
    commit: Mutex<()>,
}

impl ProfileSyncEngine {
    /// Forgets the account's synced data after a sign-out.
    pub async fn forget(&self, path: &Path) -> Result<(), AccountError> {
        let _commit = self.commit.lock().await;
        match LocalSyncState::load(path) {
            Ok(mut state) => {
                if state.account_id.is_empty() {
                    return Ok(());
                }
                state.sign_out();
                state.save(path)
            }
            // Unreadable: it can't be trimmed, so it goes.
            Err(_) => std::fs::remove_file(path).map_err(|_| AccountError::Storage),
        }
    }

    pub async fn sync_now(
        &self,
        session: &AccountSessionManager,
        path: &Path,
        profile: &dyn ProfileStore,
    ) -> Result<SyncNowSummary, AccountError> {
        let _cycle = self.cycle.lock().await;
        let who = session.identity().await?.ok_or(AccountError::SignedOut)?;
        let mut summary = SyncNowSummary::default();
        let mut state = LocalSyncState::load(path)?;
        let local = mapper::entities(&profile.load()?);
        state.claim(&who.account_id, |key| local.contains_key(key));

        self.pull(session, &who, &mut state, &mut summary).await?;

        {
            let _commit = self.commit.lock().await;
            still(session, &who).await?;
            let rejected = mapper::stage(&mut state, &profile.load()?, now_ms(), &who.device_id);
            summary.rejected += rejected as u64;
            // Saved before the push, so a failed one is sent again.
            state.save(path)?;
        }

        self.push(session, &who, &mut state, &mut summary).await?;

        let _commit = self.commit.lock().await;
        still(session, &who).await?;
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
            // `response.cursor` is deliberately unused: taking it would skip
            // changes other devices made since the last pull.
            merge(state, &response.server_records, &who.device_id, summary);
        }
        state.dirty.clear();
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

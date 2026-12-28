//! What this device remembers between syncs, in `account_sync_state.json`.

use super::super::client::AccountError;
use super::mapper::{fingerprints, Entities};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use voicetypr_core::sync_profile::{Hlc, SyncKey, SyncRecord, SyncStore};

pub(super) const STATE_FILE: &str = "account_sync_state.json";

/// Fingerprint no local value has: the entry still has to be sent.
pub(super) const UNSENT: &str = "";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct LocalSyncState {
    /// Owner of everything below. Kept after sign-out, to recognize a return.
    pub account_id: String,
    /// Moved only by a pull.
    pub cursor: String,
    pub clock: Hlc,
    #[serde(with = "records")]
    pub store: SyncStore,
    /// One whole sync has finished for this account.
    pub joined: bool,
    /// What this device's settings last held, as hashes. A local change, and a
    /// local deletion, is judged against this and never against `store`, so a
    /// record the desktop can't show is never deleted. It outlives sign-out so
    /// one account's entries are not uploaded into the next.
    #[serde(with = "pairs")]
    pub seen: BTreeMap<SyncKey, String>,
    /// Staged and not yet taken by the server.
    pub dirty: BTreeSet<SyncKey>,
    /// Everything the settings held at the last sign-out, synced or not, as
    /// hashes: none of it may reach another account. Empty while signed in.
    #[serde(default, with = "pairs")]
    pub left: BTreeMap<SyncKey, String>,
}

impl Default for LocalSyncState {
    fn default() -> Self {
        Self {
            account_id: String::new(),
            cursor: "0".into(),
            clock: Hlc {
                wall_ms: 0,
                counter: 0,
                device_id: String::new(),
            },
            store: SyncStore::new(),
            joined: false,
            seen: BTreeMap::new(),
            dirty: BTreeSet::new(),
            left: BTreeMap::new(),
        }
    }
}

impl LocalSyncState {
    pub fn load(path: &Path) -> Result<Self, AccountError> {
        match std::fs::read(path) {
            // The parse error is dropped: it can quote the saved words.
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| AccountError::Storage),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(_) => Err(AccountError::Storage),
        }
    }

    /// Written beside the file and renamed over it.
    pub fn save(&self, path: &Path) -> Result<(), AccountError> {
        let write = || -> std::io::Result<()> {
            let dir = path.parent().ok_or(std::io::ErrorKind::NotFound)?;
            std::fs::create_dir_all(dir)?;
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            file.write_all(&serde_json::to_vec(self)?)?;
            file.as_file().sync_all()?;
            file.persist(path).map_err(|error| error.error)?;
            Ok(())
        };
        write().map_err(|_| AccountError::Storage)
    }

    /// Drops the account's data and pull position. Only key hashes remain.
    /// `local` is what the settings hold now, if they could be read.
    pub fn sign_out(&mut self, local: Option<&Entities>) {
        *self = Self {
            account_id: std::mem::take(&mut self.account_id),
            seen: std::mem::take(&mut self.seen),
            dirty: std::mem::take(&mut self.dirty),
            left: local.map(fingerprints).unwrap_or_default(),
            ..Self::default()
        };
    }

    /// Makes the state `account_id`'s, at its sign-in or before a sync.
    /// `local` is what the settings hold now.
    pub fn claim(&mut self, account_id: &str, local: &Entities) {
        if self.account_id == account_id {
            self.left.clear();
            // Signed back in (the store is gone): edits that never reached
            // the server still go.
            if self.store.is_empty() {
                for key in std::mem::take(&mut self.dirty) {
                    self.seen.insert(key, UNSENT.into());
                }
            }
            return;
        }
        let mut seen = BTreeMap::new();
        // Another account: what was here when the last one left counts as
        // already seen, so none of it is uploaded or counted as a deletion.
        if !self.account_id.is_empty() {
            seen = std::mem::take(&mut self.left);
            if seen.is_empty() {
                seen = fingerprints(local);
            }
            seen.retain(|key, _| local.contains_key(key));
        }
        *self = Self {
            account_id: account_id.to_owned(),
            seen,
            ..Self::default()
        };
    }
}

/// The store as a list: its map keys are structs, which JSON can't hold.
mod records {
    use super::*;

    pub fn serialize<S: serde::Serializer>(store: &SyncStore, to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(store.values())
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(from: D) -> Result<SyncStore, D::Error> {
        let records = Vec::<SyncRecord>::deserialize(from)?;
        Ok(records.into_iter().map(|r| (r.key(), r)).collect())
    }
}

mod pairs {
    use super::*;

    pub fn serialize<S: serde::Serializer>(
        map: &BTreeMap<SyncKey, String>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        to.collect_seq(map)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        from: D,
    ) -> Result<BTreeMap<SyncKey, String>, D::Error> {
        Ok(Vec::<(SyncKey, String)>::deserialize(from)?
            .into_iter()
            .collect())
    }
}

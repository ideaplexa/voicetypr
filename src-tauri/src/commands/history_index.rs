//! Sorted key index over the `transcriptions` store, so paging history does not
//! clone and re-sort every key on each call.
//!
//! Built lazily, updated on add/delete, and tracked via an atomic store-mutation
//! revision counter so steady-state `page()` is O(1) without scanning every key
//! in the store.
use std::{
    cmp::Ordering,
    sync::{
        atomic::{AtomicU64, Ordering as AtomicOrdering},
        Mutex,
    },
};
use tauri::{AppHandle, Manager};

fn parse_history_key(key: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(key)
        .ok()
        .map(|timestamp| timestamp.with_timezone(&chrono::Utc))
}

/// Newest first; unparsable keys sort after parsable ones, ties broken by key.
pub(crate) fn compare_history_keys(a: &str, b: &str) -> Ordering {
    match (parse_history_key(a), parse_history_key(b)) {
        (Some(a_timestamp), Some(b_timestamp)) => {
            b_timestamp.cmp(&a_timestamp).then_with(|| b.cmp(a))
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => b.cmp(a),
    }
}

/// Sort history keys newest-first using a Schwartzian transform: each RFC3339
/// timestamp is parsed once up front instead of twice per comparator call.
pub(crate) fn sort_history_keys(keys: Vec<String>) -> Vec<String> {
    let mut keyed: Vec<(Option<chrono::DateTime<chrono::Utc>>, String)> = keys
        .into_iter()
        .map(|key| {
            let parsed = parse_history_key(&key);
            (parsed, key)
        })
        .collect();
    keyed.sort_unstable_by(|(a_ts, a_key), (b_ts, b_key)| match (a_ts, b_ts) {
        (Some(a_ts), Some(b_ts)) => b_ts.cmp(a_ts).then_with(|| b_key.cmp(a_key)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => b_key.cmp(a_key),
    });
    keyed.into_iter().map(|(_, key)| key).collect()
}

struct CachedKeys {
    keys: Vec<String>,
    revision: u64,
}

#[derive(Default)]
pub struct HistoryIndex {
    sorted: Mutex<Option<CachedKeys>>,
    generation: AtomicU64,
    store_revision: AtomicU64,
}

impl HistoryIndex {
    pub fn generation(&self) -> u64 {
        self.generation.load(AtomicOrdering::Acquire)
    }

    #[cfg(test)]
    pub fn store_revision(&self) -> u64 {
        self.store_revision.load(AtomicOrdering::Acquire)
    }

    fn bump_generation(&self) {
        self.generation.fetch_add(1, AtomicOrdering::AcqRel);
    }

    /// Record an unindexed mutation to the transcriptions store so the next
    /// `page()` call rebuilds from `all_keys` in O(1) detection time.
    #[cfg(test)]
    pub fn bump_revision(&self) -> u64 {
        let next = self.store_revision.fetch_add(1, AtomicOrdering::AcqRel) + 1;
        self.bump_generation();
        next
    }

    /// First `limit` keys, newest first. `store_len` is the store's current
    /// length; `all_keys` is only called when the index must be (re)built.
    /// Staleness is checked in O(1) via the atomic `store_revision` counter and
    /// `store_len`, eliminating per-key store mutex probes.
    pub fn page(
        &self,
        store_len: usize,
        all_keys: impl FnOnce() -> Vec<String>,
        limit: usize,
    ) -> Vec<String> {
        let mut guard = self.sorted.lock().unwrap_or_else(|e| e.into_inner());
        let rev = self.store_revision.load(AtomicOrdering::Acquire);
        let stale = guard
            .as_ref()
            .is_none_or(|cached| cached.revision != rev || cached.keys.len() != store_len);
        if stale {
            let keys = sort_history_keys(all_keys());
            let rev_after = self.store_revision.load(AtomicOrdering::Acquire);
            *guard = Some(CachedKeys {
                keys,
                revision: if rev_after == rev {
                    rev
                } else {
                    rev.wrapping_sub(1)
                },
            });
            self.bump_generation();
        }
        let keys = guard
            .as_ref()
            .map(|cached| cached.keys.as_slice())
            .unwrap_or_default();
        keys[..limit.min(keys.len())].to_vec()
    }

    pub fn insert(&self, key: &str) {
        let mut guard = self.sorted.lock().unwrap_or_else(|e| e.into_inner());
        let prev_rev = self.store_revision.fetch_add(1, AtomicOrdering::AcqRel);
        let next_rev = prev_rev + 1;
        match guard.as_mut() {
            Some(cached) if cached.revision == prev_rev => {
                if let Err(at) = cached
                    .keys
                    .binary_search_by(|probe| compare_history_keys(probe, key))
                {
                    cached.keys.insert(at, key.to_string());
                }
                cached.revision = next_rev;
                self.bump_generation();
            }
            Some(_) => {
                *guard = None;
                self.bump_generation();
            }
            None => self.bump_generation(),
        }
    }

    pub fn remove(&self, key: &str) {
        let mut guard = self.sorted.lock().unwrap_or_else(|e| e.into_inner());
        let prev_rev = self.store_revision.fetch_add(1, AtomicOrdering::AcqRel);
        let next_rev = prev_rev + 1;
        match guard.as_mut() {
            Some(cached) if cached.revision == prev_rev => {
                if let Ok(at) = cached
                    .keys
                    .binary_search_by(|probe| compare_history_keys(probe, key))
                {
                    cached.keys.remove(at);
                }
                cached.revision = next_rev;
                self.bump_generation();
            }
            Some(_) => {
                *guard = None;
                self.bump_generation();
            }
            None => self.bump_generation(),
        }
    }

    /// Record an in-place row update whose key set did not change. Advances
    /// both `store_revision` and `generation` while keeping the sorted key
    /// cache warm when it was already current.
    pub fn note_updated(&self) {
        let mut guard = self.sorted.lock().unwrap_or_else(|e| e.into_inner());
        let prev_rev = self.store_revision.fetch_add(1, AtomicOrdering::AcqRel);
        let next_rev = prev_rev + 1;
        if let Some(cached) = guard.as_mut() {
            if cached.revision == prev_rev {
                cached.revision = next_rev;
            } else {
                *guard = None;
            }
        }
        self.bump_generation();
    }

    pub fn invalidate(&self) {
        let mut guard = self.sorted.lock().unwrap_or_else(|e| e.into_inner());
        self.store_revision.fetch_add(1, AtomicOrdering::AcqRel);
        *guard = None;
        self.bump_generation();
    }
}

/// Notify the managed index (if any) that `key` was added.
pub fn note_added(app: &AppHandle, key: &str) {
    if let Some(index) = app.try_state::<HistoryIndex>() {
        index.insert(key);
    }
}

/// Notify the managed index (if any) that `key` was removed.
pub fn note_removed(app: &AppHandle, key: &str) {
    if let Some(index) = app.try_state::<HistoryIndex>() {
        index.remove(key);
    }
}

/// Notify the managed index (if any) that an existing entry was updated in place.
pub fn note_updated(app: &AppHandle) {
    if let Some(index) = app.try_state::<HistoryIndex>() {
        index.note_updated();
    }
}

/// Drop the cached order after a bulk change.
pub fn note_reset(app: &AppHandle) {
    if let Some(index) = app.try_state::<HistoryIndex>() {
        index.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verbatim copy of the pre-index implementation, kept as the reference.
    fn page_history_keys(mut keys: Vec<String>, limit: usize) -> Vec<String> {
        keys.sort_unstable_by(|a, b| match (parse_history_key(a), parse_history_key(b)) {
            (Some(a_timestamp), Some(b_timestamp)) => {
                b_timestamp.cmp(&a_timestamp).then_with(|| b.cmp(a))
            }
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => b.cmp(a),
        });
        keys.truncate(limit);
        keys
    }

    fn sample_keys() -> Vec<String> {
        let mut keys = vec![
            "2026-10-01T10:00:00.000000+00:00".to_string(),
            "2026-10-01T10:00:00Z".to_string(),
            "2026-10-01T12:00:00+02:00".to_string(),
            "2026-10-03T08:15:30.123456789+00:00".to_string(),
            "2025-01-01T00:00:00+00:00".to_string(),
            "not-a-timestamp".to_string(),
            "another-bad-key".to_string(),
            "2026-10-02T23:59:59-05:00".to_string(),
        ];
        for i in 0..40 {
            keys.push(format!(
                "2026-09-{:02}T{:02}:00:00+00:00",
                1 + i % 28,
                i % 24
            ));
        }
        keys
    }

    #[test]
    fn index_pages_match_page_history_keys() {
        let keys = sample_keys();
        let index = HistoryIndex::default();
        for limit in [0, 1, 5, 50, 500] {
            assert_eq!(
                index.page(keys.len(), || keys.clone(), limit),
                page_history_keys(keys.clone(), limit),
                "limit {limit}"
            );
        }
    }

    #[test]
    fn schwartzian_sort_matches_reference_comparator_order() {
        let keys = sample_keys();
        assert_eq!(
            sort_history_keys(keys.clone()),
            page_history_keys(keys, usize::MAX)
        );
    }

    #[test]
    fn incremental_add_and_remove_match_full_resort() {
        let mut keys = sample_keys();
        let index = HistoryIndex::default();
        index.page(keys.len(), || keys.clone(), 10);

        let added = "2026-10-04T09:30:00+00:00".to_string();
        keys.push(added.clone());
        index.insert(&added);
        index.insert(&added); // duplicate insert is a no-op
        assert_eq!(
            index.page(keys.len(), || panic!("must not rebuild"), 500),
            page_history_keys(keys.clone(), 500)
        );

        let removed = "2026-10-01T12:00:00+02:00".to_string();
        keys.retain(|k| k != &removed);
        index.remove(&removed);
        assert_eq!(
            index.page(keys.len(), || panic!("must not rebuild"), 500),
            page_history_keys(keys.clone(), 500)
        );

        let rev_before_update = index.store_revision();
        let gen_before_update = index.generation();
        index.note_updated();
        assert_eq!(index.store_revision(), rev_before_update + 1);
        assert_eq!(index.generation(), gen_before_update + 1);
        assert_eq!(
            index.page(keys.len(), || panic!("update must keep index warm"), 500),
            page_history_keys(keys.clone(), 500)
        );
    }

    #[test]
    fn rebuilds_when_store_length_disagrees() {
        let mut keys = sample_keys();
        let index = HistoryIndex::default();
        index.page(keys.len(), || keys.clone(), 10);
        keys.push("2026-10-05T00:00:00+00:00".to_string());
        assert_eq!(
            index.page(keys.len(), || keys.clone(), 500),
            page_history_keys(keys.clone(), 500)
        );
        index.invalidate();
        assert_eq!(
            index.page(keys.len(), || keys.clone(), 3),
            page_history_keys(keys.clone(), 3)
        );
    }

    #[test]
    fn add_and_delete_before_notifications_still_rebuilds() {
        let mut keys = sample_keys();
        let index = HistoryIndex::default();
        index.page(keys.len(), || keys.clone(), 10);

        // Store: add B, delete A (length unchanged) with mutation revision bumped
        // synchronously at the store write before incremental notifications arrive.
        let a = "2026-10-03T08:15:30.123456789+00:00".to_string();
        let b = "2026-10-04T09:30:00+00:00".to_string();
        keys.retain(|k| k != &a);
        keys.push(b.clone());
        index.bump_revision();
        let page = index.page(keys.len(), || keys.clone(), 500);
        assert_eq!(page, page_history_keys(keys.clone(), 500));
        assert_eq!(page[0], b);
        assert!(!page.contains(&a));

        // Late notifications are idempotent and keep the rebuilt index warm.
        index.insert(&b);
        index.remove(&a);
        assert_eq!(
            index.page(keys.len(), || panic!("must not rebuild"), 500),
            page_history_keys(keys.clone(), 500)
        );
    }
}

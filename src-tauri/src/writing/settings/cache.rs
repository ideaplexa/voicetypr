//! Thread-safe revision-checked cache for `Arc<WritingSettings>`.
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};

use super::types::WritingSettings;

#[derive(Default)]
pub(crate) struct WritingSettingsCache {
    revision: AtomicU64,
    value: Mutex<Option<Arc<WritingSettings>>>,
}

impl WritingSettingsCache {
    pub(crate) fn get_or_revision(&self) -> Result<Arc<WritingSettings>, u64> {
        let rev = self.revision.load(Ordering::Acquire);
        let guard = self.value.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(cached) => Ok(Arc::clone(cached)),
            None => Err(rev),
        }
    }

    pub(crate) fn store_if_unchanged(&self, expected_revision: u64, value: &Arc<WritingSettings>) {
        let mut guard = self.value.lock().unwrap_or_else(|e| e.into_inner());
        if expected_revision == self.revision.load(Ordering::Acquire) {
            *guard = Some(Arc::clone(value));
        }
    }

    pub(crate) fn replace(&self, value: WritingSettings) {
        let mut guard = self.value.lock().unwrap_or_else(|e| e.into_inner());
        self.revision.fetch_add(1, Ordering::Release);
        *guard = Some(Arc::new(value));
    }

    pub(crate) fn invalidate(&self) {
        let mut guard = self.value.lock().unwrap_or_else(|e| e.into_inner());
        self.revision.fetch_add(1, Ordering::Release);
        *guard = None;
    }
}

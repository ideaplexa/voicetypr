//! Hands a live session's finished text to its own take's transcription.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::transcription::request::CancellationToken;

/// How long a stopped take waits for its session to finish. The batch decode
/// of the recording is ready to take over.
const WAIT: Duration = Duration::from_secs(2);

/// The app's one handoff.
pub(crate) static FINALS: LazyLock<Finals> = LazyLock::new(Finals::default);

#[derive(Debug)]
pub(crate) struct Final {
    pub text: String,
    pub language: String,
    /// The dictionary phrases each language was biased with (sorted).
    pub phrases: Vec<(String, Vec<String>)>,
    /// Tripped when the pack behind this session is unloaded.
    pub revoked: Arc<AtomicBool>,
}

impl PartialEq for Final {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.language == other.language && self.phrases == other.phrases
    }
}

/// Dropping it ends the session: nobody else can take its text.
struct Entry {
    requested: String,
    stop: Arc<AtomicBool>,
    done: oneshot::Receiver<Final>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Keyed by recording generation, and each is taken once.
#[derive(Default)]
pub(crate) struct Finals(Mutex<HashMap<u64, Entry>>);

impl Finals {
    fn entries(&self) -> MutexGuard<'_, HashMap<u64, Entry>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens `generation`'s handoff and forgets older takes that are over. One
    /// that is still queued keeps its own.
    pub(crate) fn register(
        &self,
        generation: u64,
        requested: &str,
        stop: Arc<AtomicBool>,
        abandoned: impl Fn(u64) -> bool,
    ) -> oneshot::Sender<Final> {
        let (tx, done) = oneshot::channel();
        let mut entries = self.entries();
        entries.retain(|&older, _| older >= generation || !abandoned(older));
        entries.insert(
            generation,
            Entry {
                requested: requested.to_owned(),
                stop,
                done,
            },
        );
        tx
    }

    /// The text of `generation`'s session if it heard the whole take in the
    /// language asked for now and with the same dictionary. Everything else is
    /// `None`, and the recording must be decoded.
    pub(crate) async fn take(
        &self,
        generation: u64,
        requested: &str,
        phrases: impl Fn(&str) -> Vec<String>,
        cancellation: &CancellationToken,
    ) -> Option<Final> {
        let mut entry = self.entries().remove(&generation)?;
        if entry.requested != requested {
            return None;
        }
        let result = tokio::select! {
            result = tokio::time::timeout(WAIT, &mut entry.done) => result,
            () = cancellation.cancelled() => return None,
        };
        let Ok(result) = result else {
            log::warn!("TinyASR live final timed out; decoding the recording");
            return None;
        };
        let sorted = |mut phrases: Vec<String>| {
            phrases.sort();
            phrases
        };
        result.ok().filter(|heard| {
            !heard.revoked.load(Ordering::SeqCst)
                && heard
                    .phrases
                    .iter()
                    .all(|(language, used)| sorted(phrases(language)) == *used)
        })
    }

    /// Ends and removes `generation`'s handoff if it was never consumed.
    pub(crate) fn discard(&self, generation: u64) {
        drop(self.entries().remove(&generation));
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, generation: u64) -> bool {
        self.entries().contains_key(&generation)
    }
}

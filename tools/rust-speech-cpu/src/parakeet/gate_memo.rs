use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// Distinct tokens kept by the decoder's layer-0 input-gate memo. The 100-clip
/// real-speech set emits 1,536 distinct tokens (1,481 cover 99% of emissions),
/// so 2,048 entries (about 21 MB) hold all of them.
pub(super) const DECODER_MEMO_CAP: usize = 2048;

/// Least-recently-used memo of `weight_ih_l0 · embed[token] + bias_ih_l0`.
/// Entries are exact copies of what the kernel computed, so a hit, a miss and
/// an eviction all give the same bits.
pub(super) struct GateMemo {
    cap: usize,
    inner: Box<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    clock: u64,
    entries: HashMap<usize, (u64, Box<[f32]>)>,
}

impl GateMemo {
    pub(super) fn new(cap: usize) -> Self {
        Self {
            cap,
            inner: Box::new(Mutex::new(Inner::default())),
        }
    }

    pub(super) fn get(&self, token: usize, out: &mut [f32]) -> bool {
        if self.cap == 0 {
            return false;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.clock += 1;
        let clock = inner.clock;
        match inner.entries.get_mut(&token) {
            Some((stamp, gates)) if gates.len() == out.len() => {
                *stamp = clock;
                out.copy_from_slice(gates);
                true
            }
            _ => false,
        }
    }

    pub(super) fn insert(&self, token: usize, gates: &[f32]) {
        if self.cap == 0 {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.clock += 1;
        let clock = inner.clock;
        if let Some(entry) = inner.entries.get_mut(&token) {
            entry.0 = clock;
            return;
        }
        let mut reused = None;
        if inner.entries.len() >= self.cap {
            let victim = inner
                .entries
                .iter()
                .min_by_key(|(_, (stamp, _))| *stamp)
                .map(|(&key, _)| key);
            reused = victim
                .and_then(|key| inner.entries.remove(&key))
                .map(|(_, buffer)| buffer);
        }
        let buffer = match reused {
            Some(mut buffer) if buffer.len() == gates.len() => {
                buffer.copy_from_slice(gates);
                buffer
            }
            _ => gates.into(),
        };
        inner.entries.insert(token, (clock, buffer));
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .len()
    }
}

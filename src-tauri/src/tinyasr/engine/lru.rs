/// Least-recently-used first, at most `capacity` entries.
pub(super) struct Lru<K, V> {
    pub(super) entries: Vec<(K, V)>,
    capacity: usize,
}

impl<K: PartialEq, V> Lru<K, V> {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            capacity,
        }
    }
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub(super) fn touch(&mut self, key: &K) -> Option<&V> {
        let index = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(index);
        self.entries.push(entry);
        Some(&self.entries.last().expect("just pushed").1)
    }
    pub(super) fn insert(&mut self, key: K, value: V) -> Option<(K, V)> {
        if let Some(index) = self.entries.iter().position(|(k, _)| k == &key) {
            self.entries.remove(index);
        }
        self.entries.push((key, value));
        (self.entries.len() > self.capacity).then(|| self.entries.remove(0))
    }
    /// Drops the least recently used entries down to `keep`.
    pub(super) fn retain_recent(&mut self, keep: usize) -> usize {
        let drop = self.entries.len().saturating_sub(keep.min(self.capacity));
        if drop > 0 {
            self.entries.drain(..drop);
        }
        drop
    }
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
}

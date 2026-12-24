//! A later spoken edit can rewrite text that speculation already covered.

use super::{leading_whitespace_len, source_end_boundary, TakeSentenceCache};

impl TakeSentenceCache {
    /// Whether `transformed` still starts with exactly the cached sources, under
    /// the same separator rules as `classify_cached_prefix`, ending at the
    /// covered offset.
    fn prefix_is_continuous(&self, transformed: &str) -> bool {
        let mut offset = 0;
        for chunk in &self.chunks {
            let remaining = &transformed[offset..];
            if !remaining.starts_with(&chunk.source)
                || !source_end_boundary(remaining, chunk.source.len())
            {
                return false;
            }
            offset += chunk.source.len();
            offset += leading_whitespace_len(&transformed[offset..]);
        }
        offset == self.covered_bytes
    }

    /// Drops everything cached and stops speculating on this take when the
    /// covered prefix diverged. Returns whether the cache is still usable.
    pub(super) fn retain_if_continuous(&mut self, transformed: &str) -> bool {
        if self.prefix_is_continuous(transformed) {
            return true;
        }
        self.chunks.clear();
        self.covered_bytes = 0;
        self.disable();
        self.epoch += 1;
        false
    }
}

#[cfg(test)]
#[path = "cache_continuity_tests.rs"]
mod tests;

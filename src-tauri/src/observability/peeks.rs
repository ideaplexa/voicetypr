use parking_lot::Mutex;
use std::sync::LazyLock;

#[derive(Default)]
struct PeekCounter {
    day: i64,
    count: u64,
    epoch: Option<u64>,
}
impl PeekCounter {
    fn increment(
        &mut self,
        day: i64,
        accepted: u64,
        current: Option<u64>,
    ) -> Option<(i64, u64, u64)> {
        if current != Some(accepted) {
            return None;
        }
        let previous = self.take(current).filter(|(old_day, _, _)| *old_day != day);
        // Same-day counts continue only within the accepted consent epoch.
        if self.day != day || self.epoch != current {
            self.count = 0;
        }
        self.day = day;
        self.epoch = current;
        self.count = self.count.saturating_add(1).min(86_400_000);
        previous
    }
    fn take(&mut self, current: Option<u64>) -> Option<(i64, u64, u64)> {
        if self.epoch != current || current.is_none() {
            self.count = 0;
            return None;
        }
        (self.count > 0).then(|| (self.day, self.count, self.epoch.unwrap()))
    }
    fn flush(&mut self, current: Option<u64>) -> Option<(i64, u64, u64)> {
        let count = self.take(current);
        self.count = 0;
        count
    }
}
static PEEKS: LazyLock<Mutex<PeekCounter>> = LazyLock::new(|| Mutex::new(PeekCounter::default()));
fn emit_peeks((day, count, epoch): (i64, u64, u64)) {
    crate::product_analytics::capture_at_epoch(
        crate::product_analytics::ProductEvent::Observability {
            name: "island_peek_opened",
            properties: vec![("count", count.into()), ("utc_day", (day as u64).into())],
        },
        0,
        Some(epoch),
    );
}
pub fn peek() {
    let Some(epoch) = crate::product_analytics::consent_epoch() else {
        return;
    };
    let day = chrono::Utc::now().timestamp() / 86400;
    let previous = PEEKS
        .lock()
        .increment(day, epoch, crate::product_analytics::consent_epoch());
    if let Some(previous) = previous {
        emit_peeks(previous);
    }
}
pub fn clear_peeks() {
    *PEEKS.lock() = PeekCounter::default();
}
pub fn flush_peeks() {
    let previous = PEEKS
        .lock()
        .flush(crate::product_analytics::consent_epoch());
    if let Some(previous) = previous {
        emit_peeks(previous);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn peek_counter_rejects_revocation_races_on_increment_and_flush() {
        let mut peeks = PeekCounter::default();
        peeks.increment(10, 1, Some(1));
        peeks.increment(10, 1, Some(1));
        assert_eq!(peeks.count, 2);
        assert_eq!(peeks.increment(10, 1, Some(2)), None);
        assert_eq!(peeks.flush(Some(2)), None);
        assert_eq!(peeks.count, 0);
        peeks.increment(10, 2, Some(2));
        assert_eq!(peeks.flush(None), None);
        peeks.increment(10, 3, Some(3));
        assert_eq!(peeks.increment(11, 3, Some(3)), Some((10, 1, 3)));
        assert_eq!(peeks.flush(Some(3)), Some((11, 1, 3)));
    }
}

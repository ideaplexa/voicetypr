//! Intra-op thread count for the Windows ONNX session. The app always uses the
//! default; the CLI can override it for one run to measure other counts.
use std::sync::atomic::{AtomicUsize, Ordering};

static CLI_OVERRIDE: AtomicUsize = AtomicUsize::new(0);
static USED: AtomicUsize = AtomicUsize::new(0);

/// Every core, up to four.
fn default_for(available: usize) -> usize {
    available.clamp(1, 4)
}

/// Sessions built after this call use `threads`. Only the CLI calls it.
pub fn set_cli_override(threads: usize) {
    CLI_OVERRIDE.store(threads, Ordering::Relaxed);
}

/// The count for a new session, remembered for `used`.
pub fn for_new_session() -> usize {
    let threads = match CLI_OVERRIDE.load(Ordering::Relaxed) {
        0 => default_for(std::thread::available_parallelism().map_or(1, |count| count.get())),
        threads => threads,
    };
    USED.store(threads, Ordering::Relaxed);
    threads
}

/// The count the last session in this process was built with, if one was.
pub fn used() -> Option<usize> {
    match USED.load(Ordering::Relaxed) {
        0 => None,
        threads => Some(threads),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_uses_every_core_up_to_four_and_the_cli_override_wins() {
        assert_eq!([1, 2, 4, 8, 16].map(default_for), [1, 2, 4, 4, 4]);
        set_cli_override(6);
        assert_eq!(for_new_session(), 6);
        assert_eq!(used(), Some(6));
    }
}

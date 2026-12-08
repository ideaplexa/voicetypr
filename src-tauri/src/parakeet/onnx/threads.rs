//! Intra-op thread count for the Windows ONNX session. The app always uses the
//! default; the CLI can override it for one run to measure other counts.
use std::sync::atomic::{AtomicUsize, Ordering};

static CLI_OVERRIDE: AtomicUsize = AtomicUsize::new(0);
static USED: AtomicUsize = AtomicUsize::new(0);

/// One thread per physical core, at most eight: eight on an 8-core, 16-thread Ryzen 7
/// 5825U took 0.091 of the audio's length against 0.109 at four, with the same words
/// (MOI-1390), and nothing past eight was measured. With SMT the sibling threads stay
/// free for the audio thread and the UI; without it one core does. The rule before
/// this, every logical processor up to four, is the floor, so a machine with four
/// logical processors or fewer, or one whose core count Windows can't give, keeps
/// the count it had.
fn default_for(physical: Option<usize>, logical: usize) -> usize {
    let floor = logical.clamp(1, 4);
    let cores = match physical {
        Some(cores) if cores > 0 && cores < logical => cores,
        Some(cores) => cores.saturating_sub(1),
        None => 0,
    };
    floor.max(cores.min(8))
}

/// Sessions built after this call use `threads`. Only the CLI calls it.
pub fn set_cli_override(threads: usize) {
    CLI_OVERRIDE.store(threads, Ordering::Relaxed);
}

/// The count for a new session, remembered for `used`.
pub fn for_new_session() -> usize {
    let threads = match CLI_OVERRIDE.load(Ordering::Relaxed) {
        0 => default_for(
            crate::whisper::threads::physical_cores(),
            std::thread::available_parallelism().map_or(1, |count| count.get()),
        ),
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
    fn the_app_uses_one_thread_per_physical_core_up_to_eight_and_never_fewer_than_before() {
        for (physical, logical, threads) in [
            (Some(1), 1, 1),
            (Some(2), 2, 2),
            (Some(2), 4, 4),
            (Some(4), 4, 4),
            (Some(4), 8, 4),
            (Some(6), 12, 6),
            (Some(8), 16, 8),
            (Some(8), 8, 7),
            (Some(14), 20, 8),
            (Some(16), 32, 8),
            (None, 16, 4),
        ] {
            assert_eq!(
                default_for(physical, logical),
                threads,
                "{physical:?} cores, {logical} logical"
            );
        }
    }

    #[test]
    fn the_cli_override_wins_and_is_recorded() {
        set_cli_override(6);
        assert_eq!(for_new_session(), 6);
        assert_eq!(used(), Some(6));
    }
}

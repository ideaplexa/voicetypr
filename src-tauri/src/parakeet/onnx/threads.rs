//! Intra-op thread count for the Windows ONNX session. The app always uses the
//! default; the CLI can override it for one run to measure other counts.
use std::sync::atomic::{AtomicUsize, Ordering};

static CLI_OVERRIDE: AtomicUsize = AtomicUsize::new(0);
static USED: AtomicUsize = AtomicUsize::new(0);

/// Up to eight physical cores. Leave one free above four on non-SMT. Eight on an
/// 8-core, 16-thread Ryzen 7 5825U took 0.091 of the audio's length against 0.109
/// at four, with the same words (MOI-1390), and nothing past eight was measured.
/// That leaves the sibling hardware threads unclaimed; ONNX Runtime sets no
/// affinity, so it is headroom for the audio thread and the UI, not a reservation.
/// The rule before this, every logical processor up to four, is the floor and
/// stays the rule when the physical count is missing or exceeds the affinity limit.
fn default_for(physical: Option<usize>, logical: usize) -> usize {
    let floor = logical.clamp(1, 4);
    match physical {
        Some(cores) if cores == logical && cores > 4 => (cores - 1).min(8),
        Some(cores) if cores > 0 && cores < logical => floor.max(cores.min(8)),
        _ => floor,
    }
}

fn choose(cli_override: usize, physical: Option<usize>, logical: usize) -> usize {
    match cli_override {
        0 => default_for(physical, logical),
        threads => threads,
    }
}

/// Sessions built after this call use `threads`. Only the CLI calls it.
pub fn set_cli_override(threads: usize) {
    CLI_OVERRIDE.store(threads, Ordering::Relaxed);
}

/// The count for a new session; `record` it once the session is built.
pub fn for_new_session() -> usize {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    let physical = crate::whisper::threads::physical_cores();
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    let physical = None;
    choose(
        CLI_OVERRIDE.load(Ordering::Relaxed),
        physical,
        std::thread::available_parallelism().map_or(1, |count| count.get()),
    )
}

pub fn record(threads: usize) {
    USED.store(threads, Ordering::Relaxed);
}

/// The count the last session built in this process uses, if one was built.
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
    fn bounded_threads_leave_headroom_on_non_smt_above_four() {
        for (physical, logical, threads) in [
            (Some(1), 1, 1),
            (Some(2), 2, 2),
            (Some(2), 4, 4),
            (Some(4), 4, 4),
            (Some(4), 8, 4),
            (Some(6), 12, 6),
            (Some(8), 16, 8),
            (Some(5), 5, 4),
            (Some(6), 6, 5),
            (Some(8), 8, 7),
            (Some(12), 12, 8),
            (Some(8), 4, 4),
            (Some(14), 20, 8),
            (Some(16), 32, 8),
            (None, 16, 4),
            (Some(0), 16, 4),
        ] {
            assert_eq!(
                default_for(physical, logical),
                threads,
                "{physical:?} cores, {logical} logical"
            );
        }
    }

    #[test]
    fn the_cli_override_wins() {
        assert_eq!(choose(0, Some(8), 16), 8);
        assert_eq!(choose(6, Some(8), 16), 6);
        assert_eq!(choose(6, None, 2), 6);
    }
}

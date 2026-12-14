#[cfg(feature = "handoff-trace")]
mod imp {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
    use std::time::Instant;

    pub const SITES: usize = super::Site::COUNT;
    const THREADS: usize = 256;

    static ACTIVE: AtomicBool = AtomicBool::new(false);
    static BUSY: [AtomicU64; THREADS] = [const { AtomicU64::new(0) }; THREADS];
    static TASKS: AtomicU64 = AtomicU64::new(0);
    static TOTALS: [[AtomicU64; 6]; SITES] = [const { [const { AtomicU64::new(0) }; 6] }; SITES];

    thread_local! {
        static IN_TASK: Cell<bool> = const { Cell::new(false) };
    }

    pub fn region<R>(site: super::Site, f: impl FnOnce() -> R) -> R {
        if ACTIVE
            .compare_exchange(false, true, Relaxed, Relaxed)
            .is_err()
        {
            return f();
        }
        let threads = rayon::current_num_threads().min(THREADS);
        for slot in &BUSY[..threads] {
            slot.store(0, Relaxed);
        }
        TASKS.store(0, Relaxed);
        let start = Instant::now();
        let result = f();
        let wall = start.elapsed().as_nanos() as u64;
        ACTIVE.store(false, Relaxed);
        let (mut max, mut sum) = (0, 0);
        for slot in &BUSY[..threads] {
            let busy = slot.load(Relaxed);
            max = max.max(busy);
            sum += busy;
        }
        let max = max.min(wall);
        let mean = sum / threads as u64;
        let totals = &TOTALS[site as usize];
        for (cell, value) in totals.iter().zip([
            1,
            TASKS.load(Relaxed),
            wall,
            wall - max,
            max - mean.min(max),
            sum,
        ]) {
            cell.fetch_add(value, Relaxed);
        }
        result
    }

    pub fn task<R>(f: impl FnOnce() -> R) -> R {
        if !ACTIVE.load(Relaxed) || IN_TASK.get() {
            return f();
        }
        IN_TASK.set(true);
        let start = Instant::now();
        let result = f();
        let busy = start.elapsed().as_nanos() as u64;
        IN_TASK.set(false);
        if let Some(slot) = rayon::current_thread_index().and_then(|i| BUSY.get(i)) {
            slot.fetch_add(busy, Relaxed);
        }
        TASKS.fetch_add(1, Relaxed);
        result
    }

    pub fn take() -> Vec<crate::HandoffSite> {
        TOTALS
            .iter()
            .enumerate()
            .map(|(site, cells)| {
                let [regions, tasks, wall, gap, imbalance, busy] =
                    std::array::from_fn(|i| cells[i].swap(0, Relaxed));
                crate::HandoffSite {
                    site: super::Site::NAMES[site],
                    regions,
                    tasks,
                    wall_ns: wall,
                    gap_ns: gap,
                    imbalance_ns: imbalance,
                    busy_ns: busy,
                }
            })
            .filter(|s| s.regions > 0)
            .collect()
    }
}

#[cfg(feature = "handoff-trace")]
pub(crate) use imp::{region, take, task};

#[cfg(not(feature = "handoff-trace"))]
#[inline(always)]
pub(crate) fn region<R>(_: Site, f: impl FnOnce() -> R) -> R {
    f()
}

#[cfg(not(feature = "handoff-trace"))]
#[inline(always)]
pub(crate) fn task<R>(f: impl FnOnce() -> R) -> R {
    f()
}

macro_rules! sites {
    ($($name:ident),* $(,)?) => {
        #[derive(Clone, Copy)]
        #[allow(dead_code)]
        pub(crate) enum Site { $($name),* }
        #[allow(dead_code)]
        impl Site {
            pub(crate) const COUNT: usize = [$(stringify!($name)),*].len();
            pub(crate) const NAMES: [&'static str; Self::COUNT] = [$(stringify!($name)),*];
        }
    };
}

sites!(
    InputProjection,
    Subsample,
    StridedConv,
    Position,
    LstmCells,
    MatvecF32,
    MatvecQ8,
    DecoderJoin,
    Residual,
    Norm,
    QuantizeExtrema,
    QuantizePack,
    ProjectAffine,
    ProjectF32,
    ProjectQ8,
    FfnNorm,
    FfnUp,
    FfnDown,
    Silu,
    AttentionPackV,
    AttentionPackHead,
    Attention,
    ConvGlu,
    ConvDepthwise,
    Frontend,
);

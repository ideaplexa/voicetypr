use super::Error;
use std::thread;

#[cfg(windows)]
#[path = "windows_affinity.rs"]
mod windows_affinity;

#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ),
    all(test, target_os = "linux")
))]
#[path = "linux_affinity.rs"]
mod linux_affinity;

#[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
#[path = "apple_qos.rs"]
mod apple_qos;

pub(crate) const MAX_WORKERS: u32 = if cfg!(all(target_arch = "aarch64", not(windows))) {
    10
} else {
    8
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerPoolInfo {
    pub workers: u32,
    pub pinned: bool,
}

pub(super) struct Pool {
    inner: Option<rayon::ThreadPool>,
    workers: Vec<thread::JoinHandle<()>>,
    info: WorkerPoolInfo,
    #[cfg(feature = "arm-bench")]
    qos_applied: bool,
}

impl Pool {
    pub(super) fn new(max_workers: u32) -> Result<Self, Error> {
        if !(1..=MAX_WORKERS).contains(&max_workers) {
            return Err(Error::Limit);
        }
        let available = thread::available_parallelism().map_or(1, |count| count.get());
        #[cfg(not(all(target_vendor = "apple", target_arch = "aarch64")))]
        let performance_cores = None;
        #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
        let performance_cores = apple_qos::performance_cores();
        let count = worker_count(max_workers, available, performance_cores);
        #[cfg(windows)]
        if let Some(selected) = windows_affinity::physical_masks(count) {
            return Self::try_pinned(count, &selected, windows_affinity::pin);
        }
        #[cfg(all(
            target_arch = "aarch64",
            any(target_os = "linux", target_os = "android")
        ))]
        if let Some(selected) = linux_affinity::high_capacity_cpus(count) {
            return Self::try_pinned(count, &selected, linux_affinity::pin);
        }
        #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
        return Self::try_preferred(count, apple_qos::prefer_performance);
        #[cfg(not(all(target_vendor = "apple", target_arch = "aarch64")))]
        Self::build(count)
    }

    #[cfg(feature = "arm-bench")]
    pub(super) fn neutral(max_workers: u32) -> Result<Self, Error> {
        if !(1..=MAX_WORKERS).contains(&max_workers) {
            return Err(Error::Limit);
        }
        let available = thread::available_parallelism().map_or(1, |count| count.get());
        Self::build(worker_count(max_workers, available, None))
    }

    #[cfg(any(
        windows,
        all(
            target_arch = "aarch64",
            any(target_os = "linux", target_os = "android")
        ),
        test
    ))]
    fn try_pinned(
        fallback_count: usize,
        selected: &[usize],
        pin: impl Fn(usize) -> bool + Sync,
    ) -> Result<Self, Error> {
        if let Some(mut pool) = Self::try_placed(selected.len(), |index| pin(selected[index]))? {
            pool.info.pinned = true;
            return Ok(pool);
        }
        Self::build(fallback_count)
    }

    #[cfg(any(all(target_vendor = "apple", target_arch = "aarch64"), test))]
    fn try_preferred(count: usize, prefer: impl Fn(usize) -> bool + Sync) -> Result<Self, Error> {
        match Self::try_placed(count, prefer)? {
            Some(pool) => {
                #[cfg(feature = "arm-bench")]
                let pool = {
                    let mut pool = pool;
                    pool.qos_applied = true;
                    pool
                };
                Ok(pool)
            }
            None => Self::build(count),
        }
    }

    #[cfg(any(
        windows,
        all(
            target_arch = "aarch64",
            any(target_os = "linux", target_os = "android", target_vendor = "apple")
        ),
        test
    ))]
    fn try_placed(
        count: usize,
        place: impl Fn(usize) -> bool + Sync,
    ) -> Result<Option<Self>, Error> {
        let candidate = Self::build(count)?;
        let pool = candidate.inner.as_ref().ok_or(Error::Limit)?;
        let placed = pool
            .broadcast(|ctx| place(ctx.index()))
            .into_iter()
            .all(|ok| ok);
        Ok(placed.then_some(candidate))
    }

    fn build(count: usize) -> Result<Self, Error> {
        if !crate::math::environment_supported() {
            return Err(Error::Numerical);
        }
        let mut workers = Vec::with_capacity(count);
        let built = rayon::ThreadPoolBuilder::new()
            .num_threads(count)
            .thread_name(|index| format!("speech-layer-{index}"))
            .spawn_handler(|worker| {
                let mut builder = thread::Builder::new();
                if let Some(name) = worker.name() {
                    builder = builder.name(name.to_owned());
                }
                workers.push(builder.spawn(move || worker.run())?);
                Ok(())
            })
            .build();
        let this = Self {
            inner: built.ok(),
            workers,
            info: WorkerPoolInfo {
                workers: count as u32,
                pinned: false,
            },
            #[cfg(feature = "arm-bench")]
            qos_applied: false,
        };
        let pool = this.inner.as_ref().ok_or(Error::Limit)?;
        if !pool
            .broadcast(|_| crate::math::environment_supported())
            .into_iter()
            .all(|ok| ok)
        {
            return Err(Error::Numerical);
        }
        Ok(this)
    }

    pub(super) fn info(&self) -> WorkerPoolInfo {
        self.info
    }

    #[cfg(feature = "arm-bench")]
    pub(super) fn qos_applied(&self) -> bool {
        self.qos_applied
    }

    pub(super) fn install<T: Send>(&self, f: impl FnOnce() -> T + Send) -> T {
        self.inner.as_ref().expect("live layer pool").install(f)
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        drop(self.inner.take());
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn worker_count(max_workers: u32, available: usize, performance_cores: Option<usize>) -> usize {
    let count = available.min(max_workers as usize);
    performance_cores.map_or(count, |cores| cores.clamp(1, count))
}

#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ),
    all(test, target_os = "linux")
))]
#[derive(Clone, Copy)]
struct CpuCapacity {
    cpu: usize,
    capacity: u32,
}

#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ),
    all(test, target_os = "linux")
))]
fn select_high_capacity(
    cpus: &[CpuCapacity],
    allowed: &[usize],
    count: usize,
) -> Option<Vec<usize>> {
    let fastest = cpus.iter().map(|cpu| cpu.capacity).max()?;
    let mut ids: Vec<_> = cpus.iter().map(|cpu| cpu.cpu).collect();
    ids.sort_unstable();
    if count == 0
        || fastest > 1024
        || cpus.iter().any(|cpu| cpu.capacity == 0)
        || ids.windows(2).any(|pair| pair[0] == pair[1])
    {
        return None;
    }
    let mut eligible: Vec<_> = cpus
        .iter()
        .filter(|cpu| 4 * cpu.capacity >= 3 * fastest && allowed.contains(&cpu.cpu))
        .collect();
    eligible.sort_unstable_by_key(|cpu| (std::cmp::Reverse(cpu.capacity), cpu.cpu));
    let selected: Vec<_> = eligible
        .into_iter()
        .take(count)
        .map(|cpu| cpu.cpu)
        .collect();
    (!selected.is_empty()).then_some(selected)
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
struct Core {
    group: u16,
    efficiency: u8,
    mask: usize,
}

#[cfg(any(windows, test))]
struct AffinityTopology<'a> {
    groups: u16,
    package_mask: usize,
    allowed: usize,
    active: usize,
    eligible: usize,
    cores: &'a [Core],
    uniform_scheduling: bool,
    known_zen3: bool,
}

#[cfg(any(windows, test))]
impl AffinityTopology<'_> {
    fn select_masks(&self, count: usize) -> Option<Vec<usize>> {
        if self.groups != 1
            || self.active == 0
            || self.allowed != self.active
            || self.package_mask != self.active
            || self.eligible & !self.active != 0
        {
            return None;
        }
        let first = self.cores.first()?;
        let siblings = first.mask.count_ones();
        let mut observed = 0;
        let mut masks = Vec::new();
        for core in self.cores {
            if core.group != 0
                || core.efficiency != first.efficiency
                || core.mask == 0
                || core.mask.count_ones() != siblings
                || observed & core.mask != 0
            {
                return None;
            }
            observed |= core.mask;
            let eligible = self.eligible & core.mask;
            if eligible != 0 {
                masks.push(eligible & eligible.wrapping_neg());
            }
        }
        let known_shape = self.known_zen3 && self.active.count_ones() == 16 && siblings == 2;
        if observed != self.active
            || !(self.uniform_scheduling || known_shape)
            || masks.len() < count.min(self.cores.len())
        {
            return None;
        }
        masks.sort_unstable();
        masks.truncate(count);
        Some(masks)
    }
}

#[cfg(all(target_arch = "x86_64", any(windows, test)))]
fn czn_signature(vendor: [u32; 3], leaf: std::arch::x86_64::CpuidResult) -> bool {
    vendor == [0x6874_7541, 0x6974_6e65, 0x444d_4163] && leaf.eax == 0x00a5_0f00
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};

    thread_local! {
        static EXIT_PROBE: RefCell<Option<ExitProbe>> = const { RefCell::new(None) };
    }

    struct ExitProbe(Arc<Mutex<Vec<thread::ThreadId>>>);
    impl Drop for ExitProbe {
        fn drop(&mut self) {
            self.0.lock().unwrap().push(thread::current().id());
        }
    }

    fn observe_exit(record: &Arc<Mutex<Vec<thread::ThreadId>>>) {
        EXIT_PROBE.with(|probe| *probe.borrow_mut() = Some(ExitProbe(Arc::clone(record))));
    }

    #[test]
    fn own_v3_affinity_falls_back_unpinned() {
        let exited = Arc::new(Mutex::new(Vec::new()));
        let pool = Pool::try_pinned(2, &[2, 4], |mask| {
            observe_exit(&exited);
            mask == 2
        })
        .unwrap();
        assert_eq!(
            pool.info(),
            WorkerPoolInfo {
                workers: 2,
                pinned: false
            }
        );
        let ids = pool
            .inner
            .as_ref()
            .unwrap()
            .broadcast(|_| thread::current().id());
        let exited = exited.lock().unwrap();
        assert_eq!(exited.len(), 2);
        assert!(ids.iter().all(|id| !exited.contains(id)));
    }

    mod own_v3_admission {
        use super::*;

        fn smt_cores() -> [Core; 8] {
            std::array::from_fn(|i| Core {
                group: 0,
                efficiency: 0,
                mask: 3 << (2 * i),
            })
        }

        fn topology(cores: &[Core]) -> AffinityTopology<'_> {
            AffinityTopology {
                groups: 1,
                package_mask: 0xffff,
                allowed: 0xffff,
                active: 0xffff,
                eligible: 0xffff,
                cores,
                uniform_scheduling: true,
                known_zen3: false,
            }
        }

        #[test]
        #[cfg(target_arch = "x86_64")]
        fn admission_ignores_hypervisor_bit_on_homogeneous_single_group() {
            use std::arch::x86_64::CpuidResult;
            let cores = smt_cores();
            let mut topo = topology(&cores);
            topo.uniform_scheduling = false;
            let amd = [0x6874_7541, 0x6974_6e65, 0x444d_4163];
            for ecx in [0, 1 << 31] {
                topo.known_zen3 = czn_signature(
                    amd,
                    CpuidResult {
                        eax: 0x00a5_0f00,
                        ebx: 0,
                        ecx,
                        edx: 0,
                    },
                );
                assert_eq!(
                    topo.select_masks(8),
                    Some(vec![1, 4, 16, 64, 256, 1024, 4096, 16384])
                );
            }
            topo.known_zen3 = czn_signature(
                amd,
                CpuidResult {
                    eax: 0x00a7_0f80,
                    ebx: 0,
                    ecx: 0,
                    edx: 0,
                },
            );
            assert_eq!(topo.select_masks(8), None);
            let leaf = CpuidResult {
                eax: 0x00a5_0f00,
                ebx: 0,
                ecx: 1 << 31,
                edx: 0,
            };
            assert!(!czn_signature([0; 3], leaf));
            let mut short = topology(&cores[..6]);
            short.package_mask = 0xfff;
            short.allowed = 0xfff;
            short.active = 0xfff;
            short.eligible = 0xfff;
            short.uniform_scheduling = false;
            short.known_zen3 = czn_signature(amd, leaf);
            assert_eq!(short.select_masks(8), None);
        }

        #[test]
        fn admission_rejects_hybrid_efficiency_classes() {
            let mut cores = smt_cores();
            cores[7].efficiency = 1;
            let mut topo = topology(&cores);
            assert_eq!(topo.select_masks(8), None);
            topo.known_zen3 = true;
            assert_eq!(topo.select_masks(8), None);
        }

        #[test]
        fn admission_rejects_multiple_processor_groups() {
            let mut cores = smt_cores();
            let mut topo = topology(&cores);
            topo.groups = 2;
            assert_eq!(topo.select_masks(8), None);
            cores[7].group = 1;
            assert_eq!(topology(&cores).select_masks(8), None);
        }

        #[test]
        fn admission_one_worker_per_physical_core_with_smt() {
            let mut cores = smt_cores();
            cores.reverse();
            let mut topo = topology(&cores);
            topo.eligible &= !1;
            let selected = topo.select_masks(8).unwrap();
            assert_eq!(selected, [2, 4, 16, 64, 256, 1024, 4096, 16384]);
            assert_eq!(topo.select_masks(4), Some(vec![2, 4, 16, 64]));
            let pinned = Mutex::new(Vec::new());
            let pool = Pool::try_pinned(8, &selected, |mask| {
                pinned.lock().unwrap().push(mask);
                true
            })
            .unwrap();
            assert_eq!(
                pool.info(),
                WorkerPoolInfo {
                    workers: 8,
                    pinned: true
                }
            );
            let mut actual = pinned.into_inner().unwrap();
            actual.sort_unstable();
            assert_eq!(actual, selected);
            topo.eligible &= !2;
            assert_eq!(topo.select_masks(8), None);
            topo.eligible |= 0x10002;
            assert_eq!(topo.select_masks(8), None);
            topo.eligible &= 0xffff;
            topo.package_mask = 0xff;
            assert_eq!(topo.select_masks(8), None);
            topo.package_mask = 0xffff;
            topo.allowed = 0xfffe;
            assert_eq!(topo.select_masks(8), None);
            topo.allowed = 0xffff;
            assert_eq!(topology(&cores[..7]).select_masks(8), None);
            cores[0].mask |= cores[1].mask;
            assert_eq!(topology(&cores).select_masks(8), None);
        }
    }

    #[test]
    fn own_v3_arm_worker_count_follows_performance_cores() {
        for max in [1, 2, 4] {
            assert_eq!(worker_count(max, 14, Some(10)), max as usize);
            assert_eq!(worker_count(max, 16, None), max as usize);
        }
        assert_eq!(worker_count(10, 14, Some(10)), 10);
        assert_eq!(worker_count(10, 14, Some(12)), 10);
        assert_eq!(worker_count(10, 8, Some(4)), 4);
        assert_eq!(worker_count(10, 6, Some(10)), 6);
        assert_eq!(worker_count(4, 14, Some(0)), 1);
        assert_eq!(worker_count(8, 32, None), 8);
        assert_eq!(worker_count(8, 3, None), 3);
        let expected = if cfg!(all(target_arch = "aarch64", not(windows))) {
            10
        } else {
            8
        };
        assert_eq!(MAX_WORKERS, expected);
        assert!(matches!(Pool::new(MAX_WORKERS + 1), Err(Error::Limit)));
    }

    #[cfg(feature = "arm-bench")]
    #[test]
    fn own_v3_neutral_benchmark_pool_has_no_pinning() {
        assert_eq!(
            Pool::neutral(1).unwrap().info(),
            WorkerPoolInfo {
                workers: 1,
                pinned: false
            }
        );
        assert!(matches!(Pool::neutral(0), Err(Error::Limit)));
    }

    #[test]
    fn own_v3_arm_preference_falls_back_to_plain_workers() {
        let exited = Arc::new(Mutex::new(Vec::new()));
        let pool = Pool::try_preferred(3, |index| {
            observe_exit(&exited);
            index != 1
        })
        .unwrap();
        assert_eq!(
            pool.info(),
            WorkerPoolInfo {
                workers: 3,
                pinned: false
            }
        );
        let ids = pool
            .inner
            .as_ref()
            .unwrap()
            .broadcast(|_| thread::current().id());
        assert_eq!(exited.lock().unwrap().len(), 3);
        assert!(ids.iter().all(|id| !exited.lock().unwrap().contains(id)));
        #[cfg(feature = "arm-bench")]
        assert!(!pool.qos_applied());
        drop(pool);

        let hinted = Pool::try_preferred(2, |_| true).unwrap();
        assert_eq!(hinted.info().workers, 2);
        assert!(!hinted.info().pinned);
        #[cfg(feature = "arm-bench")]
        assert!(hinted.qos_applied());
    }

    #[test]
    fn own_v3_pool_never_starts_global_rayon() {
        const CHILD: &str = "OWN_V3_GLOBAL_RAYON_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let exe = std::env::current_exe().unwrap();
            let mut command = if let Some(prefix) = std::env::var_os("VT_TEST_AARCH64_QEMU_SYSROOT")
            {
                let mut command = std::process::Command::new("qemu-aarch64");
                command.args(["-cpu", "max", "-L"]).arg(prefix).arg(exe);
                command
            } else {
                std::process::Command::new(exe)
            };
            let child = command
                .args([
                    "--exact",
                    "parakeet::worker_pool::tests::own_v3_pool_never_starts_global_rayon",
                    "--test-threads=1",
                    "--quiet",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(child.status.success());
            assert!(String::from_utf8_lossy(&child.stdout).contains(" 1 passed;"));
            return;
        }
        for max in [1, 2, 4, MAX_WORKERS] {
            let pool = Pool::new(max).unwrap();
            let workers = pool.info().workers as usize;
            assert!((1..=max as usize).contains(&workers));
            let (left, right) = pool.install(|| {
                assert_eq!(rayon::current_num_threads(), workers);
                rayon::join(|| 1 + 1, || 2 + 2)
            });
            assert_eq!((left, right), (2, 4));
            drop(pool);
        }
        assert!(rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build_global()
            .is_ok());
    }

    #[test]
    fn own_v3_pinned_pool_restores_nothing_on_exit() {
        let caller = thread::current().id();
        let pinned = Mutex::new(Vec::new());
        let exited = Arc::new(Mutex::new(Vec::new()));
        let pool = Pool::try_pinned(2, &[1, 2], |mask| {
            observe_exit(&exited);
            pinned.lock().unwrap().push((mask, thread::current().id()));
            true
        })
        .unwrap();
        assert_eq!(
            pool.info(),
            WorkerPoolInfo {
                workers: 2,
                pinned: true
            }
        );
        assert!(exited.lock().unwrap().is_empty());
        drop(pool);
        let mut pinned = pinned.into_inner().unwrap();
        pinned.sort_unstable_by_key(|&(mask, _)| mask);
        let exited = exited.lock().unwrap();
        assert_eq!(
            pinned.iter().map(|&(mask, _)| mask).collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(exited.len(), 2);
        assert!(pinned
            .iter()
            .all(|&(_, id)| id != caller && exited.contains(&id)));
    }
}

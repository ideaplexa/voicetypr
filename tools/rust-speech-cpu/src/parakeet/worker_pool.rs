use super::Error;
use std::thread;

#[cfg(windows)]
#[path = "windows_affinity.rs"]
mod windows_affinity;

pub(crate) const MAX_WORKERS: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerPoolInfo {
    pub workers: u32,
    pub pinned: bool,
}

pub(super) struct Pool {
    inner: Option<rayon::ThreadPool>,
    workers: Vec<thread::JoinHandle<()>>,
    info: WorkerPoolInfo,
}

impl Pool {
    pub(super) fn new(max_workers: u32) -> Result<Self, Error> {
        if !(1..=MAX_WORKERS).contains(&max_workers) {
            return Err(Error::Limit);
        }
        let available = thread::available_parallelism().map_or(1, |count| count.get());
        let count = available.min(max_workers as usize);
        #[cfg(windows)]
        if let Some(selected) = windows_affinity::physical_masks(count) {
            return Self::try_pinned(count, &selected, windows_affinity::pin);
        }
        Self::build(count)
    }

    #[cfg(any(windows, test))]
    fn try_pinned(
        fallback_count: usize,
        selected: &[usize],
        pin: impl Fn(usize) -> bool + Sync,
    ) -> Result<Self, Error> {
        let mut candidate = Self::build(selected.len())?;
        let pool = candidate.inner.as_ref().ok_or(Error::Limit)?;
        if pool
            .broadcast(|ctx| pin(selected[ctx.index()]))
            .into_iter()
            .all(|ok| ok)
        {
            candidate.info.pinned = true;
            return Ok(candidate);
        }
        drop(candidate);
        Self::build(fallback_count)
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

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
struct Cpu {
    group: u16,
    node: u8,
    core: u8,
    efficiency: u8,
    scheduling: u8,
    logical: u8,
    available: bool,
}

#[cfg(any(windows, test))]
fn select_masks(
    cpus: &[Cpu],
    allowed: usize,
    active: usize,
    count: usize,
    zen3_single_package: bool,
) -> Option<Vec<usize>> {
    if allowed == 0 || allowed != active {
        return None;
    }
    let first = cpus.first()?;
    let mut observed = 0;
    let mut uniform_scheduling = true;
    let mut candidates = [0usize; 256];
    let mut siblings = [0usize; 256];
    for cpu in cpus {
        let mask = 1usize.checked_shl(u32::from(cpu.logical))?;
        if cpu.group != 0
            || cpu.node != first.node
            || cpu.efficiency != first.efficiency
            || observed & mask != 0
        {
            return None;
        }
        observed |= mask;
        uniform_scheduling &= cpu.scheduling == first.scheduling;
        siblings[usize::from(cpu.core)] += 1;
        if cpu.available {
            let slot = &mut candidates[usize::from(cpu.core)];
            if *slot == 0 || mask < *slot {
                *slot = mask;
            }
        }
    }
    let sibling_count = siblings[usize::from(first.core)];
    if observed != active || siblings.into_iter().any(|n| n != 0 && n != sibling_count) {
        return None;
    }
    let known_shape = zen3_single_package && active.count_ones() == 16 && sibling_count == 2;
    if !(uniform_scheduling || known_shape) {
        return None;
    }
    let masks: Vec<_> = candidates
        .into_iter()
        .filter(|&mask| mask != 0)
        .take(count)
        .collect();
    (!masks.is_empty()).then_some(masks)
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
        let cpu = |logical, core| Cpu {
            group: 0,
            node: 0,
            core,
            efficiency: 0,
            scheduling: 0,
            logical,
            available: true,
        };
        let mut cpus = [cpu(0, 0), cpu(1, 0), cpu(2, 1), cpu(3, 1)];
        cpus[0].available = false;
        assert_eq!(
            select_masks(&cpus, 0b1111, 0b1111, 8, false),
            Some(vec![2, 4])
        );
        assert_eq!(select_masks(&cpus, 0b1011, 0b1111, 8, false), None);
        assert_eq!(select_masks(&cpus[..3], 0b1111, 0b1111, 8, false), None);
        cpus[3].efficiency = 1;
        assert_eq!(select_masks(&cpus, 0b1111, 0b1111, 8, false), None);
        cpus[3].efficiency = 0;
        cpus[3].scheduling = 1;
        assert_eq!(select_masks(&cpus, 0b1111, 0b1111, 8, false), None);
        assert_eq!(select_masks(&cpus, 0b1111, 0b1111, 8, true), None);
        cpus[3].scheduling = 0;
        cpus[3].core = 2;
        assert_eq!(select_masks(&cpus, 0b1111, 0b1111, 8, false), None);
        cpus[3].core = 1;
        cpus[3].node = 1;
        assert_eq!(select_masks(&cpus, 0b1111, 0b1111, 8, false), None);
        cpus[3].node = 0;
        cpus[3].group = 1;
        assert_eq!(select_masks(&cpus, 0b1111, 0b1111, 8, false), None);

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

    #[test]
    fn own_v3_admits_only_known_zen3_scheduling_rank_variance() {
        let cpus: Vec<_> = (0..16)
            .map(|logical| Cpu {
                group: 0,
                node: 0,
                core: logical / 2,
                efficiency: 0,
                scheduling: logical / 2 % 7,
                logical,
                available: true,
            })
            .collect();
        assert_eq!(select_masks(&cpus, 0xffff, 0xffff, 8, false), None);
        assert_eq!(select_masks(&cpus, 0xfffe, 0xffff, 8, true), None);
        let mut bad = cpus.clone();
        bad[15].efficiency = 1;
        assert_eq!(select_masks(&bad, 0xffff, 0xffff, 8, true), None);
        bad[15].efficiency = 0;
        bad[15].core = 8;
        assert_eq!(select_masks(&bad, 0xffff, 0xffff, 8, true), None);
        let selected = select_masks(&cpus, 0xffff, 0xffff, 8, true).unwrap();
        assert_eq!(selected, [1, 4, 16, 64, 256, 1024, 4096, 16384]);
        let pool = Pool::try_pinned(8, &selected, |mask| selected.contains(&mask)).unwrap();
        assert_eq!(
            pool.info(),
            WorkerPoolInfo {
                workers: 8,
                pinned: true
            }
        );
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

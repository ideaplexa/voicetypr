use super::CpuCapacity;
use libc::cpu_set_t;
use std::{
    fs,
    mem::{size_of, zeroed},
    path::Path,
};

const CPU_LIMIT: usize = 8 * size_of::<cpu_set_t>();

#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "linux", target_os = "android")
))]
pub(super) fn high_capacity_cpus(count: usize) -> Option<Vec<usize>> {
    let allowed = caller_allowed()?;
    let cpus = read_topology(Path::new("/sys/devices/system/cpu"))?;
    super::select_high_capacity(&cpus, &allowed, count)
}

fn read_topology(root: &Path) -> Option<Vec<CpuCapacity>> {
    let online = parse_list(&fs::read_to_string(root.join("online")).ok()?)?;
    online
        .into_iter()
        .map(|cpu| {
            let dir = root.join(format!("cpu{cpu}"));
            let capacity = fs::read_to_string(dir.join("cpu_capacity"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
            let siblings =
                parse_list(&fs::read_to_string(dir.join("topology/thread_siblings_list")).ok()?)?;
            (siblings == [cpu]).then_some(CpuCapacity { cpu, capacity })
        })
        .collect()
}

fn parse_list(text: &str) -> Option<Vec<usize>> {
    let mut cpus = Vec::new();
    for part in text.trim().split(',') {
        let (first, last) = match part.split_once('-') {
            Some((first, last)) => (first.parse().ok()?, last.parse().ok()?),
            None => {
                let cpu = part.parse().ok()?;
                (cpu, cpu)
            }
        };
        if first > last || last >= CPU_LIMIT || cpus.last().is_some_and(|&prev| prev >= first) {
            return None;
        }
        cpus.extend(first..=last);
    }
    Some(cpus)
}

fn caller_allowed() -> Option<Vec<usize>> {
    let set = current_mask()?;
    Some(
        (0..CPU_LIMIT)
            .filter(|&cpu| unsafe { libc::CPU_ISSET(cpu, &set) })
            .collect(),
    )
}

fn current_mask() -> Option<cpu_set_t> {
    let mut set: cpu_set_t = unsafe { zeroed() };
    (unsafe { libc::sched_getaffinity(0, size_of::<cpu_set_t>(), &mut set) } == 0).then_some(set)
}

pub(super) fn pin(cpu: usize) -> bool {
    if cpu >= CPU_LIMIT || !current_mask().is_some_and(|set| unsafe { libc::CPU_ISSET(cpu, &set) })
    {
        return false;
    }
    let mut wanted: cpu_set_t = unsafe { zeroed() };
    unsafe { libc::CPU_SET(cpu, &mut wanted) };
    if unsafe { libc::sched_setaffinity(0, size_of::<cpu_set_t>(), &wanted) } != 0 {
        return false;
    }
    current_mask().is_some_and(|readback| unsafe { libc::CPU_EQUAL(&wanted, &readback) })
}

#[cfg(test)]
mod tests {
    use super::super::{select_high_capacity, Pool, WorkerPoolInfo};
    use super::*;
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
        thread,
    };

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(online: &str, cpus: &[(usize, Option<u32>, &str)]) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "own-v3-cpu-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&root).unwrap();
            fs::write(root.join("online"), format!("{online}\n")).unwrap();
            for &(cpu, capacity, siblings) in cpus {
                let dir = root.join(format!("cpu{cpu}/topology"));
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("thread_siblings_list"), format!("{siblings}\n")).unwrap();
                if let Some(capacity) = capacity {
                    fs::write(
                        root.join(format!("cpu{cpu}/cpu_capacity")),
                        format!("{capacity}\n"),
                    )
                    .unwrap();
                }
            }
            Self(root)
        }

        fn select(&self, allowed: &[usize], count: usize) -> Option<Vec<usize>> {
            select_high_capacity(&read_topology(&self.0)?, allowed, count)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn hybrid(capacities: &[u32]) -> Vec<(usize, Option<u32>, String)> {
        capacities
            .iter()
            .enumerate()
            .map(|(cpu, &capacity)| (cpu, Some(capacity), cpu.to_string()))
            .collect()
    }

    fn fixture(online: &str, cpus: &[(usize, Option<u32>, String)]) -> Fixture {
        let cpus: Vec<_> = cpus
            .iter()
            .map(|(cpu, capacity, siblings)| (*cpu, *capacity, siblings.as_str()))
            .collect();
        Fixture::new(online, &cpus)
    }

    #[test]
    fn own_v3_arm_linux_picks_only_high_capacity_cores_in_caller_mask() {
        let all: Vec<_> = (0..14).collect();
        let m4_pro_like = fixture(
            "0-13",
            &hybrid(&[
                460, 460, 460, 460, 1024, 1024, 1024, 1024, 1024, 1024, 1024, 1024, 1024, 1024,
            ]),
        );
        for count in [1, 2, 4] {
            assert_eq!(
                m4_pro_like.select(&all, count),
                Some((4..4 + count).collect())
            );
        }
        assert_eq!(m4_pro_like.select(&all, 10), Some((4..14).collect()));
        assert_eq!(m4_pro_like.select(&all, 14), Some((4..14).collect()));
        assert_eq!(
            m4_pro_like.select(&[0, 1, 2, 3, 9, 12], 10),
            Some(vec![9, 12])
        );
        assert_eq!(m4_pro_like.select(&[0, 1, 2, 3], 4), None);
        assert_eq!(m4_pro_like.select(&[20, 30], 4), None);

        let phone = fixture("0-7", &hybrid(&[160, 160, 160, 160, 620, 620, 1024, 1024]));
        assert_eq!(phone.select(&all, 8), Some(vec![6, 7]));
        assert_eq!(phone.select(&all, 2), Some(vec![6, 7]));

        let prime = fixture("0-7", &hybrid(&[1024, 880, 880, 880, 600, 600, 250, 250]));
        assert_eq!(prime.select(&all, 4), Some(vec![0, 1, 2, 3]));

        let partly_offline = fixture(
            "0-1,4-7",
            &hybrid(&[300, 300, 0, 0, 1024, 1024, 1024, 1024]),
        );
        assert_eq!(partly_offline.select(&all, 8), Some(vec![4, 5, 6, 7]));

        let homogeneous = fixture("0-3", &hybrid(&[1024; 4]));
        assert_eq!(homogeneous.select(&[1, 3], 8), Some(vec![1, 3]));
    }

    #[test]
    fn own_v3_arm_linux_unknown_or_shared_topology_stays_unpinned() {
        let all: Vec<_> = (0..8).collect();
        let mut missing = hybrid(&[400, 400, 1024, 1024]);
        missing[1].1 = None;
        assert_eq!(fixture("0-3", &missing).select(&all, 4), None);

        let smt: Vec<_> = (0..4)
            .map(|cpu| (cpu, Some(1024), format!("{}-{}", cpu & !1, cpu | 1)))
            .collect();
        assert_eq!(fixture("0-3", &smt).select(&all, 4), None);

        assert_eq!(
            fixture("0-3", &hybrid(&[400, 400, 1024, 2048])).select(&all, 4),
            None
        );
        assert_eq!(
            fixture("0-3", &hybrid(&[0, 400, 1024, 1024])).select(&all, 4),
            None
        );
        assert_eq!(fixture("", &hybrid(&[1024])).select(&all, 4), None);
        assert_eq!(fixture("0-3", &hybrid(&[1024; 4])).select(&all, 0), None);
        for broken in ["3-1", "0,0", "2,1", "x", "0-", "0-4096"] {
            assert_eq!(parse_list(broken), None, "{broken}");
        }
        assert_eq!(parse_list("0-2,5,7-8\n"), Some(vec![0, 1, 2, 5, 7, 8]));
    }

    #[test]
    fn own_v3_arm_linux_pins_workers_only_and_reads_back() {
        let caller = caller_allowed().unwrap();
        let target = caller[0];
        let pool = Pool::try_pinned(1, &[target], pin).unwrap();
        assert_eq!(
            pool.info(),
            WorkerPoolInfo {
                workers: 1,
                pinned: true
            }
        );
        let worker_masks = pool.inner.as_ref().unwrap().broadcast(|_| caller_allowed());
        assert_eq!(worker_masks, [Some(vec![target])]);
        assert_eq!(caller_allowed().unwrap(), caller);
        drop(pool);
        assert_eq!(caller_allowed().unwrap(), caller);

        let outside = (0..CPU_LIMIT).find(|cpu| !caller.contains(cpu)).unwrap();
        let fallback = Pool::try_pinned(1, &[outside], pin).unwrap();
        assert_eq!(
            fallback.info(),
            WorkerPoolInfo {
                workers: 1,
                pinned: false
            }
        );
        let fallback_masks = fallback
            .inner
            .as_ref()
            .unwrap()
            .broadcast(|_| caller_allowed());
        assert_eq!(fallback_masks, [Some(caller.clone())]);
        assert!(!thread::scope(|scope| scope
            .spawn(|| pin(CPU_LIMIT))
            .join()
            .unwrap()));
        assert_eq!(caller_allowed().unwrap(), caller);
    }
}

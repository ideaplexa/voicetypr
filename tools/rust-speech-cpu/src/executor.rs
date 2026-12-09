use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;

type Job = Box<dyn FnOnce() + Send>;
struct Worker {
    sender: Option<mpsc::SyncSender<Job>>,
    handle: Option<JoinHandle<()>>,
}
pub(crate) struct Executor {
    workers: Mutex<Vec<Worker>>,
}
#[derive(Debug)]
pub(crate) enum RunError<E> {
    Worker,
    Job(E),
}

impl Executor {
    pub(crate) fn new(count: u32) -> Result<Self, ()> {
        if !matches!(count, 2 | 4 | 8) {
            return Err(());
        }
        let pool = Self {
            workers: Mutex::new(Vec::new()),
        };
        for _ in 0..count {
            let (sender, receiver) = mpsc::sync_channel::<Job>(1);
            let handle = std::thread::Builder::new()
                .spawn(move || {
                    while let Ok(job) = receiver.recv() {
                        job();
                    }
                })
                .map_err(|_| ())?;
            pool.workers.lock().map_err(|_| ())?.push(Worker {
                sender: Some(sender),
                handle: Some(handle),
            });
        }
        Ok(pool)
    }
    pub(crate) fn run<T: Send + 'static, E: Send + 'static>(
        &self,
        f: impl Fn(usize, usize) -> Result<T, E> + Send + Sync + 'static,
    ) -> Result<Vec<T>, RunError<E>> {
        let workers = self.workers.lock().map_err(|_| RunError::Worker)?;
        let count = workers.len();
        let f = Arc::new(f);
        let (send, recv) = mpsc::channel();
        let mut dispatch_failed = false;
        for (index, worker) in workers.iter().enumerate() {
            let send = send.clone();
            let f = f.clone();
            let Some(sender) = worker.sender.as_ref() else {
                dispatch_failed = true;
                break;
            };
            if sender
                .send(Box::new(move || {
                    if !crate::math::environment_supported() {
                        let _ = send.send((index, Err(RunError::Worker)));
                        return;
                    }
                    let result =
                        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            f(index, count)
                        })) {
                            Ok(r) => r.map_err(RunError::Job),
                            Err(payload) => {
                                if let Err(second) =
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        drop(payload)
                                    }))
                                {
                                    std::mem::forget(second);
                                }
                                Err(RunError::Worker)
                            }
                        };
                    let _ = send.send((index, result));
                }))
                .is_err()
            {
                dispatch_failed = true;
                break;
            }
        }
        drop(send);
        let mut results: Vec<Option<Result<T, RunError<E>>>> = (0..count).map(|_| None).collect();
        for (i, result) in recv {
            results[i] = Some(result);
        }
        if dispatch_failed {
            return Err(RunError::Worker);
        }
        results
            .into_iter()
            .map(|r| r.ok_or(RunError::Worker)?)
            .collect()
    }
}
impl Drop for Executor {
    fn drop(&mut self) {
        let workers = self.workers.get_mut().unwrap_or_else(|e| e.into_inner());
        for worker in workers.iter_mut() {
            worker.sender.take();
        }
        for worker in workers {
            if let Some(h) = worker.handle.take() {
                let _ = h.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_dispatch_drains_queued_jobs() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let pool = Executor::new(4).unwrap();
        pool.workers.lock().unwrap()[2].sender.take();
        let done = Arc::new(AtomicUsize::new(0));
        let count = done.clone();
        assert!(matches!(
            pool.run(move |_, _| {
                std::thread::sleep(std::time::Duration::from_millis(20));
                count.fetch_add(1, Ordering::SeqCst);
                Ok::<_, ()>(())
            }),
            Err(RunError::Worker)
        ));
        assert_eq!(done.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn panic_payload_drop_cannot_kill_worker() {
        struct Payload;
        impl Drop for Payload {
            fn drop(&mut self) {
                panic!("fixture");
            }
        }
        let pool = Executor::new(2).unwrap();
        assert!(matches!(
            pool.run(|i, _| -> Result<(), ()> {
                if i == 0 {
                    std::panic::panic_any(Payload)
                }
                Ok(())
            }),
            Err(RunError::Worker)
        ));
        assert_eq!(pool.run(|i, _| Ok::<_, ()>(i)).unwrap(), vec![0, 1]);
    }
    #[test]
    fn fixed_workers_reused_and_errors_drained() {
        let pool = Executor::new(4).unwrap();
        let a = pool
            .run(|i, n| Ok::<_, ()>((i, n, std::thread::current().id())))
            .unwrap();
        let b = pool
            .run(|i, n| Ok::<_, ()>((i, n, std::thread::current().id())))
            .unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 4);
        assert!(pool
            .run(|i, _| if i == 2 { Err(()) } else { Ok(i) })
            .is_err());
        assert_eq!(pool.run(|i, _| Ok::<_, ()>(i)).unwrap(), vec![0, 1, 2, 3]);
    }

    #[test]
    fn static_partitions_cover_odd_rows_without_splitting_tiles() {
        for count in [2, 4, 8] {
            let pool = Executor::new(count).unwrap();
            for rows in [2usize, 3, 7, 124, 247] {
                let parts = pool
                    .run(move |index, n| {
                        let tiles = rows.div_ceil(2);
                        let start = tiles * index / n * 2;
                        let end = (tiles * (index + 1) / n * 2).min(rows);
                        Ok::<_, ()>((start, end))
                    })
                    .unwrap();
                let mut last = 0;
                for (start, end) in parts {
                    assert_eq!(start, last);
                    assert_eq!(start % 2, 0);
                    last = end;
                }
                assert_eq!(last, rows);
            }
        }
    }
}

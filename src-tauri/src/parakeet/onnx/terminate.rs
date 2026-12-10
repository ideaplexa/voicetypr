//! Stops an ONNX Runtime run that cannot poll a cancel flag itself. While the run
//! executes, a scoped watcher polls the take's cancel flag and, once it is set,
//! calls ORT's RunOptions terminate. The run then ends with an error at its next
//! node instead of decoding the rest of a discarded take.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How often the watcher looks at the cancel flag.
pub(crate) const POLL: Duration = Duration::from_millis(5);

/// Runs `run`, calling `terminate` once if `cancelled` turns true before it
/// returns. The watcher never outlives the run.
pub(crate) fn run_terminable<T>(
    cancelled: &(dyn Fn() -> bool + Sync),
    terminate: impl Fn() + Sync,
    run: impl FnOnce() -> T,
) -> T {
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        /// Stops the watcher however `run` ends, a panic included, so the scope
        /// never waits on it.
        struct Finished<'a>(&'a AtomicBool, std::thread::Thread);
        impl Drop for Finished<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
                self.1.unpark();
            }
        }
        let watcher = scope.spawn(|| {
            while !done.load(Ordering::Acquire) {
                if cancelled() {
                    terminate();
                    return;
                }
                std::thread::park_timeout(POLL);
            }
        });
        let _finished = Finished(&done, watcher.thread().clone());
        run()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    #[test]
    fn a_finished_run_is_never_terminated() {
        let terminated = AtomicUsize::new(0);
        let value = run_terminable(
            &|| false,
            || {
                terminated.fetch_add(1, Ordering::SeqCst);
            },
            || 7,
        );
        assert_eq!(value, 7);
        assert_eq!(terminated.load(Ordering::SeqCst), 0);
    }

    /// Stated bound for the watcher: terminate is called within 50 ms of the
    /// cancel (poll 5 ms plus scheduling).
    #[test]
    fn cancel_terminates_a_running_run_within_bound() {
        let cancel = AtomicBool::new(false);
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let waited = run_terminable(
            &|| cancel.load(Ordering::SeqCst),
            || stop.store(true, Ordering::SeqCst),
            || {
                std::thread::sleep(Duration::from_millis(30));
                let cancelled_at = Instant::now();
                cancel.store(true, Ordering::SeqCst);
                while !stop.load(Ordering::SeqCst) {
                    assert!(
                        started.elapsed() < Duration::from_secs(5),
                        "never terminated"
                    );
                    std::thread::sleep(Duration::from_millis(1));
                }
                cancelled_at.elapsed()
            },
        );
        assert!(
            waited < Duration::from_millis(50),
            "terminated after {waited:?}"
        );
    }

    /// The real runtime: a long synthetic graph (fixtures/terminate-chain.onnx,
    /// 400 chained 512x512 MatMul+Tanh nodes on one thread, several seconds when
    /// uncancelled) is cancelled 100 ms in. Stated bound: the run returns its
    /// terminate error within 250 ms of the cancel.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    #[test]
    #[ignore = "requires the verified app-local ONNX Runtime DLL staged by native CI"]
    fn ort_terminate_stops_a_discarded_run_within_bound() {
        use ort::session::{RunOptions, Session};
        use ort::value::Tensor;

        crate::parakeet::onnx::runtime::initialize().expect("verified ORT test dependency");
        let mut session = Session::builder()
            .unwrap()
            .with_intra_threads(1)
            .unwrap()
            .commit_from_memory(include_bytes!("fixtures/terminate-chain.onnx"))
            .unwrap();
        let options = RunOptions::new().unwrap();
        let input = Tensor::from_array(([512usize, 512], vec![0.01f32; 512 * 512])).unwrap();
        let terminated_at = std::sync::Mutex::new(None);
        let started = Instant::now();
        let cancel_at = Duration::from_millis(100);
        let result = run_terminable(
            &|| started.elapsed() >= cancel_at,
            || {
                options.terminate().unwrap();
                *terminated_at.lock().unwrap() = Some(started.elapsed());
            },
            || {
                session
                    .run_with_options(ort::inputs![input], &options)
                    .map(|_| ())
            },
        );
        let returned_at = started.elapsed();
        let error = result.expect_err("the run finished instead of terminating");
        assert!(
            error.to_string().contains("terminate"),
            "failed for another reason: {error}"
        );
        let terminated_at = terminated_at
            .into_inner()
            .unwrap()
            .expect("terminate was called");
        assert!(terminated_at >= cancel_at);
        let after_cancel = returned_at - cancel_at;
        assert!(
            after_cancel < Duration::from_millis(250),
            "terminated {after_cancel:?} after the cancel"
        );
        options.unterminate().unwrap();
    }
}

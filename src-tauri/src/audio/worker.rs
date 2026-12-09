use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// A thread whose result reaches the joiner the moment it is ready, with no
/// polling. The worker may hand its result over early through the sender (and
/// keep tidying up after); otherwise the last sender drops when the worker
/// returns or unwinds, which wakes the joiner to collect the thread's own result.
pub struct Worker<T> {
    handle: JoinHandle<T>,
    result: Receiver<T>,
}

pub fn spawn_worker<T, F>(f: F) -> Worker<T>
where
    T: Send + 'static,
    F: FnOnce(Sender<T>) -> T + Send + 'static,
{
    let (tx, result) = mpsc::channel();
    let handle = thread::spawn(move || {
        let _until_return = tx.clone();
        f(tx)
    });
    Worker { handle, result }
}

impl<T> Worker<T> {
    /// `None` when no result arrived within `deadline`; the thread is then detached.
    pub fn join_within(self, deadline: Duration) -> Option<thread::Result<T>> {
        match self.result.recv_timeout(deadline) {
            Ok(result) => Some(Ok(result)),
            Err(RecvTimeoutError::Disconnected) => Some(self.handle.join()),
            Err(RecvTimeoutError::Timeout) => None,
        }
    }

    pub fn join(self) -> thread::Result<T> {
        match self.result.recv() {
            Ok(result) => Ok(result),
            Err(_) => self.handle.join(),
        }
    }

    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn early_result_returns_before_the_worker_exits() {
        let worker = spawn_worker(|tx| {
            let _ = tx.send(1);
            thread::sleep(Duration::from_millis(500));
            1
        });
        let started = Instant::now();
        assert_eq!(
            worker.join_within(Duration::from_secs(2)).unwrap().unwrap(),
            1
        );
        assert!(started.elapsed() < Duration::from_millis(250));
    }

    #[test]
    fn worker_exit_wakes_the_joiner_without_a_send() {
        let worker = spawn_worker(|_| {
            thread::sleep(Duration::from_millis(20));
            7
        });
        let started = Instant::now();
        assert_eq!(
            worker.join_within(Duration::from_secs(2)).unwrap().unwrap(),
            7
        );
        assert!(started.elapsed() < Duration::from_millis(250));
    }

    #[test]
    fn panic_is_reported_not_hung() {
        let worker = spawn_worker(|_: Sender<u8>| panic!("worker failed"));
        assert!(worker.join_within(Duration::from_secs(2)).unwrap().is_err());
    }
}

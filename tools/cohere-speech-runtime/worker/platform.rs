//! What the worker needs from the OS. Unix only today; a Windows worker adds a
//! `cfg(windows)` module with the same three functions.

#[cfg(unix)]
pub use unix::{leave, take_stdout, worker_id};

#[cfg(windows)]
compile_error!("cohere-worker has no Windows platform module yet");

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::{FromRawFd, RawFd};

    extern "C" {
        fn dup(fd: i32) -> i32;
        fn dup2(old: i32, new: i32) -> i32;
        fn _exit(code: i32) -> !;
    }

    /// Leaves without running C++ static destructors, so no Metal teardown
    /// races the exit; the OS reclaims the GPU allocations.
    pub fn leave(code: i32) -> ! {
        unsafe { _exit(code) }
    }

    /// Returns the original stdout and points descriptor 1 at stderr, so
    /// native code cannot write into the protocol. `None` if that failed.
    pub fn take_stdout() -> Option<File> {
        let fd: RawFd = unsafe { dup(1) };
        if fd < 0 || unsafe { dup2(2, 1) } < 0 {
            return None;
        }
        Some(unsafe { File::from_raw_fd(fd) })
    }

    pub fn worker_id() -> Option<String> {
        let mut random = [0u8; 8];
        File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut random))
            .ok()?;
        Some(random.iter().map(|v| format!("{v:02x}")).collect())
    }
}

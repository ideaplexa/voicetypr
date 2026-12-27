//! What the worker needs from the OS: the same three functions on each.

#[cfg(unix)]
pub use unix::{leave, take_stdout, worker_id};
#[cfg(windows)]
pub use windows::{leave, take_stdout, worker_id};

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

#[cfg(windows)]
mod windows {
    use std::collections::hash_map::RandomState;
    use std::fs::File;
    use std::hash::BuildHasher;
    use std::os::windows::io::{FromRawHandle, RawHandle};

    // The C runtime ggml also uses, so its descriptor 1 is the one moved here.
    extern "C" {
        fn _dup(fd: i32) -> i32;
        fn _dup2(old: i32, new: i32) -> i32;
        fn _get_osfhandle(fd: i32) -> isize;
        fn _exit(code: i32) -> !;
    }

    /// Leaves without running C++ static destructors.
    pub fn leave(code: i32) -> ! {
        unsafe { _exit(code) }
    }

    /// Returns the original stdout and points descriptor 1 at stderr, so
    /// native code cannot write into the protocol. In a console program the C
    /// runtime moves the Win32 standard output handle along with descriptor 1.
    /// `None` if that failed.
    pub fn take_stdout() -> Option<File> {
        let fd = unsafe { _dup(1) };
        if fd < 0 || unsafe { _dup2(2, 1) } != 0 {
            return None;
        }
        let handle = unsafe { _get_osfhandle(fd) };
        // -1 is an invalid handle, -2 a descriptor with no stream behind it.
        if handle == -1 || handle == -2 {
            return None;
        }
        Some(unsafe { File::from_raw_handle(handle as RawHandle) })
    }

    /// Diagnostic only: unique per process, from std's randomly seeded hasher.
    pub fn worker_id() -> Option<String> {
        let id = RandomState::new().hash_one(std::process::id());
        Some(format!("{id:016x}"))
    }
}

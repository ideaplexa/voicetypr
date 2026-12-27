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
    use std::ptr::null_mut;

    // The C runtime ggml also uses, so its descriptor 1 is the one moved here.
    extern "C" {
        fn _dup(fd: i32) -> i32;
        fn _dup2(old: i32, new: i32) -> i32;
        fn _close(fd: i32) -> i32;
        fn _get_osfhandle(fd: i32) -> isize;
        fn _exit(code: i32) -> !;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> RawHandle;
        fn DuplicateHandle(
            source_process: RawHandle,
            source: RawHandle,
            target_process: RawHandle,
            target: *mut RawHandle,
            access: u32,
            inherit: i32,
            options: u32,
        ) -> i32;
    }

    const DUPLICATE_SAME_ACCESS: u32 = 2;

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
        if fd < 0 {
            return None;
        }
        // The `File` owns a handle of its own, never the one behind a CRT descriptor.
        let source = unsafe { _get_osfhandle(fd) };
        let mut handle = null_mut();
        // -1 is an invalid handle, -2 a descriptor with no stream behind it.
        let copied = source != -1
            && source != -2
            && unsafe {
                let process = GetCurrentProcess();
                DuplicateHandle(
                    process,
                    source as RawHandle,
                    process,
                    &mut handle,
                    0,
                    0,
                    DUPLICATE_SAME_ACCESS,
                )
            } != 0;
        let closed = unsafe { _close(fd) } == 0;
        if !copied {
            return None;
        }
        let output = unsafe { File::from_raw_handle(handle) };
        if !closed || unsafe { _dup2(2, 1) } != 0 {
            return None;
        }
        Some(output)
    }

    /// Diagnostic only: unique per process, from std's randomly seeded hasher.
    pub fn worker_id() -> Option<String> {
        let id = RandomState::new().hash_one(std::process::id());
        Some(format!("{id:016x}"))
    }
}

use crate::{Failure, Features, TakeError};
use std::path::Path;
use std::sync::atomic::AtomicU32;

/// Per-take counters from the native runtime; numbers only.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub frames: u32,
    pub tokens: u32,
    pub passes: u32,
    pub accepted: u32,
    pub spec: u32,
    pub first_token: u32,
    pub encode_us: u64,
    pub decode_us: u64,
}

const LIMIT: usize = 506;
const UNSUPPORTED: i32 = 3;
const CANCELLED: i32 = 6;
const STATUS_LIMIT: i32 = 8;

fn take_failure(status: i32) -> Failure {
    match status {
        CANCELLED => Failure::Cancelled,
        STATUS_LIMIT => Failure::DecodeLimit,
        // A graph op the backend cannot run; the load-time warm-up meets it first.
        UNSUPPORTED => Failure::UnsupportedBackend,
        4 | 10 => Failure::Memory,
        _ => Failure::DecodeFailed,
    }
}

fn load_failure(status: i32) -> Failure {
    match status {
        UNSUPPORTED => Failure::UnsupportedBackend,
        4 | 10 => Failure::Memory,
        _ => Failure::LoadFailed,
    }
}

#[cfg(cohere_native)]
mod ffi {
    use super::Stats;
    use std::ffi::{c_char, c_void};
    pub type FirstToken = unsafe extern "C" fn(*mut c_void);
    extern "C" {
        pub fn vt_nano_backend() -> u32;
        pub fn vt_nano_open(
            model: *const c_char,
            head_weights: *const c_char,
            head_bias: *const c_char,
            out: *mut *mut c_void,
            spec: *mut u32,
        ) -> i32;
        #[allow(clippy::too_many_arguments)]
        pub fn vt_nano_transcribe(
            nano: *mut c_void,
            mel: *const f32,
            mel_count: usize,
            frames: u32,
            valid: u32,
            prompt: *const i32,
            plain: u32,
            cancel: *const u32,
            on_first_token: Option<FirstToken>,
            user: *mut c_void,
            tokens: *mut u32,
            capacity: usize,
            count: *mut usize,
            stats: *mut Stats,
        ) -> i32;
        pub fn vt_nano_free(nano: *mut c_void);
        pub fn vt_nano_verify_parity(
            nano: *mut c_void,
            mel: *const f32,
            mel_count: usize,
            frames: u32,
            valid: u32,
            prompt: *const i32,
            compared: *mut u32,
        ) -> i32;
        #[cfg(test)]
        pub fn vt_verify_cache_selftest() -> i32;
    }
}

#[cfg(cohere_native)]
pub const AVAILABLE: bool = true;
#[cfg(not(cohere_native))]
pub const AVAILABLE: bool = false;

/// `"cpu"` or `"metal"`: what a load uses. `None` without the native runtime.
pub fn backend() -> Option<&'static str> {
    #[cfg(cohere_native)]
    {
        // vt_cohere_backend: CPU is 0, Metal is 1. No state, only the environment.
        match unsafe { ffi::vt_nano_backend() } {
            0 => Some("cpu"),
            _ => Some("metal"),
        }
    }
    #[cfg(not(cohere_native))]
    None
}

pub struct Nano {
    #[cfg(cohere_native)]
    ptr: *mut std::ffi::c_void,
    spec: bool,
}

// The native handle has no thread affinity; one owner calls it at a time.
unsafe impl Send for Nano {}

/// The native side opens paths as UTF-8 (`ggml_fopen` widens them on Windows),
/// so a path that is not Unicode cannot be loaded.
#[cfg(cohere_native)]
fn c_path(path: &Path) -> Result<std::ffi::CString, Failure> {
    let text = path.to_str().ok_or(Failure::LoadFailed)?;
    std::ffi::CString::new(text).map_err(|_| Failure::LoadFailed)
}

#[cfg(cohere_native)]
unsafe extern "C" fn first_token(user: *mut std::ffi::c_void) {
    let callback = &mut *(user as *mut &mut dyn FnMut());
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(callback));
}

impl Nano {
    pub fn spec(&self) -> bool {
        self.spec
    }

    #[cfg(cohere_native)]
    pub fn open(model: &Path, head: Option<(&Path, &Path)>) -> Result<Self, Failure> {
        let model = c_path(model)?;
        let head = match head {
            Some((w, b)) => Some((c_path(w)?, c_path(b)?)),
            None => None,
        };
        let (w, b) = head
            .as_ref()
            .map_or((std::ptr::null(), std::ptr::null()), |(w, b)| {
                (w.as_ptr(), b.as_ptr())
            });
        let mut ptr = std::ptr::null_mut();
        let mut spec = 0u32;
        let status = unsafe { ffi::vt_nano_open(model.as_ptr(), w, b, &mut ptr, &mut spec) };
        if status != 0 || ptr.is_null() {
            return Err(load_failure(status));
        }
        Ok(Self {
            ptr,
            spec: spec != 0,
        })
    }

    #[cfg(not(cohere_native))]
    pub fn open(_: &Path, _: Option<(&Path, &Path)>) -> Result<Self, Failure> {
        Err(load_failure(3))
    }

    #[cfg(cohere_native)]
    pub fn transcribe(
        &mut self,
        features: &Features,
        prompt: &[i32; 6],
        plain: bool,
        cancel: &AtomicU32,
        mut on_first_token: &mut dyn FnMut(),
    ) -> Result<(Vec<u32>, Stats), TakeError> {
        let mut tokens = vec![0u32; LIMIT];
        let mut count = 0usize;
        let mut stats = Stats::default();
        let user = &mut on_first_token as *mut &mut dyn FnMut() as *mut std::ffi::c_void;
        let status = unsafe {
            ffi::vt_nano_transcribe(
                self.ptr,
                features.data.as_ptr(),
                features.data.len(),
                features.frames,
                features.valid,
                prompt.as_ptr(),
                u32::from(plain),
                cancel.as_ptr(),
                Some(first_token),
                user,
                tokens.as_mut_ptr(),
                tokens.len(),
                &mut count,
                &mut stats,
            )
        };
        if status != 0 {
            return Err(TakeError {
                failure: take_failure(status),
                first_token: stats.first_token != 0,
            });
        }
        tokens.truncate(count.min(LIMIT));
        Ok((tokens, stats))
    }

    #[cfg(not(cohere_native))]
    pub fn transcribe(
        &mut self,
        _: &Features,
        _: &[i32; 6],
        _: bool,
        _: &AtomicU32,
        _: &mut dyn FnMut(),
    ) -> Result<(Vec<u32>, Stats), TakeError> {
        let _ = (LIMIT, take_failure(0));
        Err(TakeError {
            failure: Failure::UnsupportedBackend,
            first_token: false,
        })
    }
}

impl Nano {
    #[cfg(cohere_native)]
    pub fn verify_parity(&mut self, features: &Features, prompt: &[i32; 6]) -> Result<u32, i32> {
        let mut compared = 0u32;
        let status = unsafe {
            ffi::vt_nano_verify_parity(
                self.ptr,
                features.data.as_ptr(),
                features.data.len(),
                features.frames,
                features.valid,
                prompt.as_ptr(),
                &mut compared,
            )
        };
        if status == 0 {
            Ok(compared)
        } else {
            Err(status)
        }
    }

    #[cfg(not(cohere_native))]
    pub fn verify_parity(&mut self, _: &Features, _: &[i32; 6]) -> Result<u32, i32> {
        Err(3)
    }
}

#[cfg(cohere_native)]
impl Drop for Nano {
    fn drop(&mut self) {
        unsafe { ffi::vt_nano_free(self.ptr) }
    }
}

#[cfg(all(test, cohere_native))]
mod tests {
    #[test]
    fn paths_reach_native_code_as_utf8_and_non_unicode_ones_are_refused() {
        let path = std::path::Path::new("modèles/モデル.gguf");
        let c = super::c_path(path).unwrap();
        assert_eq!(c.to_bytes(), "modèles/モデル.gguf".as_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw = std::ffi::OsStr::from_bytes(b"model-\xff.gguf");
            assert_eq!(super::c_path(raw.as_ref()), Err(crate::Failure::LoadFailed));
        }
    }

    #[test]
    fn verifier_cache_keys_evicts_and_clamps_the_width() {
        assert_eq!(unsafe { super::ffi::vt_verify_cache_selftest() }, 0);
    }
}

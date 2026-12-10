//! The Swift shim, opened with dlopen after its SHA-256 is checked.

use crate::bucket::{Bucket, Padded, MEL_BINS, WIDTH};
use std::{
    ffi::{c_char, c_void, CString},
    os::unix::ffi::OsStrExt,
    path::Path,
    rc::Rc,
};

type CompileFn = unsafe extern "C" fn(*const c_char, *const c_char, *mut u64) -> i32;
type LoadFn =
    unsafe extern "C" fn(*const c_char, *const c_char, i32, i32, i32, *mut u64) -> *mut c_void;
type EncodeFn = unsafe extern "C" fn(
    *mut c_void,
    *const f32,
    isize,
    *const f32,
    *mut f32,
    isize,
    *mut u64,
) -> i32;
type FreeFn = unsafe extern "C" fn(*mut c_void);
type PlanFn = unsafe extern "C" fn(*const c_char, *const c_char, i32, *mut c_char, isize) -> i32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Units {
    CpuAndNeuralEngine = 0,
}

pub struct Shim {
    _library: *mut c_void,
    compile: CompileFn,
    load: LoadFn,
    encode: EncodeFn,
    free: FreeFn,
    plan: PlanFn,
}

fn c_path(path: &Path) -> Result<CString, &'static str> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| "PATH")
}

impl Shim {
    pub fn open(path: &Path, sha256: &str) -> Result<Rc<Self>, &'static str> {
        match speech_bench::corpus::file_sha256(path) {
            Ok((_, digest)) if digest == sha256 => {}
            _ => return Err("SHIM_SHA256"),
        }
        let name = c_path(path)?;
        // SAFETY: the library was hash-checked above; symbols are resolved by name
        // and cast to the signatures declared in CoreMLShim.swift.
        unsafe {
            let library = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if library.is_null() {
                return Err("SHIM_OPEN");
            }
            let symbol = |s: &[u8]| {
                let p = libc::dlsym(library, s.as_ptr().cast());
                if p.is_null() {
                    Err("SHIM_SYMBOL")
                } else {
                    Ok(p)
                }
            };
            Ok(Rc::new(Self {
                compile: std::mem::transmute::<*mut c_void, CompileFn>(symbol(
                    b"vt_coreml_compile\0",
                )?),
                load: std::mem::transmute::<*mut c_void, LoadFn>(symbol(b"vt_coreml_load\0")?),
                encode: std::mem::transmute::<*mut c_void, EncodeFn>(symbol(
                    b"vt_coreml_encode\0",
                )?),
                free: std::mem::transmute::<*mut c_void, FreeFn>(symbol(b"vt_coreml_free\0")?),
                plan: std::mem::transmute::<*mut c_void, PlanFn>(symbol(b"vt_coreml_plan\0")?),
                _library: library,
            }))
        }
    }

    /// Compiles a package to `dest`; returns compile nanoseconds.
    pub fn compile(&self, package: &Path, dest: &Path) -> Result<u64, &'static str> {
        let (package, dest) = (c_path(package)?, c_path(dest)?);
        let mut ns = 0;
        // SAFETY: valid NUL-terminated strings and an out pointer.
        match unsafe { (self.compile)(package.as_ptr(), dest.as_ptr(), &mut ns) } {
            0 => Ok(ns),
            _ => Err("COREML_COMPILE"),
        }
    }

    /// MLComputePlan JSON for one function.
    pub fn plan(
        &self,
        compiled: &Path,
        bucket: Bucket,
        units: Units,
    ) -> Result<serde_json::Value, &'static str> {
        let (path, function) = (
            c_path(compiled)?,
            CString::new(bucket.function_name()).map_err(|_| "PATH")?,
        );
        let mut buffer = vec![0 as c_char; 1 << 20];
        // SAFETY: buffer capacity is passed; the shim writes at most that many bytes.
        let n = unsafe {
            (self.plan)(
                path.as_ptr(),
                function.as_ptr(),
                units as i32,
                buffer.as_mut_ptr(),
                buffer.len() as isize,
            )
        };
        if n <= 0 {
            return Err("COREML_PLAN");
        }
        let bytes: Vec<u8> = buffer[..n as usize].iter().map(|&c| c as u8).collect();
        serde_json::from_slice(&bytes).map_err(|_| "COREML_PLAN")
    }

    pub fn load(
        self: &Rc<Self>,
        compiled: &Path,
        bucket: Bucket,
        units: Units,
    ) -> Result<(Encoder, u64), &'static str> {
        let (path, function) = (
            c_path(compiled)?,
            CString::new(bucket.function_name()).map_err(|_| "PATH")?,
        );
        let mut ns = 0;
        // SAFETY: valid strings; the returned handle is owned by Encoder and freed once.
        let handle = unsafe {
            (self.load)(
                path.as_ptr(),
                function.as_ptr(),
                units as i32,
                bucket.mel_frames as i32,
                bucket.encoder_frames as i32,
                &mut ns,
            )
        };
        if handle.is_null() {
            return Err("COREML_LOAD");
        }
        Ok((
            Encoder {
                shim: Rc::clone(self),
                handle,
                bucket,
            },
            ns,
        ))
    }
}

pub struct Encoder {
    shim: Rc<Shim>,
    handle: *mut c_void,
    pub bucket: Bucket,
}

impl Encoder {
    /// Runs the bucket on a padded input; returns the valid encoder rows
    /// (frame-major [valid, 1024]) and the prediction-only nanoseconds.
    pub fn encode(&mut self, input: &Padded) -> Result<(Vec<f32>, u64), &'static str> {
        if input.bucket != self.bucket || input.mel.len() != self.bucket.mel_frames * MEL_BINS {
            return Err("COREML_SHAPE");
        }
        let lengths = input.stage_lengths.map(|v| v as f32);
        let mut out = vec![0.0f32; input.valid_encoder_frames * WIDTH];
        let mut ns = 0;
        // SAFETY: lengths and buffer sizes match the bucket the handle was loaded for.
        let status = unsafe {
            (self.shim.encode)(
                self.handle,
                input.mel.as_ptr(),
                input.mel.len() as isize,
                lengths.as_ptr(),
                out.as_mut_ptr(),
                input.valid_encoder_frames as isize,
                &mut ns,
            )
        };
        if status != 0 {
            return Err("COREML_PREDICT");
        }
        Ok((out, ns))
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: the handle came from vt_coreml_load and is released exactly once.
        unsafe { (self.shim.free)(self.handle) }
    }
}

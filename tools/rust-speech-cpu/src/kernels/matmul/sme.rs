//! SME2 f32 GEMM through Arm KleidiAI v1.20.0 kernels (Apache-2.0, `third_party/kleidiai`).
//!
//! Weights are packed once with a zero bias, so every output is the in-order fused
//! multiply-add chain from zero that `fast::gemm` computes; the caller adds the bias.
//! Nothing here runs an SME instruction unless the host reports FEAT_SME2.

use super::{area, Error};
use std::{cell::RefCell, ffi::c_void, sync::OnceLock};

#[repr(C)]
struct KernelArgs {
    a: *const f32,
    b: *const f32,
    c: *mut f32,
    ldcb: u64,
    m: u64,
    n: u64,
    k: u64,
    min: f32,
    max: f32,
    accumulator_buffer: *mut c_void,
    flags: u64,
}

unsafe extern "C" {
    fn kai_kernel_matmul_clamp_f32_f32p2vlx1_f32p2vlx1biasf32_sme2_mopa(args: *const KernelArgs);
    fn kai_kernel_lhs_pack_f32p2vlx1_f32_sme(
        height: usize,
        width: usize,
        rows: *const *const f32,
        out: *mut f32,
    );
    fn kai_kernel_rhs_pack_nxk_f32p2vlx1biasf32_f32_f32_sme(
        height: usize,
        width: usize,
        rows: *const *const f32,
        out: *mut f32,
        bias: *const f32,
    );
}

pub(crate) struct Panel {
    data: Vec<f32>,
    n: usize,
    k: usize,
}

impl Panel {
    pub(crate) fn shape(&self) -> (usize, usize) {
        (self.n, self.k)
    }
}

pub(crate) fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(detect)
}

#[cfg(target_vendor = "apple")]
fn detect() -> bool {
    let mut value: i32 = 0;
    let mut len = std::mem::size_of::<i32>();
    let status = unsafe {
        libc::sysctlbyname(
            c"hw.optional.arm.FEAT_SME2".as_ptr(),
            (&mut value as *mut i32).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    status == 0 && value == 1
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn detect() -> bool {
    const HWCAP2_SME2: libc::c_ulong = 1 << 37;
    unsafe { libc::getauxval(libc::AT_HWCAP2) & HWCAP2_SME2 != 0 }
}

/// Output rows (and columns) per kernel block: two streaming vectors of f32.
pub(crate) fn step() -> usize {
    static STEP: OnceLock<usize> = OnceLock::new();
    *STEP.get_or_init(|| {
        assert!(available(), "SME2 step queried on a host without FEAT_SME2");
        let bytes: u64;
        // RDSVL x0, #1
        unsafe {
            std::arch::asm!(".inst 0x04bf5820", out("x0") bytes, options(nomem, nostack, pure))
        };
        2 * bytes as usize / 4
    })
}

fn zeroed(len: usize) -> Result<Vec<f32>, Error> {
    let mut data = Vec::new();
    data.try_reserve_exact(len).map_err(|_| Error::Allocation)?;
    data.resize(len, 0.0);
    Ok(data)
}

pub(crate) fn pack(weights: &[f32], n: usize, k: usize) -> Result<Panel, Error> {
    if !available() {
        return Err(Error::UnsupportedBackend);
    }
    if n == 0 || k == 0 || weights.len() != area(n, k)? {
        return Err(Error::Shape);
    }
    let step = step();
    let stride = k + 1;
    let mut data = zeroed(area(n.div_ceil(step) * step, stride)?)?;
    let bias = zeroed(step)?;
    let mut rows = Vec::with_capacity(step);
    for block in (0..n).step_by(step) {
        let height = step.min(n - block);
        rows.clear();
        rows.extend((block..block + height).map(|r| weights[r * k..].as_ptr()));
        unsafe {
            kai_kernel_rhs_pack_nxk_f32p2vlx1biasf32_f32_f32_sme(
                height,
                k,
                rows.as_ptr(),
                data.as_mut_ptr().add(block * stride),
                bias.as_ptr(),
            );
        }
    }
    Ok(Panel { data, n, k })
}

/// `c[m][n] = a[m][k] · wᵀ`, one fused chain per output in `k` order.
pub(crate) fn gemm(a: &[f32], m: usize, panel: &Panel, c: &mut [f32]) -> Result<(), Error> {
    let Panel { data, n, k } = panel;
    let (n, k) = (*n, *k);
    if m == 0 || a.len() != area(m, k)? || c.len() != area(m, n)? {
        return Err(Error::Shape);
    }
    thread_local! {
        static LHS: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
    }
    let step = step();
    LHS.with(|lhs| {
        let mut lhs = lhs.borrow_mut();
        let len = area(m.div_ceil(step) * step, k)?;
        if lhs.len() < len {
            let extra = len - lhs.len();
            lhs.try_reserve_exact(extra)
                .map_err(|_| Error::Allocation)?;
            lhs.resize(len, 0.0);
        }
        let mut rows = Vec::with_capacity(step);
        for block in (0..m).step_by(step) {
            let height = step.min(m - block);
            rows.clear();
            rows.extend((block..block + height).map(|r| a[r * k..].as_ptr()));
            unsafe {
                kai_kernel_lhs_pack_f32p2vlx1_f32_sme(
                    height,
                    k,
                    rows.as_ptr(),
                    lhs.as_mut_ptr().add(block * k),
                );
            }
        }
        let args = KernelArgs {
            a: lhs.as_ptr(),
            b: data.as_ptr(),
            c: c.as_mut_ptr(),
            ldcb: (n * std::mem::size_of::<f32>()) as u64,
            m: m as u64,
            n: n as u64,
            k: k as u64,
            min: f32::NEG_INFINITY,
            max: f32::INFINITY,
            accumulator_buffer: std::ptr::null_mut(),
            flags: 0,
        };
        unsafe { kai_kernel_matmul_clamp_f32_f32p2vlx1_f32p2vlx1biasf32_sme2_mopa(&args) };
        Ok(())
    })
}

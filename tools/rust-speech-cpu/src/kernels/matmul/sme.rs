//! SME2 GEMMs through Arm KleidiAI v1.29.0 kernels (Apache-2.0, `third_party/kleidiai`).
//!
//! f32: weights are packed once with a zero bias, so every output is the in-order fused
//! multiply-add chain from zero that `fast::gemm` computes; the caller adds the bias.
//! u8: exact `u8 × u8 → i32` dot products plus a per-row integer bias.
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
    fn kai_kernel_matmul_i32_u8p4vsx4_u8p4vsx4_i32_i32_8vsx8vs_sme2_mopa(args: *const U8Args);
    fn kai_matmul_pack_rows_x8p4vsx4_x8_sme(
        height: usize,
        width: usize,
        rows: *const *const u8,
        out: *mut u8,
    );
}

#[repr(C)]
struct U8Args {
    flags: u64,
    m: usize,
    n: usize,
    k: usize,
    lhs: *const u8,
    lhs_stride: usize,
    rhs: *const u8,
    rhs_stride: usize,
    dst: *mut i32,
    dst_stride: usize,
    acc: *mut c_void,
    acc_bias_m: *const i32,
    acc_bias_n: *const i32,
    dst_bias_n: *const c_void,
    dst_scale: *const c_void,
    min: *const c_void,
    max: *const c_void,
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

/// Rows `first..first + height` of `base` (rows `stride` apart), null past `height`: the
/// pack kernels load every slot of a block and predicate off the rows past `height`.
fn row_pointers<T>(slots: &mut [*const T], base: &[T], first: usize, height: usize, stride: usize) {
    for (i, slot) in slots.iter_mut().enumerate() {
        *slot = if i < height {
            base[(first + i) * stride..].as_ptr()
        } else {
            std::ptr::null()
        };
    }
}

/// SME calls here own ZA for their whole length and cannot commit a caller's lazily saved
/// ZA state, so they refuse to run while TPIDR2_EL0 is set (AAPCS64 SME lazy-save scheme).
pub(crate) fn za_free() -> Result<(), Error> {
    let tpidr2: u64;
    unsafe {
        std::arch::asm!(
            "mrs {}, S3_3_C13_C0_5",
            out(reg) tpidr2,
            options(nomem, nostack, preserves_flags)
        )
    };
    if tpidr2 == 0 {
        Ok(())
    } else {
        Err(Error::UnsupportedBackend)
    }
}

fn zeroed<T: Copy + Default>(len: usize) -> Result<Vec<T>, Error> {
    let mut data = Vec::new();
    data.try_reserve_exact(len).map_err(|_| Error::Allocation)?;
    data.resize(len, T::default());
    Ok(data)
}

fn grow<T: Copy + Default>(buffer: &mut Vec<T>, len: usize) -> Result<(), Error> {
    if buffer.len() < len {
        buffer
            .try_reserve_exact(len - buffer.len())
            .map_err(|_| Error::Allocation)?;
        buffer.resize(len, T::default());
    }
    Ok(())
}

pub(crate) fn pack(weights: &[f32], n: usize, k: usize) -> Result<Panel, Error> {
    if weights.len() != area(n, k)? {
        return Err(Error::Shape);
    }
    pack_strided(weights, k, n, k)
}

/// Packs `n` rows of `k` weights whose rows start `stride` elements apart.
pub(crate) fn pack_strided(
    weights: &[f32],
    stride: usize,
    n: usize,
    k: usize,
) -> Result<Panel, Error> {
    if !available() {
        return Err(Error::UnsupportedBackend);
    }
    if n == 0 || k == 0 || stride < k || weights.len() < area(n - 1, stride)? + k {
        return Err(Error::Shape);
    }
    za_free()?;
    let step = step();
    let packed_stride = k + 1;
    let mut data: Vec<f32> = zeroed(area(n.div_ceil(step) * step, packed_stride)?)?;
    let bias: Vec<f32> = zeroed(step)?;
    let mut rows = vec![std::ptr::null(); step];
    for block in (0..n).step_by(step) {
        let height = step.min(n - block);
        row_pointers(&mut rows, weights, block, height, stride);
        unsafe {
            kai_kernel_rhs_pack_nxk_f32p2vlx1biasf32_f32_f32_sme(
                height,
                k,
                rows.as_ptr(),
                data.as_mut_ptr().add(block * packed_stride),
                bias.as_ptr(),
            );
        }
    }
    Ok(Panel { data, n, k })
}

/// `c[m][n] = a[m][k] · wᵀ`, one fused chain per output in `k` order.
pub(crate) fn gemm(a: &[f32], m: usize, panel: &Panel, c: &mut [f32]) -> Result<(), Error> {
    let (n, k) = panel.shape();
    if a.len() != area(m, k)? || c.len() != area(m, n)? {
        return Err(Error::Shape);
    }
    gemm_strided(a, k, m, panel, c, n)
}

/// [`gemm`] over rows of `a` that start `lda` apart, writing rows of `c` that start `ldc` apart.
pub(crate) fn gemm_strided(
    a: &[f32],
    lda: usize,
    m: usize,
    panel: &Panel,
    c: &mut [f32],
    ldc: usize,
) -> Result<(), Error> {
    let Panel { data, n, k } = panel;
    let (n, k) = (*n, *k);
    if m == 0
        || lda < k
        || ldc < n
        || a.len() < area(m - 1, lda)? + k
        || c.len() < area(m - 1, ldc)? + n
    {
        return Err(Error::Shape);
    }
    za_free()?;
    thread_local! {
        static LHS: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
    }
    let step = step();
    LHS.with(|lhs| {
        let mut lhs = lhs.borrow_mut();
        grow(&mut lhs, area(m.div_ceil(step) * step, k)?)?;
        let mut rows = vec![std::ptr::null(); step];
        for block in (0..m).step_by(step) {
            let height = step.min(m - block);
            row_pointers(&mut rows, a, block, height, lda);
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
            ldcb: (ldc * std::mem::size_of::<f32>()) as u64,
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

/// Rows (and columns) per u8 pack block: one streaming vector of 32-bit lanes.
pub(crate) fn u8_block() -> usize {
    step() / 2
}

pub(crate) struct PanelU8 {
    data: Vec<u8>,
    zero_bias: Vec<i32>,
    n: usize,
    k: usize,
}

impl PanelU8 {
    pub(crate) fn shape(&self) -> (usize, usize) {
        (self.n, self.k)
    }
}

/// Packs `n` rows of `k` unsigned weight codes; depth is zero-padded to a multiple of 4.
#[cfg_attr(not(feature = "arm-bench"), allow(dead_code))]
pub(crate) fn pack_u8(weights: &[u8], n: usize, k: usize) -> Result<PanelU8, Error> {
    if !available() {
        return Err(Error::UnsupportedBackend);
    }
    if n == 0 || k == 0 || weights.len() != area(n, k)? {
        return Err(Error::Shape);
    }
    za_free()?;
    let block = u8_block();
    let stride = area(block, k.next_multiple_of(4))?;
    let blocks = n.div_ceil(block);
    let mut data: Vec<u8> = zeroed(area(blocks, stride)?)?;
    let mut rows = vec![std::ptr::null(); block];
    for (index, start) in (0..n).step_by(block).enumerate() {
        let height = block.min(n - start);
        row_pointers(&mut rows, weights, start, height, k);
        unsafe {
            kai_matmul_pack_rows_x8p4vsx4_x8_sme(
                height,
                k,
                rows.as_ptr(),
                data.as_mut_ptr().add(index * stride),
            )
        };
    }
    Ok(PanelU8 {
        data,
        zero_bias: zeroed(blocks * block)?,
        n,
        k,
    })
}

/// `c[m][n] = row_bias[m] + Σ_k a[m][k] · w[n][k]`, exact in `i32`.
pub(crate) fn gemm_u8(
    a: &[u8],
    m: usize,
    panel: &PanelU8,
    row_bias: &[i32],
    c: &mut [i32],
) -> Result<(), Error> {
    let (n, _) = panel.shape();
    if c.len() != area(m, n)? {
        return Err(Error::Shape);
    }
    gemm_u8_cols(a, m, panel, 0..n, row_bias, c, n)
}

/// [`gemm_u8`] for output columns `cols` only (starting on a [`u8_block`] boundary),
/// writing rows of `c` that start `ldc` apart.
pub(crate) fn gemm_u8_cols(
    a: &[u8],
    m: usize,
    panel: &PanelU8,
    cols: std::ops::Range<usize>,
    row_bias: &[i32],
    c: &mut [i32],
    ldc: usize,
) -> Result<(), Error> {
    let k = panel.shape().1;
    if m == 0 || a.len() != area(m, k)? {
        return Err(Error::Shape);
    }
    let rows: Vec<&[u8]> = a.chunks_exact(k).collect();
    gemm_u8_rows(&rows, panel, cols, row_bias, c, ldc)
}

/// [`gemm_u8_cols`] with each activation row given as its own slice of `k` codes.
pub(crate) fn gemm_u8_rows(
    a: &[&[u8]],
    panel: &PanelU8,
    cols: std::ops::Range<usize>,
    row_bias: &[i32],
    c: &mut [i32],
    ldc: usize,
) -> Result<(), Error> {
    let (n, k) = panel.shape();
    let block = u8_block();
    let m = a.len();
    if m == 0
        || a.iter().any(|row| row.len() != k)
        || row_bias.len() != m
        || cols.start >= cols.end
        || cols.end > n
        || !cols.start.is_multiple_of(block)
        || ldc < cols.len()
        || c.len() < area(m - 1, ldc)? + cols.len()
    {
        return Err(Error::Shape);
    }
    za_free()?;
    thread_local! {
        static LHS: RefCell<(Vec<u8>, Vec<i32>)> = const { RefCell::new((Vec::new(), Vec::new())) };
    }
    let stride = area(block, k.next_multiple_of(4))?;
    let blocks = m.div_ceil(block);
    LHS.with(|scratch| {
        let (lhs, bias) = &mut *scratch.borrow_mut();
        grow(lhs, area(blocks, stride)?)?;
        grow(bias, blocks * block)?;
        bias[..m].copy_from_slice(row_bias);
        let mut rows = vec![std::ptr::null(); block];
        for (index, start) in (0..m).step_by(block).enumerate() {
            let height = block.min(m - start);
            for (i, slot) in rows.iter_mut().enumerate() {
                *slot = a
                    .get(start + i)
                    .filter(|_| i < height)
                    .map_or(std::ptr::null(), |row| row.as_ptr());
            }
            unsafe {
                kai_matmul_pack_rows_x8p4vsx4_x8_sme(
                    height,
                    k,
                    rows.as_ptr(),
                    lhs.as_mut_ptr().add(index * stride),
                )
            };
        }
        let args = U8Args {
            flags: 0,
            m,
            n: cols.len(),
            k,
            lhs: lhs.as_ptr(),
            lhs_stride: stride,
            rhs: panel.data[cols.start / block * stride..].as_ptr(),
            rhs_stride: stride,
            dst: c.as_mut_ptr(),
            dst_stride: ldc * std::mem::size_of::<i32>(),
            acc: std::ptr::null_mut(),
            acc_bias_m: bias.as_ptr(),
            acc_bias_n: panel.zero_bias.as_ptr(),
            dst_bias_n: std::ptr::null(),
            dst_scale: std::ptr::null(),
            min: std::ptr::null(),
            max: std::ptr::null(),
        };
        unsafe { kai_kernel_matmul_i32_u8p4vsx4_u8p4vsx4_i32_i32_8vsx8vs_sme2_mopa(&args) };
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(len: usize, seed: u32) -> Vec<u8> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn u8_gemm_is_exact() {
        if !available() {
            assert_eq!(pack_u8(&[1], 1, 1).err(), Some(Error::UnsupportedBackend));
            return;
        }
        for (m, n, k) in [(1, 1, 1), (33, 17, 13), (70, 300, 1024), (137, 64, 4096)] {
            let a = codes(m * k, 3);
            let w = codes(n * k, 5);
            let bias: Vec<i32> = (0..m).map(|i| i as i32 * 977 - 40_000).collect();
            let panel = pack_u8(&w, n, k).unwrap();
            let mut c = vec![0; m * n];
            gemm_u8(&a, m, &panel, &bias, &mut c).unwrap();
            let block = u8_block();
            if n > block {
                let mut split = vec![0; m * n];
                for start in (0..n).step_by(block) {
                    let cols = start..(start + block).min(n);
                    gemm_u8_cols(&a, m, &panel, cols, &bias, &mut split[start..], n).unwrap();
                }
                assert_eq!(split, c, "column blocks m={m} n={n} k={k}");
            }
            for i in 0..m {
                for j in 0..n {
                    let dot: i32 = (0..k)
                        .map(|q| i32::from(a[i * k + q]) * i32::from(w[j * k + q]))
                        .sum();
                    assert_eq!(c[i * n + j], dot + bias[i], "m={m} n={n} k={k} at {i},{j}");
                }
            }
        }
    }
}

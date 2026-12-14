//! The exact f32 linear (`f32_neon`: f64 products in four interleaved in-order partial sums)
//! on SME2 f64 outer products. Each partial sum is the same chain of fused multiply-adds of
//! exact f32×f32 products, the lanes are summed in the same order and the tail and bias are
//! added the same way, so outputs are bit-identical. Needs FEAT_SME_F64F64.

use super::{area, finite, sme, validate_output, Error, F32Weights};
use std::{cell::RefCell, sync::OnceLock};

unsafe extern "C" {
    fn vt_sme_f64_block(a: *const f64, w: *const f64, depth: usize, c: *mut f64);
}

const LANES: usize = 4;

pub(crate) fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| sme::available() && detect())
}

#[cfg(target_vendor = "apple")]
fn detect() -> bool {
    let mut value: i32 = 0;
    let mut len = std::mem::size_of::<i32>();
    let status = unsafe {
        libc::sysctlbyname(
            c"hw.optional.arm.FEAT_SME_F64F64".as_ptr(),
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
    const HWCAP2_SME_F64F64: libc::c_ulong = 1 << 25;
    unsafe { libc::getauxval(libc::AT_HWCAP2) & HWCAP2_SME_F64F64 != 0 }
}

/// Output rows and columns per kernel block: two streaming vectors of f64.
fn block() -> usize {
    sme::step() / 2
}

pub(crate) struct ExactPanel {
    data: Vec<f64>,
    n: usize,
    k: usize,
}

/// Lane `j` of block `b` holds `w[b·block + c][4·t + j]` at `[b][j][t][c]`, zero-padded.
fn pack_lanes(source: &[f32], rows: usize, k: usize, out: &mut [f64]) {
    let (block, depth) = (block(), k / LANES);
    for (b, panel) in out.chunks_exact_mut(LANES * depth * block).enumerate() {
        for r in 0..block.min(rows.saturating_sub(b * block)) {
            let row = &source[(b * block + r) * k..][..depth * LANES];
            for (t, group) in row.chunks_exact(LANES).enumerate() {
                for (j, &x) in group.iter().enumerate() {
                    panel[(j * depth + t) * block + r] = f64::from(x);
                }
            }
        }
    }
}

fn zeroed(len: usize) -> Result<Vec<f64>, Error> {
    let mut data = Vec::new();
    data.try_reserve_exact(len).map_err(|_| Error::Allocation)?;
    data.resize(len, 0.0);
    Ok(data)
}

fn panel(weights: &F32Weights, n: usize, k: usize) -> Result<&ExactPanel, Error> {
    if weights.exact.get().is_none() {
        let block = block();
        let mut data = zeroed(area(n.div_ceil(block) * block, k / LANES * LANES)?)?;
        pack_lanes(weights, n, k, &mut data);
        let _ = weights.exact.set(ExactPanel { data, n, k });
    }
    let panel = weights.exact.get().ok_or(Error::Allocation)?;
    if (panel.n, panel.k) != (n, k) {
        return Err(Error::Shape);
    }
    Ok(panel)
}

/// `out = input · wᵀ + bias` with the bits of the exact NEON f32 linear.
#[allow(clippy::too_many_arguments)]
pub(crate) fn linear(
    input: &[f32],
    rows: usize,
    weights: &F32Weights,
    n: usize,
    k: usize,
    bias: Option<&[f32]>,
    out: &mut [f32],
) -> Result<(), Error> {
    use rayon::prelude::*;
    if !available() {
        return Err(Error::UnsupportedBackend);
    }
    if input.len() != area(rows, k)? || weights.len() != area(n, k)? {
        return Err(Error::Shape);
    }
    validate_output(rows, n, bias, out)?;
    finite(input)?;
    if rows == 0 || n == 0 {
        return Ok(());
    }
    if k < LANES {
        return super::linear_f32_weights(
            input,
            rows,
            weights,
            n,
            k,
            bias,
            out,
            super::Backend::Neon,
        );
    }
    sme::za_free()?;
    let panel = panel(weights, n, k)?;
    let (block, depth, end) = (block(), k / LANES, k / LANES * LANES);
    let mut lhs = zeroed(area(rows.div_ceil(block) * block, end)?)?;
    pack_lanes(input, rows, k, &mut lhs);
    let lane_len = depth * block;
    out.par_chunks_mut(block * n)
        .zip(lhs.par_chunks(LANES * lane_len))
        .enumerate()
        .map(|(mb, (out, lhs))| {
            thread_local! {
                static SUMS: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
            }
            sme::za_free()?;
            SUMS.with(|sums| {
                let mut sums = sums.borrow_mut();
                let len = LANES * block * block;
                let missing = len.saturating_sub(sums.len());
                if missing > 0 {
                    sums.try_reserve_exact(missing)
                        .map_err(|_| Error::Allocation)?;
                    sums.resize(len, 0.0);
                }
                for nb in 0..n.div_ceil(block) {
                    let w = &panel.data[nb * LANES * lane_len..];
                    for j in 0..LANES {
                        unsafe {
                            vt_sme_f64_block(
                                lhs[j * lane_len..].as_ptr(),
                                w[j * lane_len..].as_ptr(),
                                depth,
                                sums[j * block * block..].as_mut_ptr(),
                            )
                        };
                    }
                    for i in 0..block.min(rows - mb * block) {
                        let row = mb * block + i;
                        for c in 0..block.min(n - nb * block) {
                            let col = nb * block + c;
                            let lanes: [f64; LANES] =
                                std::array::from_fn(|j| sums[(j * block + i) * block + c]);
                            let mut sum: f64 = lanes.iter().sum();
                            for q in end..k {
                                sum +=
                                    f64::from(input[row * k + q]) * f64::from(weights[col * k + q]);
                            }
                            let value = (sum + f64::from(bias.map_or(0.0, |b| b[col]))) as f32;
                            if !value.is_finite() {
                                return Err(Error::NonFinite);
                            }
                            out[i * n + col] = value;
                        }
                    }
                }
                Ok(())
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_linear_matches_neon_exact_bits() {
        if !available() {
            return;
        }
        let fill = |len: usize, seed: u32| -> Vec<f32> {
            let mut state = seed;
            (0..len)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((state >> 8) as f32 / 8_388_608.0 - 1.0) * 3.0
                })
                .collect()
        };
        for (rows, n, k) in [
            (1, 1, 1),
            (3, 5, 7),
            (17, 33, 64),
            (40, 70, 4096),
            (2, 16, 1027),
        ] {
            let input = fill(rows * k, 3);
            let weights = F32Weights::new(fill(n * k, 5)).unwrap();
            let bias = fill(n, 7);
            let mut expected = vec![0.0; rows * n];
            super::super::linear_f32_weights(
                &input,
                rows,
                &weights,
                n,
                k,
                Some(&bias),
                &mut expected,
                super::super::Backend::Neon,
            )
            .unwrap();
            let mut got = vec![0.0; rows * n];
            linear(&input, rows, &weights, n, k, Some(&bias), &mut got).unwrap();
            assert_eq!(
                got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                expected.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                "{rows}x{n}x{k}"
            );
        }
    }
}

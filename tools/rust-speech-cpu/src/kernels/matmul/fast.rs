use super::{area, finite, validate_output, Backend, Error, F32Tier, F32Weights};

pub(crate) const TILE_M: usize = 6;
const TILE_N: usize = 16;
const BLOCK_K: usize = 256;

pub(crate) struct PackedWeights {
    #[cfg_attr(
        not(any(target_arch = "x86_64", target_arch = "aarch64")),
        allow(dead_code)
    )]
    panel: Vec<f32>,
    n: usize,
    k: usize,
}

#[cfg(all(test, target_arch = "x86_64"))]
impl PackedWeights {
    pub(crate) fn panel(&self) -> &[f32] {
        &self.panel
    }
}

pub(crate) fn available(backend: Backend) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        matches!(
            backend,
            Backend::Auto | Backend::Avx2 | Backend::AvxVnni | Backend::Avx512VnniVl
        ) && std::is_x86_feature_detected!("avx2")
            && std::is_x86_feature_detected!("fma")
    }
    #[cfg(target_arch = "aarch64")]
    {
        matches!(
            backend,
            Backend::Auto | Backend::Neon | Backend::NeonDotprod | Backend::NeonI8mm
        )
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = backend;
        false
    }
}

fn pack(weights: &[f32], n: usize, k: usize) -> Result<PackedWeights, Error> {
    let columns = area(n.div_ceil(TILE_N), TILE_N)?;
    let len = area(columns, k)?;
    let mut panel = Vec::new();
    panel
        .try_reserve_exact(len)
        .map_err(|_| Error::Allocation)?;
    panel.resize(len, 0.0);
    let mut i = 0;
    for kk in (0..k).step_by(BLOCK_K) {
        for nn in (0..n).step_by(TILE_N) {
            for d in kk..(kk + BLOCK_K).min(k) {
                for j in 0..TILE_N.min(n - nn) {
                    panel[i + j] = weights[(nn + j) * k + d];
                }
                i += TILE_N;
            }
        }
    }
    Ok(PackedWeights { panel, n, k })
}

pub(crate) fn prepare(w: &F32Weights, n: usize, k: usize, tier: F32Tier) -> Result<(), Error> {
    if w.elements() != area(n, k)? {
        return Err(Error::Shape);
    }
    if tier == F32Tier::Sme2 {
        #[cfg(kleidiai_sme)]
        {
            if w.sme.get().is_none() {
                let _ = w.sme.set(super::sme::pack(w, n, k)?);
            }
            let panel = w.sme.get().ok_or(Error::Allocation)?;
            return if panel.shape() == (n, k) {
                Ok(())
            } else {
                Err(Error::Shape)
            };
        }
        #[cfg(not(kleidiai_sme))]
        return Err(Error::UnsupportedBackend);
    }
    if w.fast.get().is_none() {
        let _ = w.fast.set(pack(w, n, k)?);
    }
    let panel = w.fast.get().ok_or(Error::Allocation)?;
    if panel.n != n || panel.k != k {
        return Err(Error::Shape);
    }
    Ok(())
}

/// Rows one call should cover when callers split a GEMM across workers.
#[cfg(not(target_arch = "x86_64"))]
pub(crate) fn rows_per_call(tier: F32Tier) -> usize {
    match tier {
        F32Tier::Neon => TILE_M,
        #[cfg(kleidiai_sme)]
        F32Tier::Sme2 => super::sme::step(),
        #[cfg(not(kleidiai_sme))]
        F32Tier::Sme2 => TILE_M,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn linear(
    a: &[f32],
    m: usize,
    w: &F32Weights,
    n: usize,
    k: usize,
    bias: Option<&[f32]>,
    c: &mut [f32],
    backend: Backend,
    tier: F32Tier,
) -> Result<(), Error> {
    if a.len() != area(m, k)? || w.elements() != area(n, k)? {
        return Err(Error::Shape);
    }
    validate_output(m, n, bias, c)?;
    finite(a)?;
    if m == 0 || n == 0 {
        return Ok(());
    }
    if !available(backend) {
        return Err(Error::UnsupportedBackend);
    }
    if k == 0 {
        for row in c.chunks_exact_mut(n) {
            if let Some(bias) = bias {
                row.copy_from_slice(bias);
            } else {
                row.fill(0.0);
            }
        }
        return Ok(());
    }
    prepare(w, n, k, tier)?;
    match tier {
        #[cfg(kleidiai_sme)]
        F32Tier::Sme2 => {
            let panel = w.sme.get().ok_or(Error::Allocation)?;
            super::sme::gemm(a, m, panel, c)?;
        }
        _ => {
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            unsafe {
                let panel = w.fast.get().ok_or(Error::Allocation)?;
                gemm(a, m, panel, c);
            }
        }
    }
    if let Some(b) = bias {
        for row in c.chunks_exact_mut(n) {
            for (dst, shift) in row.iter_mut().zip(b) {
                *dst += shift;
            }
        }
    }
    finite(c)
}

/// `linear` without bias, restricted to the output columns `cols` and writing
/// them in place in the row-major `m` x `n` output at `c`. Each value is
/// computed exactly as `linear` computes it. The caller checks the input and
/// the output for non-finite values.
///
/// # Safety
/// `c` must be valid for `len` values (any `len` other than `m * n` is
/// refused), must not overlap `a` or the weights, and no other thread may
/// access the columns `cols` of the output during the call.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub(crate) unsafe fn linear_columns_in_place(
    a: &[f32],
    m: usize,
    w: &F32Weights,
    n: usize,
    k: usize,
    cols: std::ops::Range<usize>,
    c: *mut f32,
    len: usize,
    backend: Backend,
) -> Result<(), Error> {
    if a.len() != area(m, k)?
        || len != area(m, n)?
        || w.elements() != area(n, k)?
        || cols.start > cols.end
        || cols.end > n
        || !cols.start.is_multiple_of(TILE_N)
        || (cols.end != n && !cols.end.is_multiple_of(TILE_N))
    {
        return Err(Error::Shape);
    }
    if m == 0 || cols.is_empty() {
        return Ok(());
    }
    if !available(backend) {
        return Err(Error::UnsupportedBackend);
    }
    if k == 0 {
        for row in 0..m {
            // SAFETY: the caller hands this call columns `cols` of every row.
            unsafe { std::ptr::write_bytes(c.add(row * n + cols.start), 0, cols.len()) };
        }
        return Ok(());
    }
    prepare(w, n, k, F32Tier::Neon)?;
    #[cfg(target_arch = "x86_64")]
    {
        let panel = w.fast.get().ok_or(Error::Allocation)?;
        // SAFETY: as above; `gemm_columns` writes only columns `cols` of rows `0..m`.
        unsafe {
            gemm_columns(a, m, panel, cols, c);
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    return Err(Error::UnsupportedBackend);
    #[cfg(target_arch = "x86_64")]
    Ok(())
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
/// Writes columns `cols` of rows `0..m` of the row-major `m` x `n` output `c`.
unsafe fn gemm_columns(
    a: &[f32],
    m: usize,
    w: &PackedWeights,
    cols: std::ops::Range<usize>,
    c: *mut f32,
) {
    let PackedWeights { panel, n, k } = w;
    let (n, k) = (*n, *k);
    let tiles = n.div_ceil(TILE_N);
    for kk in (0..k).step_by(BLOCK_K) {
        let count = BLOCK_K.min(k - kk);
        let base = kk * tiles * TILE_N;
        for nn in cols.clone().step_by(TILE_N) {
            let width = TILE_N.min(n - nn);
            let b = panel.as_ptr().add(base + nn / TILE_N * count * TILE_N);
            for mm in (0..m).step_by(TILE_M) {
                let rows = TILE_M.min(m - mm);
                let lhs = std::array::from_fn(|r| a.as_ptr().add((mm + r.min(rows - 1)) * k + kk));
                let mut tail = [0.0; TILE_M * TILE_N];
                let dst = if width == TILE_N {
                    std::array::from_fn(|r| c.add((mm + r.min(rows - 1)) * n + nn))
                } else {
                    if kk != 0 {
                        for r in 0..rows {
                            let start = (mm + r) * n + nn;
                            std::ptr::copy_nonoverlapping(
                                c.add(start),
                                tail.as_mut_ptr().add(r * TILE_N),
                                width,
                            );
                        }
                    }
                    std::array::from_fn(|r| tail.as_mut_ptr().add(r.min(rows - 1) * TILE_N))
                };
                tile(lhs, b, count, dst, kk == 0);
                if width != TILE_N {
                    for r in 0..rows {
                        let start = (mm + r) * n + nn;
                        std::ptr::copy_nonoverlapping(
                            tail.as_ptr().add(r * TILE_N),
                            c.add(start),
                            width,
                        );
                    }
                }
            }
        }
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2,fma"))]
unsafe fn gemm(a: &[f32], m: usize, w: &PackedWeights, c: &mut [f32]) {
    let PackedWeights { panel, n, k } = w;
    let (n, k) = (*n, *k);
    let mut offset = 0;
    for kk in (0..k).step_by(BLOCK_K) {
        let count = BLOCK_K.min(k - kk);
        for nn in (0..n).step_by(TILE_N) {
            let cols = TILE_N.min(n - nn);
            let b = panel.as_ptr().add(offset);
            for mm in (0..m).step_by(TILE_M) {
                let rows = TILE_M.min(m - mm);
                let lhs = std::array::from_fn(|r| a.as_ptr().add((mm + r.min(rows - 1)) * k + kk));
                let mut tail = [0.0; TILE_M * TILE_N];
                let dst = if cols == TILE_N {
                    std::array::from_fn(|r| c.as_mut_ptr().add((mm + r.min(rows - 1)) * n + nn))
                } else {
                    if kk != 0 {
                        for r in 0..rows {
                            let start = (mm + r) * n + nn;
                            tail[r * TILE_N..r * TILE_N + cols]
                                .copy_from_slice(&c[start..start + cols]);
                        }
                    }
                    std::array::from_fn(|r| tail.as_mut_ptr().add(r.min(rows - 1) * TILE_N))
                };
                tile(lhs, b, count, dst, kk == 0);
                if cols != TILE_N {
                    for r in 0..rows {
                        let start = (mm + r) * n + nn;
                        c[start..start + cols]
                            .copy_from_slice(&tail[r * TILE_N..r * TILE_N + cols]);
                    }
                }
            }
            offset += count * TILE_N;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[inline]
unsafe fn tile(
    a: [*const f32; TILE_M],
    b: *const f32,
    k: usize,
    c: [*mut f32; TILE_M],
    first: bool,
) {
    use std::arch::x86_64::*;
    let mut accum = [[_mm256_setzero_ps(); 2]; TILE_M];
    if !first {
        for r in 0..TILE_M {
            accum[r] = [_mm256_loadu_ps(c[r]), _mm256_loadu_ps(c[r].add(8))];
        }
    }
    for i in 0..k {
        let w0 = _mm256_loadu_ps(b.add(i * TILE_N));
        let w1 = _mm256_loadu_ps(b.add(i * TILE_N + 8));
        for r in 0..TILE_M {
            let x = _mm256_broadcast_ss(&*a[r].add(i));
            accum[r][0] = _mm256_fmadd_ps(x, w0, accum[r][0]);
            accum[r][1] = _mm256_fmadd_ps(x, w1, accum[r][1]);
        }
    }
    for r in 0..TILE_M {
        _mm256_storeu_ps(c[r], accum[r][0]);
        _mm256_storeu_ps(c[r].add(8), accum[r][1]);
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn tile(
    a: [*const f32; TILE_M],
    b: *const f32,
    k: usize,
    c: [*mut f32; TILE_M],
    first: bool,
) {
    use std::arch::aarch64::*;
    let mut accum = [[vdupq_n_f32(0.0); 4]; TILE_M];
    if !first {
        for r in 0..TILE_M {
            accum[r] = std::array::from_fn(|j| vld1q_f32(c[r].add(4 * j)));
        }
    }
    for i in 0..k {
        let w: [float32x4_t; 4] = std::array::from_fn(|j| vld1q_f32(b.add(i * TILE_N + 4 * j)));
        for (row, lhs) in accum.iter_mut().zip(a) {
            let x = *lhs.add(i);
            for (acc, w) in row.iter_mut().zip(w) {
                *acc = vfmaq_n_f32(*acc, w, x);
            }
        }
    }
    for (row, dst) in accum.into_iter().zip(c) {
        for (j, acc) in row.into_iter().enumerate() {
            vst1q_f32(dst.add(4 * j), acc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_arch = "x86_64")]
    const FAST: Backend = Backend::Avx2;
    #[cfg(not(target_arch = "x86_64"))]
    const FAST: Backend = Backend::Neon;

    fn tiers() -> Vec<F32Tier> {
        let mut tiers = vec![F32Tier::Neon];
        if F32Tier::sme2_supported() {
            tiers.push(F32Tier::Sme2);
        }
        tiers
    }

    #[test]
    fn packed_dense_is_an_in_order_fma_chain_per_output() {
        if !available(FAST) {
            return;
        }
        for tier in tiers() {
            for (m, n, k) in [
                (1, 1, 1),
                (5, 17, 255),
                (6, 16, 256),
                (13, 35, 600),
                (33, 65, 129),
                (70, 80, 300),
            ] {
                let input: Vec<f32> = (0..m * k)
                    .map(|i| ((i * 37 % 101) as f32 - 50.0) / 7.0)
                    .collect();
                let values: Vec<f32> = (0..n * k)
                    .map(|i| ((i * 23 % 97) as f32 - 48.0) / 13.0)
                    .collect();
                let bias: Vec<_> = (0..n).map(|i| i as f32 / 3.0 - 2.0).collect();
                let w = F32Weights::new(values.clone()).unwrap();
                let mut actual = vec![f32::NAN; m * n];
                linear(&input, m, &w, n, k, Some(&bias), &mut actual, FAST, tier).unwrap();
                for r in 0..m {
                    for j in 0..n {
                        let chain = (0..k).fold(0.0_f32, |acc, d| {
                            input[r * k + d].mul_add(values[j * k + d], acc)
                        });
                        assert_eq!(
                            actual[r * n + j].to_bits(),
                            (chain + bias[j]).to_bits(),
                            "{tier:?} {m}x{n}x{k}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn packed_dense_preserves_bias_tails_and_reference_accuracy() {
        if !available(FAST) {
            return;
        }
        for tier in tiers() {
            for (m, n, k) in [(1, 1, 0), (1, 17, 7), (7, 32, 257), (13, 35, 513)] {
                let input: Vec<f32> = (0..m * k)
                    .map(|i| ((i * 13 % 97) as f32 - 48.0) / 32.0)
                    .collect();
                let w: Vec<f32> = (0..n * k)
                    .map(|i| ((i * 19 % 89) as f32 - 44.0) / 128.0)
                    .collect();
                let w = F32Weights::new(w).unwrap();
                let bias: Vec<_> = (0..n).map(|i| i as f32 / 64.0).collect();
                let mut reference = vec![0.0; m * n];
                let mut actual = vec![f32::NAN; m * n];
                super::super::linear_f32_weights(
                    &input,
                    m,
                    &w,
                    n,
                    k,
                    Some(&bias),
                    &mut reference,
                    FAST,
                )
                .unwrap();
                linear(&input, m, &w, n, k, Some(&bias), &mut actual, FAST, tier).unwrap();
                for (&reference, &actual) in reference.iter().zip(&actual) {
                    let delta = (actual - reference).abs();
                    assert!(delta <= 0.002 && delta / reference.abs().max(0.25) <= 0.002);
                }
                let hashes: Vec<_> = actual.iter().map(|x| x.to_bits()).collect();
                actual.fill(f32::NAN);
                linear(&input, m, &w, n, k, Some(&bias), &mut actual, FAST, tier).unwrap();
                assert!(actual.iter().map(|x| x.to_bits()).eq(hashes));
            }
        }
    }

    #[test]
    fn packed_pointwise_preserves_bias_and_spatial_row_order() {
        if !available(FAST) {
            return;
        }
        use crate::kernels::ops::{conv2d, Conv2d, Shape2d};
        let shape = Shape2d {
            time: 37,
            frequency: 16,
            channels: 256,
        };
        let rows = shape.time * shape.frequency;
        let input: Vec<_> = (0..rows * 256)
            .map(|i| (i * 13 % 97) as f32 / 96.0)
            .collect();
        let w: Vec<_> = (0..256 * 256)
            .map(|i| (i * 19 % 89) as f32 / 128.0 - 0.3)
            .collect();
        let w = F32Weights::new(w).unwrap();
        let bias: Vec<_> = (0..256).map(|i| i as f32 / 64.0 - 2.0).collect();
        let config = Conv2d {
            kernel: [1, 1],
            stride: [1, 1],
            padding: [[0; 2]; 2],
        };
        let reference = conv2d(&input, shape, &w, Some(&bias), 256, config).unwrap();
        for tier in tiers() {
            let mut actual = vec![0.0; input.len()];
            linear(
                &input,
                rows,
                &w,
                256,
                256,
                Some(&bias),
                &mut actual,
                FAST,
                tier,
            )
            .unwrap();
            for (&reference, &actual) in reference.iter().zip(&actual) {
                let delta = (actual - reference).abs();
                assert!(delta <= 0.002 && delta / reference.abs().max(0.25) <= 0.002);
            }
        }
    }
}

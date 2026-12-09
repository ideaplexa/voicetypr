use super::{area, finite, validate_output, Backend, Error};

const TILE_N: usize = 8;
pub(crate) const TILE_M: usize = 6;
const MAX_K: usize = 4096;

pub(crate) struct AffineWeights {
    packed: Vec<i8>,
    scales: Vec<f32>,
    zero_points: Vec<i32>,
    sums: Vec<i32>,
    n: usize,
    k: usize,
    pairs: usize,
}

pub(crate) struct AffineActivations {
    pairs: Vec<u32>,
    scales: Vec<f32>,
    zero_points: Vec<i32>,
    sums: Vec<i32>,
    rows: usize,
    k: usize,
}

fn validate_k(k: usize) -> Result<(), Error> {
    if k == 0 || k > MAX_K {
        return Err(Error::Shape);
    }
    Ok(())
}

fn alloc<T: Clone>(count: usize, initial: T) -> Result<Vec<T>, Error> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(count)
        .map_err(|_| Error::Allocation)?;
    buffer.resize(count, initial);
    Ok(buffer)
}

impl AffineWeights {
    pub(crate) fn pack(
        values: &[u8],
        scales: &[f32],
        zero_points: &[u8],
        k: usize,
    ) -> Result<Self, Error> {
        validate_k(k)?;
        let n = scales.len();
        if n == 0 || values.len() != area(n, k)? || zero_points.len() != n {
            return Err(Error::Shape);
        }
        finite(scales)?;
        if scales.iter().any(|&s| s <= 0.0) {
            return Err(Error::InvalidScale);
        }
        let pairs = k.div_ceil(2);
        let mut packed = alloc(area(area(n.div_ceil(TILE_N), pairs)?, TILE_N * 2)?, 0i8)?;
        let mut sums = alloc(n, 0i32)?;
        for (ni, row) in values.chunks_exact(k).enumerate() {
            let column = ((ni / TILE_N) * pairs * TILE_N + ni % TILE_N) * 2;
            for (ki, &v) in row.iter().enumerate() {
                let signed = (v ^ 128) as i8;
                sums[ni] += i32::from(signed);
                packed[column + ki / 2 * TILE_N * 2 + ki % 2] = signed;
            }
        }
        let mut stored_scales = alloc(n, 0.0)?;
        stored_scales.copy_from_slice(scales);
        let mut stored_zero_points = alloc(n, 0)?;
        for (z, &original) in stored_zero_points.iter_mut().zip(zero_points) {
            *z = i32::from(original) - 128;
        }
        Ok(Self {
            packed,
            scales: stored_scales,
            zero_points: stored_zero_points,
            sums,
            n,
            k,
            pairs,
        })
    }

    pub(crate) fn rows(&self) -> usize {
        self.n
    }
    pub(crate) fn cols(&self) -> usize {
        self.k
    }
}

impl AffineActivations {
    pub(crate) fn quantize(
        input: &[f32],
        rows: usize,
        k: usize,
        per_frame: bool,
    ) -> Result<Self, Error> {
        validate_k(k)?;
        if rows == 0 || input.len() != area(rows, k)? {
            return Err(Error::Shape);
        }
        finite(input)?;
        let pairs = k.div_ceil(2);
        let mut packed = alloc(area(rows, pairs)?, 0u32)?;
        let mut scales = alloc(rows, 0.0)?;
        let mut zero_points = alloc(rows, 0)?;
        let mut sums = alloc(rows, 0)?;
        let shared = if per_frame {
            None
        } else {
            Some(quant_params(input)?)
        };
        for (mi, row) in input.chunks_exact(k).enumerate() {
            let (scale, zp) = match shared {
                Some(pair) => pair,
                None => quant_params(row)?,
            };
            scales[mi] = scale;
            zero_points[mi] = zp;
            for (ki, &v) in row.iter().enumerate() {
                let q = ((v / scale)
                    .clamp(-zp as f32, (255 - zp) as f32)
                    .round_ties_even() as i32
                    + zp) as u32;
                packed[mi * pairs + ki / 2] |= q << (16 * (ki % 2));
                sums[mi] += q as i32;
            }
        }
        Ok(Self {
            pairs: packed,
            scales,
            zero_points,
            sums,
            rows,
            k,
        })
    }
}

fn quant_params(input: &[f32]) -> Result<(f32, i32), Error> {
    let (lo, hi) = input
        .iter()
        .fold((0.0_f32, 0.0_f32), |(lo, hi), &x| (lo.min(x), hi.max(x)));
    let scale = if lo == hi { 1.0 } else { (hi - lo) / 255.0 };
    if !scale.is_finite() || scale <= 0.0 {
        return Err(Error::InvalidScale);
    }
    Ok((
        scale,
        (-lo / scale).clamp(0.0, 255.0).round_ties_even() as i32,
    ))
}

pub(crate) fn uses_avx2(backend: Backend) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        matches!(backend, Backend::Avx2 | Backend::AvxVnni) && std::is_x86_feature_detected!("avx2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = backend;
        false
    }
}

pub(crate) fn linear_affine_widened(
    a: &AffineActivations,
    w: &AffineWeights,
    rows: std::ops::Range<usize>,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    if a.k != w.k || rows.start > rows.end || rows.end > a.rows {
        return Err(Error::Shape);
    }
    validate_output(rows.len(), w.n, bias, out)?;
    #[cfg(target_arch = "x86_64")]
    let use_avx2 = uses_avx2(backend);
    #[cfg(not(target_arch = "x86_64"))]
    let _ = backend;
    for ni in (0..w.n).step_by(TILE_N) {
        let start = ni * w.pairs * 2;
        let weights = &w.packed[start..start + w.pairs * TILE_N * 2];
        let nc = (w.n - ni).min(TILE_N);
        for mi in (rows.start..rows.end).step_by(TILE_M) {
            let mc = (rows.end - mi).min(TILE_M);
            let activations = &a.pairs[mi * w.pairs..(mi + mc) * w.pairs];
            #[cfg(target_arch = "x86_64")]
            let dots = if use_avx2 {
                unsafe { x86_tile(activations, weights, w.pairs, mc) }
            } else {
                scalar_tile(activations, weights, w.pairs, mc)
            };
            #[cfg(not(target_arch = "x86_64"))]
            let dots = scalar_tile(activations, weights, w.pairs, mc);
            for (m, dots) in dots.iter().take(mc).enumerate() {
                let row = mi + m;
                let za = a.zero_points[row];
                for (n, &raw) in dots.iter().take(nc).enumerate() {
                    let col = ni + n;
                    let zw = w.zero_points[col];
                    let dot = raw - a.sums[row] * zw - za * w.sums[col] + (w.k as i32) * za * zw;
                    let value =
                        (f64::from(dot) * f64::from(a.scales[row]) * f64::from(w.scales[col])
                            + f64::from(bias.map_or(0.0, |b| b[col])))
                            as f32;
                    if !value.is_finite() {
                        return Err(Error::NonFinite);
                    }
                    out[(row - rows.start) * w.n + col] = value;
                }
            }
        }
    }
    Ok(())
}

fn scalar_tile(a: &[u32], w: &[i8], pairs: usize, rows: usize) -> [[i32; TILE_N]; TILE_M] {
    let mut out = [[0; TILE_N]; TILE_M];
    for (m, row) in out.iter_mut().take(rows).enumerate() {
        for k in 0..pairs {
            let pair = a[m * pairs + k];
            let lo = (pair & 255) as i32;
            let hi = (pair >> 16) as i32;
            for (n, dot) in row.iter_mut().enumerate() {
                let p = (k * TILE_N + n) * 2;
                *dot += lo * i32::from(w[p]) + hi * i32::from(w[p + 1]);
            }
        }
    }
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn x86_tile(a: &[u32], w: &[i8], pairs: usize, rows: usize) -> [[i32; TILE_N]; TILE_M] {
    match rows {
        1 => unsafe { x86_rows::<1>(a, w, pairs) },
        2 => unsafe { x86_rows::<2>(a, w, pairs) },
        3 => unsafe { x86_rows::<3>(a, w, pairs) },
        4 => unsafe { x86_rows::<4>(a, w, pairs) },
        5 => unsafe { x86_rows::<5>(a, w, pairs) },
        6 => unsafe { x86_rows::<6>(a, w, pairs) },
        _ => unreachable!(),
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn x86_rows<const M: usize>(a: &[u32], w: &[i8], pairs: usize) -> [[i32; TILE_N]; TILE_M] {
    use std::arch::x86_64::*;

    let z = _mm256_setzero_si256();
    let mut acc = [z; M];
    for k in 0..pairs {
        let bytes = _mm_loadu_si128(w.as_ptr().add(k * TILE_N * 2).cast());
        let weight = _mm256_cvtepi8_epi16(bytes);
        for (m, dst) in acc.iter_mut().enumerate() {
            let pair = *a.get_unchecked(m * pairs + k);
            let words = _mm256_set1_epi32(pair as i32);
            *dst = _mm256_add_epi32(*dst, _mm256_madd_epi16(words, weight));
        }
    }
    let mut out = [[0; TILE_N]; TILE_M];
    for (dst, acc) in out.iter_mut().zip(acc) {
        _mm256_storeu_si256(dst.as_mut_ptr().cast(), acc);
    }
    out
}

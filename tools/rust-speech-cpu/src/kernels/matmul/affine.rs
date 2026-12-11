use super::{area, finite, validate_output, Backend, Error};

const TILE_N: usize = 16;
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
    k4: bool,
    midpoint: u8,
}

pub(crate) struct AffineActivations {
    pairs: Vec<u32>,
    scales: Vec<f32>,
    zero_points: Vec<i32>,
    sums: Vec<i32>,
    rows: usize,
    k: usize,
    k4: bool,
    max_code: i32,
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
    #[cfg(test)]
    pub(crate) fn pack(
        values: &[u8],
        scales: &[f32],
        zero_points: &[u8],
        k: usize,
    ) -> Result<Self, Error> {
        Self::pack_range(values, scales, zero_points, k, 128, false)
    }

    pub(crate) fn pack_range(
        values: &[u8],
        scales: &[f32],
        zero_points: &[u8],
        k: usize,
        midpoint: u8,
        k4: bool,
    ) -> Result<Self, Error> {
        validate_k(k)?;
        let n = scales.len();
        if n == 0
            || values.len() != area(n, k)?
            || zero_points.len() != n
            || !matches!(midpoint, 64 | 128)
            || (k4 && !k.is_multiple_of(4))
            || (midpoint == 64 && values.iter().chain(zero_points).any(|&v| v > 127))
        {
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
                let signed = v.wrapping_sub(midpoint) as i8;
                sums[ni] += i32::from(signed);
                let offset = if k4 {
                    (ni / TILE_N) * k * TILE_N + ki / 4 * TILE_N * 4 + ni % TILE_N * 4 + ki % 4
                } else {
                    column + ki / 2 * TILE_N * 2 + ki % 2
                };
                packed[offset] = signed;
            }
        }
        let mut stored_scales = alloc(n, 0.0)?;
        stored_scales.copy_from_slice(scales);
        let mut stored_zero_points = alloc(n, 0)?;
        for (z, &original) in stored_zero_points.iter_mut().zip(zero_points) {
            *z = i32::from(original) - i32::from(midpoint);
        }
        Ok(Self {
            packed,
            scales: stored_scales,
            zero_points: stored_zero_points,
            sums,
            n,
            k,
            pairs,
            k4,
            midpoint,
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
    #[cfg(test)]
    pub(crate) fn quantize(
        input: &[f32],
        rows: usize,
        k: usize,
        per_frame: bool,
        backend: Backend,
    ) -> Result<Self, Error> {
        Self::quantize_range(input, rows, k, per_frame, backend, 255, false)
    }

    pub(crate) fn quantize_range(
        input: &[f32],
        rows: usize,
        k: usize,
        per_frame: bool,
        backend: Backend,
        max_code: i32,
        k4: bool,
    ) -> Result<Self, Error> {
        validate_k(k)?;
        if rows == 0 || input.len() != area(rows, k)? || (k4 && !k.is_multiple_of(4)) {
            return Err(Error::Shape);
        }
        #[cfg(target_arch = "x86_64")]
        if uses_avx2(backend) {
            return unsafe { quantize_x86(input, rows, k, per_frame, max_code, k4) };
        }
        #[cfg(not(target_arch = "x86_64"))]
        let _ = backend;
        if k4 {
            return Err(Error::UnsupportedBackend);
        }
        Self::quantize_scalar(input, rows, k, per_frame, max_code)
    }

    fn quantize_scalar(
        input: &[f32],
        rows: usize,
        k: usize,
        per_frame: bool,
        max_code: i32,
    ) -> Result<Self, Error> {
        finite(input)?;
        let pairs = k.div_ceil(2);
        let mut packed = alloc(area(rows, pairs)?, 0u32)?;
        let mut scales = alloc(rows, 0.0)?;
        let mut zero_points = alloc(rows, 0)?;
        let mut sums = alloc(rows, 0)?;
        let shared = if per_frame {
            None
        } else {
            Some(quant_params(input, max_code)?)
        };
        for (mi, row) in input.chunks_exact(k).enumerate() {
            let (scale, zp) = match shared {
                Some(pair) => pair,
                None => quant_params(row, max_code)?,
            };
            scales[mi] = scale;
            zero_points[mi] = zp;
            for (ki, &v) in row.iter().enumerate() {
                let q = ((v / scale)
                    .clamp(-zp as f32, (max_code - zp) as f32)
                    .round_ties_even() as i32
                    + zp) as u32;
                packed[panel_pair(mi, ki / 2, rows, pairs)] |= q << (16 * (ki % 2));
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
            k4: false,
            max_code,
        })
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn quantize_x86(
    input: &[f32],
    rows: usize,
    k: usize,
    per_frame: bool,
    max_code: i32,
    k4: bool,
) -> Result<AffineActivations, Error> {
    if per_frame {
        finite(input)?;
    }
    let shared = if per_frame {
        None
    } else {
        let (lo, hi) = extrema_x86::<true>(input)?;
        Some(params_from_extrema(lo, hi, max_code)?)
    };
    pack_x86(input, rows, k, shared, max_code, k4)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn pack_x86(
    input: &[f32],
    rows: usize,
    k: usize,
    shared: Option<(f32, i32)>,
    max_code: i32,
    k4: bool,
) -> Result<AffineActivations, Error> {
    use std::arch::x86_64::*;
    let pairs = if k4 { k / 4 } else { k.div_ceil(2) };
    let mut packed = alloc(area(rows, pairs)?, 0u32)?;
    let mut scales = alloc(rows, 0.0)?;
    let mut zero_points = alloc(rows, 0)?;
    let mut sums = alloc(rows, 0)?;
    for (row, values) in input.chunks_exact(k).enumerate() {
        let (scale, zp) = match shared {
            Some(v) => v,
            None => {
                let (lo, hi) = extrema_x86::<false>(values)?;
                params_from_extrema(lo, hi, max_code)?
            }
        };
        scales[row] = scale;
        zero_points[row] = zp;
        let first = row / TILE_M * TILE_M;
        let count = (rows - first).min(TILE_M);
        let mut dst = packed.as_mut_ptr().add(first * pairs + row - first);
        let div = _mm256_set1_ps(scale);
        let lo = _mm256_set1_ps(-zp as f32);
        let hi = _mm256_set1_ps((max_code - zp) as f32);
        let zero = _mm256_set1_epi32(zp);
        let mut sum = _mm256_setzero_si256();
        let end = k / 8 * 8;
        for i in (0..end).step_by(8) {
            let f = _mm256_loadu_ps(values.as_ptr().add(i));
            let clamped = _mm256_min_ps(hi, _mm256_max_ps(lo, _mm256_div_ps(f, div)));
            let rounded =
                _mm256_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(clamped);
            let q = _mm256_add_epi32(_mm256_cvttps_epi32(rounded), zero);
            sum = _mm256_add_epi32(sum, q);
            let words =
                _mm_packus_epi32(_mm256_castsi256_si128(q), _mm256_extracti128_si256::<1>(q));
            if k4 {
                let bytes = _mm_packus_epi16(words, words);
                *dst = _mm_extract_epi32::<0>(bytes) as u32;
                *dst.add(count) = _mm_extract_epi32::<1>(bytes) as u32;
            } else {
                *dst = _mm_extract_epi32::<0>(words) as u32;
                *dst.add(count) = _mm_extract_epi32::<1>(words) as u32;
                *dst.add(2 * count) = _mm_extract_epi32::<2>(words) as u32;
                *dst.add(3 * count) = _mm_extract_epi32::<3>(words) as u32;
            }
            if i + 8 < k {
                dst = dst.add(if k4 { 2 * count } else { 4 * count });
            }
        }
        let mut sum8 = [0; 8];
        _mm256_storeu_si256(sum8.as_mut_ptr().cast(), sum);
        sums[row] = sum8.iter().sum();
        for i in end..k {
            let q = ((values[i] / scale)
                .clamp(-zp as f32, (max_code - zp) as f32)
                .round_ties_even() as i32
                + zp) as u32;
            if k4 {
                packed[panel_pair(row, i / 4, rows, pairs)] |= q << (8 * (i % 4));
            } else {
                packed[panel_pair(row, i / 2, rows, pairs)] |= q << (16 * (i % 2));
            }
            sums[row] += q as i32;
        }
    }
    Ok(AffineActivations {
        pairs: packed,
        scales,
        zero_points,
        sums,
        rows,
        k,
        k4,
        max_code,
    })
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn extrema_x86<const CHECK_FINITE: bool>(input: &[f32]) -> Result<(f32, f32), Error> {
    use std::arch::x86_64::*;
    let z = _mm256_setzero_ps();
    let mut lo = z;
    let mut hi = z;
    let mask = _mm256_set1_epi32(i32::MAX);
    let maximum = _mm256_set1_epi32(f32::MAX.to_bits() as i32);
    let mut chunks = input.chunks_exact(8);
    for chunk in &mut chunks {
        let v = _mm256_loadu_ps(chunk.as_ptr());
        if CHECK_FINITE {
            let abs = _mm256_and_si256(_mm256_castps_si256(v), mask);
            if _mm256_movemask_epi8(_mm256_cmpgt_epi32(abs, maximum)) != 0 {
                return Err(Error::NonFinite);
            }
        }
        lo = _mm256_min_ps(lo, v);
        hi = _mm256_max_ps(hi, v);
    }
    let mut lows = [0.0; 8];
    let mut highs = [0.0; 8];
    _mm256_storeu_ps(lows.as_mut_ptr(), lo);
    _mm256_storeu_ps(highs.as_mut_ptr(), hi);
    let mut lower = lows.into_iter().fold(0.0_f32, f32::min);
    let mut upper = highs.into_iter().fold(0.0_f32, f32::max);
    for &v in chunks.remainder() {
        if CHECK_FINITE && !v.is_finite() {
            return Err(Error::NonFinite);
        }
        lower = lower.min(v);
        upper = upper.max(v);
    }
    Ok((lower, upper))
}

pub(crate) fn params_from_extrema(
    lower: f32,
    upper: f32,
    max_code: i32,
) -> Result<(f32, i32), Error> {
    let scale = if lower == upper {
        1.0
    } else {
        (upper - lower) / max_code as f32
    };
    if !scale.is_finite() || scale <= 0.0 {
        return Err(Error::InvalidScale);
    }
    Ok((
        scale,
        (-lower / scale)
            .clamp(0.0, max_code as f32)
            .round_ties_even() as i32,
    ))
}

pub(crate) fn quantize_shared_chunks(
    input: &[f32],
    rows: usize,
    k: usize,
    chunk_rows: usize,
    backend: Backend,
    max_code: i32,
    k4: bool,
) -> Result<Vec<AffineActivations>, Error> {
    #[cfg(target_arch = "x86_64")]
    use rayon::prelude::*;
    validate_k(k)?;
    if rows == 0
        || input.len() != area(rows, k)?
        || chunk_rows == 0
        || !chunk_rows.is_multiple_of(TILE_M)
        || (k4 && !k.is_multiple_of(4))
    {
        return Err(Error::Shape);
    }
    #[cfg(target_arch = "x86_64")]
    if uses_avx2(backend) {
        let chunk = area(chunk_rows, k)?;
        let (lo, hi) =
            crate::handoff_trace::region(crate::handoff_trace::Site::QuantizeExtrema, || {
                input
                    .par_chunks(chunk)
                    .map(|part| crate::handoff_trace::task(|| unsafe { extrema_x86::<true>(part) }))
                    .try_reduce(|| (0.0, 0.0), |a, b| Ok((a.0.min(b.0), a.1.max(b.1))))
            })?;
        let params = params_from_extrema(lo, hi, max_code)?;
        return crate::handoff_trace::region(crate::handoff_trace::Site::QuantizePack, || {
            input
                .par_chunks(chunk)
                .map(|part| {
                    crate::handoff_trace::task(|| unsafe {
                        pack_x86(part, part.len() / k, k, Some(params), max_code, k4)
                    })
                })
                .collect()
        });
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = (backend, max_code);
    Err(Error::UnsupportedBackend)
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn shared_extrema(input: &[f32]) -> Result<(f32, f32), Error> {
    if !std::is_x86_feature_detected!("avx2") {
        return Err(Error::UnsupportedBackend);
    }
    unsafe { extrema_x86::<true>(input) }
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn quantize_fixed_chunk(
    input: &[f32],
    k: usize,
    params: (f32, i32),
    max_code: i32,
    k4: bool,
) -> Result<AffineActivations, Error> {
    validate_k(k)?;
    if !std::is_x86_feature_detected!("avx2") {
        return Err(Error::UnsupportedBackend);
    }
    if input.is_empty() || !input.len().is_multiple_of(k) || (k4 && !k.is_multiple_of(4)) {
        return Err(Error::Shape);
    }
    unsafe { pack_x86(input, input.len() / k, k, Some(params), max_code, k4) }
}

fn panel_pair(row: usize, k_pair: usize, rows: usize, pairs: usize) -> usize {
    let first = row / TILE_M * TILE_M;
    let count = (rows - first).min(TILE_M);
    first * pairs + k_pair * count + row - first
}

fn quant_params(input: &[f32], max_code: i32) -> Result<(f32, i32), Error> {
    let (lo, hi) = input
        .iter()
        .fold((0.0_f32, 0.0_f32), |(lo, hi), &x| (lo.min(x), hi.max(x)));
    params_from_extrema(lo, hi, max_code)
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
    linear_affine_columns(a, w, rows, 0..w.n, bias, out, backend)
}

pub(crate) fn linear_affine_columns(
    a: &AffineActivations,
    w: &AffineWeights,
    rows: std::ops::Range<usize>,
    cols: std::ops::Range<usize>,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    linear_affine(a, w, (rows, cols), bias, out, backend, K4Dot::active())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum K4Dot {
    Avx2,
    AvxVnni,
    Avx512VnniVl,
}

static K4_DOT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

impl K4Dot {
    const ALL: [Self; 3] = [Self::Avx2, Self::AvxVnni, Self::Avx512VnniVl];

    pub(crate) fn supported(self) -> bool {
        #[cfg(target_arch = "x86_64")]
        {
            let avx2 = std::is_x86_feature_detected!("avx2");
            match self {
                Self::Avx2 => avx2,
                Self::AvxVnni => avx2 && std::is_x86_feature_detected!("avxvnni"),
                Self::Avx512VnniVl => {
                    avx2 && std::is_x86_feature_detected!("avx512f")
                        && std::is_x86_feature_detected!("avx512vl")
                        && std::is_x86_feature_detected!("avx512vnni")
                }
            }
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = self;
            false
        }
    }

    fn detect() -> Self {
        [Self::Avx512VnniVl, Self::AvxVnni]
            .into_iter()
            .find(|tier| tier.supported())
            .unwrap_or(Self::Avx2)
    }

    pub(crate) fn active() -> Self {
        use std::sync::atomic::Ordering::Relaxed;
        match K4_DOT.load(Relaxed) {
            0 => {
                let tier = Self::detect();
                let _ = K4_DOT.compare_exchange(0, tier as u8 + 1, Relaxed, Relaxed);
                Self::ALL[usize::from(K4_DOT.load(Relaxed) - 1)]
            }
            stored => Self::ALL[usize::from(stored - 1)],
        }
    }

    #[cfg(feature = "test-fixtures")]
    pub(crate) fn force(self) -> Result<(), Error> {
        if !self.supported() {
            return Err(Error::UnsupportedBackend);
        }
        K4_DOT.store(self as u8 + 1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
}

fn linear_affine(
    a: &AffineActivations,
    w: &AffineWeights,
    (rows, cols): (std::ops::Range<usize>, std::ops::Range<usize>),
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
    k4_dot: K4Dot,
) -> Result<(), Error> {
    if cols.start >= cols.end
        || cols.end > w.n
        || !cols.start.is_multiple_of(TILE_N)
        || (cols.end != w.n && !cols.end.is_multiple_of(TILE_N))
        || bias.is_some_and(|b| b.len() != w.n)
    {
        return Err(Error::Shape);
    }
    let width = cols.len();
    if a.k != w.k
        || a.k4 != w.k4
        || (w.k4 && w.midpoint != 64 && a.max_code != 127)
        || rows.start > rows.end
        || rows.end > a.rows
        || (rows.start != rows.end
            && (!rows.start.is_multiple_of(TILE_M)
                || (rows.end != a.rows && !rows.end.is_multiple_of(TILE_M))))
    {
        return Err(Error::Shape);
    }
    validate_output(rows.len(), width, None, out)?;
    if let Some(b) = bias {
        finite(b)?;
    }
    #[cfg(target_arch = "x86_64")]
    let use_avx2 = uses_avx2(backend);
    #[cfg(not(target_arch = "x86_64"))]
    let _ = (backend, k4_dot);
    if w.k4 && !uses_avx2(backend) {
        return Err(Error::UnsupportedBackend);
    }
    let groups = if w.k4 { w.k / 4 } else { w.pairs };
    for ni in cols.clone().step_by(TILE_N) {
        let start = ni * w.pairs * 2;
        let weights = &w.packed[start..start + w.pairs * TILE_N * 2];
        let nc = (cols.end - ni).min(TILE_N);
        for mi in (rows.start..rows.end).step_by(TILE_M) {
            let mc = (rows.end - mi).min(TILE_M);
            let activations = &a.pairs[mi * groups..(mi + mc) * groups];
            #[cfg(target_arch = "x86_64")]
            let dots = if w.k4 {
                unsafe { k4_dot.tile(activations, weights, groups, mc) }
            } else if use_avx2 {
                unsafe { x86_tile(activations, weights, w.pairs, mc) }
            } else {
                scalar_tile(activations, weights, w.pairs, mc)
            };
            #[cfg(not(target_arch = "x86_64"))]
            let dots = scalar_tile(activations, weights, w.pairs, mc);
            for (m, dots) in dots.iter().take(mc).enumerate() {
                let row = mi + m;
                let za = a.zero_points[row];
                #[cfg(target_arch = "x86_64")]
                if use_avx2 && nc == TILE_N {
                    let output = &mut out[(row - rows.start) * width + ni - cols.start..][..TILE_N];
                    let b = bias.map(|b| &b[ni..ni + TILE_N]);
                    if !unsafe { x86_epilogue(a, w, row, ni, dots, b, output) } {
                        return Err(Error::NonFinite);
                    }
                    continue;
                }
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
                    out[(row - rows.start) * width + col - cols.start] = value;
                }
            }
        }
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
impl K4Dot {
    unsafe fn tile(
        self,
        a: &[u32],
        w: &[i8],
        groups: usize,
        rows: usize,
    ) -> [[i32; TILE_N]; TILE_M] {
        let mut out = [[0; TILE_N]; TILE_M];
        match self {
            Self::Avx2 => return x86_tile_k4(a, w, groups, rows),
            Self::AvxVnni => avx_vnni_k4(a, w, groups, rows, &mut out),
            Self::Avx512VnniVl => avx512_vnni_vl_k4(a, w, groups, rows, &mut out),
        }
        out
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn x86_epilogue(
    a: &AffineActivations,
    w: &AffineWeights,
    row: usize,
    col: usize,
    dots: &[i32; TILE_N],
    bias: Option<&[f32]>,
    out: &mut [f32],
) -> bool {
    use std::arch::x86_64::*;
    let za = _mm_set1_epi32(a.zero_points[row]);
    let affine = _mm_set1_epi32(w.k as i32 * a.zero_points[row] - a.sums[row]);
    let scale_a = _mm256_set1_pd(f64::from(a.scales[row]));
    let finite = _mm_set1_ps(f32::MAX);
    let magnitude = _mm_castsi128_ps(_mm_set1_epi32(i32::MAX));
    for i in (0..TILE_N).step_by(4) {
        let raw = _mm_loadu_si128(dots.as_ptr().add(i).cast());
        let zw = _mm_loadu_si128(w.zero_points.as_ptr().add(col + i).cast());
        let sum = _mm_loadu_si128(w.sums.as_ptr().add(col + i).cast());
        let fixed = _mm_add_epi32(
            _mm_sub_epi32(raw, _mm_mullo_epi32(za, sum)),
            _mm_mullo_epi32(affine, zw),
        );
        let scale_w = _mm256_cvtps_pd(_mm_loadu_ps(w.scales.as_ptr().add(col + i)));
        let bias =
            _mm256_cvtps_pd(bias.map_or(_mm_setzero_ps(), |b| _mm_loadu_ps(b.as_ptr().add(i))));
        let scaled = _mm256_mul_pd(_mm256_mul_pd(_mm256_cvtepi32_pd(fixed), scale_a), scale_w);
        let values = _mm256_cvtpd_ps(_mm256_add_pd(scaled, bias));
        if _mm_movemask_ps(_mm_cmple_ps(_mm_and_ps(values, magnitude), finite)) != 15 {
            return false;
        }
        _mm_storeu_ps(out.as_mut_ptr().add(i), values);
    }
    true
}

fn scalar_tile(a: &[u32], w: &[i8], pairs: usize, rows: usize) -> [[i32; TILE_N]; TILE_M] {
    let mut out = [[0; TILE_N]; TILE_M];
    for (m, row) in out.iter_mut().take(rows).enumerate() {
        for k in 0..pairs {
            let pair = a[k * rows + m];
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
    let mut acc = [[z; 2]; M];
    for k in 0..pairs {
        let panel = w.as_ptr().add(k * TILE_N * 2);
        let lo = _mm256_cvtepi8_epi16(_mm_loadu_si128(panel.cast()));
        let hi = _mm256_cvtepi8_epi16(_mm_loadu_si128(panel.add(16).cast()));
        for (m, dst) in acc.iter_mut().enumerate() {
            let pair = *a.get_unchecked(k * M + m);
            let words = _mm256_set1_epi32(pair as i32);
            dst[0] = _mm256_add_epi32(dst[0], _mm256_madd_epi16(words, lo));
            dst[1] = _mm256_add_epi32(dst[1], _mm256_madd_epi16(words, hi));
        }
    }
    let mut out = [[0; TILE_N]; TILE_M];
    for (dst, acc) in out.iter_mut().zip(acc) {
        _mm256_storeu_si256(dst.as_mut_ptr().cast(), acc[0]);
        _mm256_storeu_si256(dst.as_mut_ptr().add(8).cast(), acc[1]);
    }
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn x86_tile_k4(a: &[u32], w: &[i8], groups: usize, rows: usize) -> [[i32; TILE_N]; TILE_M] {
    match rows {
        1 => unsafe { x86_rows_k4::<1>(a, w, groups) },
        2 => unsafe { x86_rows_k4::<2>(a, w, groups) },
        3 => unsafe { x86_rows_k4::<3>(a, w, groups) },
        4 => unsafe { x86_rows_k4::<4>(a, w, groups) },
        5 => unsafe { x86_rows_k4::<5>(a, w, groups) },
        6 => unsafe { x86_rows_k4::<6>(a, w, groups) },
        _ => unreachable!(),
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn x86_rows_k4<const M: usize>(
    a: &[u32],
    w: &[i8],
    groups: usize,
) -> [[i32; TILE_N]; TILE_M] {
    use std::arch::x86_64::*;

    let z = _mm256_setzero_si256();
    let one = _mm256_set1_epi16(1);
    let mut acc = [[z; 2]; M];
    for k in 0..groups {
        let panel = w.as_ptr().add(k * TILE_N * 4);
        let lo = _mm256_loadu_si256(panel.cast());
        let hi = _mm256_loadu_si256(panel.add(32).cast());
        for (m, dst) in acc.iter_mut().enumerate() {
            let bytes = _mm256_set1_epi32(*a.get_unchecked(k * M + m) as i32);
            dst[0] = _mm256_add_epi32(
                dst[0],
                _mm256_madd_epi16(_mm256_maddubs_epi16(bytes, lo), one),
            );
            dst[1] = _mm256_add_epi32(
                dst[1],
                _mm256_madd_epi16(_mm256_maddubs_epi16(bytes, hi), one),
            );
        }
    }
    let mut out = [[0; TILE_N]; TILE_M];
    for (dst, acc) in out.iter_mut().zip(acc) {
        _mm256_storeu_si256(dst.as_mut_ptr().cast(), acc[0]);
        _mm256_storeu_si256(dst.as_mut_ptr().add(8).cast(), acc[1]);
    }
    out
}

#[cfg(target_arch = "x86_64")]
macro_rules! vnni_k4_tile {
    ($tile:ident, $rows:ident, $features:literal, $dot:ident) => {
        #[target_feature(enable = $features)]
        unsafe fn $tile(
            a: &[u32],
            w: &[i8],
            groups: usize,
            rows: usize,
            out: &mut [[i32; TILE_N]; TILE_M],
        ) {
            match rows {
                1 => $rows::<1>(a, w, groups, out),
                2 => $rows::<2>(a, w, groups, out),
                3 => $rows::<3>(a, w, groups, out),
                4 => $rows::<4>(a, w, groups, out),
                5 => $rows::<5>(a, w, groups, out),
                6 => $rows::<6>(a, w, groups, out),
                _ => unreachable!(),
            }
        }

        #[target_feature(enable = $features)]
        unsafe fn $rows<const M: usize>(
            a: &[u32],
            w: &[i8],
            groups: usize,
            out: &mut [[i32; TILE_N]; TILE_M],
        ) {
            use std::arch::x86_64::*;

            let z = _mm256_setzero_si256();
            let mut acc = [[z; 2]; M];
            for k in 0..groups {
                let panel = w.as_ptr().add(k * TILE_N * 4);
                let lo = _mm256_loadu_si256(panel.cast());
                let hi = _mm256_loadu_si256(panel.add(32).cast());
                for (m, dst) in acc.iter_mut().enumerate() {
                    let bytes = _mm256_set1_epi32(*a.get_unchecked(k * M + m) as i32);
                    dst[0] = $dot(dst[0], bytes, lo);
                    dst[1] = $dot(dst[1], bytes, hi);
                }
            }
            for (dst, acc) in out.iter_mut().zip(acc) {
                _mm256_storeu_si256(dst.as_mut_ptr().cast(), acc[0]);
                _mm256_storeu_si256(dst.as_mut_ptr().add(8).cast(), acc[1]);
            }
        }
    };
}

#[cfg(target_arch = "x86_64")]
vnni_k4_tile!(
    avx_vnni_k4,
    avx_vnni_rows,
    "avx2,avxvnni",
    _mm256_dpbusd_avx_epi32
);
#[cfg(target_arch = "x86_64")]
vnni_k4_tile!(
    avx512_vnni_vl_k4,
    avx512_vnni_vl_rows,
    "avx2,avx512f,avx512vl,avx512vnni",
    _mm256_dpbusd_epi32
);

#[cfg(test)]
mod exact_probe {
    use super::*;

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn vnni_k4_bitwise_matches_avx2_and_i64_oracle() {
        if !K4Dot::Avx2.supported() {
            return;
        }
        let tiers: Vec<_> = K4Dot::ALL.into_iter().filter(|t| t.supported()).collect();
        for (midpoint, max_code) in [(64u8, 255), (128, 127)] {
            let high = midpoint | (midpoint - 1);
            for m in [1, 2, 3, 4, 5, 6, 7, 13, 24] {
                for k in [4, 8, 12, 64, 1024, 4096] {
                    for n in [1, 15, 16, 17, 64] {
                        let weights: Vec<u8> = (0..n * k)
                            .map(|i| match (i / 4 + i / k) % 6 {
                                0 => 0,
                                1 => high,
                                2 => midpoint,
                                3 => [0, high][i % 2],
                                4 => high - 1,
                                _ => (i as u8 ^ (i / k) as u8) & high,
                            })
                            .collect();
                        let codes: Vec<i32> = (0..m * k)
                            .map(|i| match (i / 4 + i / k) % 6 {
                                0 => max_code,
                                1 => 0,
                                2 => [0, max_code][i % 2],
                                3 => max_code - 1,
                                4 => 1,
                                _ => (i as i32 * 7 + (i / k) as i32) & max_code,
                            })
                            .collect();
                        let source: Vec<f32> = codes.iter().map(|&c| c as f32).collect();
                        let scales: Vec<f32> =
                            (0..n).map(|i| [1.0e-39, 0.017, 3.0e4][i % 3]).collect();
                        let zero_points: Vec<u8> = (0..n).map(|i| (13 * i) as u8 & high).collect();
                        let w = AffineWeights::pack_range(
                            &weights,
                            &scales,
                            &zero_points,
                            k,
                            midpoint,
                            true,
                        )
                        .unwrap();
                        let a = unsafe { pack_x86(&source, m, k, Some((1.0, 0)), max_code, true) }
                            .unwrap();
                        for (row, sum) in a.sums.iter().enumerate() {
                            assert_eq!(*sum, codes[row * k..][..k].iter().sum::<i32>());
                        }
                        let groups = k / 4;
                        for tier in &tiers {
                            for ni in (0..n).step_by(TILE_N) {
                                let panel = &w.packed[ni * w.pairs * 2..][..w.pairs * TILE_N * 2];
                                for mi in (0..m).step_by(TILE_M) {
                                    let mc = (m - mi).min(TILE_M);
                                    let dots = unsafe {
                                        tier.tile(
                                            &a.pairs[mi * groups..(mi + mc) * groups],
                                            panel,
                                            groups,
                                            mc,
                                        )
                                    };
                                    for (r, row) in dots.iter().take(mc).enumerate() {
                                        for (c, &dot) in
                                            row.iter().take((n - ni).min(TILE_N)).enumerate()
                                        {
                                            let oracle: i64 = (0..k)
                                                .map(|x| {
                                                    i64::from(codes[(mi + r) * k + x])
                                                        * (i64::from(weights[(ni + c) * k + x])
                                                            - i64::from(midpoint))
                                                })
                                                .sum();
                                            assert_eq!(
                                                i64::from(dot),
                                                oracle,
                                                "{tier:?} m{m} k{k} n{n}"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        let bias: Vec<f32> = (0..n).map(|i| [0.084, -3.5e3, 0.0][i % 3]).collect();
                        let mut base = vec![0.0; m * n];
                        linear_affine(
                            &a,
                            &w,
                            (0..m, 0..n),
                            Some(&bias),
                            &mut base,
                            Backend::Avx2,
                            K4Dot::Avx2,
                        )
                        .unwrap();
                        for tier in &tiers {
                            let mut test = vec![f32::NAN; m * n];
                            linear_affine(
                                &a,
                                &w,
                                (0..m, 0..n),
                                Some(&bias),
                                &mut test,
                                Backend::Avx2,
                                *tier,
                            )
                            .unwrap();
                            assert!(
                                base.iter()
                                    .zip(&test)
                                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                                "{tier:?} m{m} k{k} n{n}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn avx2_only_host_resolves_without_sigill() {
        let expected = [K4Dot::Avx512VnniVl, K4Dot::AvxVnni]
            .into_iter()
            .find(|tier| tier.supported())
            .unwrap_or(K4Dot::Avx2);
        assert_eq!(K4Dot::active(), expected);
        #[cfg(target_arch = "x86_64")]
        if K4Dot::Avx2.supported()
            && !K4Dot::AvxVnni.supported()
            && !K4Dot::Avx512VnniVl.supported()
        {
            assert_eq!(K4Dot::active(), K4Dot::Avx2);
        }
        #[cfg(feature = "test-fixtures")]
        for tier in K4Dot::ALL {
            if !tier.supported() {
                assert_eq!(tier.force(), Err(Error::UnsupportedBackend));
            }
        }
    }

    #[test]
    fn reduced_range_k4_matches_widened_across_saturation_bounds_and_tails() {
        if !uses_avx2(Backend::Avx2) {
            return;
        }
        for (midpoint, max_code, a_edge) in [(64u8, 255, 255.0f32), (128, 127, 127.0)] {
            for m in 1..=7 {
                for k in [4, 8, 12, 64, 1024, 4096] {
                    let n = 17;
                    let w_hi = midpoint.saturating_sub(1) | midpoint;
                    let weights: Vec<u8> = (0..n * k)
                        .map(|i| match (i / 4 + i / k) % 4 {
                            0 => 0,
                            1 => w_hi,
                            2 => (i as u8) & w_hi,
                            _ => midpoint,
                        })
                        .collect();
                    let x: Vec<_> = (0..m * k)
                        .map(|i| match (i / 4 + i / k) % 4 {
                            0 => a_edge,
                            1 => 0.0,
                            2 => a_edge * (i % 19) as f32 / 19.0,
                            _ => a_edge,
                        })
                        .collect();
                    let zp: Vec<u8> = (0..n).map(|i| (13 * i) as u8 & w_hi).collect();
                    let scales = vec![0.017; n];
                    let bias = vec![0.084; n];
                    let mut expected = vec![0.0; m * n];
                    let mut actual = vec![0.0; m * n];
                    let backend = Backend::Avx2;
                    for (layout, out) in [(false, &mut expected), (true, &mut actual)] {
                        let a = AffineActivations::quantize_range(
                            &x, m, k, false, backend, max_code, layout,
                        )
                        .unwrap();
                        let w =
                            AffineWeights::pack_range(&weights, &scales, &zp, k, midpoint, layout)
                                .unwrap();
                        linear_affine_widened(&a, &w, 0..m, Some(&bias), out, backend).unwrap();
                    }
                    assert!(actual
                        .iter()
                        .zip(&expected)
                        .all(|(a, b)| a.to_bits() == b.to_bits()));
                }
            }
        }
        let a =
            AffineActivations::quantize_range(&[255.0; 4], 1, 4, false, Backend::Avx2, 255, true)
                .unwrap();
        let w = AffineWeights::pack_range(&[0; 4], &[1.0], &[0], 4, 128, true).unwrap();
        assert!(matches!(
            linear_affine_widened(&a, &w, 0..1, None, &mut [0.0], Backend::Avx2),
            Err(Error::Shape)
        ));
        assert!(AffineWeights::pack_range(&[128; 4], &[1.0], &[0], 4, 64, true).is_err());
    }

    #[test]
    fn column_ranges_match_full_width_bits_and_reject_bad_ranges() {
        let backends: &[Backend] = if uses_avx2(Backend::Avx2) {
            &[Backend::Scalar, Backend::Avx2]
        } else {
            &[Backend::Scalar]
        };
        for &backend in backends {
            for k4 in [false, true] {
                if k4 && backend == Backend::Scalar {
                    continue;
                }
                let (midpoint, max_code) = if k4 { (64u8, 255) } else { (128, 255) };
                let (m, k, n) = (13, 64, 41);
                let weights: Vec<u8> = (0..n * k).map(|i| (i * 37 % 127) as u8).collect();
                let zp: Vec<u8> = (0..n).map(|i| (11 * i % 61) as u8).collect();
                let scales: Vec<f32> = (0..n).map(|i| 0.003 + i as f32 * 1e-4).collect();
                let bias: Vec<f32> = (0..n).map(|i| i as f32 * 0.25 - 4.0).collect();
                let x: Vec<f32> = (0..m * k)
                    .map(|i| ((i * 29 % 113) as f32 - 40.0) / 7.0)
                    .collect();
                let a = AffineActivations::quantize_range(&x, m, k, false, backend, max_code, k4)
                    .unwrap();
                let w = AffineWeights::pack_range(&weights, &scales, &zp, k, midpoint, k4).unwrap();
                let mut full = vec![0.0; 6 * n];
                linear_affine_widened(&a, &w, 6..12, Some(&bias), &mut full, backend).unwrap();
                for cols in [0..16, 16..32, 16..n, 32..n, 0..n] {
                    let mut part = vec![0.0; 6 * cols.len()];
                    linear_affine_columns(
                        &a,
                        &w,
                        6..12,
                        cols.clone(),
                        Some(&bias),
                        &mut part,
                        backend,
                    )
                    .unwrap();
                    for (row, values) in part.chunks_exact(cols.len()).enumerate() {
                        let expected = &full[row * n + cols.start..row * n + cols.end];
                        assert!(values
                            .iter()
                            .zip(expected)
                            .all(|(a, b)| a.to_bits() == b.to_bits()));
                    }
                }
                for cols in [0..0, 8..16, 0..20, 16..n + 16] {
                    let mut part = vec![0.0; 6 * cols.len()];
                    assert!(matches!(
                        linear_affine_columns(&a, &w, 6..12, cols, None, &mut part, backend),
                        Err(Error::Shape)
                    ));
                }
                let mut bad = bias.clone();
                bad[n - 1] = f32::NAN;
                assert!(linear_affine_columns(
                    &a,
                    &w,
                    6..12,
                    0..16,
                    Some(&bad),
                    &mut [0.0; 96],
                    backend
                )
                .is_err());
            }
        }
    }

    #[test]
    fn parallel_chunks_keep_one_tensor_range_and_panel_layout() {
        if !uses_avx2(Backend::Avx2) {
            return;
        }
        let rows = 19;
        let k = 17;
        let source: Vec<_> = (0..rows * k)
            .map(|i| ((i * 13 % 97) as f32 - 51.0) * (1 + i / k) as f32 / 64.0)
            .collect();
        let direct = AffineActivations::quantize(&source, rows, k, false, Backend::Avx2).unwrap();
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        let parts = pool
            .install(|| quantize_shared_chunks(&source, rows, k, 6, Backend::Avx2, 255, false))
            .unwrap();
        assert_eq!(parts.len(), 4);
        for (i, part) in parts.iter().enumerate() {
            let first = i * 6;
            let limit = first + part.rows;
            let pairs = k.div_ceil(2);
            assert_eq!(part.pairs, direct.pairs[first * pairs..limit * pairs]);
            assert_eq!(part.sums, direct.sums[first..limit]);
            assert_eq!(part.zero_points, direct.zero_points[first..limit]);
            assert!(part
                .scales
                .iter()
                .zip(&direct.scales[first..limit])
                .all(|(a, b)| a.to_bits() == b.to_bits()));
        }
    }

    fn activations(bytes: &[u8], rows: usize, k: usize, zero: u8) -> AffineActivations {
        let pairs = k.div_ceil(2);
        let mut packed = vec![0; rows * pairs];
        let mut sums = vec![0; rows];
        for (row, values) in bytes.chunks_exact(k).enumerate() {
            for (i, &v) in values.iter().enumerate() {
                packed[panel_pair(row, i / 2, rows, pairs)] |= u32::from(v) << (16 * (i % 2));
                sums[row] += i32::from(v);
            }
        }
        AffineActivations {
            pairs: packed,
            sums,
            zero_points: vec![i32::from(zero); rows],
            scales: (0..rows).map(|i| (i + 1) as f32 * 0.017).collect(),
            rows,
            k,
            k4: false,
            max_code: 255,
        }
    }

    #[test]
    fn full_range_and_tails_match_original_f64_affine_formula() {
        for (m, n, k) in [
            (1, 1, 1),
            (6, 16, 1),
            (7, 17, 15),
            (13, 30, 257),
            (5, 65, 4095),
            (11, 33, 4096),
        ] {
            let a = (0..m * k)
                .map(|i| [0, 255, 255, 0, 128, 1, 254][(i * 13 + i / k) % 7])
                .collect::<Vec<_>>();
            let w = (0..n * k)
                .map(|i| [0, 0, 255, 255, 127, 128, 1, 254][(i * 11 + i / k) % 8])
                .collect::<Vec<_>>();
            let zw = (0..n)
                .map(|i| [0, 255, 129, 128, 1][i % 5])
                .collect::<Vec<_>>();
            let ws = (0..n).map(|i| (i + 1) as f32 * 0.0007).collect::<Vec<_>>();
            let biases = (0..n).map(|i| (i as f32 - 7.0) * 0.037).collect::<Vec<_>>();
            let w_pack = AffineWeights::pack(&w, &ws, &zw, k).unwrap();
            for za in [0, 103, 128, 255] {
                let a_pack = activations(&a, m, k, za);
                for bias in [Some(biases.as_slice()), None] {
                    let mut expected = Vec::new();
                    for j in 0..m {
                        for p in 0..n {
                            let dot: i64 = (0..k)
                                .map(|i| {
                                    (i64::from(a[j * k + i]) - i64::from(za))
                                        * (i64::from(w[p * k + i]) - i64::from(zw[p]))
                                })
                                .sum();
                            expected.push(
                                ((dot as f64 * f64::from(a_pack.scales[j])) * f64::from(ws[p])
                                    + f64::from(bias.map_or(0.0, |b| b[p])))
                                    as f32,
                            );
                        }
                    }
                    for backend in [Backend::Scalar, Backend::Avx2]
                        .into_iter()
                        .filter(|backend| *backend == Backend::Scalar || uses_avx2(*backend))
                    {
                        for start in (0..m).step_by(TILE_M) {
                            let end = (start + TILE_M).min(m);
                            let mut got = vec![0.0; (end - start) * n];
                            linear_affine_widened(
                                &a_pack,
                                &w_pack,
                                start..end,
                                bias,
                                &mut got,
                                backend,
                            )
                            .unwrap();
                            assert!(got
                                .iter()
                                .zip(&expected[start * n..end * n])
                                .all(|(a, b)| a.to_bits() == b.to_bits()));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rejects_ranges_that_split_an_activation_panel() {
        let a = activations(&[255; 7], 7, 1, 0);
        let w = AffineWeights::pack(&[0], &[1.0], &[255], 1).unwrap();
        let mut out = [0.0; 5];
        assert_eq!(
            linear_affine_widened(&a, &w, 1..6, None, &mut out, Backend::Avx2),
            Err(Error::Shape)
        );
        assert_eq!(
            linear_affine_widened(&a, &w, 0..5, None, &mut out, Backend::Avx2),
            Err(Error::Shape)
        );
    }

    #[test]
    fn extreme_values_preserve_signed_zero_and_detect_overflow_on_full_panels() {
        let k = MAX_K;
        let count = TILE_N + 1;
        let mut a = activations(&vec![255; k], 1, k, 0);
        let mut weights = vec![255; k * count];
        weights[k..2 * k].fill(0);
        weights[TILE_N * k..].fill(0);
        let mut zeros = vec![0; count];
        zeros[1] = 255;
        zeros[TILE_N] = 255;
        let tiny = f32::from_bits(1);
        let tiny_weights = AffineWeights::pack(&weights, &vec![tiny; count], &zeros, k).unwrap();
        a.scales[0] = tiny;
        let mut serial = vec![0.0; count];
        let mut active = vec![0.0; count];
        linear_affine_widened(&a, &tiny_weights, 0..1, None, &mut serial, Backend::Scalar).unwrap();
        assert_eq!(serial[0].to_bits(), 0.0_f32.to_bits());
        assert_eq!(serial[1].to_bits(), (-0.0_f32).to_bits());
        assert_eq!(serial[TILE_N].to_bits(), (-0.0_f32).to_bits());
        let backend = if uses_avx2(Backend::Avx2) {
            Backend::Avx2
        } else {
            Backend::Scalar
        };
        linear_affine_widened(&a, &tiny_weights, 0..1, None, &mut active, backend).unwrap();
        assert!(serial
            .iter()
            .zip(&active)
            .all(|(a, b)| a.to_bits() == b.to_bits()));

        let finite_weights =
            AffineWeights::pack(&weights, &vec![f32::MAX; count], &zeros, k).unwrap();
        linear_affine_widened(
            &a,
            &finite_weights,
            0..1,
            None,
            &mut serial,
            Backend::Scalar,
        )
        .unwrap();
        linear_affine_widened(&a, &finite_weights, 0..1, None, &mut active, backend).unwrap();
        assert!(serial
            .iter()
            .zip(&active)
            .all(|(a, b)| a.to_bits() == b.to_bits()));
        a.scales[0] = f32::MAX;
        assert_eq!(
            linear_affine_widened(&a, &finite_weights, 0..1, None, &mut active, backend),
            Err(Error::NonFinite)
        );
        let mut short = [0.0];
        let tail = AffineWeights::pack(&weights[..k], &[f32::MAX], &[0], k).unwrap();
        assert_eq!(
            linear_affine_widened(&a, &tail, 0..1, None, &mut short, backend),
            Err(Error::NonFinite)
        );
    }

    #[test]
    fn panel_quantization_is_exact_for_shared_and_per_frame_ranges() {
        let rows = 13;
        let k = 17;
        let x: Vec<_> = (0..rows * k)
            .map(|i| ((i * 13 + i / k) % 181) as f32 * 0.173 - 17.0)
            .collect();
        for per_frame in [false, true] {
            let a = AffineActivations::quantize(&x, rows, k, per_frame, Backend::Scalar).unwrap();
            let shared = quant_params(&x, 255).unwrap();
            for (r, row) in x.chunks_exact(k).enumerate() {
                let (s, z) = if per_frame {
                    quant_params(row, 255).unwrap()
                } else {
                    shared
                };
                assert_eq!(a.scales[r].to_bits(), s.to_bits());
                assert_eq!(a.zero_points[r], z);
                let first = r / TILE_M * TILE_M;
                let count = (rows - first).min(TILE_M);
                let bytes: Vec<_> = row
                    .iter()
                    .map(|&v| {
                        ((v / s).clamp(-z as f32, (255 - z) as f32).round_ties_even() as i32 + z)
                            as u32
                    })
                    .collect();
                assert_eq!(a.sums[r], bytes.iter().sum::<u32>() as i32);
                for (i, pair) in bytes.chunks(2).enumerate() {
                    assert_eq!(
                        a.pairs[first * a.k.div_ceil(2) + i * count + r - first],
                        pair[0] | (pair.get(1).copied().unwrap_or_default() << 16)
                    );
                }
            }
        }
    }

    #[test]
    fn avx2_quantization_matches_scalar_panels_and_errors() {
        if !uses_avx2(Backend::Avx2) {
            return;
        }
        for (rows, k) in [(1, 1), (6, 8), (7, 9), (13, 17), (11, 4095), (5, 4096)] {
            let source: Vec<_> = (0..rows * k)
                .map(|i| match i % 23 {
                    0 => -0.0,
                    1 => f32::MIN_POSITIVE,
                    2 => -f32::from_bits(1),
                    _ => ((i * 13 + i / k) % 181) as f32 * 0.173 - 17.0,
                })
                .collect();
            for per_frame in [false, true] {
                let expected =
                    AffineActivations::quantize_scalar(&source, rows, k, per_frame, 255).unwrap();
                let actual =
                    AffineActivations::quantize(&source, rows, k, per_frame, Backend::Avx2)
                        .unwrap();
                assert_eq!(expected.pairs, actual.pairs);
                assert_eq!(expected.sums, actual.sums);
                assert_eq!(expected.zero_points, actual.zero_points);
                assert!(expected
                    .scales
                    .iter()
                    .zip(actual.scales)
                    .all(|(a, b)| a.to_bits() == b.to_bits()));
            }
        }
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut source = [0.0; 17];
            source[16] = value;
            assert!(matches!(
                AffineActivations::quantize(&source, 1, 17, false, Backend::Avx2),
                Err(Error::NonFinite)
            ));
            source.swap(0, 16);
            assert!(matches!(
                AffineActivations::quantize(&source, 1, 17, true, Backend::Avx2),
                Err(Error::NonFinite)
            ));
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn avx2_quantization_rejects_nonfinite_before_invalid_scale() {
        if !uses_avx2(Backend::Avx2) {
            return;
        }
        for first in [[0.0, f32::from_bits(1)], [-f32::MAX, f32::MAX]] {
            for backend in [Backend::Scalar, Backend::Avx2] {
                assert!(matches!(
                    AffineActivations::quantize(&first, 1, 2, true, backend),
                    Err(Error::InvalidScale)
                ));
                let source = [first[0], first[1], 0.0, f32::NAN];
                assert!(matches!(
                    AffineActivations::quantize(&source, 2, 2, true, backend),
                    Err(Error::NonFinite)
                ));
            }
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn avx2_quantization_rejects_nan_without_invalid_fp_exception() {
        if !uses_avx2(Backend::Avx2) {
            return;
        }
        let mut saved = 0u32;
        let mut after = 0u32;
        let source = std::hint::black_box([f32::NAN; 8]);
        let actual = unsafe {
            use std::arch::asm;
            asm!("stmxcsr [{}]", in(reg) &mut saved, options(nostack, preserves_flags));
            let cleared = (saved | (1 << 7)) & !1;
            asm!("ldmxcsr [{}]", in(reg) &cleared, options(nostack, preserves_flags));
            let result = AffineActivations::quantize(&source, 1, 8, false, Backend::Avx2);
            asm!("stmxcsr [{}]", "ldmxcsr [{}]", in(reg) &mut after, in(reg) &saved, options(nostack, preserves_flags));
            result
        };
        assert!(matches!(actual, Err(Error::NonFinite)));
        assert_eq!(after & 1, 0);
    }
}

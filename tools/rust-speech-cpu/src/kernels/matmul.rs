#[path = "matmul/affine.rs"]
pub mod affine;
#[cfg(target_arch = "aarch64")]
#[path = "matmul/arm.rs"]
mod arm;
#[cfg(kleidiai_sme)]
#[path = "matmul/exact_sme.rs"]
pub(crate) mod exact_sme;
#[path = "matmul/fast.rs"]
pub(crate) mod fast;
#[path = "matmul/scalar.rs"]
mod scalar;
#[cfg(kleidiai_sme)]
#[path = "matmul/sme.rs"]
pub(crate) mod sme;
#[cfg(target_arch = "x86_64")]
#[path = "matmul/x86.rs"]
mod x86;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Scalar,
    Auto,
    Avx2,
    AvxVnni,
    Avx512VnniVl,
    NeonDotprod,
    Neon,
    NeonI8mm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Shape,
    NonFinite,
    InvalidScale,
    AccumulationOverflow,
    UnsupportedBackend,
    Allocation,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Q8Rows {
    pub rows: usize,
    pub cols: usize,
    pub values: Vec<i8>,
    pub scales: Vec<f32>,
}

pub(crate) struct F32Weights {
    values: Vec<f32>,
    elements: usize,
    pub(crate) fast: std::sync::OnceLock<fast::PackedWeights>,
    #[cfg(kleidiai_sme)]
    pub(crate) sme: std::sync::OnceLock<sme::Panel>,
    #[cfg(kleidiai_sme)]
    pub(crate) exact: std::sync::OnceLock<exact_sme::ExactPanel>,
}

/// Where dense f32 GEMMs run on the FAST path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum F32Tier {
    Neon,
    #[cfg_attr(not(kleidiai_sme), allow(dead_code))]
    Sme2,
}

impl F32Tier {
    #[cfg_attr(not(feature = "arm-bench"), allow(dead_code))]
    pub(crate) fn sme2_supported() -> bool {
        #[cfg(kleidiai_sme)]
        {
            sme::available()
        }
        #[cfg(not(kleidiai_sme))]
        {
            false
        }
    }
}

impl F32Weights {
    pub(crate) fn new(values: Vec<f32>) -> Result<Self, Error> {
        finite(&values)?;
        Ok(Self {
            elements: values.len(),
            values,
            fast: std::sync::OnceLock::new(),
            #[cfg(kleidiai_sme)]
            sme: std::sync::OnceLock::new(),
            #[cfg(kleidiai_sme)]
            exact: std::sync::OnceLock::new(),
        })
    }

    /// Weights used only by the fast GEMM: the panel is built here and the
    /// row-major values are not kept, so the weights are stored once.
    pub(crate) fn panel_only(values: Vec<f32>, n: usize, k: usize) -> Result<Self, Error> {
        let weights = Self::new(values)?;
        fast::prepare(&weights, n, k, F32Tier::Neon)?;
        Ok(Self {
            values: Vec::new(),
            elements: weights.elements,
            fast: weights.fast,
            #[cfg(kleidiai_sme)]
            sme: weights.sme,
            #[cfg(kleidiai_sme)]
            exact: weights.exact,
        })
    }

    pub(crate) fn elements(&self) -> usize {
        self.elements
    }

    /// False for `panel_only` weights, which hold no row-major values.
    pub(crate) fn keeps_values(&self) -> bool {
        self.values.len() == self.elements
    }
}

impl std::ops::Deref for F32Weights {
    type Target = [f32];
    fn deref(&self) -> &Self::Target {
        assert!(
            self.keeps_values(),
            "F32 weights kept only as a GEMM panel have no row-major values"
        );
        &self.values
    }
}

pub(crate) struct Q8Weights(Q8Rows);

impl Q8Weights {
    pub(crate) fn new(values: Q8Rows) -> Result<Self, Error> {
        validate_q8(&values)?;
        Ok(Self(values))
    }
}

pub const MAX_Q8_COLS: usize = 65_535;

impl Backend {
    pub fn is_supported(self) -> bool {
        match self {
            Self::Scalar | Self::Auto => true,
            #[cfg(target_arch = "x86_64")]
            Self::Avx2 => std::is_x86_feature_detected!("avx2"),
            #[cfg(target_arch = "x86_64")]
            Self::AvxVnni => {
                std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("avxvnni")
            }
            #[cfg(target_arch = "x86_64")]
            Self::Avx512VnniVl => {
                std::is_x86_feature_detected!("avx2")
                    && std::is_x86_feature_detected!("avx512f")
                    && std::is_x86_feature_detected!("avx512vl")
                    && std::is_x86_feature_detected!("avx512vnni")
            }
            #[cfg(target_arch = "aarch64")]
            Self::NeonDotprod => {
                std::arch::is_aarch64_feature_detected!("neon")
                    && std::arch::is_aarch64_feature_detected!("dotprod")
            }
            #[cfg(target_arch = "aarch64")]
            Self::Neon => std::arch::is_aarch64_feature_detected!("neon"),
            #[cfg(target_arch = "aarch64")]
            Self::NeonI8mm => {
                Self::NeonDotprod.is_supported() && std::arch::is_aarch64_feature_detected!("i8mm")
            }
            _ => false,
        }
    }

    pub(crate) fn resolve(self) -> Result<Self, Error> {
        if self == Self::Auto {
            return Ok([
                Self::Avx512VnniVl,
                Self::AvxVnni,
                Self::Avx2,
                Self::NeonDotprod,
                Self::Neon,
            ]
            .into_iter()
            .find(|b| b.is_supported())
            .unwrap_or(Self::Scalar));
        }
        if self.is_supported() {
            Ok(self)
        } else {
            Err(Error::UnsupportedBackend)
        }
    }
}

fn area(rows: usize, cols: usize) -> Result<usize, Error> {
    rows.checked_mul(cols).ok_or(Error::Shape)
}

/// Branch-free within each chunk so the scan vectorizes.
pub(crate) fn finite(xs: &[f32]) -> Result<(), Error> {
    if xs
        .chunks(256)
        .all(|chunk| chunk.iter().fold(true, |ok, x| ok & x.is_finite()))
    {
        Ok(())
    } else {
        Err(Error::NonFinite)
    }
}

fn q8_cols(cols: usize) -> Result<(), Error> {
    if cols > MAX_Q8_COLS {
        Err(Error::AccumulationOverflow)
    } else {
        Ok(())
    }
}

fn validate_q8(x: &Q8Rows) -> Result<(), Error> {
    if x.values.len() != area(x.rows, x.cols)? || x.scales.len() != x.rows {
        return Err(Error::Shape);
    }
    q8_cols(x.cols)?;
    finite(&x.scales)?;
    if x.scales.iter().any(|&s| s <= 0.0) {
        return Err(Error::InvalidScale);
    }
    Ok(())
}

pub fn quantize_rows(input: &[f32], rows: usize, cols: usize) -> Result<Q8Rows, Error> {
    let mut out = Q8Rows {
        rows,
        cols,
        values: Vec::new(),
        scales: Vec::new(),
    };
    quantize_rows_into(input, rows, cols, &mut out)?;
    Ok(out)
}

pub(crate) fn quantize_rows_into(
    input: &[f32],
    rows: usize,
    cols: usize,
    out: &mut Q8Rows,
) -> Result<(), Error> {
    if input.len() != area(rows, cols)? {
        return Err(Error::Shape);
    }
    q8_cols(cols)?;
    finite(input)?;
    if out.values.len() != input.len() {
        out.values.clear();
        out.values
            .try_reserve_exact(input.len())
            .map_err(|_| Error::Allocation)?;
        out.values.resize(input.len(), 0);
    }
    if out.scales.len() != rows {
        out.scales.clear();
        out.scales
            .try_reserve_exact(rows)
            .map_err(|_| Error::Allocation)?;
        out.scales.resize(rows, 0.0);
    }
    out.rows = rows;
    out.cols = cols;
    for r in 0..rows {
        let row = &input[r * cols..(r + 1) * cols];
        let max = row.iter().fold(0.0_f32, |a, b| a.max(b.abs()));
        let scale = if max == 0.0 {
            1.0
        } else {
            let nearest = max / 127.0;
            if nearest < f32::MIN_POSITIVE && f64::from(nearest) * 127.0 < f64::from(max) {
                nearest.next_up()
            } else {
                nearest
            }
        };
        out.scales[r] = scale;
        let start = r * cols;
        #[cfg(target_arch = "x86_64")]
        if Backend::Avx2.is_supported() {
            unsafe { x86::quantize(row, scale, &mut out.values[start..start + cols]) };
            continue;
        }
        for (&x, value) in row.iter().zip(&mut out.values[start..start + cols]) {
            *value = (f64::from(x) / f64::from(scale))
                .round_ties_even()
                .clamp(-127.0, 127.0) as i8;
        }
    }
    Ok(())
}

fn validate_output(
    rows: usize,
    features: usize,
    bias: Option<&[f32]>,
    out: &[f32],
) -> Result<(), Error> {
    if out.len() != area(rows, features)? || bias.is_some_and(|b| b.len() != features) {
        return Err(Error::Shape);
    }
    if let Some(b) = bias {
        finite(b)?;
    }
    Ok(())
}

type Q8Tile = unsafe fn([&[i8]; 2], [&[i8]; 4], usize, usize) -> [[i32; 4]; 2];
type F32Tile = unsafe fn([&[f32]; 2], [&[f32]; 4], usize, usize) -> [[f64; 4]; 2];

fn q8_kernel(backend: Backend) -> Q8Tile {
    match backend {
        #[cfg(target_arch = "x86_64")]
        Backend::Avx2 => x86::q8_avx2,
        #[cfg(target_arch = "x86_64")]
        Backend::AvxVnni => x86::q8_vnni,
        #[cfg(target_arch = "x86_64")]
        Backend::Avx512VnniVl => x86::q8_avx512_vnni_vl,
        #[cfg(target_arch = "aarch64")]
        Backend::NeonDotprod | Backend::NeonI8mm => arm::q8,
        _ => scalar::q8,
    }
}

fn f32_kernel(backend: Backend) -> F32Tile {
    match backend {
        #[cfg(target_arch = "x86_64")]
        Backend::Avx2 | Backend::AvxVnni | Backend::Avx512VnniVl => x86::f32_avx2,
        #[cfg(target_arch = "aarch64")]
        Backend::NeonDotprod | Backend::Neon | Backend::NeonI8mm => arm::f32_neon,
        _ => scalar::f32,
    }
}

fn tile_rows<T>(data: &[T], start: usize, count: usize, cols: usize) -> [&[T]; 4] {
    std::array::from_fn(|i| {
        let r = start + i.min(count - 1);
        &data[r * cols..(r + 1) * cols]
    })
}

#[cfg(test)]
pub fn linear_q8(
    a: &Q8Rows,
    w: &Q8Rows,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    validate_q8(a)?;
    validate_q8(w)?;
    linear_q8_validated(a, w, bias, out, backend)
}

pub(crate) fn linear_q8_weights(
    a: &Q8Rows,
    w: &Q8Weights,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    validate_q8(a)?;
    linear_q8_validated(a, &w.0, bias, out, backend)
}

fn linear_q8_validated(
    a: &Q8Rows,
    w: &Q8Rows,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    if a.cols != w.cols {
        return Err(Error::Shape);
    }
    validate_output(a.rows, w.rows, bias, out)?;
    linear_q8_outputs(a, w, 0..w.rows, bias, out, backend)
}

pub(crate) fn linear_q8_weights_outputs(
    a: &Q8Rows,
    w: &Q8Weights,
    outputs: std::ops::Range<usize>,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    validate_q8(a)?;
    let w = &w.0;
    if a.cols != w.cols
        || outputs.start > outputs.end
        || outputs.end > w.rows
        || out.len() != area(a.rows, outputs.len())?
        || bias.is_some_and(|b| b.len() != w.rows)
    {
        return Err(Error::Shape);
    }
    if let Some(b) = bias {
        finite(&b[outputs.clone()])?;
    }
    linear_q8_outputs(a, w, outputs, bias, out, backend)
}

fn linear_q8_outputs(
    a: &Q8Rows,
    w: &Q8Rows,
    outputs: std::ops::Range<usize>,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    let kernel = q8_kernel(backend.resolve()?);
    if a.rows == 0 || outputs.is_empty() {
        return Ok(());
    }
    let width = outputs.len();
    for n in outputs.clone().step_by(4) {
        let nc = (outputs.end - n).min(4);
        let weights = tile_rows(&w.values, n, nc, w.cols);
        for m in (0..a.rows).step_by(2) {
            let mc = (a.rows - m).min(2);
            let inputs = tile_rows(&a.values, m, mc, a.cols);
            let sums = unsafe { kernel([inputs[0], inputs[1]], weights, mc, nc) };
            for i in 0..mc {
                for j in 0..nc {
                    let value = (f64::from(sums[i][j])
                        * f64::from(a.scales[m + i])
                        * f64::from(w.scales[n + j])
                        + f64::from(bias.map_or(0.0, |b| b[n + j])))
                        as f32;
                    if !value.is_finite() {
                        return Err(Error::NonFinite);
                    }
                    out[(m + i) * width + n - outputs.start + j] = value;
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub fn linear_f32(
    input: &[f32],
    rows: usize,
    weights: &[f32],
    out_features: usize,
    in_features: usize,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    finite(weights)?;
    linear_f32_validated(
        input,
        rows,
        weights,
        out_features,
        in_features,
        bias,
        out,
        backend,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn linear_f32_weights(
    input: &[f32],
    rows: usize,
    weights: &F32Weights,
    out_features: usize,
    in_features: usize,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    linear_f32_validated(
        input,
        rows,
        weights,
        out_features,
        in_features,
        bias,
        out,
        backend,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn linear_f32_weights_outputs(
    input: &[f32],
    rows: usize,
    weights: &F32Weights,
    outputs: std::ops::Range<usize>,
    in_features: usize,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    let out_features = weights.len() / in_features.max(1);
    if outputs.start > outputs.end
        || outputs.end > out_features
        || weights.len() != area(out_features, in_features)?
        || bias.is_some_and(|b| b.len() != out_features)
    {
        return Err(Error::Shape);
    }
    linear_f32_validated(
        input,
        rows,
        &weights[outputs.start * in_features..outputs.end * in_features],
        outputs.len(),
        in_features,
        bias.map(|b| &b[outputs.clone()]),
        out,
        backend,
    )
}

#[allow(clippy::too_many_arguments)]
fn linear_f32_validated(
    input: &[f32],
    rows: usize,
    weights: &[f32],
    out_features: usize,
    in_features: usize,
    bias: Option<&[f32]>,
    out: &mut [f32],
    backend: Backend,
) -> Result<(), Error> {
    if input.len() != area(rows, in_features)? || weights.len() != area(out_features, in_features)?
    {
        return Err(Error::Shape);
    }
    validate_output(rows, out_features, bias, out)?;
    finite(input)?;
    let kernel = f32_kernel(backend.resolve()?);
    if rows == 0 || out_features == 0 {
        return Ok(());
    }
    for n in (0..out_features).step_by(4) {
        let nc = (out_features - n).min(4);
        let w = tile_rows(weights, n, nc, in_features);
        for m in (0..rows).step_by(2) {
            let mc = (rows - m).min(2);
            let a = tile_rows(input, m, mc, in_features);
            let sums = unsafe { kernel([a[0], a[1]], w, mc, nc) };
            for i in 0..mc {
                for j in 0..nc {
                    let value = (sums[i][j] + f64::from(bias.map_or(0.0, |b| b[n + j]))) as f32;
                    if !value.is_finite() {
                        return Err(Error::NonFinite);
                    }
                    out[(m + i) * out_features + n + j] = value;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "matmul/tests.rs"]
mod tests;

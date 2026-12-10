use super::{rows, Error};

#[derive(Clone, Copy, Debug)]
pub struct FastOps {
    _validated: (),
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests {
    use crate::kernels::ops as reference;

    use super::{Error, FastOps};

    const FRAMES: [usize; 5] = [76, 118, 127, 133, 220];

    #[derive(Default)]
    struct Errors {
        abs: (f64, usize),
        rel: (f64, usize),
        ulp: (u32, usize),
    }

    impl Errors {
        fn measure(&mut self, actual: &[f32], expected: &[f32], floor: f64, shape: usize) {
            self.compare(actual, expected, floor, shape, false);
        }

        fn elementwise(&mut self, actual: &[f32], expected: &[f32], floor: f64, shape: usize) {
            self.compare(actual, expected, floor, shape, true);
        }

        fn compare(
            &mut self,
            actual: &[f32],
            expected: &[f32],
            floor: f64,
            shape: usize,
            elementwise: bool,
        ) {
            assert_eq!(actual.len(), expected.len());
            for (&actual, &expected) in actual.iter().zip(expected) {
                assert!(actual.is_finite() && expected.is_finite());
                let abs = (f64::from(actual) - f64::from(expected)).abs();
                let rel = abs / f64::from(expected).abs().max(floor);
                let ordinal = |x: f32| {
                    let bits = x.to_bits();
                    let magnitude = bits & 0x7fff_ffff;
                    if x.is_sign_negative() {
                        0x8000_0000 - magnitude
                    } else {
                        0x8000_0000 + magnitude
                    }
                };
                let ulp = ordinal(actual).abs_diff(ordinal(expected));
                if elementwise {
                    assert!(
                        abs <= 5e-5 || ulp <= 2,
                        "{shape}: got {actual:x?}, expected {expected:x?}; abs={abs:e} ULP={ulp}"
                    );
                }
                if abs > self.abs.0 {
                    self.abs = (abs, shape);
                }
                if rel > self.rel.0 {
                    self.rel = (rel, shape);
                }
                if ulp > self.ulp.0 {
                    self.ulp = (ulp, shape);
                }
            }
        }

        fn gate(self, operator: &str, max_abs: f64, max_rel: f64) {
            println!(
                "{operator}: max abs {:?}; max floored rel {:?}",
                self.abs, self.rel
            );
            assert!(self.abs.0 <= max_abs && self.rel.0 <= max_rel, "{operator}");
        }

        fn report_elementwise(self, operator: &str) {
            println!(
                "{operator}: max abs {:?}; max floored rel {:?}; max ULP {:?}",
                self.abs, self.rel, self.ulp
            );
        }
    }

    fn data(len: usize, seed: usize) -> Vec<f32> {
        let mut state = seed as u32;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((state >> 8) as f32 / 8_388_608.0) - 1.0
            })
            .collect()
    }

    #[test]
    fn exp_gate_on_reduction_boundaries_and_full_range() {
        if FastOps::new().is_none() {
            return;
        }
        let mut errors = Errors::default();
        let mut check = |x: [f32; 8]| {
            let actual = unsafe { super::simd::exp_test(x) };
            let expected = x.map(crate::math::expf);
            assert!(actual.iter().all(|&x| x >= 0.0));
            errors.elementwise(&actual, &expected, 1e-30, x.len());
        };
        for i in (0..1_000_000).step_by(8) {
            check(std::array::from_fn(|lane| {
                -80.0 * ((i + lane) as f32 / 999_999.0)
            }));
        }
        for i in 0..115 {
            let x = -std::f32::consts::LN_2 * (i as f32 + 0.5);
            check(std::array::from_fn(|lane| {
                f32::from_bits(x.to_bits() + lane as u32 - 4)
            }));
        }
        check(std::array::from_fn(|lane| {
            f32::from_bits((-20.0_f32).to_bits() + lane as u32 - 4)
        }));
        errors.report_elementwise("exp");
    }

    #[test]
    fn activation_gates_on_projection_widths_and_special_values() {
        let Some(fast) = FastOps::new() else { return };
        let mut silu = Errors::default();
        let mut sigmoid = Errors::default();
        let mut glu = Errors::default();
        for channels in [17, 1024, 4096] {
            for frames in FRAMES {
                let input: Vec<_> = data(frames * channels, frames + channels)
                    .into_iter()
                    .map(|x| x * 20.0)
                    .collect();
                let mut actual = input.clone();
                fast.silu_in_place(&mut actual);
                silu.elementwise(
                    &actual,
                    &input
                        .iter()
                        .copied()
                        .map(reference::silu)
                        .collect::<Vec<_>>(),
                    0.1,
                    channels,
                );
                let mut actual = input.clone();
                fast.sigmoid_in_place(&mut actual);
                sigmoid.elementwise(
                    &actual,
                    &input
                        .iter()
                        .copied()
                        .map(reference::sigmoid)
                        .collect::<Vec<_>>(),
                    0.1,
                    channels,
                );
            }
        }
        for channels in [34, 2048] {
            for frames in FRAMES {
                let input: Vec<_> = data(frames * channels, frames + channels)
                    .into_iter()
                    .map(|x| x * 24.0)
                    .collect();
                glu.elementwise(
                    &fast.glu(&input, channels).unwrap(),
                    &reference::glu(&input, channels).unwrap(),
                    0.1,
                    channels,
                );
            }
        }
        let edge = [
            -0.0,
            0.0,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::NAN,
            f32::MAX,
            -f32::MAX,
            -80.01,
            -0.0,
        ];
        for (reference, actual) in [
            (
                reference::silu as fn(f32) -> f32,
                FastOps::silu_in_place as fn(&FastOps, &mut [f32]),
            ),
            (reference::sigmoid, FastOps::sigmoid_in_place),
        ] {
            let mut values = edge;
            actual(&fast, &mut values);
            for (x, y) in edge.into_iter().zip(values) {
                if x.is_nan() {
                    assert!(y.is_nan());
                } else if x == -80.01 {
                    assert_eq!(y.abs().to_bits(), 0);
                } else {
                    assert_eq!(y.to_bits(), reference(x).to_bits());
                }
            }
        }
        let neighbors = |value: f32| {
            std::array::from_fn::<_, 8, _>(|lane| f32::from_bits(value.to_bits() + lane as u32 - 4))
        };
        for pivot in [-20.0, 20.0, f32::EPSILON / 4.0, -f32::EPSILON / 4.0] {
            let input = neighbors(pivot);
            let mut actual = input;
            fast.silu_in_place(&mut actual);
            silu.elementwise(&actual, &input.map(reference::silu), 0.1, 8);
            actual = input;
            fast.sigmoid_in_place(&mut actual);
            sigmoid.elementwise(&actual, &input.map(reference::sigmoid), 0.1, 8);
        }
        let near_glu: Vec<_> = neighbors(32.0)
            .into_iter()
            .chain(neighbors(-20.0))
            .collect();
        glu.elementwise(
            &fast.glu(&near_glu, 16).unwrap(),
            &reference::glu(&near_glu, 16).unwrap(),
            0.1,
            16,
        );
        let mut extreme_glu = [0.0; 34];
        extreme_glu[..17].copy_from_slice(&[f32::MAX; 17]);
        extreme_glu[0] = -0.0;
        extreme_glu[17..].copy_from_slice(&[
            0.,
            -80.01,
            -90.,
            -103.,
            -f32::MAX,
            -1.,
            1.,
            103.,
            0.,
            -80.01,
            -90.,
            -103.,
            -f32::MAX,
            -1.,
            1.,
            103.,
            -80.01,
        ]);
        assert_eq!(
            fast.glu(&extreme_glu, 34)
                .unwrap()
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>(),
            reference::glu(&extreme_glu, 34)
                .unwrap()
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        );
        for invalid in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
            extreme_glu[16] = invalid;
            assert_eq!(fast.glu(&extreme_glu, 34), Err(Error::InvalidValue));
            extreme_glu[16] = 0.0;
            extreme_glu[22] = invalid;
            assert_eq!(fast.glu(&extreme_glu, 34), Err(Error::InvalidValue));
        }
        assert_eq!(fast.glu(&[0.0; 3], 3), Err(Error::InvalidShape));
        for n in 0..=u8::MAX {
            let mut input = [0.0; 128];
            for (i, dst) in input.iter_mut().enumerate() {
                let sign = (i as u32 & 1) << 31;
                let significand = ((i as u32).wrapping_mul(0x9e3779b9) >> 9) & 0x7f_ffff;
                *dst = f32::from_bits(sign | ((u32::from(n).min(254)) << 23) | significand);
            }
            let mut actual = input;
            fast.silu_in_place(&mut actual);
            silu.elementwise(&actual, &input.map(reference::silu), 0.1, 128);
            actual = input;
            fast.sigmoid_in_place(&mut actual);
            sigmoid.elementwise(&actual, &input.map(reference::sigmoid), 0.1, 128);
        }
        silu.report_elementwise("SiLU");
        sigmoid.report_elementwise("sigmoid");
        glu.report_elementwise("GLU");
    }

    #[test]
    fn softmax_gate_on_masked_odd_rows_and_small_terms() {
        let Some(fast) = FastOps::new() else { return };
        let mut errors = Errors::default();
        let mut check = |input: &[f32], channels: usize| {
            let expected = reference::softmax(input, channels).unwrap();
            let mut actual = vec![f32::NAN; input.len()];
            fast.softmax_into(input, channels, &mut actual).unwrap();
            for row in actual.chunks_exact(channels) {
                assert!((row.iter().map(|&x| f64::from(x)).sum::<f64>() - 1.0).abs() <= 2e-5);
            }
            for (&x, &y) in input.iter().zip(&actual) {
                if x == f32::NEG_INFINITY || x == -10_000.0 {
                    assert_eq!(y.to_bits(), 0);
                }
            }
            errors.measure(&actual, &expected, 0.001, channels);
        };
        for channels in FRAMES.into_iter().chain([1, 7, 8, 9, 17, 1024, 4096, 4097]) {
            let mut input = data(channels * 4, channels);
            for (i, x) in input.iter_mut().enumerate() {
                *x = match i % 11 {
                    5 => f32::NEG_INFINITY,
                    6 => -10_000.0,
                    _ => *x * 21.0 + 300.0,
                };
            }
            check(&input, channels);
            let mut tiny = vec![-16.7; channels];
            tiny[0] = 0.0;
            check(&tiny, channels);
            tiny[0] = -16.7;
            tiny[channels - 1] = 0.0;
            check(&tiny, channels);
        }
        check(&[f32::MAX, -f32::MAX, f32::NEG_INFINITY], 3);
        for bad in [f32::NAN, f32::INFINITY] {
            let mut input = [0.0; 17];
            input[16] = bad;
            let mut output = [11.0; 17];
            assert_eq!(
                fast.softmax_into(&input, 17, &mut output),
                Err(Error::InvalidValue)
            );
            assert_eq!(output, [11.0; 17]);
            input[16] = 0.0;
            input[7] = bad;
            assert_eq!(
                fast.softmax_into(&input, 17, &mut output),
                Err(Error::InvalidValue)
            );
        }
        assert_eq!(
            fast.softmax_into(&[f32::NEG_INFINITY; 17], 17, &mut [0.0; 17]),
            Err(Error::AllMasked)
        );
        assert_eq!(
            fast.softmax_into(&[0.0; 17], 17, &mut [0.0; 16]),
            Err(Error::LengthMismatch)
        );
        errors.gate("softmax", 2e-5, 5e-5);
    }

    #[test]
    fn layer_norm_gate_on_large_offsets_cancellation_and_extremes() {
        let Some(fast) = FastOps::new() else { return };
        let mut errors = Errors::default();
        let mut check = |input: &[f32], channels: usize, gamma: &[f32], beta: &[f32], eps: f32| {
            let expected = reference::layer_norm(input, channels, gamma, beta, eps).unwrap();
            let actual = fast.layer_norm(input, channels, gamma, beta, eps).unwrap();
            errors.measure(&actual, &expected, 0.1, channels);
        };
        for channels in [1, 7, 8, 9, 17, 127, 1024, 1025, 4096] {
            let frame_count = if channels == 1024 { 133 } else { 4 };
            let input = data(frame_count * channels, frame_count + channels);
            let gamma: Vec<_> = data(channels, 1207).into_iter().map(|x| x + 1.0).collect();
            let beta = data(channels, 17);
            check(&input, channels, &gamma, &beta, 1e-5);
            let constant = vec![1e15; channels];
            assert_eq!(
                fast.layer_norm(&constant, channels, &gamma, &beta, 1e-5)
                    .unwrap(),
                beta
            );
            let nearly_constant: Vec<_> = input.iter().map(|x| 1_000_000.0 + x * 0.125).collect();
            check(&nearly_constant, channels, &gamma, &beta, 1e-10);
            let cancellation_bias: Vec<_> = reference::layer_norm(
                &input[..channels],
                channels,
                &gamma,
                &vec![0.0; channels],
                1e-5,
            )
            .unwrap()
            .into_iter()
            .map(|x| -x)
            .collect();
            check(
                &input[..channels],
                channels,
                &gamma,
                &cancellation_bias,
                1e-5,
            );
        }
        check(&[f32::MAX; 8], 8, &[1.0; 8], &[0.0; 8], 1e-5);
        check(
            &[1e-22, -1e-22, 0.0, 0.0, 8e-23, 0.0, 0.0, 0.0],
            8,
            &[1.0; 8],
            &[0.0; 8],
            f32::from_bits(1),
        );
        let extreme = [f32::MAX, -f32::MAX, 1.0, -1.0, 0.0, 0.0, 0.0, 0.0];
        assert_eq!(
            fast.layer_norm(&extreme, 8, &[1.0; 8], &[0.0; 8], 1e-5),
            Err(Error::InvalidValue)
        );
        assert_eq!(
            fast.layer_norm(&[0.0; 8], 8, &[1.0; 8], &[0.0; 8], 0.0),
            Err(Error::InvalidEpsilon)
        );
        errors.gate("layer norm", 2e-4, 3e-4);
    }

    #[test]
    fn layer_norm_fallback_is_independent_of_row_partition() {
        let Some(fast) = FastOps::new() else { return };
        let n = 32;
        let gamma = vec![1.0; n];
        let beta = vec![0.0; n];
        let mut input = vec![1.0; n];
        input.extend(data(n, 23));
        let whole = fast.layer_norm(&input, n, &gamma, &beta, 1e-36).unwrap();
        for (row, want) in input.chunks_exact(n).zip(whole.chunks_exact(n)) {
            let actual = fast.layer_norm(row, n, &gamma, &beta, 1e-36).unwrap();
            assert!(actual
                .iter()
                .zip(want)
                .all(|(a, b)| a.to_bits() == b.to_bits()));
        }
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    #[test]
    fn layer_norm_into_overwrites_all_rows_with_identical_bits() {
        let Some(fast) = FastOps::new() else { return };
        let input = data(7 * 1024, 832);
        let beta = data(1024, 438);
        let mut output = vec![f32::NAN; input.len()];
        for g in [1.0, 17.0] {
            let gamma = vec![g; 1024];
            let values = fast.layer_norm(&input, 1024, &gamma, &beta, 1e-5).unwrap();
            fast.layer_norm_into(&input, 1024, &gamma, &beta, 1e-5, &mut output)
                .unwrap();
            assert!(output
                .iter()
                .zip(values)
                .all(|(a, b)| a.to_bits() == b.to_bits()));
        }
    }
}

impl FastOps {
    pub fn new() -> Option<Self> {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
            return Some(Self { _validated: () });
        }
        #[cfg(target_arch = "aarch64")]
        return Some(Self { _validated: () });
        #[cfg(not(target_arch = "aarch64"))]
        None
    }

    #[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub fn sigmoid_in_place(&self, values: &mut [f32]) {
        unsafe {
            simd::activate::<false>(values);
        }
    }

    pub fn silu_in_place(&self, values: &mut [f32]) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        unsafe {
            simd::activate::<true>(values);
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        for value in values {
            *value = super::silu(*value);
        }
    }

    pub fn glu(&self, input: &[f32], channels: usize) -> Result<Vec<f32>, Error> {
        rows(input, channels)?;
        if !channels.is_multiple_of(2) {
            return Err(Error::InvalidShape);
        }
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        {
            if !unsafe { simd::all_le::<true>(input, f32::MAX) } {
                return Err(Error::InvalidValue);
            }
            let mut result = super::zeros(input.len() / 2)?;
            unsafe { simd::glu(input, channels, &mut result) };
            Ok(result)
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        super::glu(input, channels)
    }

    pub fn softmax_into(
        &self,
        input: &[f32],
        channels: usize,
        result: &mut [f32],
    ) -> Result<(), Error> {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        {
            rows(input, channels)?;
            super::length(result, input.len())?;
            if !unsafe { simd::all_le::<false>(input, f32::MAX) } {
                return Err(Error::InvalidValue);
            }
            if channels <= 4096 {
                return unsafe { simd::softmax_into(input, channels, result) };
            }
        }
        super::softmax_into(input, channels, result)
    }

    pub fn layer_norm(
        &self,
        input: &[f32],
        channels: usize,
        gamma: &[f32],
        beta: &[f32],
        epsilon: f32,
    ) -> Result<Vec<f32>, Error> {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        {
            rows(input, channels)?;
            super::affine(gamma, channels)?;
            super::affine(beta, channels)?;
            if !unsafe { simd::all_le::<true>(input, f32::MAX) } {
                return Err(Error::InvalidValue);
            }
            super::epsilon_valid(epsilon)?;
            if channels <= 4096 && unsafe { simd::all_le::<true>(gamma, 16.0) } {
                let mut result = super::zeros(input.len())?;
                unsafe {
                    simd::layer_norm(input, channels, gamma, beta, epsilon, &mut result)?;
                }
                return Ok(result);
            }
        }
        super::layer_norm(input, channels, gamma, beta, epsilon)
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    pub(crate) fn layer_norm_into(
        &self,
        input: &[f32],
        channels: usize,
        gamma: &[f32],
        beta: &[f32],
        epsilon: f32,
        result: &mut [f32],
    ) -> Result<(), Error> {
        super::length(result, input.len())?;
        rows(input, channels)?;
        super::affine(gamma, channels)?;
        super::affine(beta, channels)?;
        if !unsafe { simd::all_le::<true>(input, f32::MAX) } {
            return Err(Error::InvalidValue);
        }
        super::epsilon_valid(epsilon)?;
        if channels <= 4096 && unsafe { simd::all_le::<true>(gamma, 16.0) } {
            return unsafe { simd::layer_norm(input, channels, gamma, beta, epsilon, result) };
        }
        result.copy_from_slice(&super::layer_norm(input, channels, gamma, beta, epsilon)?);
        Ok(())
    }
}

#[cfg(target_arch = "aarch64")]
use neon as simd;
#[cfg(target_arch = "x86_64")]
use x86 as simd;

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::Error;
    use std::arch::x86_64::*;

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn exp_neg(x: __m256) -> __m256 {
        let cutoff = _mm256_set1_ps(-20.0);
        let below = _mm256_cmp_ps::<_CMP_LT_OQ>(x, cutoff);
        let x = _mm256_max_ps(cutoff, x);
        let n = _mm256_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(
            _mm256_mul_ps(x, _mm256_set1_ps(std::f32::consts::LOG2_E)),
        );
        let r = _mm256_fnmadd_ps(n, _mm256_set1_ps(std::f32::consts::LN_2), x);
        let r2 = _mm256_mul_ps(r, r);
        let even = _mm256_fmadd_ps(
            r2,
            _mm256_fmadd_ps(r2, _mm256_set1_ps(1.0 / 720.0), _mm256_set1_ps(1.0 / 24.0)),
            _mm256_set1_ps(0.5),
        );
        let odd = _mm256_fmadd_ps(
            r2,
            _mm256_fmadd_ps(r2, _mm256_set1_ps(1.0 / 120.0), _mm256_set1_ps(1.0 / 6.0)),
            _mm256_set1_ps(1.0),
        );
        let poly = _mm256_fmadd_ps(r2, even, _mm256_fmadd_ps(r, odd, _mm256_set1_ps(1.0)));
        let scale = _mm256_slli_epi32::<23>(_mm256_add_epi32(
            _mm256_cvttps_epi32(n),
            _mm256_set1_epi32(127),
        ));
        _mm256_andnot_ps(below, _mm256_mul_ps(poly, _mm256_castsi256_ps(scale)))
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn sigmoid(x: __m256) -> __m256 {
        let exp = exp_neg(_mm256_or_ps(x, _mm256_set1_ps(-0.0)));
        let one = _mm256_set1_ps(1.0);
        let denom = _mm256_add_ps(one, exp);
        let estimate = _mm256_rcp_ps(denom);
        let inverse = _mm256_fmadd_ps(estimate, _mm256_fnmadd_ps(denom, estimate, one), estimate);
        let inverse = _mm256_blendv_ps(inverse, one, _mm256_cmp_ps::<_CMP_EQ_OQ>(denom, one));
        let inverse = _mm256_blendv_ps(
            inverse,
            _mm256_set1_ps(0.5),
            _mm256_cmp_ps::<_CMP_EQ_OQ>(denom, _mm256_set1_ps(2.0)),
        );
        _mm256_mul_ps(_mm256_blendv_ps(one, exp, x), inverse)
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn activate<const SILU: bool>(values: &mut [f32]) {
        let mut blocks = values.chunks_exact_mut(8);
        for block in blocks.by_ref() {
            let x = _mm256_loadu_ps(block.as_ptr());
            let sigmoid = sigmoid(x);
            let y = if SILU {
                _mm256_blendv_ps(
                    _mm256_mul_ps(x, sigmoid),
                    _mm256_set1_ps(-0.0),
                    _mm256_cmp_ps::<_CMP_EQ_OQ>(x, _mm256_set1_ps(f32::NEG_INFINITY)),
                )
            } else {
                sigmoid
            };
            _mm256_storeu_ps(block.as_mut_ptr(), y);
        }
        for x in blocks.into_remainder() {
            *x = if SILU {
                super::super::silu(*x)
            } else {
                super::super::sigmoid(*x)
            };
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn all_le<const ABS: bool>(values: &[f32], limit: f32) -> bool {
        let mut blocks = values.chunks_exact(8);
        let bound = _mm256_set1_ps(limit);
        let sign = _mm256_set1_ps(-0.0);
        let mut invalid = _mm256_setzero_ps();
        for block in blocks.by_ref() {
            let x = _mm256_loadu_ps(block.as_ptr());
            let x = if ABS { _mm256_andnot_ps(sign, x) } else { x };
            invalid = _mm256_or_ps(invalid, _mm256_cmp_ps::<_CMP_NLE_UQ>(x, bound));
        }
        _mm256_movemask_ps(invalid) == 0
            && blocks
                .remainder()
                .iter()
                .all(|&x| (if ABS { x.abs() } else { x }) <= limit)
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn glu(input: &[f32], channels: usize, result: &mut [f32]) {
        let half = channels / 2;
        let sign = _mm256_set1_ps(-0.0);
        let bound = _mm256_set1_ps(32.0);
        for (src, dst) in input
            .chunks_exact(channels)
            .zip(result.chunks_exact_mut(half))
        {
            let (values, gates) = src.split_at(half);
            let end = half / 8 * 8;
            for i in (0..end).step_by(8) {
                let value = _mm256_loadu_ps(values.as_ptr().add(i));
                let gate = _mm256_loadu_ps(gates.as_ptr().add(i));
                _mm256_storeu_ps(dst.as_mut_ptr().add(i), _mm256_mul_ps(value, sigmoid(gate)));
                let mut exceptional = _mm256_movemask_ps(_mm256_cmp_ps::<_CMP_GT_OQ>(
                    _mm256_andnot_ps(sign, value),
                    bound,
                )) as u32;
                while exceptional != 0 {
                    let lane = i + exceptional.trailing_zeros() as usize;
                    dst[lane] = values[lane] * super::super::sigmoid(gates[lane]);
                    exceptional &= exceptional - 1;
                }
            }
            for i in end..half {
                dst[i] = values[i] * super::super::sigmoid(gates[i]);
            }
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    fn horizontal_sum(x: __m256) -> f32 {
        let x = _mm_add_ps(_mm256_castps256_ps128(x), _mm256_extractf128_ps::<1>(x));
        let x = _mm_add_ps(x, _mm_movehl_ps(x, x));
        _mm_cvtss_f32(_mm_add_ss(x, _mm_shuffle_ps::<0x55>(x, x)))
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    fn horizontal_max(x: __m256) -> f32 {
        let x = _mm_max_ps(_mm256_castps256_ps128(x), _mm256_extractf128_ps::<1>(x));
        let x = _mm_max_ps(x, _mm_movehl_ps(x, x));
        _mm_cvtss_f32(_mm_max_ss(x, _mm_shuffle_ps::<0x55>(x, x)))
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn softmax_into(
        input: &[f32],
        channels: usize,
        result: &mut [f32],
    ) -> Result<(), Error> {
        let negative_infinity = _mm256_set1_ps(f32::NEG_INFINITY);
        let end = channels / 8 * 8;
        let tail_mask = _mm256_cmpgt_epi32(
            _mm256_set1_epi32((channels - end) as i32),
            _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7),
        );
        for (src, dst) in input
            .chunks_exact(channels)
            .zip(result.chunks_exact_mut(channels))
        {
            let mut maximum = negative_infinity;
            for i in (0..end).step_by(8) {
                maximum = _mm256_max_ps(maximum, _mm256_loadu_ps(src.as_ptr().add(i)));
            }
            let maximum = src[end..]
                .iter()
                .copied()
                .fold(horizontal_max(maximum), f32::max);
            if maximum == f32::NEG_INFINITY {
                return Err(Error::AllMasked);
            }
            let maximum = _mm256_set1_ps(maximum);
            let mut sum = 0.0;
            for start in (0..end).step_by(128) {
                let mut partial = _mm256_setzero_ps();
                for i in (start..end.min(start + 128)).step_by(8) {
                    let shifted = _mm256_sub_ps(_mm256_loadu_ps(src.as_ptr().add(i)), maximum);
                    let exp = exp_neg(shifted);
                    partial = _mm256_add_ps(partial, exp);
                    _mm256_storeu_ps(dst.as_mut_ptr().add(i), exp);
                }
                sum += horizontal_sum(partial);
            }
            let tail = if end != channels {
                let x = _mm256_maskload_ps(src.as_ptr().add(end), tail_mask);
                let x = _mm256_blendv_ps(negative_infinity, x, _mm256_castsi256_ps(tail_mask));
                exp_neg(_mm256_sub_ps(x, maximum))
            } else {
                _mm256_setzero_ps()
            };
            let scale = _mm256_set1_ps(1.0 / (sum + horizontal_sum(tail)));
            for i in (0..end).step_by(8) {
                let p = _mm256_mul_ps(_mm256_loadu_ps(dst.as_ptr().add(i)), scale);
                _mm256_storeu_ps(dst.as_mut_ptr().add(i), p);
            }
            if end != channels {
                _mm256_maskstore_ps(
                    dst.as_mut_ptr().add(end),
                    tail_mask,
                    _mm256_mul_ps(tail, scale),
                );
            }
        }
        Ok(())
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn layer_norm(
        input: &[f32],
        channels: usize,
        gamma: &[f32],
        beta: &[f32],
        epsilon: f32,
        result: &mut [f32],
    ) -> Result<(), Error> {
        let end = channels / 8 * 8;
        let count = channels as f32;
        'row: for (src, dst) in input
            .chunks_exact(channels)
            .zip(result.chunks_exact_mut(channels))
        {
            let mut invalid = _mm256_setzero_ps();
            let anchor = src[0];
            let anchor_vector = _mm256_set1_ps(anchor);
            let mut sum = _mm256_setzero_ps();
            for i in (0..end).step_by(8) {
                let offset = _mm256_sub_ps(_mm256_loadu_ps(src.as_ptr().add(i)), anchor_vector);
                sum = _mm256_add_ps(sum, offset);
            }
            let mean = src[end..]
                .iter()
                .fold(horizontal_sum(sum), |sum, &x| sum + (x - anchor))
                / count;
            let mean_vector = _mm256_set1_ps(mean);
            let mut squares = _mm256_setzero_ps();
            for i in (0..end).step_by(8) {
                let offset = _mm256_sub_ps(_mm256_loadu_ps(src.as_ptr().add(i)), anchor_vector);
                let centered = _mm256_sub_ps(offset, mean_vector);
                squares = _mm256_fmadd_ps(centered, centered, squares);
            }
            let variance = src[end..].iter().fold(horizontal_sum(squares), |sum, &x| {
                let centered = (x - anchor) - mean;
                sum + centered * centered
            }) / count;
            if variance + epsilon < 1e-35 {
                dst.copy_from_slice(&super::super::layer_norm(
                    src, channels, gamma, beta, epsilon,
                )?);
                continue;
            }
            let Ok(scale) = super::super::inv_std(variance, epsilon) else {
                dst.copy_from_slice(&super::super::layer_norm(
                    src, channels, gamma, beta, epsilon,
                )?);
                continue;
            };
            let scale_vector = _mm256_set1_ps(scale);
            for i in (0..end).step_by(8) {
                let offset = _mm256_sub_ps(_mm256_loadu_ps(src.as_ptr().add(i)), anchor_vector);
                let norm = _mm256_mul_ps(_mm256_sub_ps(offset, mean_vector), scale_vector);
                let y = _mm256_add_ps(
                    _mm256_mul_ps(norm, _mm256_loadu_ps(gamma.as_ptr().add(i))),
                    _mm256_loadu_ps(beta.as_ptr().add(i)),
                );
                invalid = _mm256_or_ps(
                    invalid,
                    _mm256_cmp_ps::<_CMP_NLE_UQ>(
                        _mm256_andnot_ps(_mm256_set1_ps(-0.0), y),
                        _mm256_set1_ps(f32::MAX),
                    ),
                );
                _mm256_storeu_ps(dst.as_mut_ptr().add(i), y);
            }
            for i in end..channels {
                let y = ((src[i] - anchor) - mean) * scale * gamma[i] + beta[i];
                if !y.is_finite() {
                    dst.copy_from_slice(&super::super::layer_norm(
                        src, channels, gamma, beta, epsilon,
                    )?);
                    continue 'row;
                }
                dst[i] = y;
            }
            if _mm256_movemask_ps(invalid) != 0 {
                dst.copy_from_slice(&super::super::layer_norm(
                    src, channels, gamma, beta, epsilon,
                )?);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn exp_test(input: [f32; 8]) -> [f32; 8] {
        let mut output = [0.0; 8];
        _mm256_storeu_ps(
            output.as_mut_ptr(),
            exp_neg(_mm256_loadu_ps(input.as_ptr())),
        );
        output
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use super::Error;
    use std::arch::aarch64::*;

    type Lanes8 = [float32x4_t; 2];

    #[inline]
    unsafe fn load8(source: *const f32) -> Lanes8 {
        [vld1q_f32(source), vld1q_f32(source.add(4))]
    }

    #[inline]
    unsafe fn store8(dest: *mut f32, value: Lanes8) {
        vst1q_f32(dest, value[0]);
        vst1q_f32(dest.add(4), value[1]);
    }

    #[inline]
    unsafe fn exp_neg(x: float32x4_t) -> float32x4_t {
        let cutoff = vdupq_n_f32(-20.0);
        let below = vcltq_f32(x, cutoff);
        let x = vmaxq_f32(cutoff, x);
        let n = vrndnq_f32(vmulq_f32(x, vdupq_n_f32(std::f32::consts::LOG2_E)));
        let r = vfmsq_f32(x, n, vdupq_n_f32(std::f32::consts::LN_2));
        let r2 = vmulq_f32(r, r);
        let even = vfmaq_f32(
            vdupq_n_f32(0.5),
            r2,
            vfmaq_f32(vdupq_n_f32(1.0 / 24.0), r2, vdupq_n_f32(1.0 / 720.0)),
        );
        let odd = vfmaq_f32(
            vdupq_n_f32(1.0),
            r2,
            vfmaq_f32(vdupq_n_f32(1.0 / 6.0), r2, vdupq_n_f32(1.0 / 120.0)),
        );
        let poly = vfmaq_f32(vfmaq_f32(vdupq_n_f32(1.0), r, odd), r2, even);
        let scale = vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(n), vdupq_n_s32(127)));
        let value = vmulq_f32(poly, vreinterpretq_f32_s32(scale));
        vreinterpretq_f32_u32(vbicq_u32(vreinterpretq_u32_f32(value), below))
    }

    #[inline]
    unsafe fn sigmoid(x: float32x4_t) -> float32x4_t {
        let magnitude = vreinterpretq_u32_f32(vabsq_f32(x));
        let exp = exp_neg(vreinterpretq_f32_u32(vorrq_u32(
            magnitude,
            vdupq_n_u32(0x8000_0000),
        )));
        let one = vdupq_n_f32(1.0);
        let negative = vcltq_s32(vreinterpretq_s32_f32(x), vdupq_n_s32(0));
        vdivq_f32(vbslq_f32(negative, exp, one), vaddq_f32(one, exp))
    }

    pub(super) unsafe fn activate<const SILU: bool>(values: &mut [f32]) {
        let mut blocks = values.chunks_exact_mut(4);
        for block in blocks.by_ref() {
            let x = vld1q_f32(block.as_ptr());
            let sigmoid = sigmoid(x);
            let y = if SILU {
                vbslq_f32(
                    vceqq_f32(x, vdupq_n_f32(f32::NEG_INFINITY)),
                    vdupq_n_f32(-0.0),
                    vmulq_f32(x, sigmoid),
                )
            } else {
                sigmoid
            };
            vst1q_f32(block.as_mut_ptr(), y);
        }
        for x in blocks.into_remainder() {
            *x = if SILU {
                super::super::silu(*x)
            } else {
                super::super::sigmoid(*x)
            };
        }
    }

    pub(super) unsafe fn all_le<const ABS: bool>(values: &[f32], limit: f32) -> bool {
        let mut blocks = values.chunks_exact(4);
        let bound = vdupq_n_f32(limit);
        let mut valid = vdupq_n_u32(u32::MAX);
        for block in blocks.by_ref() {
            let x = vld1q_f32(block.as_ptr());
            let x = if ABS { vabsq_f32(x) } else { x };
            valid = vandq_u32(valid, vcleq_f32(x, bound));
        }
        vminvq_u32(valid) != 0
            && blocks
                .remainder()
                .iter()
                .all(|&x| (if ABS { x.abs() } else { x }) <= limit)
    }

    pub(super) unsafe fn glu(input: &[f32], channels: usize, result: &mut [f32]) {
        let half = channels / 2;
        let bound = vdupq_n_f32(32.0);
        for (src, dst) in input
            .chunks_exact(channels)
            .zip(result.chunks_exact_mut(half))
        {
            let (values, gates) = src.split_at(half);
            let end = half / 4 * 4;
            for i in (0..end).step_by(4) {
                let value = vld1q_f32(values.as_ptr().add(i));
                let gate = vld1q_f32(gates.as_ptr().add(i));
                vst1q_f32(dst.as_mut_ptr().add(i), vmulq_f32(value, sigmoid(gate)));
                if vmaxvq_u32(vcagtq_f32(value, bound)) != 0 {
                    for lane in i..i + 4 {
                        if values[lane].abs() > 32.0 {
                            dst[lane] = values[lane] * super::super::sigmoid(gates[lane]);
                        }
                    }
                }
            }
            for i in end..half {
                dst[i] = values[i] * super::super::sigmoid(gates[i]);
            }
        }
    }

    #[inline]
    unsafe fn horizontal_sum(x: Lanes8) -> f32 {
        let x = vaddq_f32(x[0], x[1]);
        let x = vaddq_f32(x, vextq_f32::<2>(x, x));
        vgetq_lane_f32::<0>(x) + vgetq_lane_f32::<1>(x)
    }

    pub(super) unsafe fn softmax_into(
        input: &[f32],
        channels: usize,
        result: &mut [f32],
    ) -> Result<(), Error> {
        let end = channels / 8 * 8;
        let exp8 = |x: Lanes8, maximum: float32x4_t| {
            [
                exp_neg(vsubq_f32(x[0], maximum)),
                exp_neg(vsubq_f32(x[1], maximum)),
            ]
        };
        for (src, dst) in input
            .chunks_exact(channels)
            .zip(result.chunks_exact_mut(channels))
        {
            let mut maximum = vdupq_n_f32(f32::NEG_INFINITY);
            for i in (0..end).step_by(4) {
                maximum = vmaxq_f32(maximum, vld1q_f32(src.as_ptr().add(i)));
            }
            let maximum = src[end..]
                .iter()
                .copied()
                .fold(vmaxvq_f32(maximum), f32::max);
            if maximum == f32::NEG_INFINITY {
                return Err(Error::AllMasked);
            }
            let maximum = vdupq_n_f32(maximum);
            let mut sum = 0.0;
            for start in (0..end).step_by(128) {
                let mut partial = [vdupq_n_f32(0.0); 2];
                for i in (start..end.min(start + 128)).step_by(8) {
                    let exp = exp8(load8(src.as_ptr().add(i)), maximum);
                    partial = [vaddq_f32(partial[0], exp[0]), vaddq_f32(partial[1], exp[1])];
                    store8(dst.as_mut_ptr().add(i), exp);
                }
                sum += horizontal_sum(partial);
            }
            let tail = if end != channels {
                let mut padded = [f32::NEG_INFINITY; 8];
                padded[..channels - end].copy_from_slice(&src[end..]);
                exp8(load8(padded.as_ptr()), maximum)
            } else {
                [vdupq_n_f32(0.0); 2]
            };
            let scale = vdupq_n_f32(1.0 / (sum + horizontal_sum(tail)));
            for i in (0..end).step_by(4) {
                let p = vmulq_f32(vld1q_f32(dst.as_ptr().add(i)), scale);
                vst1q_f32(dst.as_mut_ptr().add(i), p);
            }
            if end != channels {
                let mut scaled = [0.0; 8];
                store8(
                    scaled.as_mut_ptr(),
                    [vmulq_f32(tail[0], scale), vmulq_f32(tail[1], scale)],
                );
                dst[end..].copy_from_slice(&scaled[..channels - end]);
            }
        }
        Ok(())
    }

    pub(super) unsafe fn layer_norm(
        input: &[f32],
        channels: usize,
        gamma: &[f32],
        beta: &[f32],
        epsilon: f32,
        result: &mut [f32],
    ) -> Result<(), Error> {
        let end = channels / 8 * 8;
        let count = channels as f32;
        let fallback = |src: &[f32], dst: &mut [f32]| {
            dst.copy_from_slice(&super::super::layer_norm(
                src, channels, gamma, beta, epsilon,
            )?);
            Ok::<_, Error>(())
        };
        'row: for (src, dst) in input
            .chunks_exact(channels)
            .zip(result.chunks_exact_mut(channels))
        {
            let anchor = src[0];
            let anchor_vector = vdupq_n_f32(anchor);
            let mut sum = [vdupq_n_f32(0.0); 2];
            for i in (0..end).step_by(8) {
                let x = load8(src.as_ptr().add(i));
                sum = [
                    vaddq_f32(sum[0], vsubq_f32(x[0], anchor_vector)),
                    vaddq_f32(sum[1], vsubq_f32(x[1], anchor_vector)),
                ];
            }
            let mean = src[end..]
                .iter()
                .fold(horizontal_sum(sum), |sum, &x| sum + (x - anchor))
                / count;
            let mean_vector = vdupq_n_f32(mean);
            let mut squares = [vdupq_n_f32(0.0); 2];
            for i in (0..end).step_by(8) {
                let x = load8(src.as_ptr().add(i));
                for h in 0..2 {
                    let centered = vsubq_f32(vsubq_f32(x[h], anchor_vector), mean_vector);
                    squares[h] = vfmaq_f32(squares[h], centered, centered);
                }
            }
            let variance = src[end..].iter().fold(horizontal_sum(squares), |sum, &x| {
                let centered = (x - anchor) - mean;
                sum + centered * centered
            }) / count;
            if variance + epsilon < 1e-35 {
                fallback(src, dst)?;
                continue;
            }
            let Ok(scale) = super::super::inv_std(variance, epsilon) else {
                fallback(src, dst)?;
                continue;
            };
            let scale_vector = vdupq_n_f32(scale);
            let maximum = vdupq_n_f32(f32::MAX);
            let mut valid = vdupq_n_u32(u32::MAX);
            for i in (0..end).step_by(4) {
                let offset = vsubq_f32(vld1q_f32(src.as_ptr().add(i)), anchor_vector);
                let norm = vmulq_f32(vsubq_f32(offset, mean_vector), scale_vector);
                let y = vaddq_f32(
                    vmulq_f32(norm, vld1q_f32(gamma.as_ptr().add(i))),
                    vld1q_f32(beta.as_ptr().add(i)),
                );
                valid = vandq_u32(valid, vcaleq_f32(y, maximum));
                vst1q_f32(dst.as_mut_ptr().add(i), y);
            }
            for i in end..channels {
                let y = ((src[i] - anchor) - mean) * scale * gamma[i] + beta[i];
                if !y.is_finite() {
                    fallback(src, dst)?;
                    continue 'row;
                }
                dst[i] = y;
            }
            if vminvq_u32(valid) == 0 {
                fallback(src, dst)?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) unsafe fn exp_test(input: [f32; 8]) -> [f32; 8] {
        let mut output = [0.0; 8];
        let x = load8(input.as_ptr());
        store8(output.as_mut_ptr(), [exp_neg(x[0]), exp_neg(x[1])]);
        output
    }
}

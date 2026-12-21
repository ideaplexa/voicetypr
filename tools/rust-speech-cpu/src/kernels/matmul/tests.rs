use super::*;

#[test]
fn canonical_four_lane_dot_is_bit_exact_on_every_backend_and_tail() {
    for rows in [1, 2, 3] {
        for features in [1, 3, 4, 5] {
            for cols in [
                0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 33, 640, 1023, 1024, 1025,
            ] {
                let mut input = data(rows * cols, 101);
                let mut weights = data(features * cols, 303);
                if cols >= 8 {
                    input[..8].fill(1.);
                    weights[..8].copy_from_slice(&[
                        2f32.powi(80),
                        1.,
                        0.,
                        0.,
                        -2f32.powi(80),
                        0.,
                        0.,
                        0.,
                    ]);
                }
                let bias = data(features, 707);
                let mut expected = vec![0.; rows * features];
                for m in 0..rows {
                    for n in 0..features {
                        let mut lanes = [0f64; 4];
                        let end = cols / 4 * 4;
                        for k in (0..end).step_by(4) {
                            for l in 0..4 {
                                lanes[l] += f64::from(input[m * cols + k + l])
                                    * f64::from(weights[n * cols + k + l]);
                            }
                        }
                        let mut sum = lanes.iter().sum::<f64>();
                        for k in end..cols {
                            sum +=
                                f64::from(input[m * cols + k]) * f64::from(weights[n * cols + k]);
                        }
                        expected[m * features + n] = (sum + f64::from(bias[n])) as f32;
                    }
                }
                for backend in supported() {
                    let mut actual = vec![0.; expected.len()];
                    linear_f32(
                        &input,
                        rows,
                        &weights,
                        features,
                        cols,
                        Some(&bias),
                        &mut actual,
                        backend,
                    )
                    .unwrap();
                    assert_eq!(
                        actual.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                        expected.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                        "{backend:?} {rows} {features} {cols}"
                    );
                }
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn neon_f64_fma_preserves_reference_bits_for_extreme_f32_products() {
    let m = 3;
    let n = 7;
    let k = 65;
    let scale = [
        f32::from_bits(1),
        f32::MIN_POSITIVE,
        0.125,
        1.0,
        2.0_f32.powi(100),
    ];
    let input: Vec<_> = (0..m * k)
        .map(|i| (if i % 2 == 0 { 1.0 } else { -1.0 }) * scale[i % scale.len()])
        .collect();
    let weights: Vec<_> = (0..n * k)
        .map(|i| (if i % 3 == 0 { -0.5 } else { 0.25 }) * scale[(i * 3) % scale.len()].min(1.0))
        .collect();
    let bias = [0.0, -0.0, f32::from_bits(1), -0.25, 0.5, 1.0, -1.0];
    let mut reference = vec![0.0; m * n];
    let mut actual = vec![0.0; m * n];
    linear_f32(
        &input,
        m,
        &weights,
        n,
        k,
        Some(&bias),
        &mut reference,
        Backend::Scalar,
    )
    .unwrap();
    linear_f32(
        &input,
        m,
        &weights,
        n,
        k,
        Some(&bias),
        &mut actual,
        Backend::Neon,
    )
    .unwrap();
    assert!(reference
        .iter()
        .zip(actual)
        .all(|(a, b)| a.to_bits() == b.to_bits()));
}

#[test]
fn quantization_matches_f64_reference_including_subnormals_and_ties() {
    let mut input = data(1025 * 7, 9921);
    for (row, exponent) in input
        .chunks_mut(1025)
        .zip([0, -126, -140, -149, 100, -20, 20])
    {
        for x in row {
            *x *= 2f32.powi(exponent);
        }
    }
    input[0..9].copy_from_slice(&[127., 0.5, 1.5, 2.5, -0.5, -1.5, -2.5, -127., 0.]);
    let q = quantize_rows(&input, 7, 1025).unwrap();
    for (r, row) in input.chunks(1025).enumerate() {
        for (c, &x) in row.iter().enumerate() {
            assert_eq!(
                q.values[r * 1025 + c],
                (f64::from(x) / f64::from(q.scales[r]))
                    .round_ties_even()
                    .clamp(-127., 127.) as i8
            );
        }
    }
}

#[test]
fn quantize_rows_into_reuses_storage_and_matches_fresh_bits() {
    let mut input = data(3 * 1025, 991);
    let fresh = quantize_rows(&input, 3, 1025).unwrap();
    let mut reused = Q8Rows {
        rows: 0,
        cols: 0,
        values: Vec::new(),
        scales: Vec::new(),
    };
    quantize_rows_into(&input, 3, 1025, &mut reused).unwrap();
    assert_eq!(reused, fresh);
    let values = reused.values.as_ptr();
    let scales = reused.scales.as_ptr();
    input[0] += 0.125;
    input[1025] -= 0.25;
    let fresh = quantize_rows(&input, 3, 1025).unwrap();
    quantize_rows_into(&input, 3, 1025, &mut reused).unwrap();
    assert_eq!(reused, fresh);
    assert_eq!(reused.values.as_ptr(), values);
    assert_eq!(reused.scales.as_ptr(), scales);
}

#[test]
fn immutable_validated_weights_preserve_public_results_and_reject_nonfinite() {
    assert!(matches!(
        F32Weights::new(vec![f32::NAN]),
        Err(Error::NonFinite)
    ));
    let x = data(33 * 3, 11);
    let w = data(33 * 9, 13);
    let validated = F32Weights::new(w.clone()).unwrap();
    for backend in supported() {
        let mut a = vec![0.; 27];
        let mut b = a.clone();
        linear_f32(&x, 3, &w, 9, 33, None, &mut a, backend).unwrap();
        linear_f32_weights(&x, 3, &validated, 9, 33, None, &mut b, backend).unwrap();
        assert_eq!(a, b);
        let xq = quantize_rows(&x, 3, 33).unwrap();
        let wq = quantize_rows(&w, 9, 33).unwrap();
        let vq = Q8Weights::new(wq.clone()).unwrap();
        linear_q8(&xq, &wq, None, &mut a, backend).unwrap();
        linear_q8_weights(&xq, &vq, None, &mut b, backend).unwrap();
        assert_eq!(a, b);
    }
}

const BACKENDS: [Backend; 8] = [
    Backend::Scalar,
    Backend::Auto,
    Backend::Avx2,
    Backend::AvxVnni,
    Backend::Avx512VnniVl,
    Backend::NeonDotprod,
    Backend::Neon,
    Backend::NeonI8mm,
];

fn supported() -> impl Iterator<Item = Backend> {
    BACKENDS.into_iter().filter(|b| b.is_supported())
}

fn data(len: usize, seed: u32) -> Vec<f32> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state as i32 as f64 / i32::MAX as f64) as f32
        })
        .collect()
}

fn bytes(rows: usize, cols: usize, seed: u32) -> Q8Rows {
    Q8Rows {
        rows,
        cols,
        values: data(rows * cols, seed)
            .into_iter()
            .map(|v| (v * 128.0).floor().clamp(-128.0, 127.0) as i8)
            .collect(),
        scales: (0..rows).map(|i| 0.001 * (i + 1) as f32).collect(),
    }
}

#[test]
fn dispatch_and_unsupported_are_explicit() {
    let a = quantize_rows(&[1.0], 1, 1).unwrap();
    for b in BACKENDS {
        eprintln!("{b:?}: supported={}", b.is_supported());
        let mut out = [123.0];
        let q8 = linear_q8(&a, &a, None, &mut out, b);
        let f32 = linear_f32(&[1.0], 1, &[1.0], 1, 1, None, &mut out, b);
        if b.is_supported() {
            assert_eq!(q8, Ok(()));
            assert_eq!(f32, Ok(()));
            assert_eq!(out, [1.0]);
        } else {
            assert_eq!(q8, Err(Error::UnsupportedBackend));
            assert_eq!(f32, Err(Error::UnsupportedBackend));
            assert_eq!(out, [123.0]);
        }
    }
    eprintln!("Auto resolved to {:?}", Backend::Auto.resolve().unwrap());
}

#[test]
fn auto_resolution_prefers_avx512_vnni_vl_before_older_x86_tiers() {
    let resolved = Backend::Auto.resolve().unwrap();
    #[cfg(target_arch = "x86_64")]
    {
        let expected = [Backend::Avx512VnniVl, Backend::AvxVnni, Backend::Avx2]
            .into_iter()
            .find(|backend| backend.is_supported())
            .unwrap_or(Backend::Scalar);
        assert_eq!(resolved, expected);
        if Backend::Avx512VnniVl.is_supported() {
            assert_eq!(resolved, Backend::Avx512VnniVl);
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        assert!(!Backend::Avx512VnniVl.is_supported());
        assert_ne!(resolved, Backend::Avx512VnniVl);
    }
}

#[test]
fn avx512_vnni_vl_q8_matches_scalar_and_avx2_bit_for_bit() {
    if !Backend::Avx512VnniVl.is_supported() {
        assert_eq!(
            Backend::Avx512VnniVl.resolve(),
            Err(Error::UnsupportedBackend)
        );
        return;
    }
    for rows in [1, 2, 3] {
        for features in [1, 3, 4, 5] {
            for cols in [0, 1, 15, 16, 17, 31, 32, 33, 640, 1024, 1025] {
                let a = bytes(rows, cols, 91 + cols as u32);
                let w = bytes(features, cols, 17 + cols as u32);
                let bias = data(features, 7);
                let mut reference = vec![0.0; rows * features];
                linear_q8(&a, &w, Some(&bias), &mut reference, Backend::Scalar).unwrap();
                for baseline in [Backend::Scalar, Backend::Avx2] {
                    if !baseline.is_supported() {
                        continue;
                    }
                    if baseline != Backend::Scalar {
                        linear_q8(&a, &w, Some(&bias), &mut reference, baseline).unwrap();
                    }
                    let mut actual = vec![f32::NAN; rows * features];
                    linear_q8(&a, &w, Some(&bias), &mut actual, Backend::Avx512VnniVl).unwrap();
                    assert_eq!(
                        actual.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                        reference.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                        "{baseline:?}: {rows}x{features}x{cols}"
                    );
                }
            }
        }
    }
}

#[test]
fn quantization_ties_even_zeros_extremes_and_subnormals() {
    let q = quantize_rows(&[127.0, -127.0, 0.5, 1.5, 2.5, -0.5, -1.5, -2.5], 1, 8).unwrap();
    assert_eq!(q.scales, [1.0]);
    assert_eq!(q.values, [127, -127, 0, 2, 2, 0, -2, -2]);
    let q = quantize_rows(&[0.0, -0.0, 0.0, 0.0], 2, 2).unwrap();
    assert_eq!(q.values, [0; 4]);
    assert_eq!(q.scales, [1.0; 2]);
    let q = quantize_rows(&[f32::MAX, -f32::MAX], 1, 2).unwrap();
    assert_eq!(q.values, [127, -127]);
    assert!(q.scales[0].is_finite());
    let tiny = f32::from_bits(1);
    let q = quantize_rows(&[tiny, -tiny], 1, 2).unwrap();
    assert_eq!(q.scales, [tiny]);
    assert_eq!(q.values, [1, -1]);
    let q = quantize_rows(&[], 3, 0).unwrap();
    assert_eq!(q.scales, [1.0; 3]);
    assert!(q.values.is_empty());
}

#[test]
fn subnormal_scale_does_not_clip_row_extrema() {
    let u = f32::from_bits;
    let q = quantize_rows(&[u(190), -u(190), u(1), u(3), -u(5)], 1, 5).unwrap();
    assert_eq!(q.scales, [u(2)]);
    assert_eq!(q.values, [95, -95, 0, 2, -2]);

    for units in 1..=4096 {
        let row = [u(units), -u(units), u(units / 2), -u(units / 3)];
        let q = quantize_rows(&row, 1, row.len()).unwrap();
        let scale = f64::from(q.scales[0]);
        for (&x, byte) in row.iter().zip(q.values) {
            assert!((f64::from(x) - scale * f64::from(byte)).abs() <= scale / 2.0);
        }
    }
}

#[test]
fn quantization_reconstruction_and_reuse() {
    let input = data(7 * 1024, 123);
    let a = quantize_rows(&input, 7, 1024).unwrap();
    let copy = a.clone();
    for r in 0..a.rows {
        for k in 0..a.cols {
            let idx = r * a.cols + k;
            let reconstructed = f64::from(a.values[idx]) * f64::from(a.scales[r]);
            assert!(
                (reconstructed - f64::from(input[idx])).abs() <= f64::from(a.scales[r]) * 0.50001
            );
        }
    }
    for seed in [1, 2, 3] {
        let w = quantize_rows(&data(5 * 1024, seed), 5, 1024).unwrap();
        let mut out = vec![0.0; 7 * 5];
        linear_q8(&a, &w, None, &mut out, Backend::Auto).unwrap();
    }
    assert_eq!(a, copy);
}

#[test]
fn q8_all_tiles_and_tails_match_scalar_exactly() {
    for m in [1, 2, 3, 7] {
        for n in [1, 3, 4, 5, 9] {
            for k in [
                0, 1, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 640, 1024, 1025,
            ] {
                let a = bytes(m, k, 91);
                let w = bytes(n, k, 17);
                let bias = data(n, 7);
                let mut reference = vec![0.0; m * n];
                linear_q8(&a, &w, Some(&bias), &mut reference, Backend::Scalar).unwrap();
                for b in supported() {
                    let mut out = vec![f32::NAN; m * n];
                    linear_q8(&a, &w, Some(&bias), &mut out, b).unwrap();
                    assert_eq!(out, reference, "{b:?}: {m}x{n}x{k}");
                }
            }
        }
    }
}

#[test]
fn q8_extreme_bytes_and_accumulation_boundary() {
    for k in [1, 31, 32, 33, 640, 1024, MAX_Q8_COLS] {
        let a = Q8Rows {
            rows: 3,
            cols: k,
            values: [-128, 127, 0]
                .into_iter()
                .flat_map(|v| vec![v; k])
                .collect(),
            scales: vec![1.0; 3],
        };
        let w = Q8Rows {
            rows: 4,
            cols: k,
            values: [-128, 127, -1, 0]
                .into_iter()
                .flat_map(|v| vec![v; k])
                .collect(),
            scales: vec![1.0; 4],
        };
        for b in supported() {
            let mut out = [0.0; 12];
            linear_q8(&a, &w, None, &mut out, b).unwrap();
            for (i, av) in [-128_i64, 127, 0].into_iter().enumerate() {
                for (j, wv) in [-128_i64, 127, -1, 0].into_iter().enumerate() {
                    assert_eq!(out[i * 4 + j], (av * wv * k as i64) as f32);
                }
            }
        }
    }
}

#[test]
fn q8_raw_integer_lanes_are_exact() {
    for k in [15, 16, 17, 31, 32, 33, 640, 1024, MAX_Q8_COLS] {
        let a = bytes(2, k, 19);
        let w = bytes(4, k, 38);
        let arows = tile_rows(&a.values, 0, 2, k);
        let wrows = tile_rows(&w.values, 0, 4, k);
        let mut expected = [[0_i32; 4]; 2];
        for m in 0..2 {
            for n in 0..4 {
                expected[m][n] = arows[m]
                    .iter()
                    .zip(wrows[n])
                    .map(|(&a, &b)| i64::from(a) * i64::from(b))
                    .sum::<i64>() as i32;
            }
        }
        for b in supported() {
            let actual =
                unsafe { q8_kernel(b.resolve().unwrap())([arows[0], arows[1]], wrows, 2, 4) };
            assert_eq!(actual, expected, "{b:?}, K={k}");
        }
    }
}

#[test]
fn f32_all_tiles_and_tails_match_scalar() {
    for m in [1, 2, 3, 7] {
        for n in [1, 3, 4, 5, 9] {
            for k in [0, 1, 3, 4, 7, 8, 9, 15, 16, 17, 31, 32, 33, 640, 1024, 1025] {
                let a = data(m * k, 13);
                let w = data(n * k, 41);
                let bias = data(n, 5);
                let mut reference = vec![0.0; m * n];
                linear_f32(
                    &a,
                    m,
                    &w,
                    n,
                    k,
                    Some(&bias),
                    &mut reference,
                    Backend::Scalar,
                )
                .unwrap();
                for b in supported() {
                    let mut out = vec![f32::NAN; m * n];
                    linear_f32(&a, m, &w, n, k, Some(&bias), &mut out, b).unwrap();
                    for (&actual, &expected) in out.iter().zip(&reference) {
                        assert!(
                            (actual - expected).abs() <= 1e-4 + 2e-5 * expected.abs(),
                            "{b:?}: {m}x{n}x{k}: {actual} != {expected}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn f32_lane_cancellation_matches_exact_bounded_dots() {
    for k in [1024, 1025] {
        let a = vec![1.0; k];
        let mut alternate = vec![0.0; k];
        let mut sparse = vec![0.0; k];
        for pair in alternate[..1024].chunks_exact_mut(2) {
            pair.copy_from_slice(&[1.0, -0.99999905]);
        }
        for (i, block) in sparse[..1024].chunks_exact_mut(8).enumerate() {
            block[0] = 0.9986;
            block[if i < 64 { 1 } else { 2 }] = -0.9986;
        }
        let tail = if k > 1024 { 0.25 } else { 0.0 };
        alternate[1024..].fill(tail);
        sparse[1024..].fill(tail);
        for (weights, expected) in [(alternate, 0.00048828125 + tail), (sparse, tail)] {
            for backend in supported() {
                let mut out = [f32::NAN];
                linear_f32(&a, 1, &weights, 1, k, None, &mut out, backend).unwrap();
                assert_eq!(out, [expected], "{backend:?}, k={k}");
            }
        }
    }
}

#[test]
fn f32_bias_is_added_before_final_rounding() {
    for backend in supported() {
        let mut out = [0.0];
        linear_f32(
            &[1.0; 5],
            1,
            &[16_777_216.0, 0.0, 0.0, 0.0, 1.0],
            1,
            5,
            Some(&[-16_777_216.0]),
            &mut out,
            backend,
        )
        .unwrap();
        assert_eq!(out, [1.0], "{backend:?}");
    }
}

#[test]
fn f32_zeros_cancellation_and_bias() {
    for k in [0, 1, 33, 640, 1024] {
        for b in supported() {
            let a = vec![0.0; 3 * k];
            let w = vec![1.0; 5 * k];
            let bias = [1.0, -2.0, 3.0, -4.0, 5.0];
            let mut out = [f32::NAN; 15];
            linear_f32(&a, 3, &w, 5, k, Some(&bias), &mut out, b).unwrap();
            assert_eq!(out, bias.repeat(3).as_slice());
            let a: Vec<_> = (0..k)
                .map(|i| if i % 2 == 0 { 1.0 } else { -1.0 })
                .collect();
            linear_f32(&a, 1, &w[..k], 1, k, None, &mut out[..1], b).unwrap();
            assert_eq!(out[0], (k % 2) as f32);
        }
    }
}

#[test]
fn shapes_and_invalid_public_q8_are_rejected_before_output() {
    assert_eq!(quantize_rows(&[], usize::MAX, 2), Err(Error::Shape));
    assert_eq!(quantize_rows(&[1.0], 2, 1), Err(Error::Shape));
    assert_eq!(
        quantize_rows(&[], 0, MAX_Q8_COLS + 1),
        Err(Error::AccumulationOverflow)
    );
    let a = quantize_rows(&[1.0; 3], 1, 3).unwrap();
    for b in supported() {
        let mut out = [99.0];
        for bad in [
            Q8Rows {
                rows: usize::MAX,
                cols: 2,
                values: vec![],
                scales: vec![],
            },
            Q8Rows {
                rows: 1,
                cols: 3,
                values: vec![1; 2],
                scales: vec![1.0],
            },
            Q8Rows {
                rows: 1,
                cols: 3,
                values: vec![1; 3],
                scales: vec![],
            },
            Q8Rows {
                rows: 1,
                cols: 2,
                values: vec![1; 2],
                scales: vec![1.0],
            },
        ] {
            assert_eq!(linear_q8(&a, &bad, None, &mut out, b), Err(Error::Shape));
            assert_eq!(linear_q8(&bad, &a, None, &mut out, b), Err(Error::Shape));
        }
        for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let mut bad = a.clone();
            bad.scales[0] = scale;
            let error = if scale.is_finite() {
                Error::InvalidScale
            } else {
                Error::NonFinite
            };
            assert_eq!(linear_q8(&a, &bad, None, &mut out, b), Err(error));
            assert_eq!(linear_q8(&bad, &a, None, &mut out, b), Err(error));
        }
        assert_eq!(linear_q8(&a, &a, Some(&[]), &mut out, b), Err(Error::Shape));
        assert_eq!(linear_q8(&a, &a, None, &mut [], b), Err(Error::Shape));
        let oversized = Q8Rows {
            rows: 1,
            cols: MAX_Q8_COLS + 1,
            values: vec![0; MAX_Q8_COLS + 1],
            scales: vec![1.0],
        };
        assert_eq!(
            linear_q8(&oversized, &oversized, None, &mut out, b),
            Err(Error::AccumulationOverflow)
        );
        assert_eq!(out, [99.0]);
    }
}

#[test]
fn invalid_f32_shapes_and_nonfinite_inputs() {
    for b in supported() {
        let mut out = [99.0];
        assert_eq!(
            linear_f32(&[], usize::MAX, &[], 1, 2, None, &mut out, b),
            Err(Error::Shape)
        );
        assert_eq!(
            linear_f32(&[1.0], 1, &[], 1, 1, None, &mut out, b),
            Err(Error::Shape)
        );
        assert_eq!(
            linear_f32(&[], 1, &[1.0], 1, 1, None, &mut out, b),
            Err(Error::Shape)
        );
        assert_eq!(
            linear_f32(&[1.0], 1, &[1.0], 1, 1, Some(&[]), &mut out, b),
            Err(Error::Shape)
        );
        assert_eq!(
            linear_f32(&[1.0], 1, &[1.0], 1, 1, None, &mut [], b),
            Err(Error::Shape)
        );
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(quantize_rows(&[value], 1, 1), Err(Error::NonFinite));
            assert_eq!(
                linear_f32(&[value], 1, &[1.0], 1, 1, None, &mut out, b),
                Err(Error::NonFinite)
            );
            assert_eq!(
                linear_f32(&[1.0], 1, &[value], 1, 1, None, &mut out, b),
                Err(Error::NonFinite)
            );
            assert_eq!(
                linear_f32(&[1.0], 1, &[1.0], 1, 1, Some(&[value]), &mut out, b),
                Err(Error::NonFinite)
            );
            let a = quantize_rows(&[1.0], 1, 1).unwrap();
            assert_eq!(
                linear_q8(&a, &a, Some(&[value]), &mut out, b),
                Err(Error::NonFinite)
            );
        }
        assert_eq!(out, [99.0]);
    }
}

#[test]
fn empty_dimensions_and_output_overflow() {
    for b in supported() {
        let empty = quantize_rows(&[], 0, 0).unwrap();
        linear_q8(&empty, &empty, None, &mut [], b).unwrap();
        linear_f32(&[], 0, &[], usize::MAX, 0, None, &mut [], b).unwrap();
        linear_f32(&[], usize::MAX, &[], 0, 0, None, &mut [], b).unwrap();
        let mut out = [9.0];
        assert_eq!(
            linear_f32(&[f32::MAX], 1, &[2.0], 1, 1, None, &mut out, b),
            Err(Error::NonFinite)
        );
        let a = Q8Rows {
            rows: 1,
            cols: 1,
            values: vec![1],
            scales: vec![f32::MAX],
        };
        assert_eq!(linear_q8(&a, &a, None, &mut out, b), Err(Error::NonFinite));
        let zero = Q8Rows {
            values: vec![0],
            ..a.clone()
        };
        linear_q8(&zero, &a, None, &mut out, b).unwrap();
        assert_eq!(out, [0.0]);
    }
}

#[test]
fn fast_column_ranges_match_full_linear_bits() {
    if !fast::available(Backend::Avx2) {
        return;
    }
    const GUARD: usize = 64;
    const SENTINEL: f32 = -12345.0;
    for (m, n, k) in [
        (1, 33, 300),
        (2, 17, 260),
        (5, 16, 257),
        (6, 48, 256),
        (11, 49, 512),
        (13, 80, 600),
        (7, 1024, 4096),
    ] {
        let a = data(m * k, 3 + m as u32);
        let w = F32Weights::new(data(n * k, 5 + n as u32)).unwrap();
        let mut full = vec![0.0; m * n];
        fast::linear(
            &a,
            m,
            &w,
            n,
            k,
            None,
            &mut full,
            Backend::Avx2,
            F32Tier::Neon,
        )
        .unwrap();
        for width in [16, 32, 48] {
            for start in (0..n).step_by(width) {
                let cols = start..(start + width).min(n);
                let mut buffer = vec![SENTINEL; GUARD + m * n + GUARD];
                // SAFETY: the `m * n` output sits inside `buffer` between two
                // guards, and nothing else touches it.
                unsafe {
                    fast::linear_columns_in_place(
                        &a,
                        m,
                        &w,
                        n,
                        k,
                        cols.clone(),
                        buffer.as_mut_ptr().add(GUARD),
                        m * n,
                        Backend::Avx2,
                    )
                }
                .unwrap();
                let (before, rest) = buffer.split_at(GUARD);
                let (out, after) = rest.split_at(m * n);
                for (side, guard) in [("before", before), ("after", after)] {
                    for (i, value) in guard.iter().enumerate() {
                        assert_eq!(
                            value.to_bits(),
                            SENTINEL.to_bits(),
                            "m {m} n {n} k {k} cols {cols:?} wrote guard {side} {i}"
                        );
                    }
                }
                for row in 0..m {
                    for col in 0..n {
                        let expected = if cols.contains(&col) {
                            full[row * n + col]
                        } else {
                            SENTINEL
                        };
                        assert_eq!(
                            out[row * n + col].to_bits(),
                            expected.to_bits(),
                            "m {m} n {n} k {k} cols {cols:?} row {row} col {col}"
                        );
                    }
                }
            }
        }
        let mut out = vec![0.0; m * n];
        // SAFETY: `out` holds `m * n` values and nothing else touches it.
        let misaligned = unsafe {
            fast::linear_columns_in_place(
                &a,
                m,
                &w,
                n,
                k,
                8..24,
                out.as_mut_ptr(),
                m * n,
                Backend::Avx2,
            )
        };
        assert_eq!(misaligned, Err(Error::Shape));
        // SAFETY: as above; the call is refused before it writes.
        let short = unsafe {
            fast::linear_columns_in_place(
                &a,
                m,
                &w,
                n,
                k,
                0..16,
                out.as_mut_ptr(),
                m * n - 1,
                Backend::Avx2,
            )
        };
        assert_eq!(short, Err(Error::Shape));
    }
}

#[test]
fn finite_rejects_every_non_finite_value_at_every_position() {
    let rejected = [
        0x7fc0_0000_u32, // quiet NaN
        0xffc0_0000,     // negative quiet NaN
        0x7f80_0001,     // signalling NaN
        0x7fa0_0000,     // NaN with a payload
        0x7f80_0000,     // +Inf
        0xff80_0000,     // -Inf
    ];
    let accepted = [
        0x0000_0000_u32, // +0
        0x8000_0000,     // -0
        0x0000_0001,     // smallest subnormal
        0x8000_0001,     // smallest negative subnormal
        0x007f_ffff,     // largest subnormal
        0x7f7f_ffff,     // f32::MAX
        0xff7f_ffff,     // f32::MIN
    ];
    for len in (0..=520).chain([767, 768, 769, 1024, 4099]) {
        let mut values = data(len, 7 + len as u32);
        for (i, bits) in accepted.iter().enumerate() {
            if let Some(value) = values.get_mut(i * 37 % len.max(1)) {
                *value = f32::from_bits(*bits);
            }
        }
        assert_eq!(finite(&values), Ok(()), "len {len}");
        for position in 0..len {
            let kept = values[position];
            for bits in rejected {
                values[position] = f32::from_bits(bits);
                assert_eq!(
                    finite(&values),
                    Err(Error::NonFinite),
                    "len {len} position {position} bits {bits:#x}"
                );
            }
            values[position] = kept;
        }
    }
}

use super::{TILE_M, TILE_N};
use std::arch::aarch64::*;

type Tile = [[i32; TILE_N]; TILE_M];

#[target_feature(enable = "neon")]
pub(super) unsafe fn quantize8(values: &[f32], scale: f32, zp: i32, max: i32) -> [u32; 8] {
    let scale = vdupq_n_f32(scale);
    let lo = vdupq_n_f32(-zp as f32);
    let hi = vdupq_n_f32((max - zp) as f32);
    let zero = vdupq_n_s32(zp);
    let mut out = [0; 8];
    for i in [0, 4] {
        let x = vdivq_f32(vld1q_f32(values.as_ptr().add(i)), scale);
        let clamped = vminq_f32(hi, vmaxq_f32(lo, x));
        let quantized = vaddq_s32(vcvtnq_s32_f32(clamped), zero);
        vst1q_u32(out.as_mut_ptr().add(i), vreinterpretq_u32_s32(quantized));
    }
    out
}

/// Minimum and maximum of `input` and zero, as the scalar `f32::min`/`max` fold computes them.
#[target_feature(enable = "neon")]
pub(super) unsafe fn extrema(input: &[f32]) -> (f32, f32) {
    let mut lo = [vdupq_n_f32(0.0); 4];
    let mut hi = lo;
    let blocks = input.chunks_exact(16);
    let tail = blocks.remainder();
    for block in blocks {
        for i in 0..4 {
            let x = vld1q_f32(block.as_ptr().add(i * 4));
            lo[i] = vminnmq_f32(lo[i], x);
            hi[i] = vmaxnmq_f32(hi[i], x);
        }
    }
    let lo = vminnmq_f32(vminnmq_f32(lo[0], lo[1]), vminnmq_f32(lo[2], lo[3]));
    let hi = vmaxnmq_f32(vmaxnmq_f32(hi[0], hi[1]), vmaxnmq_f32(hi[2], hi[3]));
    tail.iter()
        .fold((vminnmvq_f32(lo), vmaxnmvq_f32(hi)), |(lo, hi), &x| {
            (lo.min(x), hi.max(x))
        })
}

/// The affine epilogue for one full tile row, bit-identical to the scalar f64 path.
#[allow(clippy::too_many_arguments)]
#[target_feature(enable = "neon")]
pub(super) unsafe fn epilogue(
    dots: &[i32; TILE_N],
    centered: bool,
    za: i32,
    affine: i32,
    scale_a: f32,
    zero_points: &[i32],
    sums: &[i32],
    scales: &[f32],
    bias: Option<&[f32]>,
    out: &mut [f32],
) -> bool {
    let za = vdupq_n_s32(za);
    let affine = vdupq_n_s32(affine);
    let centre = vdupq_n_s32(if centered { 128 } else { 0 });
    let scale_a = vdupq_n_f64(f64::from(scale_a));
    let limit = vdupq_n_f32(f32::MAX);
    let mut finite = vdupq_n_u32(u32::MAX);
    for i in (0..TILE_N).step_by(4) {
        let sum = vld1q_s32(sums.as_ptr().add(i));
        let raw = vmlaq_s32(vld1q_s32(dots.as_ptr().add(i)), centre, sum);
        let fixed = vmlaq_s32(
            vmlsq_s32(raw, za, sum),
            affine,
            vld1q_s32(zero_points.as_ptr().add(i)),
        );
        let scale_w = vld1q_f32(scales.as_ptr().add(i));
        let bias = bias.map_or(vdupq_n_f32(0.0), |b| vld1q_f32(b.as_ptr().add(i)));
        let half = |fixed: int32x2_t, scale_w: float32x2_t, bias: float32x2_t| {
            let x = vmulq_f64(
                vmulq_f64(vcvtq_f64_s64(vmovl_s32(fixed)), scale_a),
                vcvt_f64_f32(scale_w),
            );
            vcvt_f32_f64(vaddq_f64(x, vcvt_f64_f32(bias)))
        };
        let values = vcombine_f32(
            half(
                vget_low_s32(fixed),
                vget_low_f32(scale_w),
                vget_low_f32(bias),
            ),
            half(
                vget_high_s32(fixed),
                vget_high_f32(scale_w),
                vget_high_f32(bias),
            ),
        );
        finite = vandq_u32(finite, vcaleq_f32(values, limit));
        vst1q_f32(out.as_mut_ptr().add(i), values);
    }
    vminvq_u32(finite) == u32::MAX
}

#[target_feature(enable = "neon,i8mm")]
pub(super) unsafe fn i8mm(a: &[u32], w: &[i8], groups: usize, rows: usize) -> Tile {
    match rows {
        1 => i8mm_rows::<1, 1>(a, w, groups),
        2 => i8mm_rows::<2, 1>(a, w, groups),
        3 => i8mm_rows::<3, 2>(a, w, groups),
        4 => i8mm_rows::<4, 2>(a, w, groups),
        5 => i8mm_rows::<5, 3>(a, w, groups),
        6 => i8mm_rows::<6, 3>(a, w, groups),
        _ => unreachable!(),
    }
}

#[target_feature(enable = "neon,i8mm")]
unsafe fn i8mm_rows<const M: usize, const PAIRS: usize>(
    a: &[u32],
    w: &[i8],
    groups: usize,
) -> Tile {
    let mut acc = [[vdupq_n_s32(0); 8]; PAIRS];
    for k in (0..groups).step_by(2) {
        let panel = w.as_ptr().add(k * TILE_N * 4);
        let activations: [uint8x16_t; PAIRS] = std::array::from_fn(|pair| {
            let lo = pair * 2;
            let hi = (lo + 1).min(M - 1);
            let row = |r| {
                u64::from(*a.get_unchecked(k * M + r))
                    | (u64::from(*a.get_unchecked((k + 1) * M + r)) << 32)
            };
            vreinterpretq_u8_u64(vcombine_u64(vcreate_u64(row(lo)), vcreate_u64(row(hi))))
        });
        for n in 0..8 {
            let weight = vld1q_s8(panel.add(n * 16));
            for (dst, x) in acc.iter_mut().zip(activations) {
                std::arch::asm!(
                    "usmmla {sum:v}.4s, {a:v}.16b, {w:v}.16b",
                    sum = inout(vreg) dst[n], w = in(vreg) weight, a = in(vreg) x,
                    options(pure, nomem, nostack),
                );
            }
        }
    }
    let mut out = [[0; TILE_N]; TILE_M];
    for (m, dst) in out.iter_mut().take(M).enumerate() {
        for (pair, &sum) in acc[m / 2].iter().enumerate() {
            let values = if m.is_multiple_of(2) {
                vget_low_s32(sum)
            } else {
                vget_high_s32(sum)
            };
            vst1_s32(dst.as_mut_ptr().add(pair * 2), values);
        }
    }
    out
}

#[target_feature(enable = "neon,dotprod")]
pub(super) unsafe fn dot(a: &[u32], w: &[i8], groups: usize, rows: usize) -> Tile {
    match rows {
        1 => dot_rows::<1>(a, w, groups),
        2 => dot_rows::<2>(a, w, groups),
        3 => dot_rows::<3>(a, w, groups),
        4 => dot_rows::<4>(a, w, groups),
        5 => dot_rows::<5>(a, w, groups),
        6 => dot_rows::<6>(a, w, groups),
        _ => unreachable!(),
    }
}

#[target_feature(enable = "neon,dotprod")]
unsafe fn dot_rows<const M: usize>(a: &[u32], w: &[i8], groups: usize) -> Tile {
    let mut acc = [[vdupq_n_s32(0); 4]; M];
    for k in 0..groups {
        let panel = w.as_ptr().add(k * TILE_N * 4);
        let weights = [
            vld1q_s8(panel),
            vld1q_s8(panel.add(16)),
            vld1q_s8(panel.add(32)),
            vld1q_s8(panel.add(48)),
        ];
        for (m, dst) in acc.iter_mut().enumerate() {
            let codes = *a.get_unchecked(k * M + m) ^ 0x8080_8080;
            let x = vreinterpretq_s8_u32(vdupq_n_u32(codes));
            for (sum, weight) in dst.iter_mut().zip(weights) {
                std::arch::asm!(
                    "sdot {sum:v}.4s, {w:v}.16b, {a:v}.16b",
                    sum = inout(vreg) *sum, w = in(vreg) weight, a = in(vreg) x,
                    options(pure, nomem, nostack),
                );
            }
        }
    }
    store(acc)
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn widen(a: &[u32], w: &[i8], groups: usize, rows: usize, k4: bool) -> Tile {
    if k4 {
        widen_dispatch::<4>(a, w, groups, rows)
    } else {
        widen_dispatch::<2>(a, w, groups, rows)
    }
}

#[target_feature(enable = "neon")]
unsafe fn widen_dispatch<const K: usize>(a: &[u32], w: &[i8], groups: usize, rows: usize) -> Tile {
    match rows {
        1 => widen_rows::<1, K>(a, w, groups),
        2 => widen_rows::<2, K>(a, w, groups),
        3 => widen_rows::<3, K>(a, w, groups),
        4 => widen_rows::<4, K>(a, w, groups),
        5 => widen_rows::<5, K>(a, w, groups),
        6 => widen_rows::<6, K>(a, w, groups),
        _ => unreachable!(),
    }
}

#[target_feature(enable = "neon")]
unsafe fn widen_rows<const M: usize, const K: usize>(a: &[u32], w: &[i8], groups: usize) -> Tile {
    let mut acc = [[vdupq_n_s32(0); 4]; M];
    for k in 0..groups {
        let panel = w.as_ptr().add(k * TILE_N * K);
        let weights = if K == 4 {
            let p = vld4q_s8(panel);
            [p.0, p.1, p.2, p.3]
        } else {
            let p = vld2q_s8(panel);
            [p.0, p.1, p.1, p.1]
        };
        for (lane, weight) in weights.into_iter().take(K).enumerate() {
            let lo = vmovl_s8(vget_low_s8(weight));
            let hi = vmovl_high_s8(weight);
            for (m, dst) in acc.iter_mut().enumerate() {
                let codes = *a.get_unchecked(k * M + m);
                let x = ((codes >> (lane * (32 / K))) & 255) as i16;
                let x = vdupq_n_s16(x);
                dst[0] = vmlal_s16(dst[0], vget_low_s16(lo), vget_low_s16(x));
                dst[1] = vmlal_high_s16(dst[1], lo, x);
                dst[2] = vmlal_s16(dst[2], vget_low_s16(hi), vget_low_s16(x));
                dst[3] = vmlal_high_s16(dst[3], hi, x);
            }
        }
    }
    store(acc)
}

#[target_feature(enable = "neon")]
unsafe fn store<const M: usize>(acc: [[int32x4_t; 4]; M]) -> Tile {
    let mut out = [[0; TILE_N]; TILE_M];
    for (row, sums) in out.iter_mut().zip(acc) {
        for (dst, sum) in row.chunks_exact_mut(4).zip(sums) {
            vst1q_s32(dst.as_mut_ptr(), sum);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernels::matmul::affine::{linear_affine_widened, AffineActivations, AffineWeights};
    use crate::kernels::matmul::Backend;

    #[test]
    fn arm_extrema_matches_scalar_fold_with_signed_zeros_and_tails() {
        let pool = [
            0.0,
            -0.0,
            3.5,
            -2.25,
            f32::MIN_POSITIVE,
            -f32::from_bits(1),
            1e30,
            -1e30,
        ];
        for len in 0..=67 {
            for seed in 0..8 {
                let input: Vec<f32> = (0..len)
                    .map(|i| pool[(i * 5 + seed * 3 + i / 7) % 8])
                    .collect();
                for slice in [&input[..], &input[len.min(seed)..]] {
                    let want = slice
                        .iter()
                        .fold((0.0_f32, 0.0_f32), |(lo, hi), &x| (lo.min(x), hi.max(x)));
                    let got = unsafe { extrema(slice) };
                    assert_eq!(
                        (got.0.to_bits(), got.1.to_bits()),
                        (want.0.to_bits(), want.1.to_bits())
                    );
                }
            }
        }
    }

    #[test]
    fn arm_affine_neon_quantizer_matches_ties_and_subnormals() {
        for scale in [f32::from_bits(1), f32::MIN_POSITIVE, 0.125, 1.0, f32::MAX] {
            for (zp, max) in [(0, 255), (127, 255), (255, 255), (64, 127)] {
                let values = [
                    -1.5 * scale,
                    -0.5 * scale,
                    -0.0,
                    0.5 * scale,
                    1.5 * scale,
                    2.5 * scale,
                    f32::MAX,
                    -f32::MAX,
                ];
                let actual = unsafe { quantize8(&values, scale, zp, max) };
                let expected = values.map(|x| {
                    ((x / scale)
                        .clamp(-zp as f32, (max - zp) as f32)
                        .round_ties_even() as i32
                        + zp) as u32
                });
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn arm_affine_full_range_matches_scalar_with_tails() {
        assert!(Backend::Neon.is_supported());
        for rows in 1..=13 {
            for (n, k) in [(1, 1), (15, 7), (16, 8), (17, 12), (31, 33), (17, 4096)] {
                let values: Vec<_> = (0..n * k)
                    .map(|i| match (i / 4 + i / k) % 4 {
                        0 => 0u8,
                        1 => 255,
                        2 => (i * 197 + i / 3) as u8,
                        _ => 128,
                    })
                    .collect();
                let input: Vec<_> = (0..rows * k)
                    .map(|i| match (i / 4 + i / k) % 4 {
                        0 => 235.0f32,
                        1 => -20.0,
                        2 => (i % 31) as f32 * 0.5,
                        _ => 234.5,
                    })
                    .collect();
                let zero_points: Vec<_> = (0..n).map(|i| (i * 47) as u8).collect();
                let scales: Vec<_> = (0..n).map(|i| 0.017 + i as f32 * 0.0007).collect();
                let bias: Vec<_> = (0..n).map(|i| 0.084 - i as f32 * 0.007).collect();
                for per_frame in [false, true] {
                    let run = |backend, k4, range: std::ops::Range<usize>| {
                        let a = AffineActivations::quantize_range(
                            &input, rows, k, per_frame, backend, 255, k4,
                        )
                        .unwrap();
                        let w = AffineWeights::pack_for_backend(
                            &values,
                            &scales,
                            &zero_points,
                            k,
                            128,
                            k4,
                            backend,
                        )
                        .unwrap();
                        let mut out = vec![0.0; range.len() * n];
                        linear_affine_widened(&a, &w, range, Some(&bias), &mut out, backend)
                            .unwrap();
                        out.into_iter().map(f32::to_bits).collect::<Vec<_>>()
                    };
                    let exact = run(Backend::Scalar, false, 0..rows);
                    let range = if rows > 6 { 6..rows } else { 0..rows };
                    for backend in [
                        Backend::Neon,
                        Backend::NeonDotprod,
                        Backend::NeonI8mm,
                        Backend::Auto,
                    ]
                    .into_iter()
                    .filter(|backend| backend.is_supported())
                    {
                        assert_eq!(run(backend, false, 0..rows), exact);
                        if k.is_multiple_of(4) {
                            assert_eq!(run(backend, true, 0..rows), exact);
                            assert_eq!(run(backend, true, range.clone()), exact[range.start * n..]);
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "native microbenchmark; QEMU timings are not evidence"]
    fn arm_affine_throughput() {
        use std::{hint::black_box, time::Instant};

        for (k, n) in [(1024, 1024), (1024, 4096), (4096, 1024)] {
            let groups = k / 4;
            let input: Vec<_> = (0..groups * TILE_M)
                .map(|i| (i as u32).wrapping_mul(3_199_315_211))
                .collect();
            let weights: Vec<_> = (0..k * n).map(|i| (i ^ (i >> 7)) as i8).collect();
            let mut tiers = vec![("neon", Backend::Neon)];
            if Backend::NeonDotprod.is_supported() {
                tiers.push(("dotprod", Backend::NeonDotprod));
            }
            if Backend::NeonI8mm.is_supported() {
                tiers.push(("i8mm", Backend::NeonI8mm));
            }
            let i8mm_weights: Vec<_> = (0..k * n)
                .map(|i| {
                    let group = i / 128;
                    let lane = i % 8;
                    let col = i % 128 / 8;
                    weights[(group * 2 + lane / 4) * 64 + col * 4 + lane % 4]
                })
                .collect();
            let run = |backend, rounds| {
                let weights = if backend == Backend::NeonI8mm {
                    &i8mm_weights
                } else {
                    &weights
                };
                let start = Instant::now();
                for _ in 0..rounds {
                    for panel in weights.chunks_exact(k * TILE_N) {
                        let out = unsafe {
                            match backend {
                                Backend::NeonI8mm => {
                                    i8mm(black_box(&input), black_box(panel), groups, TILE_M)
                                }
                                Backend::NeonDotprod => {
                                    dot(black_box(&input), black_box(panel), groups, TILE_M)
                                }
                                _ => {
                                    widen(black_box(&input), black_box(panel), groups, TILE_M, true)
                                }
                            }
                        };
                        black_box(out);
                    }
                }
                start.elapsed()
            };
            let probe = run(Backend::Neon, 4).as_secs_f64();
            let rounds = (0.25 * 4.0 / probe).clamp(4.0, 2048.0) as usize;
            for (_, backend) in &tiers {
                run(*backend, 4);
            }
            let mut observations = vec![vec![]; tiers.len()];
            for i in 0..6 {
                for j in 0..tiers.len() {
                    let tier = (i + j) % tiers.len();
                    let elapsed = run(tiers[tier].1, rounds).as_secs_f64();
                    observations[tier].push((TILE_M * n * k * rounds) as f64 / elapsed / 1e9);
                }
            }
            for ((tier, _), mut data) in tiers.into_iter().zip(observations) {
                data.sort_by(f64::total_cmp);
                println!(
                    "arm_affine tier={tier} m={TILE_M} n={n} k={k} samples={} median_gmac_s={:.3} min={:.3} max={:.3}",
                    data.len(), (data[2] + data[3]) / 2.0, data[0], data[5],
                );
            }
        }
    }

    #[cfg(kleidiai_sme)]
    #[test]
    fn sme_u8_affine_matches_scalar_bits() {
        if !crate::kernels::matmul::sme::available() {
            return;
        }
        for (rows, n, k) in [(1, 16, 4), (7, 37, 64), (40, 300, 1024), (13, 64, 4096)] {
            let values: Vec<u8> = (0..n * k).map(|i| (i * 7919 % 251) as u8).collect();
            let input: Vec<f32> = (0..rows * k)
                .map(|i| ((i * 104_729 % 1_009) as f32 - 500.0) * 0.013)
                .collect();
            let zero_points: Vec<u8> = (0..n).map(|i| (i * 47) as u8).collect();
            let scales: Vec<f32> = (0..n).map(|i| 0.017 + i as f32 * 0.0007).collect();
            let bias: Vec<f32> = (0..n).map(|i| 0.084 - i as f32 * 0.007).collect();
            for per_frame in [false, true] {
                let run = |backend, sme: bool, range: std::ops::Range<usize>| {
                    let k4 = backend != Backend::Scalar;
                    let a = AffineActivations::quantize_range(
                        &input, rows, k, per_frame, backend, 255, k4,
                    )
                    .unwrap();
                    let w = if sme {
                        AffineWeights::pack_sme_u8(&values, &scales, &zero_points, k, 128)
                    } else {
                        AffineWeights::pack_for_backend(
                            &values,
                            &scales,
                            &zero_points,
                            k,
                            128,
                            k4,
                            backend,
                        )
                    }
                    .unwrap();
                    let mut out = vec![0.0; range.len() * n];
                    linear_affine_widened(&a, &w, range, Some(&bias), &mut out, backend).unwrap();
                    out.into_iter().map(f32::to_bits).collect::<Vec<_>>()
                };
                let exact = run(Backend::Scalar, false, 0..rows);
                let range = if rows > 6 { 6..rows } else { 0..rows };
                for backend in [Backend::Neon, Backend::NeonDotprod, Backend::NeonI8mm]
                    .into_iter()
                    .filter(|backend| backend.is_supported())
                {
                    assert_eq!(run(backend, true, 0..rows), exact, "{rows}x{n}x{k}");
                    assert_eq!(run(backend, true, range.clone()), exact[range.start * n..]);
                }
            }
        }
    }

    #[cfg(all(kleidiai_sme, feature = "arm-bench"))]
    #[test]
    fn sme_u8_column_slices_match_per_tile_bits() {
        use crate::kernels::matmul::affine::{linear_affine_sme_chunks, quantize_shared_chunks};
        if !crate::kernels::matmul::sme::available() {
            return;
        }
        for (rows, n, k, threads) in [(7, 37, 64, 3), (40, 300, 1024, 4), (13, 64, 256, 2)] {
            let values: Vec<u8> = (0..n * k).map(|i| (i * 7919 % 251) as u8).collect();
            let input: Vec<f32> = (0..rows * k)
                .map(|i| ((i * 104_729 % 1_009) as f32 - 500.0) * 0.013)
                .collect();
            let zero_points: Vec<u8> = (0..n).map(|i| (i * 47) as u8).collect();
            let scales: Vec<f32> = (0..n).map(|i| 0.017 + i as f32 * 0.0007).collect();
            let bias: Vec<f32> = (0..n).map(|i| 0.084 - i as f32 * 0.007).collect();
            let backend = Backend::NeonDotprod;
            if !backend.is_supported() {
                return;
            }
            let chunks =
                quantize_shared_chunks(&input, rows, k, TILE_M, backend, 255, true).unwrap();
            let neon = AffineWeights::pack_for_backend(
                &values,
                &scales,
                &zero_points,
                k,
                128,
                true,
                backend,
            )
            .unwrap();
            let mut expected = vec![0.0f32; rows * n];
            for (a, out) in chunks.iter().zip(expected.chunks_mut(TILE_M * n)) {
                linear_affine_widened(a, &neon, 0..out.len() / n, Some(&bias), out, backend)
                    .unwrap();
            }
            let mut sme = AffineWeights::pack_for_backend(
                &values,
                &scales,
                &zero_points,
                k,
                128,
                true,
                backend,
            )
            .unwrap();
            sme.use_sme_u8(&values).unwrap();
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap();
            let mut got = vec![0.0f32; rows * n];
            pool.install(|| linear_affine_sme_chunks(&chunks, &sme, Some(&bias), &mut got))
                .unwrap();
            assert_eq!(
                got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                expected.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                "{rows}x{n}x{k} threads={threads}"
            );
        }
    }

    #[cfg(all(kleidiai_sme, feature = "arm-bench"))]
    #[test]
    fn sme_u8_row_major_codes_match_per_tile_bits() {
        use crate::kernels::matmul::affine::{
            linear_affine_sme_chunks, params_from_extrema, quantize_fixed_chunk,
            quantize_fixed_chunk_rows, quantize_shared_chunks, quantize_shared_chunks_rows,
        };
        use crate::kernels::matmul::Error;
        if !crate::kernels::matmul::sme::available() {
            return;
        }
        let backend = Backend::NeonDotprod;
        if !backend.is_supported() {
            return;
        }
        for (rows, n, k, chunk_rows, threads) in [
            (7, 37, 68, TILE_M, 3),
            (40, 300, 1024, 2 * TILE_M, 4),
            (13, 64, 260, TILE_M, 2),
        ] {
            let values: Vec<u8> = (0..n * k).map(|i| (i * 7919 % 251) as u8).collect();
            let input: Vec<f32> = (0..rows * k)
                .map(|i| ((i * 104_729 % 1_009) as f32 - 500.0) * 0.013)
                .collect();
            let zero_points: Vec<u8> = (0..n).map(|i| (i * 47) as u8).collect();
            let scales: Vec<f32> = (0..n).map(|i| 0.017 + i as f32 * 0.0007).collect();
            let bias: Vec<f32> = (0..n).map(|i| 0.084 - i as f32 * 0.007).collect();
            let neon = AffineWeights::pack_for_backend(
                &values,
                &scales,
                &zero_points,
                k,
                128,
                true,
                backend,
            )
            .unwrap();
            let tiles =
                quantize_shared_chunks(&input, rows, k, chunk_rows, backend, 255, true).unwrap();
            let mut expected = vec![0.0f32; rows * n];
            for (a, out) in tiles.iter().zip(expected.chunks_mut(chunk_rows * n)) {
                linear_affine_widened(a, &neon, 0..out.len() / n, Some(&bias), out, backend)
                    .unwrap();
            }
            let row_major =
                quantize_shared_chunks_rows(&input, rows, k, chunk_rows, backend, 255).unwrap();
            assert_eq!(
                linear_affine_widened(
                    &row_major[0],
                    &neon,
                    0..row_major[0].rows,
                    Some(&bias),
                    &mut vec![0.0; row_major[0].rows * n],
                    backend,
                ),
                Err(Error::Shape)
            );
            let (lo, hi) = input
                .iter()
                .fold((0.0f32, 0.0f32), |(lo, hi), &x| (lo.min(x), hi.max(x)));
            let params = params_from_extrema(lo, hi, 255).unwrap();
            let fixed: Vec<_> = input
                .chunks(TILE_M * k)
                .map(|part| quantize_fixed_chunk_rows(part, k, params, 255).unwrap())
                .collect();
            let fixed_tiles: Vec<_> = input
                .chunks(TILE_M * k)
                .map(|part| quantize_fixed_chunk(part, k, params, 255, true).unwrap())
                .collect();
            let mut sme = AffineWeights::pack_for_backend(
                &values,
                &scales,
                &zero_points,
                k,
                128,
                true,
                backend,
            )
            .unwrap();
            sme.use_sme_u8(&values).unwrap();
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap();
            let bits = |x: &[f32]| x.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            for (label, chunks) in [
                ("shared rows", &row_major),
                ("fixed rows", &fixed),
                ("fixed tiles", &fixed_tiles),
            ] {
                let mut got = vec![0.0f32; rows * n];
                pool.install(|| linear_affine_sme_chunks(chunks, &sme, Some(&bias), &mut got))
                    .unwrap();
                assert_eq!(
                    bits(&got),
                    bits(&expected),
                    "{label} {rows}x{n}x{k} threads={threads}"
                );
            }
        }
    }

    #[cfg(kleidiai_sme)]
    #[test]
    #[ignore = "native microbenchmark; QEMU timings are not evidence"]
    fn arm_sme_microbench() {
        use crate::kernels::matmul::sme;
        use std::{
            hint::black_box,
            sync::Barrier,
            time::{Duration, Instant},
        };

        if !sme::available() {
            println!("arm_sme_micro sme2=false");
            return;
        }
        let performance = {
            #[cfg(target_vendor = "apple")]
            {
                let mut value: libc::c_int = 0;
                let mut len = std::mem::size_of::<libc::c_int>();
                let status = unsafe {
                    libc::sysctlbyname(
                        c"hw.perflevel0.physicalcpu".as_ptr(),
                        (&mut value as *mut libc::c_int).cast(),
                        &mut len,
                        std::ptr::null_mut(),
                        0,
                    )
                };
                if status == 0 && value > 0 {
                    value as usize
                } else {
                    1
                }
            }
            #[cfg(not(target_vendor = "apple"))]
            {
                std::thread::available_parallelism().map_or(1, |n| n.get())
            }
        };
        let prefer_performance = || {
            #[cfg(target_vendor = "apple")]
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0);
            }
        };
        prefer_performance();
        println!(
            "arm_sme_micro sme2=true svl_bytes={} f32_step={} u8_block={} performance_cores={performance}",
            sme::step() * 2,
            sme::step(),
            sme::u8_block()
        );
        let median = |mut samples: Vec<f64>| {
            samples.sort_by(f64::total_cmp);
            (
                samples[samples.len() / 2],
                samples[0],
                samples[samples.len() - 1],
            )
        };

        macro_rules! switch_pairs {
            ($start:literal, $stop:literal) => {
                |pairs: u64| unsafe {
                    std::arch::asm!(
                        "2:",
                        concat!(".inst ", $start),
                        concat!(".inst ", $stop),
                        "subs {n}, {n}, #1",
                        "b.ne 2b",
                        n = inout(reg) pairs => _,
                        out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                        out("v4") _, out("v5") _, out("v6") _, out("v7") _,
                        out("v8") _, out("v9") _, out("v10") _, out("v11") _,
                        out("v12") _, out("v13") _, out("v14") _, out("v15") _,
                        out("v16") _, out("v17") _, out("v18") _, out("v19") _,
                        out("v20") _, out("v21") _, out("v22") _, out("v23") _,
                        out("v24") _, out("v25") _, out("v26") _, out("v27") _,
                        out("v28") _, out("v29") _, out("v30") _, out("v31") _,
                        options(nostack, nomem),
                    )
                }
            };
        }
        let switches: [(&str, &dyn Fn(u64)); 3] = [
            ("smstart_smstop", &switch_pairs!("0xd503477f", "0xd503467f")),
            (
                "smstart_sm_smstop_sm",
                &switch_pairs!("0xd503437f", "0xd503427f"),
            ),
            (
                "smstart_za_smstop_za",
                &switch_pairs!("0xd503457f", "0xd503447f"),
            ),
        ];
        let pairs = 200_000;
        for (name, run) in switches {
            run(pairs);
            let (mid, lo, hi) = median(
                (0..7)
                    .map(|_| {
                        let start = Instant::now();
                        run(pairs);
                        start.elapsed().as_secs_f64() * 1e9 / pairs as f64
                    })
                    .collect(),
            );
            println!(
                "arm_sme_micro switch={name} median_ns_per_pair={mid:.2} min={lo:.2} max={hi:.2}"
            );
        }

        macro_rules! za_rows {
            ($op:literal) => {
                |buffer: &mut [u8], rounds: u64| unsafe {
                    std::arch::asm!(
                        ".inst 0xd503457f",
                        ".inst 0x04bf5821",
                        "2:",
                        "mov w12, #0",
                        "mov x2, {base}",
                        "3:",
                        concat!(".inst ", $op),
                        ".inst 0x04225822",
                        "add w12, w12, #1",
                        "cmp w12, w1",
                        "b.lt 3b",
                        "subs {n}, {n}, #1",
                        "b.ne 2b",
                        ".inst 0xd503447f",
                        base = in(reg) buffer.as_mut_ptr(),
                        n = inout(reg) rounds => _,
                        out("x1") _, out("x2") _, out("x12") _,
                        options(nostack),
                    )
                }
            };
        }
        let za_bytes = (sme::step() * 2) * (sme::step() * 2);
        let mut za_buffer = vec![0u8; za_bytes];
        type ZaRun = fn(&mut [u8], u64);
        let za_ops: [(&str, ZaRun); 2] = [
            ("save", za_rows!("0xe1200040")),
            ("restore", za_rows!("0xe1000040")),
        ];
        let rounds = 100_000;
        for (name, run) in za_ops {
            run(&mut za_buffer, rounds);
            let (mid, lo, hi) = median(
                (0..7)
                    .map(|_| {
                        let start = Instant::now();
                        run(&mut za_buffer, rounds);
                        start.elapsed().as_secs_f64() * 1e9 / rounds as f64
                    })
                    .collect(),
            );
            println!(
                "arm_sme_micro za_{name} bytes={za_bytes} median_ns={mid:.2} min={lo:.2} max={hi:.2}"
            );
        }
        black_box(&za_buffer);

        let codes = |len: usize, seed: u32| -> Vec<u8> {
            let mut state = seed;
            (0..len)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 24) as u8
                })
                .collect()
        };
        let floats = |len: usize, seed: u32| -> Vec<f32> {
            codes(len, seed)
                .into_iter()
                .map(|c| c as f32 / 128.0 - 1.0)
                .collect()
        };
        {
            let a = codes(4, 3);
            let panel = sme::pack_u8(&codes(4, 5), 1, 4).unwrap();
            let fa = floats(1, 3);
            let fpanel = sme::pack(&floats(1, 5), 1, 1).unwrap();
            let (mut c, mut fc) = ([0i32; 1], [0f32; 1]);
            let calls = 50_000;
            let time_call = |f: &mut dyn FnMut()| {
                f();
                median(
                    (0..7)
                        .map(|_| {
                            let start = Instant::now();
                            for _ in 0..calls {
                                f();
                            }
                            start.elapsed().as_secs_f64() * 1e9 / calls as f64
                        })
                        .collect(),
                )
            };
            let (u8_ns, _, _) =
                time_call(&mut || sme::gemm_u8(black_box(&a), 1, &panel, &[0], &mut c).unwrap());
            let (f32_ns, _, _) =
                time_call(&mut || sme::gemm(black_box(&fa), 1, &fpanel, &mut fc).unwrap());
            println!("arm_sme_micro tiny_call u8_m1n1k4_ns={u8_ns:.1} f32_m1n1k1_ns={f32_ns:.1}");
        }

        let mut threads = vec![1, 2, performance, 2 * performance];
        threads.sort_unstable();
        threads.dedup();
        let neon: Vec<(&str, Backend)> = [
            ("neon_u8_dot", Backend::NeonDotprod),
            ("neon_u8_i8mm", Backend::NeonI8mm),
        ]
        .into_iter()
        .filter(|(_, b)| b.is_supported())
        .collect();
        let m = 136;
        for (op, n, k) in [
            ("attention_linear", 1024, 1024),
            ("pointwise_conv1", 2048, 1024),
            ("ffn_linear1", 4096, 1024),
            ("ffn_linear2", 1024, 4096),
        ] {
            let a_u8 = codes(m * k, 7);
            let w_u8 = codes(n * k, 11);
            let a_f32 = floats(m * k, 13);
            let w_f32 = floats(n * k, 17);
            let groups = k / 4;
            let neon_input: Vec<u32> = (0..groups * TILE_M)
                .map(|i| (i as u32).wrapping_mul(3_199_315_211))
                .collect();
            let neon_weights: Vec<i8> = w_u8.iter().map(|&v| v as i8).collect();
            let mut kernels: Vec<String> = vec!["sme_u8".into(), "sme_f32".into()];
            kernels.extend(neon.iter().map(|(name, _)| name.to_string()));
            for &t in &threads {
                let block = sme::u8_block().max(sme::step()).max(TILE_N);
                let slice = n.div_ceil(t).next_multiple_of(block).min(n);
                let ranges: Vec<_> = (0..n)
                    .step_by(slice)
                    .map(|s| s..(s + slice).min(n))
                    .collect();
                let u8_panels: Vec<_> = ranges
                    .iter()
                    .map(|r| sme::pack_u8(&w_u8[r.start * k..r.end * k], r.len(), k).unwrap())
                    .collect();
                let f32_panels: Vec<_> = ranges
                    .iter()
                    .map(|r| sme::pack(&w_f32[r.start * k..r.end * k], r.len(), k).unwrap())
                    .collect();
                let bias = vec![0i32; m];
                let run = |kernel: &str, rounds: usize| -> Duration {
                    let start_line = Barrier::new(ranges.len() + 1);
                    let finish_line = Barrier::new(ranges.len() + 1);
                    std::thread::scope(|scope| {
                        for (index, range) in ranges.iter().enumerate() {
                            let (start_line, finish_line) = (&start_line, &finish_line);
                            let (u8_panel, f32_panel) = (&u8_panels[index], &f32_panels[index]);
                            let (a_u8, a_f32, bias) = (&a_u8, &a_f32, &bias);
                            let (neon_input, neon_weights) = (&neon_input, &neon_weights);
                            let backend = neon
                                .iter()
                                .find(|(name, _)| *name == kernel)
                                .map(|(_, b)| *b);
                            let range = range.clone();
                            scope.spawn(move || {
                                prefer_performance();
                                let mut c_u8 = vec![0i32; m * range.len()];
                                let mut c_f32 = vec![0f32; m * range.len()];
                                start_line.wait();
                                for _ in 0..rounds {
                                    match (kernel, backend) {
                                        ("sme_u8", _) => {
                                            sme::gemm_u8(a_u8, m, u8_panel, bias, &mut c_u8)
                                                .unwrap()
                                        }
                                        ("sme_f32", _) => {
                                            sme::gemm(a_f32, m, f32_panel, &mut c_f32).unwrap()
                                        }
                                        (_, Some(backend)) => {
                                            let panels =
                                                &neon_weights[range.start * k..range.end * k];
                                            for panel in panels.chunks_exact(k * TILE_N) {
                                                for row in (0..m).step_by(TILE_M) {
                                                    let rows = TILE_M.min(m - row);
                                                    let tile = unsafe {
                                                        if backend == Backend::NeonI8mm {
                                                            i8mm(
                                                                black_box(neon_input),
                                                                black_box(panel),
                                                                groups,
                                                                rows,
                                                            )
                                                        } else {
                                                            dot(
                                                                black_box(neon_input),
                                                                black_box(panel),
                                                                groups,
                                                                rows,
                                                            )
                                                        }
                                                    };
                                                    black_box(tile);
                                                }
                                            }
                                        }
                                        _ => unreachable!(),
                                    }
                                    black_box((&c_u8, &c_f32));
                                }
                                finish_line.wait();
                            });
                        }
                        start_line.wait();
                        let start = Instant::now();
                        finish_line.wait();
                        start.elapsed()
                    })
                };
                let macs = (m * n * k) as f64;
                let rounds: Vec<usize> = kernels
                    .iter()
                    .map(|kernel| {
                        run(kernel, 1);
                        let probe = run(kernel, 2).as_secs_f64() / 2.0;
                        (0.08 / probe).clamp(1.0, 4096.0) as usize
                    })
                    .collect();
                let mut observations = vec![vec![]; kernels.len()];
                for i in 0..5 {
                    for j in 0..kernels.len() {
                        let kernel = (i + j) % kernels.len();
                        let elapsed = run(&kernels[kernel], rounds[kernel]).as_secs_f64();
                        observations[kernel].push(macs * rounds[kernel] as f64 / elapsed / 1e9);
                    }
                }
                for (kernel, data) in kernels.iter().zip(observations) {
                    let (mid, lo, hi) = median(data);
                    println!(
                        "arm_sme_micro kernel={kernel} op={op} m={m} n={n} k={k} threads={t} median_gmac_s={mid:.1} min={lo:.1} max={hi:.1}"
                    );
                }
            }
        }
    }
}

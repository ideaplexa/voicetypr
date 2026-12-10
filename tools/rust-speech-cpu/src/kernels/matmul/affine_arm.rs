use super::{TILE_M, TILE_N};
use std::arch::aarch64::*;

type Tile = [[i32; TILE_N]; TILE_M];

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
                        let w =
                            AffineWeights::pack_range(&values, &scales, &zero_points, k, 128, k4)
                                .unwrap();
                        let mut out = vec![0.0; range.len() * n];
                        linear_affine_widened(&a, &w, range, Some(&bias), &mut out, backend)
                            .unwrap();
                        out.into_iter().map(f32::to_bits).collect::<Vec<_>>()
                    };
                    let exact = run(Backend::Scalar, false, 0..rows);
                    let range = if rows > 6 { 6..rows } else { 0..rows };
                    for backend in [Backend::Neon, Backend::NeonDotprod, Backend::Auto]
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
            let dot_supported = Backend::NeonDotprod.is_supported();
            let run = |dotprod, rounds| {
                let start = Instant::now();
                for _ in 0..rounds {
                    for panel in weights.chunks_exact(k * TILE_N) {
                        let out = if dotprod {
                            unsafe { dot(black_box(&input), black_box(panel), groups, TILE_M) }
                        } else {
                            unsafe {
                                widen(black_box(&input), black_box(panel), groups, TILE_M, true)
                            }
                        };
                        black_box(out);
                    }
                }
                start.elapsed()
            };
            let probe = run(false, 4).as_secs_f64();
            let rounds = (0.25 * 4.0 / probe).clamp(4.0, 2048.0) as usize;
            if dot_supported {
                run(true, 4);
            }
            let mut plain = Vec::new();
            let mut dotprod = Vec::new();
            for i in 0..5 {
                for tier in [i % 2 == 1, i % 2 == 0] {
                    if tier && !dot_supported {
                        continue;
                    }
                    let elapsed = run(tier, rounds).as_secs_f64();
                    let gmac = (TILE_M * n * k * rounds) as f64 / elapsed / 1e9;
                    if tier { &mut dotprod } else { &mut plain }.push(gmac);
                }
            }
            for (tier, data) in [("neon", &mut plain), ("dotprod", &mut dotprod)] {
                if !data.is_empty() {
                    data.sort_by(f64::total_cmp);
                    println!(
                        "arm_affine tier={tier} m={TILE_M} n={n} k={k} samples={} median_gmac_s={:.3} min={:.3} max={:.3}",
                        data.len(), data[2], data[0], data[4],
                    );
                }
            }
        }
    }
}

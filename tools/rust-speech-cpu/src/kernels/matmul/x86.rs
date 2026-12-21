use std::arch::x86_64::*;

#[target_feature(enable = "avx2")]
pub(super) unsafe fn q8_avx2(
    a: [&[i8]; 2],
    w: [&[i8]; 4],
    rows: usize,
    cols: usize,
) -> [[i32; 4]; 2] {
    let mut acc = [[_mm256_setzero_si256(); 4]; 2];
    let end = a[0].len() / 16 * 16;
    for k in (0..end).step_by(16) {
        let mut av = [_mm256_setzero_si256(); 2];
        for m in 0..rows {
            av[m] = _mm256_cvtepi8_epi16(_mm_loadu_si128(a[m].as_ptr().add(k).cast()));
        }
        for n in 0..cols {
            let weight = _mm256_cvtepi8_epi16(_mm_loadu_si128(w[n].as_ptr().add(k).cast()));
            for m in 0..rows {
                acc[m][n] = _mm256_add_epi32(acc[m][n], _mm256_madd_epi16(av[m], weight));
            }
        }
    }
    let mut out = [[0; 4]; 2];
    for m in 0..rows {
        for n in 0..cols {
            let mut lanes = [0_i32; 8];
            _mm256_storeu_si256(lanes.as_mut_ptr().cast(), acc[m][n]);
            out[m][n] = lanes.iter().sum();
            for k in end..a[m].len() {
                out[m][n] += i32::from(a[m][k]) * i32::from(w[n][k]);
            }
        }
    }
    out
}

#[target_feature(enable = "avx2,avxvnni")]
pub(super) unsafe fn q8_vnni(
    a: [&[i8]; 2],
    w: [&[i8]; 4],
    rows: usize,
    cols: usize,
) -> [[i32; 4]; 2] {
    let zero = _mm256_setzero_si256();
    let offset = _mm256_set1_epi8(-128);
    let mut acc = [[zero; 4]; 2];
    let mut correction = [zero; 4];
    let end = a[0].len() / 32 * 32;
    for k in (0..end).step_by(32) {
        let mut av = [zero; 2];
        for m in 0..rows {
            av[m] = _mm256_xor_si256(_mm256_loadu_si256(a[m].as_ptr().add(k).cast()), offset);
        }
        for n in 0..cols {
            let weight = _mm256_loadu_si256(w[n].as_ptr().add(k).cast());
            correction[n] = _mm256_dpbusd_avx_epi32(correction[n], offset, weight);
            for m in 0..rows {
                acc[m][n] = _mm256_dpbusd_avx_epi32(acc[m][n], av[m], weight);
            }
        }
    }
    let mut out = [[0; 4]; 2];
    for m in 0..rows {
        for n in 0..cols {
            let mut lanes = [0_i32; 8];
            _mm256_storeu_si256(
                lanes.as_mut_ptr().cast(),
                _mm256_sub_epi32(acc[m][n], correction[n]),
            );
            out[m][n] = lanes.iter().sum();
            for k in end..a[m].len() {
                out[m][n] += i32::from(a[m][k]) * i32::from(w[n][k]);
            }
        }
    }
    out
}

#[inline(never)]
fn q8_tails(
    a: [&[i8]; 2],
    w: [&[i8]; 4],
    rows: usize,
    cols: usize,
    start: usize,
    out: &mut [[i32; 4]; 2],
) {
    for m in 0..rows {
        for n in 0..cols {
            for k in start..a[m].len() {
                out[m][n] += i32::from(a[m][k]) * i32::from(w[n][k]);
            }
        }
    }
}

#[target_feature(enable = "avx2,avx512f,avx512vl,avx512vnni")]
unsafe fn q8_avx512_vnni_vl_tile<const ROWS: usize, const COLS: usize>(
    a: [&[i8]; 2],
    w: [&[i8]; 4],
) -> [[i32; 4]; 2] {
    let mut out = [[0; 4]; 2];
    let end = a[0].len() / 32 * 32;
    if end == 0 {
        q8_tails(a, w, ROWS, COLS, 0, &mut out);
        return out;
    }
    let zero = _mm256_setzero_si256();
    let offset = _mm256_set1_epi8(-128);
    let mut acc = [[zero; COLS]; ROWS];
    let mut correction = [zero; COLS];
    let mut av = [zero; ROWS];
    for m in 0..ROWS {
        av[m] = _mm256_xor_si256(_mm256_loadu_si256(a[m].as_ptr().cast()), offset);
    }
    for n in 0..COLS {
        let weight = _mm256_loadu_si256(w[n].as_ptr().cast());
        correction[n] = _mm256_dpbusd_epi32(zero, offset, weight);
        for m in 0..ROWS {
            acc[m][n] = _mm256_dpbusd_epi32(zero, av[m], weight);
        }
    }
    for k in (32..end).step_by(32) {
        for m in 0..ROWS {
            av[m] = _mm256_xor_si256(_mm256_loadu_si256(a[m].as_ptr().add(k).cast()), offset);
        }
        for n in 0..COLS {
            let weight = _mm256_loadu_si256(w[n].as_ptr().add(k).cast());
            correction[n] = _mm256_dpbusd_epi32(correction[n], offset, weight);
            for m in 0..ROWS {
                acc[m][n] = _mm256_dpbusd_epi32(acc[m][n], av[m], weight);
            }
        }
    }
    for m in 0..ROWS {
        for n in 0..COLS {
            let sum = _mm256_sub_epi32(acc[m][n], correction[n]);
            let sum = _mm256_add_epi32(sum, _mm256_permute2x128_si256(sum, sum, 1));
            let sum = _mm256_add_epi32(sum, _mm256_srli_si256(sum, 8));
            let sum = _mm256_add_epi32(sum, _mm256_srli_si256(sum, 4));
            out[m][n] = _mm256_extract_epi32::<0>(sum);
        }
    }
    if end < a[0].len() {
        q8_tails(a, w, ROWS, COLS, end, &mut out);
    }
    out
}

#[target_feature(enable = "avx2,avx512f,avx512vl,avx512vnni")]
pub(super) unsafe fn q8_avx512_vnni_vl(
    a: [&[i8]; 2],
    w: [&[i8]; 4],
    rows: usize,
    cols: usize,
) -> [[i32; 4]; 2] {
    match (rows, cols) {
        (1, 1) => q8_avx512_vnni_vl_tile::<1, 1>(a, w),
        (1, 2) => q8_avx512_vnni_vl_tile::<1, 2>(a, w),
        (1, 3) => q8_avx512_vnni_vl_tile::<1, 3>(a, w),
        (1, 4) => q8_avx512_vnni_vl_tile::<1, 4>(a, w),
        (2, 1) => q8_avx512_vnni_vl_tile::<2, 1>(a, w),
        (2, 2) => q8_avx512_vnni_vl_tile::<2, 2>(a, w),
        (2, 3) => q8_avx512_vnni_vl_tile::<2, 3>(a, w),
        (2, 4) => q8_avx512_vnni_vl_tile::<2, 4>(a, w),
        _ => unreachable!("q8 tiles are at most two rows by four columns"),
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn f32_avx2(
    a: [&[f32]; 2],
    w: [&[f32]; 4],
    rows: usize,
    cols: usize,
) -> [[f64; 4]; 2] {
    let mut acc = [[_mm256_setzero_pd(); 4]; 2];
    let end = a[0].len() / 4 * 4;
    for k in (0..end).step_by(4) {
        let mut av = [_mm256_setzero_pd(); 2];
        for m in 0..rows {
            av[m] = _mm256_cvtps_pd(_mm_loadu_ps(a[m].as_ptr().add(k)));
        }
        for n in 0..cols {
            let weight = _mm256_cvtps_pd(_mm_loadu_ps(w[n].as_ptr().add(k)));
            for m in 0..rows {
                acc[m][n] = _mm256_add_pd(acc[m][n], _mm256_mul_pd(av[m], weight));
            }
        }
    }
    let mut out = [[0.0; 4]; 2];
    for m in 0..rows {
        for n in 0..cols {
            let mut lanes = [0.0; 4];
            _mm256_storeu_pd(lanes.as_mut_ptr(), acc[m][n]);
            out[m][n] = lanes.iter().sum();
            for k in end..a[m].len() {
                out[m][n] += f64::from(a[m][k]) * f64::from(w[n][k]);
            }
        }
    }
    out
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn quantize(input: &[f32], scale: f32, output: &mut [i8]) {
    let scale = _mm256_set1_pd(f64::from(scale));
    let low = _mm256_set1_pd(-127.0);
    let high = _mm256_set1_pd(127.0);
    let end = input.len() / 4 * 4;
    for k in (0..end).step_by(4) {
        let x = _mm256_cvtps_pd(_mm_loadu_ps(input.as_ptr().add(k)));
        let q = _mm256_round_pd::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(
            _mm256_div_pd(x, scale),
        );
        let q = _mm256_cvttpd_epi32(_mm256_min_pd(high, _mm256_max_pd(low, q)));
        let mut lanes = [0i32; 4];
        _mm_storeu_si128(lanes.as_mut_ptr().cast(), q);
        for i in 0..4 {
            output[k + i] = lanes[i] as i8;
        }
    }
    let mut scales = [0f64; 4];
    _mm256_storeu_pd(scales.as_mut_ptr(), scale);
    for k in end..input.len() {
        output[k] = (f64::from(input[k]) / scales[0])
            .round_ties_even()
            .clamp(-127.0, 127.0) as i8;
    }
}

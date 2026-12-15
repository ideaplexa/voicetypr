use std::arch::aarch64::*;

#[target_feature(enable = "neon,dotprod")]
pub(super) unsafe fn q8(a: [&[i8]; 2], w: [&[i8]; 4], rows: usize, cols: usize) -> [[i32; 4]; 2] {
    let mut acc = [[vdupq_n_s32(0); 4]; 2];
    let end = a[0].len() / 16 * 16;
    for k in (0..end).step_by(16) {
        let mut av = [vdupq_n_s8(0); 2];
        for m in 0..rows {
            av[m] = vld1q_s8(a[m].as_ptr().add(k));
        }
        for n in 0..cols {
            let weight = vld1q_s8(w[n].as_ptr().add(k));
            for m in 0..rows {
                let mut sum = acc[m][n];
                std::arch::asm!(
                    "sdot {sum:v}.4s, {a:v}.16b, {w:v}.16b",
                    sum = inout(vreg) sum,
                    a = in(vreg) av[m],
                    w = in(vreg) weight,
                    options(pure, nomem, nostack),
                );
                acc[m][n] = sum;
            }
        }
    }
    let mut out = [[0; 4]; 2];
    for m in 0..rows {
        for n in 0..cols {
            out[m][n] = vaddvq_s32(acc[m][n]);
            for k in end..a[m].len() {
                out[m][n] += i32::from(a[m][k]) * i32::from(w[n][k]);
            }
        }
    }
    out
}

#[target_feature(enable = "neon")]
pub(super) unsafe fn f32_neon(
    a: [&[f32]; 2],
    w: [&[f32]; 4],
    rows: usize,
    cols: usize,
) -> [[f64; 4]; 2] {
    let mut acc = [[vdupq_n_f64(0.0); 4]; 2];
    let mut upper = [[vdupq_n_f64(0.0); 4]; 2];
    let end = a[0].len() / 4 * 4;
    for k in (0..end).step_by(4) {
        let mut av = [vdupq_n_f64(0.0); 2];
        let mut high = [vdupq_n_f64(0.0); 2];
        for m in 0..rows {
            av[m] = vcvt_f64_f32(vld1_f32(a[m].as_ptr().add(k)));
            high[m] = vcvt_f64_f32(vld1_f32(a[m].as_ptr().add(k + 2)));
        }
        for n in 0..cols {
            let weight = vcvt_f64_f32(vld1_f32(w[n].as_ptr().add(k)));
            let weight_high = vcvt_f64_f32(vld1_f32(w[n].as_ptr().add(k + 2)));
            for m in 0..rows {
                acc[m][n] = vaddq_f64(acc[m][n], vmulq_f64(av[m], weight));
                upper[m][n] = vaddq_f64(upper[m][n], vmulq_f64(high[m], weight_high));
            }
        }
    }
    let mut out = [[0.0; 4]; 2];
    for m in 0..rows {
        for n in 0..cols {
            let mut lanes = [0f64; 4];
            vst1q_f64(lanes.as_mut_ptr(), acc[m][n]);
            vst1q_f64(lanes.as_mut_ptr().add(2), upper[m][n]);
            out[m][n] = lanes.iter().sum();
            for k in end..a[m].len() {
                out[m][n] += f64::from(a[m][k]) * f64::from(w[n][k]);
            }
        }
    }
    out
}

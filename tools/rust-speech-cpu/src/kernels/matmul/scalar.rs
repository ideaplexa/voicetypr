pub(super) unsafe fn q8(a: [&[i8]; 2], w: [&[i8]; 4], rows: usize, cols: usize) -> [[i32; 4]; 2] {
    let mut out = [[0; 4]; 2];
    for m in 0..rows {
        for n in 0..cols {
            for k in 0..a[m].len() {
                out[m][n] += i32::from(a[m][k]) * i32::from(w[n][k]);
            }
        }
    }
    out
}

pub(super) unsafe fn f32(
    a: [&[f32]; 2],
    w: [&[f32]; 4],
    rows: usize,
    cols: usize,
) -> [[f64; 4]; 2] {
    let mut out = [[0.0; 4]; 2];
    let end = a[0].len() / 4 * 4;
    for m in 0..rows {
        for n in 0..cols {
            let mut lanes = [0f64; 4];
            for k in (0..end).step_by(4) {
                for lane in 0..4 {
                    lanes[lane] += f64::from(a[m][k + lane]) * f64::from(w[n][k + lane]);
                }
            }
            out[m][n] = lanes.iter().sum();
            for k in end..a[m].len() {
                out[m][n] += f64::from(a[m][k]) * f64::from(w[n][k]);
            }
        }
    }
    out
}
